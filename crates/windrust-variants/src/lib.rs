//! Variant registry and transformations for selectors and CSS wrappers.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::{collections::BTreeMap, error::Error, fmt};

use serde::Serialize;
use windrust_css_ir::{ContainerWidthOrder, CssRule, CONTAINER_WIDTH_UNIT_SLOTS};
use windrust_diagnostics::{Diagnostic, DiagnosticCode};
use windrust_span::{SourceId, Span};
use windrust_syntax::selector_subject_end;
use windrust_syntax::{decode_arbitrary, CandidateAst, ValueAst, VariantAst, VariantKind};
use windrust_theme::{breakpoint_width_px, split_length, Theme};

/// Stable semantic identifier for a named variant.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct VariantId(String);

impl VariantId {
    /// Creates an identifier from a canonical variant name.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// Returns the identifier text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// High-level variant category exposed to tooling.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum VariantCategory {
    /// Pseudo-class or pseudo-element selector transformation.
    Pseudo,
    /// Ancestor or arbitrary selector transformation.
    Selector,
    /// Media, supports, container, or other at-rule wrapper.
    AtRule,
}

/// Machine-readable metadata for a named variant.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct VariantDescriptor {
    /// Stable semantic identifier.
    pub id: VariantId,
    /// Accepted canonical names.
    pub names: Vec<String>,
    /// Human-readable description.
    pub description: String,
    /// Whether the variant can be composed with other variants.
    pub composable: bool,
    /// Stable ordering rank.
    pub ordering: u32,
    /// Allowed nesting guidance.
    pub allowed_nesting: Vec<String>,
    /// Compatibility profile annotation.
    pub compatibility_profile: String,
    /// Deterministic examples.
    pub examples: Vec<String>,
    /// Variant category.
    pub category: VariantCategory,
}

/// A registered variant behavior.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VariantDefinition {
    /// Appends a pseudo-class or pseudo-element to each selector.
    Pseudo {
        /// Pseudo selector suffix, including its leading colon.
        suffix: String,
        /// Stable variant ordering rank.
        order: u16,
    },
    /// Wraps rules in an at-rule.
    Media {
        /// At-rule name such as `media`.
        name: String,
        /// At-rule prelude.
        prelude: String,
        /// Stable variant ordering rank.
        order: u16,
    },
    /// Prefixes each selector with an ancestor selector and combinator.
    Ancestor {
        /// Selector prefix, including any trailing combinator whitespace.
        prefix: String,
        /// Stable variant ordering rank.
        order: u16,
    },
    /// Applies a selector pattern, replacing `&` with the current selector.
    Selector {
        /// Selector pattern containing `&` or an ancestor selector.
        pattern: String,
        /// Stable variant ordering rank.
        order: u16,
    },
    /// Wraps rules in a named at-rule. This is useful for supports and container queries.
    AtRule {
        /// At-rule name such as `supports` or `container`.
        name: String,
        /// At-rule prelude.
        prelude: String,
        /// Stable variant ordering rank.
        order: u16,
    },
}

impl VariantDefinition {
    /// Creates a pseudo selector variant.
    #[must_use]
    pub fn pseudo(suffix: impl Into<String>, order: u16) -> Self {
        Self::Pseudo { suffix: suffix.into(), order }
    }

    /// Creates an at-rule wrapper variant.
    #[must_use]
    pub fn media(name: impl Into<String>, prelude: impl Into<String>, order: u16) -> Self {
        Self::Media { name: name.into(), prelude: prelude.into(), order }
    }

    /// Creates an ancestor selector variant.
    #[must_use]
    pub fn ancestor(prefix: impl Into<String>, order: u16) -> Self {
        Self::Ancestor { prefix: prefix.into(), order }
    }

    /// Creates a composable selector-pattern variant.
    #[must_use]
    pub fn selector(pattern: impl Into<String>, order: u16) -> Self {
        Self::Selector { pattern: pattern.into(), order }
    }

    /// Creates a generic at-rule variant.
    #[must_use]
    pub fn at_rule(name: impl Into<String>, prelude: impl Into<String>, order: u16) -> Self {
        Self::AtRule { name: name.into(), prelude: prelude.into(), order }
    }

    /// Returns a canonical semantic fingerprint for this definition.
    ///
    /// The representation is deliberately independent of Rust's `Debug` formatting so cache and
    /// protocol identities remain stable across harmless implementation refactors.
    #[must_use]
    pub fn fingerprint(&self) -> u64 {
        let mut hash = 0xcbf29ce484222325_u64;
        match self {
            Self::Pseudo { suffix, order } => {
                hash = hash_tag(hash, 0);
                hash = hash_text(hash, suffix);
                hash_u16(hash, *order)
            }
            Self::Media { name, prelude, order } => {
                hash = hash_tag(hash, 1);
                hash = hash_text(hash, name);
                hash = hash_text(hash, prelude);
                hash_u16(hash, *order)
            }
            Self::Ancestor { prefix, order } => {
                hash = hash_tag(hash, 2);
                hash = hash_text(hash, prefix);
                hash_u16(hash, *order)
            }
            Self::Selector { pattern, order } => {
                hash = hash_tag(hash, 3);
                hash = hash_text(hash, pattern);
                hash_u16(hash, *order)
            }
            Self::AtRule { name, prelude, order } => {
                hash = hash_tag(hash, 4);
                hash = hash_text(hash, name);
                hash = hash_text(hash, prelude);
                hash_u16(hash, *order)
            }
        }
    }

    fn order(&self) -> u16 {
        match self {
            Self::Pseudo { order, .. }
            | Self::Media { order, .. }
            | Self::Ancestor { order, .. }
            | Self::Selector { order, .. }
            | Self::AtRule { order, .. } => *order,
        }
    }
}

fn hash_tag(hash: u64, tag: u8) -> u64 {
    fnv1a(hash, &[tag])
}

fn hash_u16(hash: u64, value: u16) -> u64 {
    fnv1a(hash, &value.to_le_bytes())
}

fn hash_text(hash: u64, value: &str) -> u64 {
    let hash = fnv1a(hash, &u64::try_from(value.len()).unwrap_or(u64::MAX).to_le_bytes());
    fnv1a(hash, value.as_bytes())
}

