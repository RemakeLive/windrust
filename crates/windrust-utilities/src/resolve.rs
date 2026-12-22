//! Resolves parsed utility candidates against the active registry and theme.

use serde::Serialize;
use std::error::Error;
use std::fmt;
use windrust_css_ir::{CssDeclaration, CssRule, OrderKey};
use windrust_diagnostics::{Diagnostic, DiagnosticCode};
use windrust_span::{SourceId, Span};
use windrust_syntax::{decode_arbitrary, parse_value_at, CandidateAst, ValueAst};
use windrust_theme::Theme;

use super::definitions::{
    ColorKind, Dimension, FilterKind, MaskKind, SpacingEdge, UtilityDefinition,
};
use super::registry::UtilityRegistry;
use super::values::{
    border_side_declarations, border_style_value, border_value_is_width, border_width_value,
    box_shadow_color_value, calc_multiplicable, color_modifier, color_value,
    custom_property_reference, declaration_with_dependencies, directional_radius_value,
    drop_shadow_function_value, ensure_no_modifier, escape_class_selector, filter_composition,
    filter_function_value, finite_number, gap_declarations, gradient_context_declarations,
    gradient_image_value, gradient_stop_position, grid_columns_value,
    has_explicit_object_position_value, inset_shadow_layers, is_background_image_value,
    is_blend_mode, is_css_function_value, is_css_wide_keyword, is_none_shadow,
    is_reverting_keyword, legacy_logical_radius_key, mask_value_pairs, named_choice,
    namespace_has_theme_defaults, negate_if, radius_declarations, radius_value, raw_value,
    required_value, resolve_namespace_value, resolved_value_for_namespace, ring_composition,
    ring_declarations, ring_value_is_width, ring_width_value, safe_arbitrary,
    safe_arbitrary_with_raw_error, safe_property, shadow_color_custom_properties, shadow_modifier,
    shadow_value, shadow_value_in_namespace, size_value, spacing_declarations, spacing_value,
    static_theme_value, transform_component_values, transform_composition,
    transform_operation_value, untyped_divide_value_is_width, valid_container_name,
    valid_perspective_value, validate_typed_value, validated_theme_value,
};

/// The category of a utility resolution error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UtilityErrorKind {
    /// No definition was registered for the family.
    UnknownUtility,
    /// A value was required but was absent.
    MissingValue,
    /// A named value was not found in the relevant theme map.
    UnknownThemeValue,
    /// An arbitrary value contains characters that could escape a declaration.
    InvalidArbitraryValue,
    /// A negative marker was used by a utility that does not support it.
    UnsupportedNegative,
    /// A named value is not accepted by the utility family.
    InvalidValue,
    /// A utility that accepts no value received one.
    UnexpectedValue,
    /// A registered static declaration would produce invalid or unsafe CSS.
    InvalidDeclaration,
    /// A parsed modifier is not supported by the utility definition.
    UnsupportedModifier,
    /// A supported modifier has the wrong value shape.
    InvalidModifier,
}

impl UtilityErrorKind {
    const fn code(self) -> DiagnosticCode {
        DiagnosticCode::new(match self {
            Self::UnknownUtility => "utility.unknown",
            Self::MissingValue => "utility.missing-value",
            Self::UnknownThemeValue => "utility.unknown-theme-value",
            Self::InvalidArbitraryValue => "utility.invalid-arbitrary-value",
            Self::UnsupportedNegative => "utility.unsupported-negative",
            Self::InvalidValue => "utility.invalid-value",
            Self::UnexpectedValue => "utility.unexpected-value",
            Self::InvalidDeclaration => "utility.invalid-declaration",
            Self::UnsupportedModifier => "utility.unsupported-modifier",
            Self::InvalidModifier => "utility.invalid-modifier",
        })
    }
}

/// A typed error raised while lowering one parsed utility.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UtilityError {
    kind: UtilityErrorKind,
    family: String,
    value: Option<String>,
}

impl UtilityError {
    pub(super) fn new(kind: UtilityErrorKind, family: &str, value: Option<&str>) -> Self {
        Self { kind, family: family.to_owned(), value: value.map(str::to_owned) }
    }

    /// Returns the error category.
    #[must_use]
    pub const fn kind(&self) -> UtilityErrorKind {
        self.kind
    }

    /// Returns the utility family involved in the error.
    #[must_use]
    pub fn family(&self) -> &str {
        &self.family
    }

    /// Returns the optional value involved in the error.
    #[must_use]
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    /// Converts the error into a source-aware diagnostic.
    #[must_use]
    pub fn to_diagnostic(&self, source: SourceId, span: Span) -> Diagnostic {
        Diagnostic::error(self.kind.code(), self.to_string())
            .with_source(source)
            .with_span(span)
            .with_explanation(
            "The parsed utility was rejected by its declarative value, modifier, or safety policy.",
        )
    }
}

impl fmt::Display for UtilityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.kind, self.value.as_deref()) {
            (UtilityErrorKind::UnknownUtility, _) => {
                write!(formatter, "unknown utility family `{}`", self.family)
            }
            (UtilityErrorKind::MissingValue, _) => {
                write!(formatter, "utility `{}` requires a value", self.family)
            }
            (UtilityErrorKind::UnknownThemeValue, Some(value)) => {
                write!(formatter, "unknown theme value `{value}` for utility `{}`", self.family)
            }
            (UtilityErrorKind::InvalidArbitraryValue, Some(value)) => {
                write!(formatter, "unsafe arbitrary value `{value}` for utility `{}`", self.family)
            }
            (UtilityErrorKind::UnsupportedNegative, _) => {
                write!(formatter, "utility `{}` does not support negative values", self.family)
            }
            (UtilityErrorKind::InvalidValue, Some(value)) => {
                write!(formatter, "invalid value `{value}` for utility `{}`", self.family)
            }
            (UtilityErrorKind::UnexpectedValue, Some(value)) => {
                write!(formatter, "utility `{}` does not accept value `{value}`", self.family)
            }
            (UtilityErrorKind::InvalidDeclaration, Some(value)) => {
                write!(
                    formatter,
                    "unsafe static declaration `{value}` for utility `{}`",
                    self.family
                )
            }
            (UtilityErrorKind::UnsupportedModifier, Some(value)) => {
                write!(formatter, "utility `{}` does not support modifier `{value}`", self.family)
            }
            (UtilityErrorKind::InvalidModifier, Some(value)) => {
                write!(formatter, "invalid modifier `{value}` for utility `{}`", self.family)
            }
            _ => write!(formatter, "invalid utility `{}`", self.family),
        }
    }
}

impl Error for UtilityError {}

/// A utility lowered into a selector, declarations, and a stable utility rank.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedUtility {
    selector: String,
    declarations: Vec<CssDeclaration>,
    order: u16,
    value: Option<ResolvedValue>,
    modifier: Option<ResolvedValue>,
}

/// A typed value produced by semantic resolution.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub enum ResolvedValue {
    /// A CSS length.
    Length(String),
    /// A CSS number.
    Number(String),
    /// A CSS integer.
    Integer(String),
    /// A CSS percentage.
    Percentage(String),
    /// A CSS color.
    Color(String),
    /// A CSS ratio.
    Ratio(String),
    /// A CSS time.
    Time(String),
    /// A CSS angle.
    Angle(String),
    /// A CSS keyword.
    Keyword(String),
    /// Validated raw CSS content.
    RawCss(String),
}

impl ResolvedValue {
    /// Returns the CSS serialization of the typed value.
    #[must_use]
    pub fn css(&self) -> &str {
        match self {
            Self::Length(value)
            | Self::Number(value)
            | Self::Integer(value)
            | Self::Percentage(value)
            | Self::Color(value)
            | Self::Ratio(value)
            | Self::Time(value)
            | Self::Angle(value)
            | Self::Keyword(value)
            | Self::RawCss(value) => value,
        }
    }
}