fn fnv1a(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Built-in variant definitions indexed by their source name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VariantRegistry {
    definitions: BTreeMap<String, VariantDefinition>,
}

impl VariantRegistry {
    /// Creates a registry containing the initial pseudo and dark variants.
    #[must_use]
    pub fn new() -> Self {
        let mut registry = Self { definitions: BTreeMap::new() };
        for (name, suffix, order) in [
            ("hover", ":hover", 100),
            ("focus", ":focus", 110),
            ("active", ":active", 120),
            ("disabled", ":disabled", 130),
            ("focus-within", ":focus-within", 111),
            ("focus-visible", ":focus-visible", 112),
            ("visited", ":visited", 101),
            ("target", ":target", 102),
            ("first", ":first-child", 103),
            ("last", ":last-child", 104),
            ("only", ":only-child", 105),
            ("odd", ":nth-child(odd)", 106),
            ("even", ":nth-child(even)", 107),
            ("first-of-type", ":first-of-type", 108),
            ("last-of-type", ":last-of-type", 109),
            ("only-of-type", ":only-of-type", 113),
            ("empty", ":empty", 114),
            ("root", ":root", 115),
            ("required", ":required", 131),
            ("optional", ":optional", 132),
            ("valid", ":valid", 133),
            ("invalid", ":invalid", 134),
            ("in-range", ":in-range", 135),
            ("out-of-range", ":out-of-range", 136),
            ("placeholder-shown", ":placeholder-shown", 137),
            ("autofill", ":autofill", 138),
            ("read-only", ":read-only", 139),
            ("read-write", ":read-write", 140),
            ("default", ":default", 141),
            ("checked", ":checked", 142),
            ("indeterminate", ":indeterminate", 143),
            ("open", ":is([open], :popover-open)", 144),
            ("before", "::before", 145),
            ("after", "::after", 146),
            ("first-letter", "::first-letter", 147),
            ("first-line", "::first-line", 148),
            ("marker", "::marker", 149),
            ("selection", "::selection", 150),
            ("placeholder", "::placeholder", 151),
            ("file", "::file-selector-button", 152),
            ("backdrop", "::backdrop", 153),
            ("enabled", ":enabled", 158),
            ("user-valid", ":user-valid", 159),
            ("user-invalid", ":user-invalid", 160),
            ("details-content", "::details-content", 161),
        ] {
            registry.register_builtin(name, VariantDefinition::pseudo(suffix, order));
        }
        registry.register_builtin(
            "dark",
            VariantDefinition::media("media", "(prefers-color-scheme: dark)", 300),
        );
        registry.register_builtin("group-hover", VariantDefinition::ancestor(".group:hover ", 150));
        for (name, suffix, order) in [
            ("group-focus", ".group:focus ", 151),
            ("group-active", ".group:active ", 152),
            ("group-focus-within", ".group:focus-within ", 153),
            ("group-disabled", ".group:disabled ", 154),
            ("group-checked", ".group:checked ", 155),
        ] {
            registry.register_builtin(name, VariantDefinition::ancestor(suffix, order));
        }
        registry
            .register_builtin("peer-checked", VariantDefinition::ancestor(".peer:checked ~ ", 160));
        for (name, suffix, order) in [
            ("peer-hover", ".peer:hover ~ ", 161),
            ("peer-focus", ".peer:focus ~ ", 162),
            ("peer-active", ".peer:active ~ ", 163),
            ("peer-disabled", ".peer:disabled ~ ", 164),
            ("peer-invalid", ".peer:invalid ~ ", 165),
            ("peer-valid", ".peer:valid ~ ", 166),
        ] {
            registry.register_builtin(name, VariantDefinition::ancestor(suffix, order));
        }
        for (name, at_name, prelude, order) in [
            ("motion-safe", "media", "(prefers-reduced-motion: no-preference)", 310),
            ("motion-reduce", "media", "(prefers-reduced-motion: reduce)", 311),
            ("print", "media", "print", 312),
            ("portrait", "media", "(orientation: portrait)", 313),
            ("landscape", "media", "(orientation: landscape)", 314),
            ("contrast-more", "media", "(prefers-contrast: more)", 315),
            ("contrast-less", "media", "(prefers-contrast: less)", 316),
            ("forced-colors", "media", "(forced-colors: active)", 317),
            ("noscript", "media", "(scripting: none)", 318),
        ] {
            registry.register_builtin(name, VariantDefinition::media(at_name, prelude, order));
        }
        registry.register_builtin("rtl", VariantDefinition::selector("[dir=\"rtl\"] &", 320));
        registry.register_builtin("ltr", VariantDefinition::selector("[dir=\"ltr\"] &", 321));
        registry.register_builtin(
            "inert",
            VariantDefinition::selector("&:is([inert], [inert] *)", 322),
        );
        registry.register_builtin(
            "supports-grid",
            VariantDefinition::at_rule("supports", "(display: grid)", 330),
        );
        registry
            .register_builtin("starting", VariantDefinition::at_rule("starting-style", "", 331));
        registry
    }

    fn register_builtin(&mut self, name: impl Into<String>, definition: VariantDefinition) {
        let name = name.into();
        assert!(!self.definitions.contains_key(&name), "duplicate built-in variant: {name}");
        self.register(name, definition);
    }

    /// Registers or replaces a named variant.
    pub fn register(&mut self, name: impl Into<String>, definition: VariantDefinition) {
        self.definitions.insert(name.into(), definition);
    }

    /// Registers a named variant after validating its name and duplicate policy.
    pub fn register_checked(
        &mut self,
        name: impl Into<String>,
        definition: VariantDefinition,
    ) -> Result<(), VariantRegistryError> {
        let name = name.into();
        if name.is_empty()
            || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(VariantRegistryError::InvalidName(name));
        }
        if self.definitions.contains_key(&name) {
            return Err(VariantRegistryError::DuplicateName(name));
        }
        self.definitions.insert(name, definition);
        Ok(())
    }

    /// Returns a named variant definition.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&VariantDefinition> {
        self.definitions.get(name)
    }

    /// Returns all registered variant names in deterministic order.
    #[must_use]
    pub fn names(&self) -> Vec<&str> {
        self.definitions.keys().map(String::as_str).collect()
    }

    /// Returns every registered definition in deterministic name order.
    pub fn definitions(&self) -> impl Iterator<Item = (&str, &VariantDefinition)> {
        self.definitions.iter().map(|(name, definition)| (name.as_str(), definition))
    }

    /// Returns metadata for one named variant.
    #[must_use]
    pub fn descriptor(&self, name: &str) -> Option<VariantDescriptor> {
        self.get(name).map(|definition| descriptor_for(name, definition))
    }

    /// Returns all variant metadata in deterministic order.
    #[must_use]
    pub fn descriptors(&self) -> Vec<VariantDescriptor> {
        self.definitions().map(|(name, definition)| descriptor_for(name, definition)).collect()
    }

    /// Validates registered names and at-rule safety before compilation.
    pub fn validate(&self) -> Result<(), VariantRegistryError> {
        for (name, definition) in &self.definitions {
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            {
                return Err(VariantRegistryError::InvalidName(name.clone()));
            }
            let invalid = match definition {
                VariantDefinition::Pseudo { suffix, .. } => {
                    if !suffix.starts_with(':') || suffix.trim_start_matches(':').trim().is_empty()
                    {
                        Some("pseudo variants require a name after `:`".to_owned())
                    } else {
                        safe_selector(suffix, name).err().map(|error| error.to_string())
                    }
                }
                VariantDefinition::Media { name: at_name, prelude, .. }
                | VariantDefinition::AtRule { name: at_name, prelude, .. } => {
                    let starting_style = matches!(definition, VariantDefinition::AtRule { .. })
                        && at_name.eq_ignore_ascii_case("starting-style");
                    if prelude.trim().is_empty() && !starting_style {
                        Some("at-rule prelude must not be empty".to_owned())
                    } else if starting_style && !prelude.trim().is_empty() {
                        Some("`starting-style` does not accept a prelude".to_owned())
                    } else {
                        safe_at_rule_name(at_name).err().map(|error| error.to_string()).or_else(
                            || safe_selector(prelude, name).err().map(|error| error.to_string()),
                        )
                    }
                }
                VariantDefinition::Ancestor { prefix, .. }
                | VariantDefinition::Selector { pattern: prefix, .. } => {
                    if prefix.trim().is_empty() {
                        Some("selector must not be empty".to_owned())
                    } else {
                        safe_selector(prefix, name).err().map(|error| error.to_string())
                    }
                }
            };
            if let Some(message) = invalid {
                return Err(VariantRegistryError::InvalidDefinition {
                    name: name.clone(),
                    message,
                });
            }
        }
        Ok(())
    }

    /// Returns the highest registered ordering rank in a candidate's variant chain.
    #[must_use]
    pub fn order(&self, candidate: &CandidateAst<'_>, theme: &Theme) -> u16 {
        candidate
            .variants()
            .iter()
            .map(|variant| self.variant_rank(variant, theme))
            .max()
            .unwrap_or(0)
    }

    fn stacked_order(&self, candidate: &CandidateAst<'_>, theme: &Theme) -> Vec<u16> {
        if candidate.variants().len() < 2 {
            return Vec::new();
        }
        let mut ranks: Vec<_> =
            candidate.variants().iter().map(|variant| self.variant_rank(variant, theme)).collect();
        // The compact key already compares the highest rank. Compare remaining ranks
        // from highest to lowest, independently of how the candidate spells its chain.
        ranks.sort_unstable();
        ranks.pop();
        ranks.reverse();
        ranks
    }

    fn variant_rank(&self, variant: &VariantAst<'_>, theme: &Theme) -> u16 {
        match variant.kind() {
            VariantKind::Named { name, value, modifier } => self
                .get(labeled_relational_variant(name, modifier).map_or(name, |(base, _)| base))
                .map_or_else(
                    || {
                        if let Some(order) = container_variant_order(name, value, modifier, theme) {
                            order
                        } else if theme.breakpoint(name).is_some() {
                            breakpoint_order(name, theme)
                        } else if let Some(order) = width_variant_order(name, value, theme) {
                            order
                        } else if (value.is_some()
                            && matches!(name, "has" | "not" | "in" | "min" | "max"))
                            || name.starts_with("has-")
                            || name.starts_with("not-")
                            || name.starts_with("in-")
                            || name.starts_with("min-")
                            || name.starts_with("max-")
                            || name.starts_with("cq-")
                            || matches!(name, "cq" | "cq-max")
                        {
                            500
                        } else {
                            breakpoint_order(name, theme)
                        }
                    },
                    VariantDefinition::order,
                ),
            VariantKind::Arbitrary { .. } | VariantKind::ArbitraryAtRule { .. } => 500,
        }
    }
}

impl Default for VariantRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Validation errors raised by a variant registry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VariantRegistryError {
    /// A name is empty or contains unsupported characters.
    InvalidName(String),
    /// A checked registration attempted to reuse a name.
    DuplicateName(String),
    /// A definition contains an unsafe selector or at-rule fragment.
    InvalidDefinition {
        /// Variant name containing the invalid definition.
        name: String,
        /// Validation failure detail.
        message: String,
    },
}

impl fmt::Display for VariantRegistryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(name) => write!(formatter, "invalid variant name `{name}`"),
            Self::DuplicateName(name) => write!(formatter, "duplicate variant name `{name}`"),
            Self::InvalidDefinition { name, message } => {
                write!(formatter, "invalid variant definition `{name}`: {message}")
            }
        }
    }
}

impl Error for VariantRegistryError {}

fn descriptor_for(name: &str, definition: &VariantDefinition) -> VariantDescriptor {
    let (category, description) = match definition {
        VariantDefinition::Pseudo { .. } => {
            (VariantCategory::Pseudo, "Transforms the candidate selector with a pseudo selector")
        }
        VariantDefinition::Ancestor { .. } | VariantDefinition::Selector { .. } => {
            (VariantCategory::Selector, "Prefixes the candidate with an ancestor selector")
        }
        VariantDefinition::Media { .. } | VariantDefinition::AtRule { .. } => {
            (VariantCategory::AtRule, "Wraps the candidate in a CSS at-rule")
        }
    };
    VariantDescriptor {
        id: VariantId::new(name),
        names: vec![name.to_owned()],
        description: description.to_owned(),
        composable: true,
        ordering: u32::from(definition.order()),
        allowed_nesting: vec![
            "named".to_owned(),
            "arbitrary-selector".to_owned(),
            "arbitrary-at-rule".to_owned(),
        ],
        compatibility_profile: "native".to_owned(),
        examples: vec![format!("{name}:p-4")],
        category,
    }
}

/// The category of a variant resolution error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VariantErrorKind {
    /// No registered or built-in variant matched the source segment.
    UnknownVariant,
    /// A variant value is malformed or unsupported.
    InvalidValue,
    /// A selector contains a structure-breaking character.
    UnsafeSelector,
}

impl VariantErrorKind {
    const fn code(self) -> DiagnosticCode {
        DiagnosticCode::new(match self {
            Self::UnknownVariant => "variant.unknown",
            Self::InvalidValue => "variant.invalid-value",
            Self::UnsafeSelector => "variant.unsafe-selector",
        })
    }
}

/// A typed error raised while applying a variant chain.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VariantError {
    kind: VariantErrorKind,
    name: String,
    value: Option<String>,
}

impl VariantError {
    fn new(kind: VariantErrorKind, name: &str, value: Option<&str>) -> Self {
        Self { kind, name: name.to_owned(), value: value.map(str::to_owned) }
    }

    /// Returns the error category.
    #[must_use]
    pub const fn kind(&self) -> VariantErrorKind {
        self.kind
    }

    /// Returns the variant name involved in the error.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Converts the error into a source-aware diagnostic.
    #[must_use]
    pub fn to_diagnostic(&self, source: SourceId, span: Span) -> Diagnostic {
        Diagnostic::error(self.kind.code(), self.to_string())
            .with_source(source)
            .with_span(span)
            .with_explanation(
                "The variant could not be applied because it is unknown, malformed, or unsafe.",
            )
    }
}

impl fmt::Display for VariantError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.kind, self.value.as_deref()) {
            (VariantErrorKind::UnknownVariant, _) => {
                write!(formatter, "unknown variant `{}`", self.name)
            }
            (VariantErrorKind::InvalidValue, Some(value)) => {
                write!(formatter, "invalid value `{value}` for variant `{}`", self.name)
            }
            (VariantErrorKind::UnsafeSelector, Some(value)) => {
                write!(formatter, "unsafe selector `{value}` for variant `{}`", self.name)
            }
            _ => write!(formatter, "invalid variant `{}`", self.name),
        }
    }
}

impl Error for VariantError {}

/// Applies a candidate's variants to a resolved base rule.
pub fn apply(
    candidate: &CandidateAst<'_>,
    mut rule: CssRule,
    theme: &Theme,
    registry: &VariantRegistry,
) -> Result<CssRule, VariantError> {
    for variant in candidate.variants().iter().rev() {
        rule = apply_one(variant, rule, theme, registry)?;
    }
    Ok(rule
        .with_stacked_variant_order(registry.stacked_order(candidate, theme))
        .with_variant_context(!candidate.variants().is_empty()))
}

fn apply_one(
    variant: &VariantAst<'_>,
    rule: CssRule,
    theme: &Theme,
    registry: &VariantRegistry,
) -> Result<CssRule, VariantError> {
    match variant.kind() {
        VariantKind::Arbitrary { selector } => {
            let selector = decode_arbitrary(selector).map_err(|_| {
                VariantError::new(VariantErrorKind::UnsafeSelector, "[arbitrary]", Some(selector))
            })?;
            let selector = safe_selector(&selector, "[arbitrary]")?;
            Ok(rule.map_selectors(|base| apply_selector(selector, base)))
        }
        VariantKind::ArbitraryAtRule { name, prelude } => {
            let prelude = decode_arbitrary(prelude).map_err(|_| {
                VariantError::new(VariantErrorKind::UnsafeSelector, name, Some(prelude))
            })?;
            let name = safe_at_rule_name(name)?;
            let prelude = safe_selector(&prelude, name)?;
            Ok(CssRule::at_rule(rule.order(), name, prelude, vec![rule]))
        }
        VariantKind::Named { name, value, modifier } => {
            if let Some((base, label)) = labeled_relational_variant(name, modifier) {
                let Some(definition) = registry.get(base) else {
                    return Err(VariantError::new(VariantErrorKind::UnknownVariant, name, None));
                };
                return apply_labeled_relational(name, base, label, definition, rule);
            }
            if let Some(definition) = registry.get(name) {
                if modifier.is_some() {
                    return Err(VariantError::new(VariantErrorKind::InvalidValue, name, modifier));
                }
                return apply_definition(name, definition, rule);
            }
            if let Some(value) = value {
                if matches!(name, "cq" | "cq-max" | "@" | "@max") {
                    return apply_container_width_variant(name, value, modifier, rule, theme);
                }
                if modifier.is_some() {
                    return Err(VariantError::new(VariantErrorKind::InvalidValue, name, modifier));
                }
                if matches!(name, "data" | "aria") {
                    return apply_attribute(name, value, rule);
                }
                if name == "supports" {
                    let prelude = decode_arbitrary(value.content()).map_err(|_| {
                        VariantError::new(
                            VariantErrorKind::InvalidValue,
                            name,
                            Some(value.content()),
                        )
                    })?;
                    let prelude = safe_selector(&prelude, name)?;
                    return Ok(CssRule::at_rule(rule.order(), "supports", prelude, vec![rule]));
                }
                if matches!(name, "has" | "not" | "in") {
                    return apply_relational_variant(name, value, rule, registry);
                }
                if matches!(name, "min" | "max") {
                    return apply_width_variant(name, value, rule, theme);
                }
                return Err(VariantError::new(
                    VariantErrorKind::InvalidValue,
                    name,
                    Some(value.content()),
                ));
            }
            if let Some((container_name, width_name, key)) = named_container_variant(name, modifier)
            {
                return apply_named_container_width_variant(
                    width_name,
                    key,
                    container_name,
                    rule,
                    theme,
                );
            }
            if modifier.is_some() {
                return Err(VariantError::new(VariantErrorKind::UnknownVariant, name, modifier));
            }
            if let Some(breakpoint) = theme.breakpoint(name) {
                let breakpoint = safe_selector(breakpoint, name)?;
                return Ok(CssRule::at_rule(
                    rule.order(),
                    "media",
                    format!("(min-width: {breakpoint})"),
                    vec![rule],
                ));
            }
            for prefix in ["has", "not", "in"] {
                if let Some(inner) =
                    name.strip_prefix(prefix).and_then(|rest| rest.strip_prefix('-'))
                {
                    return apply_named_relational_variant(prefix, inner, rule, registry);
                }
            }
            if let Some(breakpoint) = name.strip_prefix("min-") {
                return apply_named_width_variant("min", breakpoint, rule, theme);
            }
            if let Some(breakpoint) = name.strip_prefix("max-") {
                return apply_named_width_variant("max", breakpoint, rule, theme);
            }
            if let Some(attribute) = name.strip_prefix("data-") {
                let attribute = format!("data-{attribute}");
                if attribute == "data-" || !windrust_css_ir::is_attribute_name(&attribute) {
                    return Err(VariantError::new(
                        VariantErrorKind::InvalidValue,
                        name,
                        Some(attribute.as_str()),
                    ));
                }
                return Ok(rule.map_selectors(|selector| {
                    append_subject_suffix(selector, &format!("[{attribute}]"))
                }));
            }
            if let Some(attribute) = name.strip_prefix("aria-") {
                let attribute = format!("aria-{attribute}");
                if attribute == "aria-" || !windrust_css_ir::is_attribute_name(&attribute) {
                    return Err(VariantError::new(
                        VariantErrorKind::InvalidValue,
                        name,
                        Some(attribute.as_str()),
                    ));
                }
                return Ok(rule.map_selectors(|selector| {
                    append_subject_suffix(selector, &format!("[{attribute}=\"true\"]"))
                }));
            }
            Err(VariantError::new(VariantErrorKind::UnknownVariant, name, None))
        }
    }
}

fn selector_list_items(selector: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut start = 0;
    selector_punctuation(selector, |index, byte, depth| {
        if byte == b',' && depth == 0 {
            items.push(selector[start..index].trim());
            start = index + 1;
        }
    });
    items.push(selector[start..].trim());
    items
}

// Only expose punctuation that can affect selector composition, excluding
// escapes, strings and attribute selectors.
fn selector_punctuation(selector: &str, mut visit: impl FnMut(usize, u8, u32)) {
    let bytes = selector.as_bytes();
    let (mut index, mut parentheses, mut brackets) = (0, 0_u32, 0_u32);
    let mut quote = None;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'\\' {
            index += 2;
            continue;
        }
        if let Some(active_quote) = quote {
            if byte == active_quote {
                quote = None;
            }
        } else {
            match byte {
                b'\'' | b'"' => quote = Some(byte),
                b'(' if brackets == 0 => parentheses += 1,
                b')' if brackets == 0 => parentheses = parentheses.saturating_sub(1),
                b'[' => brackets += 1,
                b']' => brackets = brackets.saturating_sub(1),
                b',' | b'&' if brackets == 0 => visit(index, byte, parentheses),
                _ => {}
            }
        }
        index += 1;
    }
}

fn nesting_selectors(selector: &str) -> (Vec<usize>, bool) {
    let mut offsets = Vec::new();
    let mut inside_function = false;
    selector_punctuation(selector, |index, byte, depth| {
        if byte == b'&' {
            offsets.push(index);
            inside_function |= depth > 0;
        }
    });
    (offsets, inside_function)
}

fn replace_nesting_selectors(selector: &str, offsets: &[usize], replacement: &str) -> String {
    let mut result = String::with_capacity(selector.len());
    let mut start = 0;
    for &offset in offsets {
        result.push_str(&selector[start..offset]);
        result.push_str(replacement);
        start = offset + 1;
    }
    result.push_str(&selector[start..]);
    result
}

fn prefix_selector_list(selector: &str, prefix: &str) -> String {
    selector_list_items(selector)
        .into_iter()
        .map(|item| format!("{prefix}{item}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn append_subject_suffix(selector: &str, suffix: &str) -> String {
    selector_list_items(selector)
        .into_iter()
        .map(|item| {
            if item.ends_with("> :not(:last-child) ~ *") {
                let subject_end = selector_subject_end(item);
                let insertion = pseudo_suffix_insertion(&item[..subject_end], suffix, subject_end);
                format!("{}{}{}", &item[..insertion], suffix, &item[insertion..])
            } else {
                let insertion = pseudo_suffix_insertion(item, suffix, item.len());
                format!("{}{}{}", &item[..insertion], suffix, &item[insertion..])
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn pseudo_suffix_insertion(subject: &str, suffix: &str, fallback: usize) -> usize {
    if suffix.starts_with("::") {
        fallback
    } else {
        trailing_pseudo_element_start(subject).unwrap_or(fallback)
    }
}

fn trailing_pseudo_element_start(selector: &str) -> Option<usize> {
    let bytes = selector.as_bytes();
    let mut index = 0;
    let mut parentheses = 0_u32;
    let mut brackets = 0_u32;
    let mut quote = None;
    let mut start = None;
    while index < bytes.len() {
        if let Some(active_quote) = quote {
            if bytes[index] == b'\\' {
                index += 2;
            } else {
                if bytes[index] == active_quote {
                    quote = None;
                }
                index += 1;
            }
            continue;
        }
        match bytes[index] {
            b'\'' | b'"' if parentheses > 0 || brackets > 0 => {
                quote = Some(bytes[index]);
                index += 1;
            }
            b'\\' => index += 2,
            b'[' => {
                brackets = brackets.saturating_add(1);
                index += 1;
            }
            b']' if brackets > 0 => {
                brackets -= 1;
                index += 1;
            }
            b'(' if brackets == 0 => {
                parentheses = parentheses.saturating_add(1);
                index += 1;
            }
            b')' if parentheses > 0 => {
                parentheses -= 1;
                index += 1;
            }
            b':' if parentheses == 0 && brackets == 0 && bytes.get(index + 1) == Some(&b':') => {
                start = Some(index);
                index += 2;
            }
            b'>' | b'+' | b'~' if parentheses == 0 && brackets == 0 => {
                start = None;
                index += 1;
            }
            byte if byte.is_ascii_whitespace() && parentheses == 0 && brackets == 0 => {
                start = None;
                index += 1;
            }
            _ => index += 1,
        }
    }
    start.filter(|start| selector.len() > start + 2)
}

fn labeled_relational_variant<'a>(
    name: &'a str,
    modifier: Option<&'a str>,
) -> Option<(&'a str, &'a str)> {
    let label = modifier?;
    ((name.starts_with("group-") || name.starts_with("peer-")) && !label.is_empty())
        .then_some((name, label))
}

fn escape_labeled_class(marker: &str, label: &str, name: &str) -> Result<String, VariantError> {
    if label.chars().any(|character| character.is_whitespace() || character.is_control()) {
        return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(label)));
    }
    let mut selector = format!("{marker}\\/");
    for character in label.chars() {
        if character.is_alphanumeric()
            || character == '-'
            || character == '_'
            || !character.is_ascii()
        {
            selector.push(character);
        } else {
            selector.push('\\');
            selector.push(character);
        }
    }
    Ok(selector)
}

fn apply_labeled_relational(
    name: &str,
    base: &str,
    label: &str,
    definition: &VariantDefinition,
    rule: CssRule,
) -> Result<CssRule, VariantError> {
    let VariantDefinition::Ancestor { prefix, .. } = definition else {
        return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(label)));
    };
    let marker = if base.starts_with("group-") { ".group" } else { ".peer" };
    let Some(rest) = prefix.strip_prefix(marker) else {
        return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(label)));
    };
    let labeled = escape_labeled_class(marker, label, name)?;
    let prefix = format!("{labeled}{rest}");
    let prefix = safe_selector(&prefix, name)?;
    Ok(rule.map_selectors(|selector| prefix_selector_list(selector, prefix)))
}