impl ResolvedUtility {
    /// Returns the escaped class selector.
    #[must_use]
    pub fn selector(&self) -> &str {
        &self.selector
    }

    /// Returns declarations in their deterministic property order.
    #[must_use]
    pub fn declarations(&self) -> &[CssDeclaration] {
        &self.declarations
    }

    /// Returns the utility ordering rank.
    #[must_use]
    pub const fn order(&self) -> u16 {
        self.order
    }

    /// Returns the typed primary value, if this utility has one.
    #[must_use]
    pub fn value(&self) -> Option<&ResolvedValue> {
        self.value.as_ref()
    }

    /// Returns the typed modifier, if one was consumed.
    #[must_use]
    pub fn modifier(&self) -> Option<&ResolvedValue> {
        self.modifier.as_ref()
    }

    /// Converts this utility into a CSS IR style rule.
    #[must_use]
    pub fn into_rule(self, tie_breaker: u64) -> CssRule {
        CssRule::style(
            OrderKey::new(0, 0, self.order, tie_breaker),
            self.selector,
            self.declarations,
        )
    }
}

fn accepts_compound_values(definition: &UtilityDefinition) -> bool {
    !matches!(
        definition,
        UtilityDefinition::Static { .. }
            | UtilityDefinition::Composite { .. }
            | UtilityDefinition::Reverse { .. }
    )
}