fn apply_definition(
    name: &str,
    definition: &VariantDefinition,
    rule: CssRule,
) -> Result<CssRule, VariantError> {
    match definition {
        VariantDefinition::Pseudo { suffix, .. } => {
            let suffix = safe_selector(suffix, name)?;
            if !suffix.starts_with(':') {
                return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(suffix)));
            }
            Ok(rule.map_selectors(|selector| append_subject_suffix(selector, suffix)))
        }
        VariantDefinition::Media { name, prelude, .. } => {
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            {
                return Err(VariantError::new(VariantErrorKind::UnsafeSelector, name, Some(name)));
            }
            let prelude = safe_selector(prelude, name)?;
            Ok(CssRule::at_rule(rule.order(), name, prelude, vec![rule]))
        }
        VariantDefinition::Ancestor { prefix, .. } => {
            let prefix = safe_selector(prefix, name)?;
            Ok(rule.map_selectors(|selector| prefix_selector_list(selector, prefix)))
        }
        VariantDefinition::Selector { pattern, .. } => {
            let pattern = safe_selector(pattern, name)?;
            Ok(rule.map_selectors(|selector| apply_selector(pattern, selector)))
        }
        VariantDefinition::AtRule { name, prelude, .. } => {
            let name = safe_at_rule_name(name)?;
            let prelude = safe_selector(prelude, name)?;
            Ok(CssRule::at_rule(rule.order(), name, prelude, vec![rule]))
        }
    }
}

fn apply_attribute(
    name: &str,
    value: ValueAst<'_>,
    rule: CssRule,
) -> Result<CssRule, VariantError> {
    if let ValueAst::CustomProperty { raw, .. } = value {
        return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(raw)));
    }
    let content = decode_arbitrary(value.content()).map_err(|_| {
        VariantError::new(VariantErrorKind::InvalidValue, name, Some(value.content()))
    })?;
    if content.is_empty() {
        return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(&content)));
    }
    let body = format!("{name}-{content}");
    let Some(body) = windrust_css_ir::normalize_attribute_selector_body(&body) else {
        return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(&content)));
    };
    let suffix = format!("[{body}]");
    Ok(rule.map_selectors(|selector| append_subject_suffix(selector, &suffix)))
}

fn apply_relational_variant(
    name: &str,
    value: ValueAst<'_>,
    rule: CssRule,
    registry: &VariantRegistry,
) -> Result<CssRule, VariantError> {
    let fragment = match value {
        ValueAst::Named(named) => named_pseudo_fragment(name, named, registry)?,
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            decode_arbitrary(content).map_err(|_| {
                VariantError::new(VariantErrorKind::InvalidValue, name, Some(content))
            })?
        }
        ValueAst::CustomProperty { raw, .. } => {
            return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(raw)))
        }
        ValueAst::Fraction { numerator, .. } => {
            return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(numerator)))
        }
    };
    apply_relational_fragment(name, &fragment, rule)
}

fn apply_named_relational_variant(
    name: &str,
    inner: &str,
    rule: CssRule,
    registry: &VariantRegistry,
) -> Result<CssRule, VariantError> {
    let fragment = named_pseudo_fragment(name, inner, registry)?;
    apply_relational_fragment(name, &fragment, rule)
}

fn named_pseudo_fragment(
    name: &str,
    inner: &str,
    registry: &VariantRegistry,
) -> Result<String, VariantError> {
    match registry.get(inner) {
        Some(VariantDefinition::Pseudo { suffix, .. }) => Ok(suffix.clone()),
        _ => Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(inner))),
    }
}

fn apply_relational_fragment(
    name: &str,
    fragment: &str,
    rule: CssRule,
) -> Result<CssRule, VariantError> {
    let fragment = safe_selector(fragment, name)?;
    if fragment.is_empty() {
        return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(fragment)));
    }
    let pattern = match name {
        "has" => format!("&:has({})", descendant_subject(fragment)),
        "not" => format!("&:not({fragment})"),
        "in" => format!(":where({}) &", descendant_subject(fragment)),
        _ => unreachable!("caller only dispatches relational variant names"),
    };
    Ok(rule.map_selectors(|selector| apply_selector(&pattern, selector)))
}

fn descendant_subject(fragment: &str) -> String {
    let (offsets, _) = nesting_selectors(fragment);
    if !offsets.is_empty() {
        replace_nesting_selectors(fragment, &offsets, "*")
    } else if fragment.starts_with(':') {
        format!("*{fragment}")
    } else {
        fragment.to_owned()
    }
}

fn apply_width_variant(
    name: &str,
    value: ValueAst<'_>,
    rule: CssRule,
    theme: &Theme,
) -> Result<CssRule, VariantError> {
    if let Some(hint) = value.type_hint() {
        if hint != "length" {
            return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(hint)));
        }
    }
    let width = match value {
        ValueAst::Named(key) => resolve_width_value(name, key, theme)?,
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            decode_arbitrary(content).map_err(|_| {
                VariantError::new(VariantErrorKind::InvalidValue, name, Some(content))
            })?
        }
        ValueAst::CustomProperty { raw, .. } => {
            return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(raw)));
        }
        ValueAst::Fraction { numerator, .. } => {
            return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(numerator)))
        }
    };
    apply_width_fragment(name, &width, rule)
}

fn apply_container_width_variant(
    name: &str,
    value: ValueAst<'_>,
    modifier: Option<&str>,
    rule: CssRule,
    theme: &Theme,
) -> Result<CssRule, VariantError> {
    if let Some(hint) = value.type_hint() {
        if hint != "length" {
            return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(hint)));
        }
    }
    let width = match value {
        ValueAst::Named(key) => resolve_width_value(name, key, theme)?,
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            decode_arbitrary(content).map_err(|_| {
                VariantError::new(VariantErrorKind::InvalidValue, name, Some(content))
            })?
        }
        ValueAst::CustomProperty { raw, .. } => {
            return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(raw)));
        }
        ValueAst::Fraction { numerator, .. } => {
            return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(numerator)))
        }
    };
    let name = match name {
        "@" => "cq",
        "@max" => "cq-max",
        name => name,
    };
    let container_name = if let Some(container_name) = modifier {
        if !valid_container_name(container_name) {
            return Err(VariantError::new(
                VariantErrorKind::InvalidValue,
                name,
                Some(container_name),
            ));
        }
        Some(container_name)
    } else {
        None
    };
    apply_container_width_fragment(name, &width, container_name, rule)
}

fn apply_named_container_width_variant(
    name: &str,
    key: &str,
    container_name: Option<&str>,
    rule: CssRule,
    theme: &Theme,
) -> Result<CssRule, VariantError> {
    let width = resolve_width_value(name, key, theme)?;
    apply_container_width_fragment(name, &width, container_name, rule)
}

fn apply_container_width_fragment(
    name: &str,
    width: &str,
    container_name: Option<&str>,
    rule: CssRule,
) -> Result<CssRule, VariantError> {
    let width = safe_selector(width, name)?;
    if width.is_empty() {
        return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(width)));
    }
    let query =
        if name == "cq" { format!("(min-width: {width})") } else { format!("(width < {width})") };
    let prelude = if let Some(container_name) = container_name {
        format!("{container_name} {query}")
    } else {
        query
    };
    Ok(CssRule::at_rule(rule.order(), "container", prelude, vec![rule]))
}

fn named_container_variant<'a>(
    name: &'a str,
    modifier: Option<&'a str>,
) -> Option<(Option<&'a str>, &'static str, &'a str)> {
    let container_name = match modifier {
        Some(name) if !valid_container_name(name) => return None,
        name => name,
    };
    if let Some(key) = name.strip_prefix("cq-max-") {
        return (!key.is_empty()).then_some((container_name, "cq-max", key));
    }
    if let Some(key) = name.strip_prefix("cq-") {
        return (!key.is_empty()).then_some((container_name, "cq", key));
    }
    if let Some(key) = name.strip_prefix("@max-") {
        return (!key.is_empty()).then_some((container_name, "cq-max", key));
    }
    let key = name.strip_prefix('@')?;
    (!key.is_empty() && !key.starts_with("max-")).then_some((container_name, "cq", key))
}

fn valid_container_name(name: &str) -> bool {
    !name.is_empty()
        && name != "none"
        && !matches!(name, "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default")
        && !name.bytes().next().is_some_and(|byte| byte.is_ascii_digit())
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn apply_named_width_variant(
    name: &str,
    key: &str,
    rule: CssRule,
    theme: &Theme,
) -> Result<CssRule, VariantError> {
    let width = resolve_width_value(name, key, theme)?;
    apply_width_fragment(name, &width, rule)
}

fn resolve_width_value(name: &str, key: &str, theme: &Theme) -> Result<String, VariantError> {
    theme
        .breakpoint(key)
        .map(str::to_owned)
        .ok_or_else(|| VariantError::new(VariantErrorKind::UnknownVariant, name, Some(key)))
}

fn apply_width_fragment(name: &str, width: &str, rule: CssRule) -> Result<CssRule, VariantError> {
    let width = safe_selector(width, name)?;
    if width.is_empty() {
        return Err(VariantError::new(VariantErrorKind::InvalidValue, name, Some(width)));
    }
    let prelude =
        if name == "min" { format!("(min-width: {width})") } else { format!("(width < {width})") };
    Ok(CssRule::at_rule(rule.order(), "media", prelude, vec![rule]))
}

fn safe_selector<'a>(selector: &'a str, name: &str) -> Result<&'a str, VariantError> {
    if !windrust_css_ir::is_safe_css_fragment(selector) {
        return Err(VariantError::new(VariantErrorKind::UnsafeSelector, name, Some(selector)));
    }
    Ok(selector)
}