/// Resolves a parsed candidate through a registry and theme.
pub fn resolve(
    candidate: &CandidateAst<'_>,
    theme: &Theme,
    registry: &UtilityRegistry,
) -> Result<ResolvedUtility, UtilityError> {
    let utility = candidate.utility();
    if let Some(property) = utility.arbitrary_property() {
        if !safe_property(property.property) {
            return Err(UtilityError::new(
                UtilityErrorKind::InvalidDeclaration,
                property.property,
                Some(property.value.content()),
            ));
        }
        let value = safe_arbitrary_with_raw_error(
            property.value.content(),
            property.property,
            UtilityErrorKind::InvalidDeclaration,
        )?;
        let declaration =
            declaration_with_dependencies(property.property, value, candidate.is_important());
        return Ok(ResolvedUtility {
            selector: escape_class_selector(candidate.raw()),
            declarations: vec![declaration],
            order: 1,
            value: Some(ResolvedValue::RawCss(property.value.content().to_owned())),
            modifier: None,
        });
    }
    let mut family_override = None;
    let mut value_override = None;
    if registry.get(utility.raw()).is_some() && utility.raw() != utility.family() {
        family_override = Some(utility.raw().to_owned());
        value_override = Some(None);
    } else if let Some(original_value) = utility.value() {
        let exact_compound = format!("{}-{}", utility.family(), original_value.raw());
        if registry.get(&exact_compound).is_some_and(accepts_compound_values) {
            family_override = Some(exact_compound);
            value_override = Some(None);
        }
        let mut longest = None;
        for (index, _) in original_value.raw().match_indices('-') {
            let prefix = &original_value.raw()[..index];
            if prefix.is_empty() || prefix.starts_with('[') || prefix.starts_with('(') {
                continue;
            }
            let candidate_family = format!("{}-{}", utility.family(), prefix);
            if registry.get(&candidate_family).is_some_and(accepts_compound_values) {
                longest = Some((index, candidate_family));
            }
        }
        if let Some((index, candidate_family)) = longest {
            if let Ok(value) = parse_value_at(original_value.raw(), index + 1) {
                family_override = Some(candidate_family);
                value_override = Some(Some(value));
            }
        }
    }
    let family = family_override.as_deref().unwrap_or_else(|| utility.family());
    let effective_value = match &value_override {
        Some(value) => value.as_ref().copied(),
        None => utility.value(),
    };
    let family_definition = registry.get(family);
    let exact_base_name = effective_value.map(|value| format!("{}-{}", family, value.raw()));
    let exact_definition = registry
        .get(utility.raw())
        .or_else(|| exact_base_name.as_deref().and_then(|name| registry.get(name)));
    let exact_name_match = utility.raw() != family && exact_definition.is_some();
    let definition =
        if exact_name_match { exact_definition } else { family_definition.or(exact_definition) }
            .ok_or_else(|| UtilityError::new(UtilityErrorKind::UnknownUtility, family, None))?;
    validate_typed_value(effective_value, definition, family)?;
    let value_text = effective_value.map(ValueAst::content);
    let important = candidate.is_important();
    let mut resolved_value = None;
    let mut resolved_modifier = None;
    let mut resolved_order = definition.order();
    let declarations = match definition {
        UtilityDefinition::Reverse { variable: property, .. }
        | UtilityDefinition::Functional { property, .. }
            if !safe_property(property) =>
        {
            return Err(UtilityError::new(
                UtilityErrorKind::InvalidDeclaration,
                family,
                value_text,
            ));
        }
        UtilityDefinition::Static { property, value, .. } => {
            if !safe_property(property) || !windrust_css_ir::is_safe_css_fragment(value) {
                return Err(UtilityError::new(
                    UtilityErrorKind::InvalidDeclaration,
                    family,
                    Some(value),
                ));
            }
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            if value_text.is_some()
                && !exact_name_match
                && property != "box-shadow"
                && property != "outline-style"
            {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnexpectedValue,
                    family,
                    value_text,
                ));
            }
            if property == "box-shadow" && !exact_name_match && effective_value.is_some() {
                if let Some(color) = box_shadow_color_value(
                    required_value(effective_value, family)?,
                    theme,
                    family,
                    "shadow",
                )? {
                    let mut color = color;
                    resolved_value = Some(ResolvedValue::Color(color.clone()));
                    if let Some(modifier) = utility.modifier() {
                        let (css_modifier, typed_modifier) = color_modifier(modifier, family)?;
                        resolved_modifier = Some(typed_modifier);
                        color = format!("color-mix(in srgb, {color} {css_modifier}, transparent)");
                    }
                    return Ok(ResolvedUtility {
                        selector: escape_class_selector(candidate.raw()),
                        declarations: vec![
                            CssDeclaration::new("--tw-shadow-color", color)
                                .with_important(important),
                            CssDeclaration::new("--tw-shadow", "var(--tw-shadow-colored)")
                                .with_important(important),
                        ],
                        order: 182,
                        value: resolved_value,
                        modifier: resolved_modifier,
                    });
                }
            }
            if property == "outline-style" && value_text.is_some() && !exact_name_match {
                let value = required_value(effective_value, family)?;
                ensure_no_modifier(utility.modifier(), family)?;
                if let Some(style) = border_style_value(value) {
                    if style == "hidden" {
                        resolved_value = Some(ResolvedValue::Keyword(style.to_owned()));
                        return Ok(ResolvedUtility {
                            selector: escape_class_selector(candidate.raw()),
                            declarations: vec![
                                CssDeclaration::new("outline", "2px solid transparent")
                                    .with_important(important),
                                CssDeclaration::new("outline-offset", "2px")
                                    .with_important(important),
                            ],
                            order: definition.order(),
                            value: resolved_value,
                            modifier: resolved_modifier,
                        });
                    }
                    resolved_value = Some(ResolvedValue::Keyword(style.to_owned()));
                    return Ok(ResolvedUtility {
                        selector: escape_class_selector(candidate.raw()),
                        declarations: vec![
                            CssDeclaration::new("outline-style", style).with_important(important)
                        ],
                        order: definition.order(),
                        value: resolved_value,
                        modifier: resolved_modifier,
                    });
                }
                if border_value_is_width(value) {
                    let width = border_width_value(value, family)?;
                    resolved_value = Some(ResolvedValue::Length(width.clone()));
                    return Ok(ResolvedUtility {
                        selector: escape_class_selector(candidate.raw()),
                        declarations: vec![
                            CssDeclaration::new("outline-width", width).with_important(important)
                        ],
                        order: definition.order(),
                        value: resolved_value,
                        modifier: resolved_modifier,
                    });
                }
                return Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, value_text));
            }
            let mut rendered_value = static_theme_value(utility.raw(), property, value, theme);
            if value_text.is_some() && !exact_name_match {
                rendered_value =
                    shadow_value(required_value(effective_value, family)?, theme, family)?;
            }
            if !windrust_css_ir::is_safe_css_fragment(&rendered_value) {
                return Err(UtilityError::new(
                    UtilityErrorKind::InvalidDeclaration,
                    family,
                    Some(&rendered_value),
                ));
            }
            if let Some(modifier) = utility.modifier() {
                if property != "box-shadow" {
                    return Err(UtilityError::new(
                        UtilityErrorKind::UnsupportedModifier,
                        family,
                        Some(modifier.content()),
                    ));
                }
                let (shadow, typed_modifier) = shadow_modifier(&rendered_value, modifier, family)?;
                rendered_value = shadow;
                resolved_modifier = Some(typed_modifier);
            }
            resolved_value = Some(ResolvedValue::RawCss(rendered_value.clone()));
            if property == "box-shadow" && is_css_wide_keyword(&rendered_value) {
                let shadow = if is_reverting_keyword(&rendered_value) {
                    rendered_value.as_str()
                } else {
                    "0 0 #0000"
                };
                vec![
                    CssDeclaration::new("--tw-shadow", shadow).with_important(important),
                    CssDeclaration::new(property.clone(), rendered_value).with_important(important),
                ]
            } else if property == "box-shadow" {
                let shadow = if is_none_shadow(&rendered_value) {
                    "0 0 #0000".to_owned()
                } else {
                    rendered_value.clone()
                };
                let (fallback_shadow, colored_shadow) =
                    shadow_color_custom_properties(&shadow, "--tw-shadow-color")
                        .unwrap_or_else(|| (shadow.clone(), shadow.clone()));
                let shadow = if candidate.variants().is_empty() { shadow } else { fallback_shadow };
                vec![
                    CssDeclaration::new("--tw-shadow", shadow).with_important(important),
                    CssDeclaration::new("--tw-shadow-colored", colored_shadow)
                        .with_important(important),
                    declaration_with_dependencies("box-shadow", ring_composition(), important),
                ]
            } else {
                vec![CssDeclaration::new(property.clone(), rendered_value).with_important(important)]
            }
        }
        UtilityDefinition::Flex { .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            if let Some(value) = effective_value {
                let value = raw_value(value, family)?;
                resolved_value = Some(ResolvedValue::RawCss(value.clone()));
                vec![CssDeclaration::new("flex", value).with_important(important)]
            } else {
                resolved_value = Some(ResolvedValue::Keyword("flex".to_owned()));
                vec![CssDeclaration::new("display", "flex").with_important(important)]
            }
        }
        UtilityDefinition::Composite { declarations, .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            if value_text.is_some() && !exact_name_match {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnexpectedValue,
                    family,
                    value_text,
                ));
            }
            declarations
                .iter()
                .map(|(property, value)| {
                    if !safe_property(property) || !windrust_css_ir::is_safe_css_fragment(value) {
                        return Err(UtilityError::new(
                            UtilityErrorKind::InvalidDeclaration,
                            family,
                            Some(value),
                        ));
                    }
                    Ok(declaration_with_dependencies(property.clone(), value.clone(), important))
                })
                .collect::<Result<Vec<_>, _>>()?
        }
        UtilityDefinition::Ring { offset, inset, .. } => {
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let Some(value) = effective_value else {
                if *offset {
                    return Err(UtilityError::new(UtilityErrorKind::MissingValue, family, None));
                }
                ensure_no_modifier(utility.modifier(), family)?;
                resolved_value =
                    Some(ResolvedValue::Length(if *inset { "1px" } else { "3px" }.to_owned()));
                return Ok(ResolvedUtility {
                    selector: escape_class_selector(candidate.raw()),
                    declarations: ring_declarations(
                        if *inset { "--tw-inset-ring-width" } else { "--tw-ring-width" },
                        if *inset { "1px" } else { "3px" },
                        important,
                    ),
                    order: definition.order(),
                    value: resolved_value,
                    modifier: None,
                });
            };
            let is_width = ring_value_is_width(value, theme);
            if is_width {
                ensure_no_modifier(utility.modifier(), family)?;
                let width = ring_width_value(value, family)?;
                resolved_value = Some(ResolvedValue::Length(width.clone()));
                let property = if *inset {
                    "--tw-inset-ring-width"
                } else if *offset {
                    "--tw-ring-offset-width"
                } else {
                    "--tw-ring-width"
                };
                ring_declarations(property, &width, important)
            } else {
                let color = color_value(value, theme, family, ColorKind::Border)?;
                let color = if let Some(modifier) = utility.modifier() {
                    let (alpha, typed_modifier) = color_modifier(modifier, family)?;
                    resolved_modifier = Some(typed_modifier);
                    format!("color-mix(in srgb, {color} {alpha}, transparent)")
                } else {
                    color
                };
                resolved_value = Some(ResolvedValue::Color(color.clone()));
                let property = if *inset {
                    "--tw-inset-ring-color"
                } else if *offset {
                    "--tw-ring-offset-color"
                } else {
                    "--tw-ring-color"
                };
                ring_declarations(property, &color, important)
            }
        }
        UtilityDefinition::Transform { operation, .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            let value = required_value(effective_value, family)?;
            let value = transform_operation_value(*operation, value, theme, family)?;
            let values = transform_component_values(*operation, &value, family)?;
            let values = values
                .into_iter()
                .map(|value| negate_if(value, utility.is_negative(), family))
                .collect::<Result<Vec<_>, _>>()?;
            resolved_value = Some(if operation.is_scale() {
                ResolvedValue::Number(value.clone())
            } else {
                ResolvedValue::RawCss(value.clone())
            });
            let mut declarations = operation
                .variables()
                .iter()
                .zip(values)
                .map(|(property, value)| {
                    CssDeclaration::new(*property, value).with_important(important)
                })
                .collect::<Vec<_>>();
            declarations.push(declaration_with_dependencies(
                "transform",
                transform_composition(),
                important,
            ));
            declarations
        }
        UtilityDefinition::Spacing { margin, edge, .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if !*margin && utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = required_value(effective_value, family)?;
            let value = if *margin
                && matches!(value, ValueAst::Named("auto"))
                && theme.spacing("auto").is_none()
            {
                "auto".to_owned()
            } else {
                spacing_value(value, theme, family)?
            };
            let value = negate_if(value, utility.is_negative(), family)?;
            resolved_value = Some(ResolvedValue::Length(value.clone()));
            spacing_declarations(*margin, *edge, value, important)
        }
        UtilityDefinition::Reverse { variable, .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() || (effective_value.is_some() && !exact_name_match) {
                return Err(if utility.is_negative() {
                    UtilityError::new(UtilityErrorKind::UnsupportedNegative, family, value_text)
                } else {
                    UtilityError::new(UtilityErrorKind::UnexpectedValue, family, value_text)
                });
            }
            vec![CssDeclaration::new(variable.clone(), "1").with_important(important)]
        }
        UtilityDefinition::Gap { edge, .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = required_value(effective_value, family)?;
            let value = spacing_value(value, theme, family)?;
            resolved_value = Some(ResolvedValue::Length(value.clone()));
            gap_declarations(*edge, value, important)
        }
        UtilityDefinition::Size { dimension, .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = required_value(effective_value, family)?;
            let value = size_value(value, theme, *dimension, family)?;
            resolved_value = Some(ResolvedValue::Length(value.clone()));
            vec![CssDeclaration::new(dimension.property(), value).with_important(important)]
        }
        UtilityDefinition::Color { kind, .. } => {
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            if *kind == ColorKind::Border && effective_value.is_none() {
                ensure_no_modifier(utility.modifier(), family)?;
                resolved_value = Some(ResolvedValue::Length("1px".to_owned()));
                return Ok(ResolvedUtility {
                    selector: escape_class_selector(candidate.raw()),
                    declarations: vec![
                        CssDeclaration::new("border-width", "1px").with_important(important)
                    ],
                    order: definition.order(),
                    value: resolved_value,
                    modifier: None,
                });
            }
            if *kind == ColorKind::Border
                && effective_value.is_some_and(|value| {
                    matches!(value, ValueAst::Named(name) if name == "0" || name.parse::<u16>().is_ok())
                })
            {
                ensure_no_modifier(utility.modifier(), family)?;
                let value = border_width_value(required_value(effective_value, family)?, family)?;
                resolved_value = Some(ResolvedValue::Length(value.clone()));
                return Ok(ResolvedUtility {
                    selector: escape_class_selector(candidate.raw()),
                    declarations: vec![
                        CssDeclaration::new("border-width", value).with_important(important),
                    ],
                    order: definition.order(),
                    value: resolved_value,
                    modifier: None,
                });
            }
            if *kind == ColorKind::Border
                && effective_value.is_some_and(|value| value.type_hint() == Some("length"))
            {
                ensure_no_modifier(utility.modifier(), family)?;
                let value = border_width_value(required_value(effective_value, family)?, family)?;
                resolved_value = Some(ResolvedValue::Length(value.clone()));
                return Ok(ResolvedUtility {
                    selector: escape_class_selector(candidate.raw()),
                    declarations: vec![
                        CssDeclaration::new("border-width", value).with_important(important)
                    ],
                    order: definition.order(),
                    value: resolved_value,
                    modifier: None,
                });
            }
            let value = required_value(effective_value, family)?;
            if let Some(hint) = value.type_hint() {
                if *kind == ColorKind::Background && hint == "image" {
                    ensure_no_modifier(utility.modifier(), family)?;
                    let image = match value {
                        ValueAst::CustomProperty { name, .. } => custom_property_reference(name),
                        _ => safe_arbitrary(value.content(), family)?,
                    };
                    resolved_value = Some(ResolvedValue::RawCss(image.clone()));
                    return Ok(ResolvedUtility {
                        selector: escape_class_selector(candidate.raw()),
                        declarations: vec![declaration_with_dependencies(
                            "background-image",
                            image,
                            important,
                        )],
                        order: definition.order(),
                        value: resolved_value,
                        modifier: None,
                    });
                }
                if !((hint == "color")
                    || (*kind == ColorKind::Text && matches!(hint, "length" | "number")))
                {
                    return Err(UtilityError::new(
                        UtilityErrorKind::InvalidValue,
                        family,
                        Some(hint),
                    ));
                }
            }
            if *kind == ColorKind::Background
                && value.type_hint().is_none()
                && matches!(value, ValueAst::Arbitrary { .. })
            {
                let image = safe_arbitrary(value.content(), family)?;
                if is_background_image_value(&image) {
                    ensure_no_modifier(utility.modifier(), family)?;
                    resolved_value = Some(ResolvedValue::RawCss(image.clone()));
                    return Ok(ResolvedUtility {
                        selector: escape_class_selector(candidate.raw()),
                        declarations: vec![declaration_with_dependencies(
                            "background-image",
                            image,
                            important,
                        )],
                        order: definition.order(),
                        value: resolved_value,
                        modifier: None,
                    });
                }
            }
            if *kind == ColorKind::Text
                && value.type_hint().is_some_and(|hint| matches!(hint, "length" | "number"))
            {
                ensure_no_modifier(utility.modifier(), family)?;
                let value = size_value(value, theme, Dimension::Width, family)?;
                resolved_value = Some(ResolvedValue::Length(value.clone()));
                return Ok(ResolvedUtility {
                    selector: escape_class_selector(candidate.raw()),
                    declarations: vec![
                        CssDeclaration::new("font-size", value).with_important(important)
                    ],
                    order: definition.order(),
                    value: resolved_value,
                    modifier: None,
                });
            }
            let value = color_value(value, theme, family, *kind)?;
            resolved_value = Some(ResolvedValue::Color(value.clone()));
            let value = if let Some(modifier) = utility.modifier() {
                let (css_modifier, typed_modifier) = color_modifier(modifier, family)?;
                resolved_modifier = Some(typed_modifier);
                format!("color-mix(in srgb, {value} {css_modifier}, transparent)")
            } else {
                value
            };
            vec![CssDeclaration::new(kind.property(), value).with_important(important)]
        }
        UtilityDefinition::Radius { .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = match effective_value {
                Some(value) => radius_value(value, theme, family)?,
                None => theme
                    .radius("DEFAULT")
                    .map(|value| validated_theme_value(value, family))
                    .transpose()?
                    .ok_or_else(|| {
                        UtilityError::new(UtilityErrorKind::UnknownThemeValue, family, value_text)
                    })?,
            };
            resolved_value = Some(ResolvedValue::Length(value.clone()));
            vec![CssDeclaration::new("border-radius", value).with_important(important)]
        }
        UtilityDefinition::AlignItems { .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = named_choice(
                effective_value,
                family,
                &["start", "end", "center", "baseline", "stretch"],
            )?;
            resolved_value = Some(ResolvedValue::Keyword(value.clone()));
            vec![CssDeclaration::new("align-items", value.clone()).with_important(important)]
        }
        UtilityDefinition::JustifyContent { .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = named_choice(
                effective_value,
                family,
                &["normal", "start", "end", "center", "between", "around", "evenly", "stretch"],
            )?;
            let value = match value.as_str() {
                "between" => "space-between",
                "around" => "space-around",
                "evenly" => "space-evenly",
                _ => value.as_str(),
            };
            resolved_value = Some(ResolvedValue::Keyword(value.to_owned()));
            vec![CssDeclaration::new("justify-content", value.to_owned()).with_important(important)]
        }
        UtilityDefinition::GridColumns { .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = required_value(effective_value, family)?;
            let value = grid_columns_value(value, family)?;
            resolved_value = Some(ResolvedValue::RawCss(value.clone()));
            vec![CssDeclaration::new("grid-template-columns", value).with_important(important)]
        }
        UtilityDefinition::BorderWidth { edge, .. } => {
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let Some(value) = effective_value else {
                ensure_no_modifier(utility.modifier(), family)?;
                resolved_value = Some(ResolvedValue::Length("1px".to_owned()));
                return Ok(ResolvedUtility {
                    selector: escape_class_selector(candidate.raw()),
                    declarations: border_side_declarations(*edge, "width", "1px", important),
                    order: definition.order(),
                    value: resolved_value,
                    modifier: None,
                });
            };
            if let Some(style) = border_style_value(value) {
                ensure_no_modifier(utility.modifier(), family)?;
                resolved_order = 161;
                resolved_value = Some(ResolvedValue::Keyword(style.to_owned()));
                border_side_declarations(*edge, "style", style, important)
            } else if border_value_is_width(value) {
                ensure_no_modifier(utility.modifier(), family)?;
                let value = border_width_value(value, family)?;
                resolved_value = Some(ResolvedValue::Length(value.clone()));
                border_side_declarations(*edge, "width", &value, important)
            } else {
                let color = color_value(value, theme, family, ColorKind::Border)?;
                let color = if let Some(modifier) = utility.modifier() {
                    let (alpha, typed_modifier) = color_modifier(modifier, family)?;
                    resolved_modifier = Some(typed_modifier);
                    format!("color-mix(in srgb, {color} {alpha}, transparent)")
                } else {
                    color
                };
                resolved_value = Some(ResolvedValue::Color(color.clone()));
                border_side_declarations(*edge, "color", &color, important)
            }
        }
        UtilityDefinition::RadiusEdge { edge, .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let legacy_value = if matches!(edge, SpacingEdge::Start | SpacingEdge::End) {
                legacy_logical_radius_key(family, effective_value)
                    .and_then(|key| theme.radius(&key))
            } else {
                None
            };
            if let Some(value) = legacy_value {
                resolved_order = 50;
                let value = validated_theme_value(value, family)?;
                resolved_value = Some(ResolvedValue::Length(value.clone()));
                vec![CssDeclaration::new("border-radius", value).with_important(important)]
            } else {
                let value = directional_radius_value(effective_value, theme, family, value_text)?;
                resolved_value = Some(ResolvedValue::Length(value.clone()));
                radius_declarations(*edge, value, important)
            }
        }
        UtilityDefinition::Space { edge, .. } => {
            if utility.modifier().is_some() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedModifier,
                    family,
                    utility.modifier().map(ValueAst::content),
                ));
            }
            let value = required_value(effective_value, family)?;
            let value = spacing_value(value, theme, family)?;
            let value = negate_if(value, utility.is_negative(), family)?;
            resolved_value = Some(ResolvedValue::Length(value.clone()));
            let variable = if *edge == SpacingEdge::X {
                "--tw-space-x-reverse"
            } else {
                "--tw-space-y-reverse"
            };
            let mut declarations = Vec::new();
            if calc_multiplicable(&value) {
                let (before, after) = if *edge == SpacingEdge::X {
                    ("margin-right", "margin-left")
                } else {
                    ("margin-bottom", "margin-top")
                };
                declarations.push(
                    CssDeclaration::new(before, format!("calc({value} * var({variable}, 0))"))
                        .with_dependency(variable)
                        .with_important(important),
                );
                declarations.push(
                    CssDeclaration::new(
                        after,
                        format!("calc({value} * calc(1 - var({variable}, 0)))"),
                    )
                    .with_dependency(variable)
                    .with_important(important),
                );
            } else {
                declarations.push(
                    CssDeclaration::new(
                        if *edge == SpacingEdge::X { "margin-right" } else { "margin-bottom" },
                        "0",
                    )
                    .with_important(important),
                );
                declarations.push(
                    CssDeclaration::new(
                        if *edge == SpacingEdge::X { "margin-left" } else { "margin-top" },
                        value,
                    )
                    .with_important(important),
                );
            }
            declarations
        }
        UtilityDefinition::Divide { edge, .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = utility
                .value()
                .map(|value| border_width_value(value, family))
                .transpose()?
                .unwrap_or_else(|| "1px".to_owned());
            resolved_value = Some(ResolvedValue::Length(value.clone()));
            let variable = if *edge == SpacingEdge::X {
                "--tw-divide-x-reverse"
            } else {
                "--tw-divide-y-reverse"
            };
            let mut declarations = Vec::new();
            if calc_multiplicable(&value) {
                let (before, after) = if *edge == SpacingEdge::X {
                    ("border-right-width", "border-left-width")
                } else {
                    ("border-bottom-width", "border-top-width")
                };
                declarations.push(
                    CssDeclaration::new(before, format!("calc({value} * var({variable}, 0))"))
                        .with_dependency(variable)
                        .with_important(important),
                );
                declarations.push(
                    CssDeclaration::new(
                        after,
                        format!("calc({value} * calc(1 - var({variable}, 0)))"),
                    )
                    .with_dependency(variable)
                    .with_important(important),
                );
            } else {
                declarations.push(
                    CssDeclaration::new(
                        if *edge == SpacingEdge::X {
                            "border-right-width"
                        } else {
                            "border-bottom-width"
                        },
                        "0",
                    )
                    .with_important(important),
                );
                declarations.push(
                    CssDeclaration::new(
                        if *edge == SpacingEdge::X {
                            "border-left-width"
                        } else {
                            "border-top-width"
                        },
                        value,
                    )
                    .with_important(important),
                );
            }
            declarations
        }
        UtilityDefinition::DivideStyleColor { .. } => {
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = required_value(effective_value, family)?;
            if let ValueAst::Named(name) = value {
                if matches!(name, "solid" | "dashed" | "dotted" | "double" | "hidden" | "none") {
                    ensure_no_modifier(utility.modifier(), family)?;
                    resolved_value = Some(ResolvedValue::RawCss(name.to_owned()));
                    vec![CssDeclaration::new("border-style", name).with_important(important)]
                } else {
                    let color = if matches!(name, "current" | "transparent" | "inherit") {
                        if name == "current" {
                            "currentColor".to_owned()
                        } else {
                            name.to_owned()
                        }
                    } else {
                        color_value(value, theme, family, ColorKind::Border)?
                    };
                    resolved_value = Some(ResolvedValue::Color(color.clone()));
                    let color = if let Some(modifier) = utility.modifier() {
                        let (css_modifier, typed_modifier) = color_modifier(modifier, family)?;
                        resolved_modifier = Some(typed_modifier);
                        format!("color-mix(in srgb, {color} {css_modifier}, transparent)")
                    } else {
                        color
                    };
                    vec![CssDeclaration::new("border-color", color).with_important(important)]
                }
            } else {
                // Widths are axis-specific (divide-x / divide-y); they cannot
                // be rendered as a border color. Dynamic colors need a color hint.
                if untyped_divide_value_is_width(value) {
                    return Err(UtilityError::new(
                        UtilityErrorKind::InvalidValue,
                        family,
                        Some(value.content()),
                    ));
                }
                let color = color_value(value, theme, family, ColorKind::Border)?;
                resolved_value = Some(ResolvedValue::Color(color.clone()));
                let color = if let Some(modifier) = utility.modifier() {
                    let (css_modifier, typed_modifier) = color_modifier(modifier, family)?;
                    resolved_modifier = Some(typed_modifier);
                    format!("color-mix(in srgb, {color} {css_modifier}, transparent)")
                } else {
                    color
                };
                vec![CssDeclaration::new("border-color", color).with_important(important)]
            }
        }
        UtilityDefinition::SizeBoth { .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = required_value(effective_value, family)?;
            let value = size_value(value, theme, Dimension::Width, family)?;
            resolved_value = Some(ResolvedValue::Length(value.clone()));
            vec![
                CssDeclaration::new("width", value.clone()).with_important(important),
                CssDeclaration::new("height", value).with_important(important),
            ]
        }
        UtilityDefinition::GridSpan { row, .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = required_value(effective_value, family)?;
            let ValueAst::Named(value) = value else {
                return Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, value_text));
            };
            if value != "full" && value.parse::<u16>().is_err() {
                return Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(value)));
            }
            let property = if *row { "grid-row" } else { "grid-column" };
            let rendered = if value == "full" {
                "1 / -1".to_owned()
            } else {
                format!("span {value} / span {value}")
            };
            resolved_value = Some(if value == "full" {
                ResolvedValue::Keyword(value.to_owned())
            } else {
                ResolvedValue::Integer(value.to_owned())
            });
            vec![CssDeclaration::new(property, rendered).with_important(important)]
        }
        UtilityDefinition::GridLine { row, start, .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = required_value(effective_value, family)?;
            let value = match value {
                ValueAst::Named(value) => value.to_owned(),
                ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
                    safe_arbitrary(content, family)?
                }
                ValueAst::CustomProperty { name, .. } => custom_property_reference(name),
                ValueAst::Fraction { numerator, .. } => numerator.to_owned(),
            };
            let property = if *row {
                if *start {
                    "grid-row-start"
                } else {
                    "grid-row-end"
                }
            } else if *start {
                "grid-column-start"
            } else {
                "grid-column-end"
            };
            resolved_value = Some(ResolvedValue::Integer(value.clone()));
            vec![CssDeclaration::new(property, value).with_important(important)]
        }
        UtilityDefinition::LineClamp { .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = required_value(effective_value, family)?;
            let value = match value {
                ValueAst::Named(value) => value.to_owned(),
                ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
                    decode_arbitrary(content).map_err(|_| {
                        UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(content))
                    })?
                }
                ValueAst::CustomProperty { name, .. } => custom_property_reference(name),
                ValueAst::Fraction { numerator, .. } => {
                    return Err(UtilityError::new(
                        UtilityErrorKind::InvalidValue,
                        family,
                        Some(numerator),
                    ));
                }
            };
            if !windrust_css_ir::is_safe_css_fragment(&value) {
                return Err(UtilityError::new(
                    UtilityErrorKind::InvalidValue,
                    family,
                    Some(&value),
                ));
            }
            let declarations = if value == "none" {
                vec![
                    ("overflow", "visible"),
                    ("display", "block"),
                    ("-webkit-box-orient", "horizontal"),
                    ("-webkit-line-clamp", "none"),
                ]
            } else {
                if !is_css_function_value(&value) && value.parse::<u16>().is_err() {
                    return Err(UtilityError::new(
                        UtilityErrorKind::InvalidValue,
                        family,
                        Some(&value),
                    ));
                }
                vec![
                    ("overflow", "hidden"),
                    ("display", "-webkit-box"),
                    ("-webkit-box-orient", "vertical"),
                    ("-webkit-line-clamp", value.as_str()),
                ]
            };
            resolved_value = Some(ResolvedValue::Integer(value.clone()));
            declarations
                .into_iter()
                .map(|(property, value)| {
                    CssDeclaration::new(property, value).with_important(important)
                })
                .collect()
        }
        UtilityDefinition::Filter { kind, backdrop, .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() && !matches!(kind, FilterKind::HueRotate) {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = filter_function_value(effective_value, *kind, family)?;
            let value = negate_if(value, utility.is_negative(), family)?;
            let function = format!("{}({value})", kind.function_name());
            let property = if *backdrop { "backdrop-filter" } else { "filter" };
            resolved_value = Some(ResolvedValue::RawCss(function.clone()));
            vec![
                CssDeclaration::new(kind.variable_name(*backdrop), function)
                    .with_important(important),
                declaration_with_dependencies(property, filter_composition(*backdrop), important),
            ]
        }
        UtilityDefinition::DropShadow { .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = match effective_value {
                Some(ValueAst::Named(key)) => {
                    theme.token("drop-shadow", key).map(str::to_owned).ok_or_else(|| {
                        UtilityError::new(UtilityErrorKind::UnknownThemeValue, family, Some(key))
                    })?
                }
                Some(ValueAst::Arbitrary { content, .. })
                | Some(ValueAst::TypedArbitrary { content, .. }) => {
                    safe_arbitrary(content, family)?
                }
                Some(ValueAst::CustomProperty { name, .. }) => custom_property_reference(name),
                Some(ValueAst::Fraction { numerator, .. }) => {
                    return Err(UtilityError::new(
                        UtilityErrorKind::InvalidValue,
                        family,
                        Some(numerator),
                    ));
                }
                None => {
                    theme.token("drop-shadow", "DEFAULT").map(str::to_owned).ok_or_else(|| {
                        UtilityError::new(UtilityErrorKind::UnknownThemeValue, family, None)
                    })?
                }
            };
            let value = validated_theme_value(&value, family)?;
            let value = drop_shadow_function_value(&value);
            resolved_value = Some(ResolvedValue::RawCss(value.clone()));
            vec![
                CssDeclaration::new("--tw-drop-shadow", value).with_important(important),
                declaration_with_dependencies("filter", filter_composition(false), important),
            ]
        }
        UtilityDefinition::Mask { kind, .. } => {
            if utility.is_negative()
                && !matches!(kind, MaskKind::LinearPosition | MaskKind::ConicPosition)
            {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = required_value(effective_value, family)?;
            let pairs = mask_value_pairs(
                *kind,
                value,
                utility.modifier(),
                utility.is_negative(),
                theme,
                family,
            )?;
            resolved_value = Some(ResolvedValue::RawCss(
                pairs.last().map(|(_, value)| value.clone()).unwrap_or_default(),
            ));
            pairs
                .into_iter()
                .map(|(property, value)| {
                    CssDeclaration::new(property, value).with_important(important)
                })
                .collect()
        }
        UtilityDefinition::ObjectPosition { .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() || !has_explicit_object_position_value(effective_value) {
                return Err(if utility.is_negative() {
                    UtilityError::new(UtilityErrorKind::UnsupportedNegative, family, value_text)
                } else {
                    UtilityError::new(UtilityErrorKind::UnknownUtility, family, None)
                });
            }
            let value = raw_value(required_value(effective_value, family)?, family)?;
            resolved_value = Some(ResolvedValue::RawCss(value.clone()));
            vec![CssDeclaration::new("object-position", value).with_important(important)]
        }
        UtilityDefinition::Match { declarations, namespace, required, negative, .. } => {
            ensure_no_modifier(utility.modifier(), family)?;
            if utility.is_negative() && !negative {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            let value = if *required {
                required_value(effective_value, family)?
            } else if let Some(value) = effective_value {
                value
            } else if namespace_has_theme_defaults(namespace) {
                ValueAst::Named("DEFAULT")
            } else {
                return Err(UtilityError::new(UtilityErrorKind::MissingValue, family, None));
            };
            let mut value = resolve_namespace_value(value, theme, namespace, family)?;
            if utility.is_negative() {
                value = negate_if(value, true, family)?;
            }
            resolved_value = Some(resolved_value_for_namespace(value.clone(), namespace));
            declarations
                .iter()
                .map(|(property, template)| {
                    if !safe_property(property) {
                        return Err(UtilityError::new(
                            UtilityErrorKind::InvalidDeclaration,
                            family,
                            Some(template),
                        ));
                    }
                    let rendered = template.replace("{{value}}", &value);
                    if rendered.contains("{{")
                        || rendered.contains("}}")
                        || !windrust_css_ir::is_safe_css_fragment(&rendered)
                    {
                        return Err(UtilityError::new(
                            UtilityErrorKind::InvalidDeclaration,
                            family,
                            Some(&rendered),
                        ));
                    }
                    Ok(declaration_with_dependencies(property.clone(), rendered, important))
                })
                .collect::<Result<Vec<_>, _>>()?
        }
        UtilityDefinition::Functional { property, namespace, required, negative, .. } => {
            if utility.is_negative() && !negative {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    family,
                    value_text,
                ));
            }
            if family == "bg-blend" && property == "background-blend-mode" {
                if let Some(ValueAst::Named(key)) = effective_value {
                    if !is_blend_mode(key) && !is_css_wide_keyword(key) {
                        let color_key = format!("blend-{key}");
                        if let Some(color) = theme.color(&color_key) {
                            let mut color = validated_theme_value(color, family)?;
                            resolved_value = Some(ResolvedValue::Color(color.clone()));
                            if let Some(modifier) = utility.modifier() {
                                let (css_modifier, typed_modifier) =
                                    color_modifier(modifier, family)?;
                                resolved_modifier = Some(typed_modifier);
                                color = format!(
                                    "color-mix(in srgb, {color} {css_modifier}, transparent)"
                                );
                            }
                            return Ok(ResolvedUtility {
                                selector: escape_class_selector(candidate.raw()),
                                declarations: vec![CssDeclaration::new("background-color", color)
                                    .with_important(important)],
                                order: registry
                                    .get("bg")
                                    .map(UtilityDefinition::order)
                                    .unwrap_or(40),
                                value: resolved_value,
                                modifier: resolved_modifier,
                            });
                        }
                    }
                }
            }
            if matches!(family, "bg-linear" | "bg-radial" | "bg-conic") {
                ensure_no_modifier(utility.modifier(), family)?;
                let image =
                    gradient_image_value(family, effective_value, utility.is_negative(), family)?;
                resolved_value = Some(ResolvedValue::RawCss(image.clone()));
                return Ok(ResolvedUtility {
                    selector: escape_class_selector(candidate.raw()),
                    declarations: gradient_context_declarations(image)
                        .into_iter()
                        .map(|(property, value)| {
                            CssDeclaration::new(property, value).with_important(important)
                        })
                        .collect(),
                    order: definition.order(),
                    value: resolved_value,
                    modifier: resolved_modifier,
                });
            }
            if matches!(family, "filter" | "backdrop-filter") {
                ensure_no_modifier(utility.modifier(), family)?;
                if utility.is_negative() {
                    return Err(UtilityError::new(
                        UtilityErrorKind::UnsupportedNegative,
                        family,
                        value_text,
                    ));
                }
                let backdrop = family == "backdrop-filter";
                let (value, declarations) = if let Some(value) = effective_value {
                    let value = raw_value(value, family)?;
                    (
                        value.clone(),
                        vec![CssDeclaration::new(property.clone(), value).with_important(important)],
                    )
                } else {
                    let value = filter_composition(backdrop);
                    (
                        value.to_owned(),
                        vec![declaration_with_dependencies(property.clone(), value, important)],
                    )
                };
                resolved_value = Some(ResolvedValue::RawCss(value));
                return Ok(ResolvedUtility {
                    selector: escape_class_selector(candidate.raw()),
                    declarations,
                    order: definition.order(),
                    value: resolved_value,
                    modifier: resolved_modifier,
                });
            }
            if matches!(family, "from" | "via" | "to") {
                let value = required_value(effective_value, family)?;
                if let Some(position) = gradient_stop_position(value, family)? {
                    ensure_no_modifier(utility.modifier(), family)?;
                    resolved_value = Some(ResolvedValue::RawCss(position.clone()));
                    return Ok(ResolvedUtility {
                        selector: escape_class_selector(candidate.raw()),
                        declarations: vec![CssDeclaration::new(
                            format!("--tw-gradient-{family}-position"),
                            position,
                        )
                        .with_important(important)],
                        order: definition.order(),
                        value: resolved_value,
                        modifier: resolved_modifier,
                    });
                }
                let base_color = resolve_namespace_value(value, theme, namespace, family)?;
                let mut color = base_color.clone();
                if let Some(modifier) = utility.modifier() {
                    let (css_modifier, typed_modifier) = color_modifier(modifier, family)?;
                    resolved_modifier = Some(typed_modifier);
                    color = format!("color-mix(in srgb, {color} {css_modifier}, transparent)");
                }
                let transparent = format!("color-mix(in srgb, {base_color} 0%, transparent)");
                let declarations = match family {
                    "from" => vec![
                        CssDeclaration::new("--tw-gradient-from", color.clone())
                            .with_important(important),
                        CssDeclaration::new(
                            "--tw-gradient-stops",
                            format!(
                                "var(--tw-gradient-via-stops, var(--tw-gradient-from) var(--tw-gradient-from-position, 0%), var(--tw-gradient-to, {transparent}) var(--tw-gradient-to-position, 100%))"
                            ),
                        )
                        .with_important(important),
                    ],
                    "via" => vec![
                        CssDeclaration::new("--tw-gradient-via", color.clone())
                            .with_important(important),
                        CssDeclaration::new(
                            "--tw-gradient-via-stops",
                            format!(
                                "var(--tw-gradient-from, transparent) var(--tw-gradient-from-position, 0%), var(--tw-gradient-via) var(--tw-gradient-via-position, 50%), var(--tw-gradient-to, {transparent}) var(--tw-gradient-to-position, 100%)"
                            ),
                        )
                        .with_important(important),
                        CssDeclaration::new(
                            "--tw-gradient-stops",
                            "var(--tw-gradient-via-stops)",
                        )
                        .with_important(important),
                    ],
                    "to" => vec![CssDeclaration::new("--tw-gradient-to", color.clone())
                        .with_important(important)],
                    _ => unreachable!("caller only dispatches gradient stop families"),
                };
                resolved_value = Some(ResolvedValue::Color(color));
                return Ok(ResolvedUtility {
                    selector: escape_class_selector(candidate.raw()),
                    declarations,
                    order: definition.order(),
                    value: resolved_value,
                    modifier: resolved_modifier,
                });
            }
            if family == "inset-shadow" && property == "box-shadow" {
                if let Some(value) = effective_value {
                    if let Some(color) =
                        box_shadow_color_value(value, theme, family, "inset-shadow")?
                    {
                        let mut color = color;
                        resolved_value = Some(ResolvedValue::Color(color.clone()));
                        if let Some(modifier) = utility.modifier() {
                            let (css_modifier, typed_modifier) = color_modifier(modifier, family)?;
                            resolved_modifier = Some(typed_modifier);
                            color =
                                format!("color-mix(in srgb, {color} {css_modifier}, transparent)");
                        }
                        return Ok(ResolvedUtility {
                            selector: escape_class_selector(candidate.raw()),
                            declarations: vec![
                                CssDeclaration::new("--tw-inset-shadow-color", color)
                                    .with_important(important),
                                CssDeclaration::new(
                                    "--tw-inset-shadow",
                                    "var(--tw-inset-shadow-colored)",
                                )
                                .with_important(important),
                            ],
                            order: 182,
                            value: resolved_value,
                            modifier: resolved_modifier,
                        });
                    }
                }
                let mut rendered_value = match effective_value {
                    Some(value) => shadow_value_in_namespace(value, theme, family, "inset-shadow")?,
                    None => validated_theme_value(
                        theme.token("inset-shadow", "DEFAULT").ok_or_else(|| {
                            UtilityError::new(UtilityErrorKind::MissingValue, family, None)
                        })?,
                        family,
                    )?,
                };
                rendered_value = inset_shadow_layers(&rendered_value);
                if !windrust_css_ir::is_safe_css_fragment(&rendered_value) {
                    return Err(UtilityError::new(
                        UtilityErrorKind::InvalidDeclaration,
                        family,
                        Some(&rendered_value),
                    ));
                }
                if let Some(modifier) = utility.modifier() {
                    let (shadow, typed_modifier) =
                        shadow_modifier(&rendered_value, modifier, family)?;
                    rendered_value = shadow;
                    resolved_modifier = Some(typed_modifier);
                }
                resolved_value = Some(ResolvedValue::RawCss(rendered_value.clone()));
                let shadow = if is_none_shadow(&rendered_value) {
                    "0 0 #0000".to_owned()
                } else {
                    rendered_value
                };
                let (fallback_shadow, colored_shadow) =
                    shadow_color_custom_properties(&shadow, "--tw-inset-shadow-color")
                        .unwrap_or_else(|| (shadow.clone(), shadow.clone()));
                let shadow = if candidate.variants().is_empty() { shadow } else { fallback_shadow };
                return Ok(ResolvedUtility {
                    selector: escape_class_selector(candidate.raw()),
                    declarations: vec![
                        CssDeclaration::new("--tw-inset-shadow", shadow).with_important(important),
                        CssDeclaration::new("--tw-inset-shadow-colored", colored_shadow)
                            .with_important(important),
                        declaration_with_dependencies("box-shadow", ring_composition(), important),
                    ],
                    order: definition.order(),
                    value: resolved_value,
                    modifier: resolved_modifier,
                });
            }
            if family == "text-shadow" && property == "text-shadow" {
                if let Some(value) = effective_value {
                    let color = match value {
                        ValueAst::Named(key) if theme.token("text-shadow", key).is_none() => theme
                            .color(key)
                            .or_else(|| theme.color(&format!("shadow-{key}")))
                            .map(|color| validated_theme_value(color, family))
                            .transpose()?,
                        ValueAst::TypedArbitrary { hint: "color", content, .. } => {
                            Some(safe_arbitrary(content, family)?)
                        }
                        ValueAst::CustomProperty { hint: Some("color"), name, .. } => {
                            Some(custom_property_reference(name))
                        }
                        _ => None,
                    };
                    if let Some(color) = color {
                        let mut color = color;
                        resolved_value = Some(ResolvedValue::Color(color.clone()));
                        if let Some(modifier) = utility.modifier() {
                            let (css_modifier, typed_modifier) = color_modifier(modifier, family)?;
                            resolved_modifier = Some(typed_modifier);
                            color =
                                format!("color-mix(in srgb, {color} {css_modifier}, transparent)");
                        }
                        return Ok(ResolvedUtility {
                            selector: escape_class_selector(candidate.raw()),
                            declarations: vec![
                                CssDeclaration::new("--tw-text-shadow-color", color)
                                    .with_important(important),
                                CssDeclaration::new(
                                    "--tw-text-shadow",
                                    "var(--tw-text-shadow-colored)",
                                )
                                .with_important(important),
                            ],
                            order: 189,
                            value: resolved_value,
                            modifier: resolved_modifier,
                        });
                    }
                }
                let mut rendered_value = match effective_value {
                    Some(value) => shadow_value_in_namespace(value, theme, family, "text-shadow")?,
                    None => validated_theme_value(
                        theme.token("text-shadow", "DEFAULT").ok_or_else(|| {
                            UtilityError::new(UtilityErrorKind::MissingValue, family, None)
                        })?,
                        family,
                    )?,
                };
                if !windrust_css_ir::is_safe_css_fragment(&rendered_value) {
                    return Err(UtilityError::new(
                        UtilityErrorKind::InvalidDeclaration,
                        family,
                        Some(&rendered_value),
                    ));
                }
                if let Some(modifier) = utility.modifier() {
                    let (shadow, typed_modifier) =
                        shadow_modifier(&rendered_value, modifier, family)?;
                    rendered_value = shadow;
                    resolved_modifier = Some(typed_modifier);
                }
                resolved_value = Some(ResolvedValue::RawCss(rendered_value.clone()));
                let shadow = if is_none_shadow(&rendered_value) {
                    "0 0 #0000".to_owned()
                } else {
                    rendered_value
                };
                let (fallback_shadow, colored_shadow) =
                    shadow_color_custom_properties(&shadow, "--tw-text-shadow-color")
                        .unwrap_or_else(|| (shadow.clone(), shadow.clone()));
                let shadow = if candidate.variants().is_empty() { shadow } else { fallback_shadow };
                return Ok(ResolvedUtility {
                    selector: escape_class_selector(candidate.raw()),
                    declarations: vec![
                        CssDeclaration::new("--tw-text-shadow", shadow).with_important(important),
                        CssDeclaration::new("--tw-text-shadow-colored", colored_shadow)
                            .with_important(important),
                        CssDeclaration::new("text-shadow", "var(--tw-text-shadow,0 0 #0000)")
                            .with_important(important),
                    ],
                    order: definition.order(),
                    value: resolved_value,
                    modifier: resolved_modifier,
                });
            }
            ensure_no_modifier(utility.modifier(), family)?;
            let has_explicit_value = effective_value.is_some();
            let value = if *required {
                required_value(effective_value, family)?
            } else if let Some(value) = effective_value {
                value
            } else if namespace_has_theme_defaults(namespace) {
                ValueAst::Named("DEFAULT")
            } else if family == "mask-repeat" {
                ValueAst::Named("repeat")
            } else if family == "text-wrap" {
                ValueAst::Named("wrap")
            } else if matches!(family, "grow" | "shrink") {
                ValueAst::Named("1")
            } else if family == "content" {
                return Err(UtilityError::new(UtilityErrorKind::UnknownUtility, family, None));
            } else {
                return Err(UtilityError::new(UtilityErrorKind::MissingValue, family, None));
            };
            if property == "mask-image" {
                if let ValueAst::Named(key) = value {
                    if key != "none" && !is_css_wide_keyword(key) {
                        return Err(UtilityError::new(
                            UtilityErrorKind::InvalidValue,
                            family,
                            Some(key),
                        ));
                    }
                }
            }
            let zoom_bare_numeric = family == "zoom"
                && matches!(value, ValueAst::Named(key) if finite_number(key).is_some());
            let mut value = match resolve_namespace_value(value, theme, namespace, family) {
                Ok(value) => value,
                Err(_) if !has_explicit_value => {
                    return Err(UtilityError::new(UtilityErrorKind::MissingValue, family, None));
                }
                Err(error) => return Err(error),
            };
            if zoom_bare_numeric {
                value = format!("{value}%");
            }
            if family == "zoom"
                && !zoom_bare_numeric
                && !value.ends_with('%')
                && finite_number(&value).is_none()
                && !is_css_function_value(&value)
            {
                return Err(UtilityError::new(
                    UtilityErrorKind::InvalidValue,
                    family,
                    Some(&value),
                ));
            }
            if utility.is_negative() {
                value = negate_if(value, true, family)?;
            }
            if property == "perspective" && !valid_perspective_value(&value) {
                return Err(UtilityError::new(
                    UtilityErrorKind::InvalidValue,
                    family,
                    Some(&value),
                ));
            }
            if property == "container-name" && !valid_container_name(&value) {
                return Err(UtilityError::new(
                    UtilityErrorKind::InvalidValue,
                    family,
                    Some(&value),
                ));
            }
            resolved_value = Some(resolved_value_for_namespace(value.clone(), namespace));
            let mask_image_css_wide_value =
                (property == "mask-image" && is_css_wide_keyword(&value)).then(|| value.clone());
            let mask_image_overrides_composition =
                property == "mask-image" && mask_image_css_wide_value.is_none();
            let declaration =
                CssDeclaration::new(property.clone(), value).with_important(important);
            if let Some(css_wide_value) = mask_image_css_wide_value {
                vec![
                    declaration,
                    CssDeclaration::new("mask-composite", css_wide_value).with_important(important),
                ]
            } else if mask_image_overrides_composition {
                vec![
                    declaration,
                    CssDeclaration::new(
                        "--tw-mask-composite-layers",
                        "var(--tw-mask-composite,add)",
                    )
                    .with_important(important),
                ]
            } else {
                vec![declaration]
            }
        }
    };

    let escaped_selector = escape_class_selector(candidate.raw());
    let selector = match definition {
        UtilityDefinition::Space { .. } => {
            format!("{escaped_selector} > :not(:last-child) ~ *")
        }
        UtilityDefinition::Divide { .. } | UtilityDefinition::DivideStyleColor { .. } => {
            format!("{escaped_selector} > :not(:last-child) ~ *")
        }
        UtilityDefinition::Reverse { .. } => {
            format!("{escaped_selector} > :not(:last-child) ~ *")
        }
        _ => escaped_selector,
    };
    Ok(ResolvedUtility {
        selector,
        declarations,
        order: resolved_order,
        value: resolved_value,
        modifier: resolved_modifier,
    })
}