fn safe_at_rule_name(name: &str) -> Result<&str, VariantError> {
    let bytes = name.as_bytes();
    let start = usize::from(bytes.starts_with(b"-"));
    if bytes.get(start).is_none_or(|byte| !byte.is_ascii_alphabetic() && *byte != b'_')
        || !bytes[start..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_'))
    {
        return Err(VariantError::new(VariantErrorKind::UnsafeSelector, name, Some(name)));
    }
    Ok(name)
}

/// Validates a selector supplied by a caller before variant transformations are applied.
///
/// The validation intentionally uses the same safety rules as variant-generated selector
/// fragments. It is a structural guard, not a complete CSS selector grammar.
pub fn validate_selector(selector: &str) -> Result<(), VariantError> {
    safe_selector(selector, "[base]").map(|_| ())
}

fn apply_selector(selector: &str, base: &str) -> String {
    // `&` inside a functional pseudo-class (`:not(&)`, `:has(&)`, ...) refers to the whole
    // selector list atomically. Distribution would change the meaning.
    let (offsets, inside_function) = nesting_selectors(selector);
    let items = selector_list_items(base);
    if inside_function {
        let replacement = if items.len() > 1 {
            format!(":is({})", items.join(","))
        } else {
            items.first().map_or_else(|| base.trim().to_owned(), |item| item.trim().to_owned())
        };
        return replace_nesting_selectors(selector, &offsets, &replacement);
    }
    let transformed = items
        .iter()
        .map(|item| {
            if offsets.is_empty() {
                format!("{selector} {item}")
            } else {
                replace_nesting_selectors(selector, &offsets, item)
            }
        })
        .collect::<Vec<_>>();
    // Identity transformations (e.g. `[&]`) must round-trip byte-exactly so downstream
    // selector comparison keeps the rule inlined instead of hoisting it after the body.
    if transformed.iter().zip(&items).all(|(after, before)| after == before) {
        return base.to_owned();
    }
    transformed.join(",")
}

/// Base ordering rank assigned to the narrowest configured breakpoint.
const BREAKPOINT_RANK_BASE: u16 = 200;
/// Rank spacing between adjacent configured breakpoints.
const BREAKPOINT_RANK_STEP: u16 = 10;

/// Returns theme breakpoint names and values in ascending min-width order.
/// Values that cannot be statically compared sort after comparable lengths in deterministic
/// name order.
#[must_use]
pub fn ordered_theme_breakpoints(theme: &Theme) -> Vec<(&str, &str)> {
    theme
        .ordered_breakpoints()
        .filter_map(|(name, _)| theme.breakpoint(name).map(|value| (name, value)))
        .collect()
}

fn breakpoint_rank_at(index: usize) -> u16 {
    BREAKPOINT_RANK_BASE.saturating_add((index as u16).saturating_mul(BREAKPOINT_RANK_STEP))
}

/// Returns the deterministic ordering rank for a theme breakpoint.
///
/// Configured breakpoints rank by ascending min-width value so custom
/// breakpoints interleave correctly with the built-in set. Equal widths break
/// ties by name, and unparseable values sort after all parseable ones, also by
/// name. Returns `None` when `name` is not a configured breakpoint.
#[must_use]
pub fn breakpoint_rank(name: &str, theme: &Theme) -> Option<u16> {
    theme.breakpoint_index(name).map(breakpoint_rank_at)
}

fn inverse_breakpoint_rank(name: &str, theme: &Theme) -> Option<u16> {
    let index = theme.breakpoint_index(name)?;
    theme.resolved_breakpoint_count().checked_sub(index + 1).map(breakpoint_rank_at)
}

fn responsive_width_order(width: f32, is_max: bool, theme: &Theme) -> u16 {
    let count = theme.resolved_breakpoint_count();
    if count == 0 {
        return 500;
    }
    let coordinate_at = |index| {
        if is_max {
            -theme.breakpoint_width_at(count - 1 - index).expect("resolved breakpoint")
        } else {
            theme.breakpoint_width_at(index).expect("resolved breakpoint")
        }
    };
    let coordinate = if is_max { -width } else { width };
    if coordinate < coordinate_at(0) {
        return breakpoint_rank_at(0).saturating_sub(1);
    }
    if coordinate > coordinate_at(count - 1) {
        return breakpoint_rank_at(count - 1).saturating_add(1);
    }
    let (mut left, mut right) = (0, count);
    while left < right {
        let middle = left + (right - left) / 2;
        if coordinate_at(middle) < coordinate {
            left = middle + 1;
        } else {
            right = middle;
        }
    }
    if coordinate_at(left) == coordinate {
        return breakpoint_rank_at(left);
    }
    let lower = left - 1;
    let ratio = (coordinate - coordinate_at(lower)) / (coordinate_at(left) - coordinate_at(lower));
    let offset = ((ratio * f32::from(BREAKPOINT_RANK_STEP)).round() as u16)
        .clamp(1, BREAKPOINT_RANK_STEP - 1);
    breakpoint_rank_at(lower).saturating_add(offset)
}

#[derive(Clone, Copy)]
struct WidthVariant<'a> {
    is_max: bool,
    named_key: Option<&'a str>,
    width: f32,
}

fn width_variant<'a>(
    name: &'a str,
    value: Option<ValueAst<'a>>,
    theme: &Theme,
) -> Option<WidthVariant<'a>> {
    if let Some(value) = value {
        if !matches!(name, "min" | "max") {
            return None;
        }
        let (named_key, width) = match value {
            ValueAst::Named(key) => {
                let width = theme.resolved_breakpoint_width(key)?;
                (Some(key), width)
            }
            ValueAst::Arbitrary { content, .. } => {
                let width = decode_arbitrary(content)
                    .ok()
                    .and_then(|decoded| breakpoint_width_px(&decoded))?;
                (None, width)
            }
            ValueAst::TypedArbitrary { hint: "length", content, .. } => {
                let width = decode_arbitrary(content)
                    .ok()
                    .and_then(|decoded| breakpoint_width_px(&decoded))?;
                (None, width)
            }
            _ => return None,
        };
        return Some(WidthVariant { is_max: name == "max", named_key, width });
    }
    if name.starts_with("cq-") {
        return None;
    }
    if let Some(width) = theme.resolved_breakpoint_width(name) {
        return Some(WidthVariant { is_max: false, named_key: Some(name), width });
    }
    if let Some(key) = name.strip_prefix("min-") {
        let width = theme.resolved_breakpoint_width(key)?;
        return Some(WidthVariant { is_max: false, named_key: Some(key), width });
    }
    let key = name.strip_prefix("max-")?;
    let width = theme.resolved_breakpoint_width(key)?;
    Some(WidthVariant { is_max: true, named_key: Some(key), width })
}

fn rank_width_variant(width_variant: WidthVariant<'_>, theme: &Theme) -> u16 {
    if let Some(key) = width_variant.named_key {
        let rank = if width_variant.is_max {
            inverse_breakpoint_rank(key, theme)
        } else {
            breakpoint_rank(key, theme)
        };
        if let Some(rank) = rank {
            return rank;
        }
    }
    responsive_width_order(width_variant.width, width_variant.is_max, theme)
}

fn container_variant_order(
    name: &str,
    value: Option<ValueAst<'_>>,
    modifier: Option<&str>,
    theme: &Theme,
) -> Option<u16> {
    let normalized = named_container_variant(name, modifier)
        .map_or_else(|| name.to_owned(), |(_, width_name, key)| format!("{width_name}-{key}"));
    let name = normalized.as_str();
    let (is_max, key) = if let Some(value) = value {
        if !matches!(name, "cq" | "cq-max" | "@" | "@max") {
            return None;
        }
        match value {
            ValueAst::Named(key) => (matches!(name, "cq-max" | "@max"), key),
            ValueAst::Arbitrary { .. }
            | ValueAst::TypedArbitrary { .. }
            | ValueAst::CustomProperty { .. } => return Some(500),
            ValueAst::Fraction { .. } => return None,
        }
    } else if let Some(key) = name.strip_prefix("cq-max-") {
        (true, key)
    } else {
        let key = name.strip_prefix("cq-")?;
        (false, key)
    };
    let rank =
        if is_max { inverse_breakpoint_rank(key, theme) } else { breakpoint_rank(key, theme) };
    rank.or(Some(500))
}

fn width_variant_order(name: &str, value: Option<ValueAst<'_>>, theme: &Theme) -> Option<u16> {
    width_variant(name, value, theme).map(|width_variant| rank_width_variant(width_variant, theme))
}

fn ordered_float_bits(value: f32) -> u32 {
    let bits = value.to_bits();
    if bits & 0x8000_0000 == 0 {
        bits | 0x8000_0000
    } else {
        !bits
    }
}

/// Returns the conservative container-width interval ordering component for a candidate.
///
/// Lengths keep their unit dimension instead of being reduced to pixels: equal units order by
/// magnitude, while different units remain in separate slots because their used values can depend
/// on the queried container. Shared constraints in one unit therefore cannot mask ordering in
/// another unit. Unparseable lengths still receive a nonzero key so unconstrained base rules sort
/// first.
#[must_use]
pub fn container_width_constraint_ordering(
    candidate: &CandidateAst<'_>,
    theme: &Theme,
) -> ContainerWidthOrder {
    ContainerWidthOrder::from_constraints(candidate.variants().iter().filter_map(|variant| {
        let VariantKind::Named { name, value, modifier } = variant.kind() else {
            return None;
        };
        let (is_max, unit, magnitude) = container_width_key(name, value, modifier, theme)?;
        let rank = if is_max { ((1_u32 << 28) - 1).saturating_sub(magnitude) } else { magnitude };
        Some((is_max, unit, rank))
    }))
}

fn container_width_key(
    name: &str,
    value: Option<ValueAst<'_>>,
    modifier: Option<&str>,
    theme: &Theme,
) -> Option<(bool, usize, u32)> {
    let normalized = named_container_variant(name, modifier)
        .map_or_else(|| name.to_owned(), |(_, width_name, key)| format!("{width_name}-{key}"));
    let name = normalized.as_str();
    let (is_max, width, theme_key) = if let Some(value) = value {
        if !matches!(name, "cq" | "cq-max" | "@" | "@max") {
            return None;
        }
        let width = match value {
            ValueAst::Named(_) | ValueAst::Fraction { .. } | ValueAst::CustomProperty { .. } => {
                return None;
            }
            ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
                decode_arbitrary(content).ok()?
            }
        };
        (matches!(name, "cq-max" | "@max"), width, false)
    } else if let Some(key) = name.strip_prefix("cq-max-") {
        (true, key.to_owned(), true)
    } else {
        let key = name.strip_prefix("cq-")?;
        (false, key.to_owned(), true)
    };
    let width = if theme_key { theme.breakpoint(&width).unwrap_or(&width) } else { &width };
    let (unit, magnitude) = container_length_key(width);
    Some((is_max, unit, magnitude))
}

fn container_length_key(value: &str) -> (usize, u32) {
    let Some((magnitude, unit)) = split_length(value) else {
        return (CONTAINER_WIDTH_UNIT_SLOTS - 1, 1);
    };
    // Each recognized unit keeps its own slot (slots 0..=17 preserve the
    // relative order of the earlier unit families), so magnitudes are only
    // ever compared within one unit. Preserve the previous magnitude encoding.
    let unit = unit.to_ascii_lowercase();
    let unit_rank = match unit.as_str() {
        // A unitless length is read as pixels, matching `breakpoint_width_px`.
        "" | "px" => 0,
        "rem" => 1,
        "em" => 2,
        "vw" => 3,
        "svw" => 4,
        "lvw" => 5,
        "dvw" => 6,
        "vh" => 7,
        "svh" => 8,
        "lvh" => 9,
        "dvh" => 10,
        "cqw" => 11,
        "cqh" => 12,
        "cqi" => 13,
        "cqb" => 14,
        "cqmin" => 15,
        "cqmax" => 16,
        "%" => 17,
        // Common absolute, font-relative and viewport units have distinct slots.
        "ch" => 18,
        "ex" => 19,
        "cap" => 20,
        "ic" => 21,
        "lh" => 22,
        "rlh" => 23,
        "pt" => 24,
        "pc" => 25,
        "in" => 26,
        "cm" => 27,
        "mm" => 28,
        "q" => 29,
        "vmin" => 30,
        "vmax" => 31,
        "vb" => 32,
        "vi" => 33,
        "svb" => 34,
        "svi" => 35,
        "svmin" => 36,
        "svmax" => 37,
        "lvb" => 38,
        "lvi" => 39,
        "lvmin" => 40,
        "lvmax" => 41,
        "dvb" => 42,
        "dvi" => 43,
        "dvmin" => 44,
        "dvmax" => 45,
        "rcap" => 46,
        "rch" => 47,
        "rex" => 48,
        "ric" => 49,
        // Unsupported lengths are grouped without magnitude comparisons.
        _ => return (CONTAINER_WIDTH_UNIT_SLOTS - 1, 1),
    };
    (unit_rank, ordered_float_bits(magnitude) >> 4)
}

/// Returns the responsive-width interval ordering component for a candidate.
///
/// Width variants describe an effective interval after the whole variant chain is combined. The
/// ordering key sorts broader intervals before narrower intervals: ascending lower bounds first,
/// then descending upper bounds. Zero means the candidate has no statically evaluable width
/// constraint, which sorts before every width-constrained candidate at the same variant rank.
#[must_use]
pub fn width_variant_ordering(
    candidate: &CandidateAst<'_>,
    theme: &Theme,
    registry: &VariantRegistry,
) -> u64 {
    let mut lower = None;
    let mut upper = None;
    for variant in candidate.variants() {
        let VariantKind::Named { name, value, .. } = variant.kind() else {
            continue;
        };
        if registry.get(name).is_some() {
            continue;
        }
        if let Some(width_variant) = width_variant(name, value, theme) {
            if width_variant.is_max {
                upper =
                    Some(upper.map_or(width_variant.width, |current: f32| {
                        current.min(width_variant.width)
                    }));
            } else {
                lower =
                    Some(lower.map_or(width_variant.width, |current: f32| {
                        current.max(width_variant.width)
                    }));
            }
        }
    }
    if lower.is_none() && upper.is_none() {
        return 0;
    }
    let lower_key = lower.map_or(0, ordered_float_bits);
    let upper_key = upper.map_or(0, |width| u32::MAX - ordered_float_bits(width));
    (u64::from(lower_key) << 32) | u64::from(upper_key)
}

fn breakpoint_order(name: &str, theme: &Theme) -> u16 {
    breakpoint_rank(name, theme).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use windrust_css_ir::{CssDeclaration, CssRule, CssSerializationMode, OrderKey};
    use windrust_syntax::parse;
    use windrust_theme::Theme;

    use super::{
        apply, container_width_constraint_ordering, width_variant_ordering, VariantDefinition,
        VariantErrorKind, VariantRegistry,
    };

    fn base_rule() -> CssRule {
        CssRule::style(
            OrderKey::default(),
            ".hover\\:bg-red-500",
            vec![CssDeclaration::new("color", "red")],
        )
    }

    #[test]
    fn indexed_breakpoints_keep_rank_interpolation_and_equal_width_ties() {
        let theme = windrust_theme::ThemeBuilder::empty()
            .breakpoint("a", "100px")
            .breakpoint("b", "1e2px")
            .breakpoint("c", "200px")
            .breakpoint("unresolved", "var(--width)")
            .build();
        assert_eq!(super::breakpoint_rank("a", &theme), Some(200));
        assert_eq!(super::breakpoint_rank("b", &theme), Some(210));
        assert_eq!(super::breakpoint_rank("unresolved", &theme), Some(230));
        assert_eq!(super::inverse_breakpoint_rank("a", &theme), Some(220));
        assert_eq!(super::inverse_breakpoint_rank("unresolved", &theme), None);
        assert_eq!(super::responsive_width_order(100.0, false, &theme), 200);
        assert_eq!(super::responsive_width_order(100.0, true, &theme), 210);
        assert_eq!(super::responsive_width_order(150.0, false, &theme), 215);
        assert_eq!(super::responsive_width_order(50.0, false, &theme), 199);
        assert_eq!(super::responsive_width_order(250.0, false, &theme), 221);
        assert_eq!(super::responsive_width_order(250.0, true, &theme), 199);
        assert_eq!(super::responsive_width_order(50.0, true, &theme), 221);
        let empty =
            windrust_theme::ThemeBuilder::empty().breakpoint("unresolved", "var(--x)").build();
        assert_eq!(super::responsive_width_order(100.0, false, &empty), 500);
        assert_eq!(super::container_length_key("1e2em"), super::container_length_key("100em"));
        assert_ne!(super::container_length_key("1em"), super::container_length_key("1rem"));
    }

    #[test]
    fn distinct_container_units_and_lengths_keep_distinct_ordering_keys() {
        // Distinct units never share a slot, even within one viewport family.
        assert_ne!(super::container_length_key("10vw").0, super::container_length_key("10svw").0);
        assert_ne!(super::container_length_key("10vh").0, super::container_length_key("10dvh").0);
        assert_ne!(super::container_length_key("10ch").0, super::container_length_key("2pt").0);
        // Unparseable lengths keep the dedicated last slot.
        assert_eq!(super::container_length_key("var(--w)").0, 50);
        // Equal spellings of one length tie; ordinary distinct lengths remain ordered.
        assert_eq!(super::container_length_key("100px"), super::container_length_key("1e2px"));
        assert!(super::container_length_key("100px") < super::container_length_key("101px"));

        let theme = Theme::default();
        let ordering = |raw: &str| {
            let candidate = parse(raw).expect("container candidate is valid");
            container_width_constraint_ordering(&candidate, &theme)
        };
        // Same unit: ascending minima, descending maxima.
        assert!(ordering("cq-[500px]:p-4") < ordering("cq-[600px]:p-4"));
        assert!(ordering("@max-[600px]:p-4") < ordering("@max-[500px]:p-4"));
        // Different units are not magnitude-compared: the vw slot is empty for
        // the svw candidate, so it sorts first regardless of magnitude.
        assert!(ordering("cq-[999svw]:p-4") < ordering("cq-[1vw]:p-4"));
    }

    #[test]
    fn additional_units_keep_same_unit_min_and_max_ordering() {
        let theme = Theme::default();
        let ordering = |raw: &str| {
            let candidate = parse(raw).expect("container candidate is valid");
            container_width_constraint_ordering(&candidate, &theme)
        };
        // Every additional length unit keeps
        // same-unit ordering for minima (ascending) and maxima (descending).
        for unit in [
            "vmax", "vb", "vi", "svb", "svi", "svmin", "svmax", "lvb", "lvi", "lvmin", "lvmax",
            "dvb", "dvi", "dvmin", "dvmax", "rcap", "rch", "rex", "ric",
        ] {
            assert!(
                ordering(&format!("cq-[500{unit}]:p-4")) < ordering(&format!("cq-[600{unit}]:p-4")),
                "minima in {unit} must order by magnitude"
            );
            assert!(
                ordering(&format!("@max-[600{unit}]:p-4"))
                    < ordering(&format!("@max-[500{unit}]:p-4")),
                "maxima in {unit} must order by descending magnitude"
            );
            // Equal spellings tie; close distinct lengths stay ordered.
            assert_eq!(
                super::container_length_key(&format!("1e2{unit}")),
                super::container_length_key(&format!("100{unit}"))
            );
            assert!(
                super::container_length_key(&format!("100{unit}"))
                    < super::container_length_key(&format!("101{unit}"))
            );
        }
        // The fallback group and existing units keep their previous keys.
        assert_eq!(super::container_length_key("var(--w)"), (50, 1));
        assert_eq!(super::container_length_key("100px").0, 0);
        assert_eq!(super::container_length_key("100vmin").0, 30);
    }

    #[test]
    fn additional_units_have_independent_stacked_slots() {
        let theme = Theme::default();
        let ordering = |raw: &str| {
            let candidate = parse(raw).expect("container candidate is valid");
            container_width_constraint_ordering(&candidate, &theme)
        };
        assert!(ordering("cq-[999svmax]:p-4") < ordering("cq-[1vmax]:p-4"));
        assert!(ordering("@max-[999vmax]:p-4") > ordering("@max-[1svmax]:p-4"));
        let stacked = ordering("cq-[10vmax]:cq-[20svmax]:p-4");
        let first = super::container_length_key("10vmax").0;
        let second = super::container_length_key("20svmax").0;
        assert_ne!(first, second);
        assert_eq!(
            stacked,
            super::ContainerWidthOrder::from_constraints([
                (false, first, super::container_length_key("10vmax").1),
                (false, second, super::container_length_key("20svmax").1),
            ])
        );
        assert_ne!(ordering("cq-[10vmax]:p-4"), stacked);
    }

    #[test]
    #[should_panic(expected = "duplicate built-in variant")]
    fn duplicate_builtin_variant_panics() {
        let mut registry = VariantRegistry::new();
        registry.register_builtin("hover", VariantDefinition::pseudo(":hover", 0));
    }

    #[test]
    fn public_registration_can_replace_builtin_variant() {
        let mut registry = VariantRegistry::new();
        let replacement = VariantDefinition::pseudo(":focus", 1);
        registry.register("hover", replacement.clone());
        assert_eq!(registry.get("hover"), Some(&replacement));
    }

    #[test]
    fn applies_pseudo_and_responsive_variants_in_author_order() {
        let candidate = parse("md:hover:bg-red-500").expect("candidate is valid");
        let rule = apply(&candidate, base_rule(), &Theme::default(), &VariantRegistry::new())
            .expect("built-in variants are valid");
        let mut document = windrust_css_ir::CssDocument::new();
        document.push(rule);

        assert_eq!(
            document.to_css(CssSerializationMode::Minified),
            "@media (min-width: 768px){.hover\\:bg-red-500:hover{color:red;}}"
        );
    }

    #[test]
    fn pseudo_elements_remain_terminal_in_state_chains() {
        for candidate in ["checked:before:p-4", "before:checked:p-4"] {
            let candidate = parse(candidate).expect("candidate is valid");
            let rule = apply(&candidate, base_rule(), &Theme::default(), &VariantRegistry::new())
                .expect("state and pseudo-element variants compose");

            assert_eq!(rule.selector(), Some(".hover\\:bg-red-500:checked::before"));
        }
    }

    #[test]
    fn functional_pseudo_elements_remain_terminal_in_state_chains() {
        let mut registry = VariantRegistry::new();
        registry.register("part", VariantDefinition::pseudo("::part(foo)", 200));
        for candidate in ["checked:part:p-4", "part:checked:p-4"] {
            let candidate = parse(candidate).expect("candidate is valid");
            let rule = apply(&candidate, base_rule(), &Theme::default(), &registry)
                .expect("state and functional pseudo-element variants compose");

            assert_eq!(rule.selector(), Some(".hover\\:bg-red-500:checked::part(foo)"));
        }
    }

    #[test]
    fn attributes_remain_before_terminal_pseudo_elements() {
        for candidate in ["data-[state=open]:before:p-4", "before:data-[state=open]:p-4"] {
            let candidate = parse(candidate).expect("candidate is valid");
            let rule = apply(&candidate, base_rule(), &Theme::default(), &VariantRegistry::new())
                .expect("attribute and pseudo-element variants compose");

            assert_eq!(rule.selector(), Some(".hover\\:bg-red-500[data-state=open]::before"));
        }
    }

    #[test]
    fn applies_arbitrary_and_attribute_variants() {
        let arbitrary = parse("[&>*]:p-4").expect("candidate is valid");
        let arbitrary_rule =
            apply(&arbitrary, base_rule(), &Theme::default(), &VariantRegistry::new())
                .expect("arbitrary selector is safe");
        assert_eq!(arbitrary_rule.selector(), Some(".hover\\:bg-red-500>*"));

        let data = parse("data-[state=open]:p-4").expect("candidate is valid");
        let data_rule = apply(&data, base_rule(), &Theme::default(), &VariantRegistry::new())
            .expect("attribute selector is safe");
        assert_eq!(data_rule.selector(), Some(".hover\\:bg-red-500[data-state=open]"));
    }

    #[test]
    fn numeric_attribute_variant_values_are_quoted_without_changing_their_spelling() {
        for (candidate, expected) in [
            ("data-[count=5]:p-4", r#".hover\:bg-red-500[data-count="5"]"#),
            ("data-[w=+5.25px]:p-4", r#".hover\:bg-red-500[data-w="+5.25px"]"#),
            ("data-[w=5PX_s]:p-4", r#".hover\:bg-red-500[data-w="5PX" s]"#),
            ("data-[count|=5]:p-4", r#".hover\:bg-red-500[data-count|="5"]"#),
            ("data-[state=-pending]:p-4", r#".hover\:bg-red-500[data-state=-pending]"#),
        ] {
            let candidate = parse(candidate).expect("attribute candidate is valid");
            let rule = apply(&candidate, base_rule(), &Theme::default(), &VariantRegistry::new())
                .expect("numeric attribute selector is valid");
            assert_eq!(rule.selector(), Some(expected));
        }
    }

    #[test]
    fn named_data_and_aria_variants_require_one_whole_attribute_name() {
        for raw in ["aria-a=b:p-4", "data-a=b:p-4", "data-:p-4", "aria-:p-4"] {
            let rejected = match parse(raw) {
                Err(_) => true,
                Ok(candidate) => {
                    apply(&candidate, base_rule(), &Theme::default(), &VariantRegistry::new())
                        .is_err()
                }
            };
            assert!(rejected, "{raw}");
        }
    }

    #[test]
    fn variant_context_is_semantic_even_when_the_rank_is_zero() {
        let mut registry = VariantRegistry::new();
        registry.register("zero", VariantDefinition::pseudo(":where(.zero)", 0));
        let candidate = parse("zero:p-4").expect("candidate is valid");
        let rule = apply(&candidate, base_rule(), &Theme::default(), &registry)
            .expect("custom zero-rank variant applies");
        assert_eq!(rule.order().variant(), 0);
        assert!(rule.has_variant_context());

        let plain = parse("p-4").expect("candidate is valid");
        let plain_rule = apply(&plain, base_rule(), &Theme::default(), &registry)
            .expect("unvarianted rule applies");
        assert!(!plain_rule.has_variant_context());
        assert_eq!(
            plain_rule.compare_order(&rule),
            std::cmp::Ordering::Less,
            "rank-zero varianted rule must serialize after the unvarianted body"
        );
    }

    #[test]
    fn deep_calc_expressions_fall_back_without_exhausting_the_stack() {
        for prefix in ["calc(", "("] {
            let value = format!("calc({}1px{})", prefix.repeat(10_000), ")".repeat(10_000));
            assert_eq!(super::breakpoint_width_px(&value), None);
        }
        assert_eq!(super::breakpoint_width_px("calc((1px) + calc(2px))"), Some(3.0));
    }

    #[test]
    fn selector_substitution_preserves_literal_ampersands() {
        use super::{apply_selector, descendant_subject};

        assert_eq!(
            apply_selector(r#"[data-value="&"]"#, ".one,.two"),
            r#"[data-value="&"] .one,[data-value="&"] .two"#,
        );
        assert_eq!(
            apply_selector(r#"&:not([data-value="(&)"]):has(.\&)"#, ".one,.two"),
            r#".one:not([data-value="(&)"]):has(.\&),.two:not([data-value="(&)"]):has(.\&)"#,
        );
        assert_eq!(
            apply_selector(r#":not(&,[data-value="&"])"#, ".one,.two"),
            r#":not(:is(.one,.two),[data-value="&"])"#,
        );
        assert_eq!(descendant_subject(r#"[data-value="&"] > &"#), r#"[data-value="&"] > *"#);
    }

    #[test]
    fn applies_container_width_variants() {
        for (candidate, expected) in [
            ("cq-md:p-4", "@container (min-width: 768px){.hover\\:bg-red-500{color:red;}}"),
            ("cq-max-md:p-4", "@container (width < 768px){.hover\\:bg-red-500{color:red;}}"),
            ("cq-[30rem]:p-4", "@container (min-width: 30rem){.hover\\:bg-red-500{color:red;}}"),
            (
                "cq-md/main:p-4",
                "@container main (min-width: 768px){.hover\\:bg-red-500{color:red;}}",
            ),
            (
                "cq-max-md/sidebar:p-4",
                "@container sidebar (width < 768px){.hover\\:bg-red-500{color:red;}}",
            ),
            (
                "cq-[30rem]/main:p-4",
                "@container main (min-width: 30rem){.hover\\:bg-red-500{color:red;}}",
            ),
            ("@md:p-4", "@container (min-width: 768px){.hover\\:bg-red-500{color:red;}}"),
            ("@max-md:p-4", "@container (width < 768px){.hover\\:bg-red-500{color:red;}}"),
            ("@md/main:p-4", "@container main (min-width: 768px){.hover\\:bg-red-500{color:red;}}"),
            (
                "@max-[30rem]/main:p-4",
                "@container main (width < 30rem){.hover\\:bg-red-500{color:red;}}",
            ),
        ] {
            let parsed = parse(candidate).expect("container variant is valid");
            let rule = apply(&parsed, base_rule(), &Theme::default(), &VariantRegistry::new())
                .expect("container variant resolves");
            let mut document = windrust_css_ir::CssDocument::new();
            document.push(rule);
            assert_eq!(document.to_css(CssSerializationMode::Minified), expected);
        }
    }

    #[test]
    fn rejects_modifiers_that_value_bearing_variants_cannot_consume() {
        for raw in [
            "data-[state=open]/sidebar:p-4",
            "aria-[expanded=true]/label:p-4",
            "supports-[display:grid]/q:p-4",
            "has-[img]/label:p-4",
            "not-[.hidden]/label:p-4",
            "in-[.parent]/label:p-4",
            "min-[40rem]/q:p-4",
            "max-[40rem]/q:p-4",
        ] {
            let candidate = parse(raw).expect("candidate syntax is valid");
            let error = apply(&candidate, base_rule(), &Theme::default(), &VariantRegistry::new())
                .expect_err("unsupported variant modifiers must not be ignored");
            assert_eq!(error.kind(), super::VariantErrorKind::InvalidValue, "{raw}");
        }
    }

    #[test]
    fn rejects_invalid_container_names_and_unsupported_variant_modifiers() {
        for candidate in ["cq-md/none:p-4", "cq-md/1bad:p-4", "@md/none:p-4", "hover/item:p-4"] {
            let parsed = parse(candidate).expect("candidate syntax is valid");
            assert!(
                apply(&parsed, base_rule(), &Theme::default(), &VariantRegistry::new()).is_err()
            );
        }
    }

    #[test]
    fn preserves_valid_negative_media_query_range_values() {
        let theme = Theme::builder().breakpoint("negative", "-20px").build();
        let registry = VariantRegistry::new();
        for (raw, expected) in [
            ("negative:p-4", "(min-width: -20px)"),
            ("min-negative:p-4", "(min-width: -20px)"),
            ("max-negative:p-4", "(width < -20px)"),
            ("min-[-1px]:p-4", "(min-width: -1px)"),
            ("max-[-1px]:p-4", "(width < -1px)"),
        ] {
            let candidate = parse(raw).expect("responsive variant syntax is valid");
            let rule = apply(&candidate, base_rule(), &theme, &registry)
                .expect("negative media query values are valid CSS");
            assert_eq!(rule.at_rule_name(), Some("media"), "{raw}");
            assert_eq!(rule.prelude(), Some(expected), "{raw}");
        }
    }

    #[test]
    fn applies_relational_and_width_variants() {
        let has = parse("has-[img]:p-4").expect("has variant is valid");
        let has_rule = apply(&has, base_rule(), &Theme::default(), &VariantRegistry::new())
            .expect("has selector is safe");
        assert_eq!(has_rule.selector(), Some(".hover\\:bg-red-500:has(img)"));

        let not = parse("not-disabled:p-4").expect("not variant is valid");
        let not_rule = apply(&not, base_rule(), &Theme::default(), &VariantRegistry::new())
            .expect("registered pseudo variant can be negated");
        assert_eq!(not_rule.selector(), Some(".hover\\:bg-red-500:not(:disabled)"));

        let inside = parse("in-focus:p-4").expect("in variant is valid");
        let in_rule = apply(&inside, base_rule(), &Theme::default(), &VariantRegistry::new())
            .expect("registered pseudo variant can match an ancestor");
        assert_eq!(in_rule.selector(), Some(":where(*:focus) .hover\\:bg-red-500"));

        let has_focus = parse("has-focus:p-4").expect("named has variant is valid");
        let has_focus_rule =
            apply(&has_focus, base_rule(), &Theme::default(), &VariantRegistry::new())
                .expect("named has variant matches descendants");
        assert_eq!(has_focus_rule.selector(), Some(".hover\\:bg-red-500:has(*:focus)"));

        for (candidate, expected) in [
            ("min-md:p-4", "@media (min-width: 768px)"),
            ("max-md:p-4", "@media (width < 768px)"),
            ("min-[37.5rem]:p-4", "@media (min-width: 37.5rem)"),
        ] {
            let parsed = parse(candidate).expect("width variant is valid");
            let rule = apply(&parsed, base_rule(), &Theme::default(), &VariantRegistry::new())
                .expect("width variant resolves");
            let mut document = windrust_css_ir::CssDocument::new();
            document.push(rule);
            assert!(document.to_css(CssSerializationMode::Minified).contains(expected));
        }
    }

    #[test]
    fn applies_state_and_starting_style_variants() {
        for (candidate, expected) in [
            ("enabled:p-4", ":enabled"),
            ("user-valid:p-4", ":user-valid"),
            ("user-invalid:p-4", ":user-invalid"),
            ("details-content:p-4", "::details-content"),
        ] {
            let parsed = parse(candidate).expect("state variant is valid");
            let rule = apply(&parsed, base_rule(), &Theme::default(), &VariantRegistry::new())
                .expect("state variant resolves");
            assert!(rule.selector().is_some_and(|selector| selector.ends_with(expected)));
        }

        let starting = parse("starting:p-4").expect("starting variant is valid");
        let rule = apply(&starting, base_rule(), &Theme::default(), &VariantRegistry::new())
            .expect("starting-style wrapper resolves");
        let mut document = windrust_css_ir::CssDocument::new();
        document.push(rule);
        assert!(document.to_css(CssSerializationMode::Minified).contains("@starting-style{"));
    }

    #[test]
    fn prefixes_every_selector_list_item_for_labeled_relational_variants() {
        let parsed = parse("group-hover/sidebar:p-4").expect("labeled group variant is valid");
        let rule =
            CssRule::style(windrust_css_ir::OrderKey::new(0, 0, 0, 0), ".card,.panel", Vec::new());
        let applied = apply(&parsed, rule, &Theme::default(), &VariantRegistry::default())
            .expect("labeled group variant applies");
        assert_eq!(
            applied.selector(),
            Some(".group\\/sidebar:hover .card,.group\\/sidebar:hover .panel")
        );
    }

    #[test]
    fn applies_labeled_group_and_peer_variants() {
        let group = parse("group-hover/sidebar:p-4").expect("labeled group variant is valid");
        let group_rule = apply(&group, base_rule(), &Theme::default(), &VariantRegistry::new())
            .expect("labeled group variant resolves");
        assert_eq!(group_rule.selector(), Some(".group\\/sidebar:hover .hover\\:bg-red-500"));

        let peer = parse("peer-checked/sidebar:p-4").expect("labeled peer variant is valid");
        let peer_rule = apply(&peer, base_rule(), &Theme::default(), &VariantRegistry::new())
            .expect("labeled peer variant resolves");
        assert_eq!(peer_rule.selector(), Some(".peer\\/sidebar:checked ~ .hover\\:bg-red-500"));
    }

    #[test]
    fn rejects_unknown_variants() {
        let candidate = parse("unknown:p-4").expect("candidate is syntactically valid");
        let error = apply(&candidate, base_rule(), &Theme::default(), &VariantRegistry::new())
            .expect_err("variant is not registered");

        assert_eq!(error.kind(), VariantErrorKind::UnknownVariant);
    }

    #[test]
    fn rejects_unsafe_registered_variant_definitions() {
        let mut registry = VariantRegistry::new();
        registry.register("unsafe", VariantDefinition::pseudo(":hover;body{}", 999));
        let candidate = parse("unsafe:flex").expect("candidate is valid");

        let error = apply(&candidate, base_rule(), &Theme::default(), &registry)
            .expect_err("unsafe registered selector is rejected");

        assert_eq!(error.kind(), VariantErrorKind::UnsafeSelector);

        let mut registry = VariantRegistry::new();
        registry.register("unsafe-at", VariantDefinition::at_rule("1media", "screen", 999));
        let candidate = parse("unsafe-at:flex").expect("candidate is valid");
        let error = apply(&candidate, base_rule(), &Theme::default(), &registry)
            .expect_err("at-rule names must be valid identifiers");
        assert_eq!(error.kind(), VariantErrorKind::UnsafeSelector);
    }

    #[test]
    fn validates_nonempty_variant_shapes_with_starting_style_exception() {
        for definition in [
            VariantDefinition::pseudo(":", 7),
            VariantDefinition::pseudo("::", 7),
            VariantDefinition::ancestor(" ", 7),
            VariantDefinition::selector("", 7),
            VariantDefinition::media("media", " ", 7),
            VariantDefinition::at_rule("supports", "", 7),
            VariantDefinition::at_rule("starting-style", "test", 7),
        ] {
            let mut registry = VariantRegistry::new();
            registry.register("invalid-shape", definition);
            assert!(registry.validate().is_err());
        }
        VariantRegistry::new().validate().expect("built-in starting-style has no prelude");
    }

    #[test]
    fn validates_registered_variant_definitions_before_resolution() {
        let mut registry = VariantRegistry::new();
        registry.register("unsafe", VariantDefinition::pseudo(":hover;body{}", 999));

        let error = registry.validate().expect_err("unsafe definitions fail early");
        assert!(matches!(
            error,
            super::VariantRegistryError::InvalidDefinition { name, .. } if name == "unsafe"
        ));
    }

    #[test]
    fn rejects_unsafe_theme_breakpoints_at_resolution() {
        let theme = Theme::builder().breakpoint("evil", "0px){body{color:red}").build();
        let candidate = parse("evil:flex").expect("candidate is valid");

        let error = apply(&candidate, base_rule(), &theme, &VariantRegistry::new())
            .expect_err("theme breakpoints are validated before media emission");

        assert_eq!(error.kind(), VariantErrorKind::UnsafeSelector);
    }

    #[test]
    fn exact_custom_breakpoints_take_precedence_over_width_prefixes() {
        let theme = Theme::builder().breakpoint("max-content", "40rem").build();
        let candidate = parse("max-content:grid").expect("candidate is valid");
        let rule = apply(&candidate, base_rule(), &theme, &VariantRegistry::new())
            .expect("exact custom breakpoint resolves");
        let mut document = windrust_css_ir::CssDocument::new();
        document.push(rule);
        assert_eq!(
            document.to_css(CssSerializationMode::Minified),
            "@media (min-width: 40rem){.hover\\:bg-red-500{color:red;}}"
        );
    }

    #[test]
    fn custom_breakpoints_rank_by_min_width_value() {
        let theme = Theme::builder()
            .breakpoint("xs", "320px")
            .breakpoint("tablet", "48rem")
            .breakpoint("2xl", "1536px")
            .build();
        let registry = VariantRegistry::new();
        let rank = |candidate: &str| {
            let parsed = parse(candidate).expect("candidate is valid");
            registry.order(&parsed, &theme)
        };

        // Width order: xs 320 < sm 640 < md 768 = tablet 768 < lg 1024 < xl 1280 < 2xl 1536.
        // The md/tablet tie breaks deterministically by name ("md" < "tablet").
        assert_eq!(rank("xs:p-4"), 200);
        assert_eq!(rank("sm:p-4"), 210);
        assert_eq!(rank("md:p-4"), 220);
        assert_eq!(rank("tablet:p-4"), 230);
        assert_eq!(rank("lg:p-4"), 240);
        assert_eq!(rank("xl:p-4"), 250);
        assert_eq!(rank("2xl:p-4"), 260);
    }

    #[test]
    fn width_variants_rank_by_responsive_width() {
        let theme = Theme::default();
        let registry = VariantRegistry::new();
        let rank = |candidate: &str| {
            let parsed = parse(candidate).expect("candidate is valid");
            registry.order(&parsed, &theme)
        };

        assert!(rank("min-md:p-4") < rank("min-lg:p-4"));
        assert!(rank("max-lg:p-4") < rank("max-md:p-4"));
        assert!(rank("min-[37.5rem]:p-4") < rank("min-[45rem]:p-4"));
        assert!(rank("min-[45rem]:p-4") < rank("min-[46rem]:p-4"));
        assert!(rank("max-[40rem]:p-4") < rank("max-[37.5rem]:p-4"));
    }

    #[test]
    fn default_breakpoints_keep_historical_ranks() {
        let theme = Theme::default();
        let registry = VariantRegistry::new();
        let rank = |candidate: &str| {
            let parsed = parse(candidate).expect("candidate is valid");
            registry.order(&parsed, &theme)
        };

        assert_eq!(
            (rank("sm:p-4"), rank("md:p-4"), rank("lg:p-4"), rank("xl:p-4")),
            (200, 210, 220, 230)
        );
        assert_eq!(rank("unknown:p-4"), 0);
    }

    #[test]
    fn width_variant_orderings_preserve_responsive_specificity() {
        let theme = Theme::default();
        let key = |candidate: &str| {
            let parsed = parse(candidate).expect("candidate is valid");
            width_variant_ordering(&parsed, &theme, &VariantRegistry::new())
        };

        assert!(key("motion-reduce:transition-all") < key("motion-reduce:min-md:transition-none"));
        assert!(key("min-md:p-4") < key("min-lg:p-4"));
        assert!(key("max-lg:p-4") < key("max-md:p-4"));
        assert!(key("min-[45rem]:p-4") < key("min-[45.1rem]:p-4"));
        assert!(key("md:flex") < key("md:max-lg:grid"));
        assert_eq!(super::breakpoint_width_px("calc(45rem + 8px)"), Some(728.0));
        assert!(key("min-[calc(45rem_+_8px)]:p-4") < key("min-[calc(46rem)]:p-4"));

        let prefixed_theme = Theme::builder().breakpoint("max-sm", "700px").build();
        let prefixed_key = |candidate: &str| {
            let parsed = parse(candidate).expect("candidate is valid");
            width_variant_ordering(&parsed, &prefixed_theme, &VariantRegistry::new())
        };
        assert!(prefixed_key("sm:p-4") < prefixed_key("max-sm:p-4"));
    }

    #[test]
    fn exact_cq_theme_breakpoint_contributes_to_width_ordering() {
        let theme = Theme::builder().breakpoint("cq", "100px").build();
        let candidate = parse("cq:p-2").expect("candidate is valid");
        assert_ne!(width_variant_ordering(&candidate, &theme, &VariantRegistry::new()), 0);
    }

    #[test]
    fn exact_variant_override_removes_theme_width_ordering() {
        let theme = Theme::default();
        let mut registry = VariantRegistry::new();
        registry.register("md", VariantDefinition::media("media", "(scripting: none)", 210));
        let parsed = parse("md:p-4").expect("candidate is valid");
        assert_eq!(width_variant_ordering(&parsed, &theme, &registry), 0);
    }

    #[test]
    fn variant_fingerprints_include_variant_kind_and_fields() {
        assert_ne!(
            VariantDefinition::pseudo(":hover", 1).fingerprint(),
            VariantDefinition::pseudo(":focus", 1).fingerprint()
        );
        assert_ne!(
            VariantDefinition::pseudo(":hover", 1).fingerprint(),
            VariantDefinition::selector("&:hover", 1).fingerprint()
        );
    }

    #[test]
    fn applies_common_state_pseudo_and_at_rule_variants() {
        let candidate =
            parse("supports-[display:grid]:focus-visible:p-4").expect("candidate is valid");
        let rule = apply(&candidate, base_rule(), &Theme::default(), &VariantRegistry::new())
            .expect("registered variants are valid");
        let mut document = windrust_css_ir::CssDocument::new();
        document.push(rule);
        let css = document.to_css(CssSerializationMode::Minified);
        assert!(css.contains("@supports display:grid"));
        assert!(css.contains(":focus-visible"));

        let aria = parse("aria-checked:p-4").expect("aria variant is valid");
        let aria_rule = apply(&aria, base_rule(), &Theme::default(), &VariantRegistry::new())
            .expect("aria variant is valid");
        assert_eq!(aria_rule.selector(), Some(".hover\\:bg-red-500[aria-checked=\"true\"]"));
    }
}
