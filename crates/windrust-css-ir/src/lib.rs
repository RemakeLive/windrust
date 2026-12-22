//! A small CSS intermediate representation with deterministic serialization.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::cmp::{Ordering, Reverse};
use std::sync::Arc;

use serde::Serialize;

/// Controls whitespace emitted by [`CssDocument::to_css`].
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub enum CssSerializationMode {
    /// Emit readable, indented CSS.
    #[default]
    Pretty,
    /// Emit compact CSS without optional whitespace.
    Minified,
}

/// Browser capability target used by deterministic compatibility analysis.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum BrowserTarget {
    /// Current modern browsers with the full vNext feature set.
    #[default]
    Modern,
    /// Evergreen browser releases suitable for normal production output.
    Evergreen,
    /// Safari 15.0 (September 2021), the 15.x series floor: every tracked
    /// feature newer than 15.0 reports unsupported, including features added
    /// in later 15.x releases such as `oklch()` and unprefixed masking (15.4).
    Safari15,
    /// A conservative legacy target that accepts only broadly established CSS features.
    Legacy,
}

/// An unrecognized browser-target configuration name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowserTargetError {
    input: String,
}

impl BrowserTargetError {
    /// Returns the invalid name supplied by the caller.
    #[must_use]
    pub fn input(&self) -> &str {
        &self.input
    }
}

impl std::fmt::Display for BrowserTargetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "invalid browser target `{}`", self.input)
    }
}

impl std::error::Error for BrowserTargetError {}

impl BrowserTarget {
    /// Returns the stable configuration name for this target.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Modern => "modern",
            Self::Evergreen => "evergreen",
            Self::Safari15 => "safari-15",
            Self::Legacy => "legacy",
        }
    }

    /// Parses a stable browser-target name.
    pub fn parse(name: &str) -> Result<Self, BrowserTargetError> {
        match name {
            "modern" => Ok(Self::Modern),
            "evergreen" => Ok(Self::Evergreen),
            "safari-15" | "safari15" => Ok(Self::Safari15),
            "legacy" => Ok(Self::Legacy),
            _ => Err(BrowserTargetError { input: name.to_owned() }),
        }
    }

    /// Returns whether this target is expected to support a CSS feature.
    ///
    /// Safari 15 floors are verified against MDN browser-compat-data:
    /// `oklch()`, unprefixed masking, and small/large/dynamic viewport units
    /// stabilized in 15.4, `color-mix()` in 16.2, `light-dark()` in 17.5,
    /// `content-visibility` and unprefixed `backdrop-filter` in 18.0, and
    /// `field-sizing` in 26.2.
    #[must_use]
    pub const fn supports(self, feature: CssFeature) -> bool {
        match self {
            Self::Modern | Self::Evergreen => true,
            Self::Safari15 => !matches!(
                feature,
                CssFeature::ColorMix
                    | CssFeature::LightDark
                    | CssFeature::Oklch
                    | CssFeature::ContentVisibility
                    | CssFeature::FieldSizing
                    | CssFeature::BackdropFilter
                    | CssFeature::Masking
                    | CssFeature::ForcedColorAdjust
                    | CssFeature::ContainerUnits
                    | CssFeature::ViewportUnitVariants
                    | CssFeature::CalcKeywords
                    | CssFeature::CascadeLayers
            ),
            Self::Legacy => false,
        }
    }
}

/// CSS features that may require browser-aware lowering or a compatibility warning.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum CssFeature {
    /// The `color-mix()` color interpolation function.
    ColorMix,
    /// The `light-dark()` color function.
    LightDark,
    /// The `oklch()` color function.
    Oklch,
    /// The `content-visibility` property.
    ContentVisibility,
    /// The `field-sizing` property.
    FieldSizing,
    /// The `backdrop-filter` property or function.
    BackdropFilter,
    /// The CSS masking property family.
    Masking,
    /// The `forced-color-adjust` property.
    ForcedColorAdjust,
    /// CSS container query length units such as `cqw` and `cqmin`.
    ContainerUnits,
    /// Small, large, dynamic, and logical viewport length units such as `svw` and `dvh`.
    ViewportUnitVariants,
    /// CSS math constants such as `infinity`, `pi`, and `e` inside `calc()`.
    CalcKeywords,
    /// CSS cascade layers.
    CascadeLayers,
}

impl CssFeature {
    /// Returns a stable feature name for manifests and diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ColorMix => "color-mix",
            Self::LightDark => "light-dark",
            Self::Oklch => "oklch",
            Self::ContentVisibility => "content-visibility",
            Self::FieldSizing => "field-sizing",
            Self::BackdropFilter => "backdrop-filter",
            Self::Masking => "masking",
            Self::ForcedColorAdjust => "forced-color-adjust",
            Self::ContainerUnits => "container-units",
            Self::ViewportUnitVariants => "viewport-unit-variants",
            Self::CalcKeywords => "calc-keywords",
            Self::CascadeLayers => "cascade-layers",
        }
    }
}

/// Browser compatibility findings for a CSS IR document.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct BrowserSupportReport {
    /// Target used for the analysis.
    pub target: BrowserTarget,
    /// Features required by the document in deterministic order.
    pub required: Vec<CssFeature>,
    /// Required features not supported by the target.
    pub unsupported: Vec<CssFeature>,
}

impl BrowserSupportReport {
    /// Returns whether all required features are supported by the target.
    #[must_use]
    pub fn is_supported(&self) -> bool {
        self.unsupported.is_empty()
    }
}

/// Number of unit slots in each serialized container-width ordering row.
pub const CONTAINER_WIDTH_UNIT_SLOTS: usize = 51;

/// Per-unit container-query width ordering slots.
///
/// Constraints are sparse: ordinary rules have none and allocate nothing, and cloned
/// rules share their constraints. The serialized shape remains two dense rows (lower
/// bounds then inverted upper bounds), with each unit retaining its own slot.
#[derive(Clone, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct ContainerWidthOrder(Option<Arc<[u64]>>);

/// Zero value for candidates without container-width constraints.
pub const CONTAINER_WIDTH_ORDER_ZERO: ContainerWidthOrder = ContainerWidthOrder(None);

impl ContainerWidthOrder {
    /// Builds a key from `(upper_bound, unit_slot, rank)` constraints.
    ///
    /// Zero ranks are omitted. Repeated slots retain the largest rank, representing the
    /// tightest constraint.
    ///
    /// # Panics
    ///
    /// Panics if a unit slot is not below [`CONTAINER_WIDTH_UNIT_SLOTS`].
    #[must_use]
    pub fn from_constraints(constraints: impl IntoIterator<Item = (bool, usize, u32)>) -> Self {
        let mut entries = constraints.into_iter().filter_map(|(upper, unit, rank)| {
            assert!(unit < CONTAINER_WIDTH_UNIT_SLOTS, "container unit slot out of range");
            let slot = usize::from(upper) * CONTAINER_WIDTH_UNIT_SLOTS + unit;
            // Earlier nonzero slots beat any values in later slots. Put the inverse
            // slot number above the rank and compare sorted packed entries directly.
            let priority = (2 * CONTAINER_WIDTH_UNIT_SLOTS - slot) as u64;
            (rank != 0).then_some((priority << 32) | u64::from(rank))
        });
        let Some(first) = entries.next() else {
            return CONTAINER_WIDTH_ORDER_ZERO;
        };
        let Some(second) = entries.next() else {
            return Self(Some(Arc::from([first])));
        };
        let mut ranked = vec![first, second];
        ranked.extend(entries);
        ranked.sort_unstable_by_key(|&entry| Reverse(entry));
        ranked.dedup_by_key(|entry| *entry >> 32);
        Self(Some(ranked.into()))
    }
}

impl Serialize for ContainerWidthOrder {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut rows = [[0; CONTAINER_WIDTH_UNIT_SLOTS]; 2];
        if let Some(entries) = &self.0 {
            for &entry in entries.iter() {
                let slot = 2 * CONTAINER_WIDTH_UNIT_SLOTS - (entry >> 32) as usize;
                rows[slot / CONTAINER_WIDTH_UNIT_SLOTS][slot % CONTAINER_WIDTH_UNIT_SLOTS] =
                    entry as u32;
            }
        }
        [rows[0].as_slice(), rows[1].as_slice()].serialize(serializer)
    }
}

/// A stable ordering key assigned before CSS serialization.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct OrderKey {
    layer: u16,
    variant: u16,
    width_order: u64,
    container_width_order: ContainerWidthOrder,
    utility: u16,
    modifier: u16,
    tie_breaker: u64,
}

impl Default for OrderKey {
    fn default() -> Self {
        Self::new(0, 0, 0, 0)
    }
}

impl OrderKey {
    /// Creates an ordering key from explicit semantic ordering components.
    #[must_use]
    pub const fn new(layer: u16, variant: u16, utility: u16, tie_breaker: u64) -> Self {
        Self {
            layer,
            variant,
            width_order: 0,
            container_width_order: CONTAINER_WIDTH_ORDER_ZERO,
            utility,
            modifier: 0,
            tie_breaker,
        }
    }

    /// Returns the layer ordering component.
    #[must_use]
    pub const fn layer(&self) -> u16 {
        self.layer
    }

    /// Returns the variant ordering component.
    #[must_use]
    pub const fn variant(&self) -> u16 {
        self.variant
    }

    /// Returns the responsive-width interval ordering component.
    #[must_use]
    pub const fn width_order(&self) -> u64 {
        self.width_order
    }

    /// Returns a copy with an explicit responsive-width interval ordering component.
    #[must_use]
    pub const fn with_width_order(mut self, width_order: u64) -> Self {
        self.width_order = width_order;
        self
    }

    /// Returns a copy with an explicit container-width ordering component.
    #[must_use]
    pub fn with_container_width_order(
        mut self,
        container_width_order: ContainerWidthOrder,
    ) -> Self {
        self.container_width_order = container_width_order;
        self
    }

    /// Returns the utility ordering component.
    #[must_use]
    pub const fn utility(&self) -> u16 {
        self.utility
    }

    /// Returns the modifier ordering component.
    #[must_use]
    pub const fn modifier(&self) -> u16 {
        self.modifier
    }

    /// Returns a copy with an explicit modifier ordering component.
    #[must_use]
    pub const fn with_modifier(mut self, modifier: u16) -> Self {
        self.modifier = modifier;
        self
    }

    /// Returns the deterministic tie-breaker component.
    #[must_use]
    pub const fn tie_breaker(&self) -> u64 {
        self.tie_breaker
    }

    /// Converts this legacy compact key into the wide vNext ordering model.
    #[must_use]
    pub fn rule_order(self) -> RuleOrderKey {
        RuleOrderKey {
            layer: self.layer,
            variant_order: self.variant as u32,
            width_order: self.width_order,
            container_width_order: self.container_width_order,
            utility_order: self.utility as u32,
            modifier_order: self.modifier,
            candidate_tiebreaker: self.tie_breaker,
        }
    }
}

/// Wide semantic ordering key used by vNext introspection and serializers.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct RuleOrderKey {
    /// Cascade layer order.
    pub layer: u16,
    /// Variant order.
    pub variant_order: u32,
    /// Responsive-width interval order.
    pub width_order: u64,
    /// Container-query width constraint order.
    pub container_width_order: ContainerWidthOrder,
    /// Utility order.
    pub utility_order: u32,
    /// Modifier order.
    pub modifier_order: u16,
    /// Stable candidate tie-breaker.
    pub candidate_tiebreaker: u64,
}

impl Default for RuleOrderKey {
    fn default() -> Self {
        Self::new(0, 0, 0, 0, 0)
    }
}

impl RuleOrderKey {
    /// Creates a wide semantic ordering key.
    #[must_use]
    pub const fn new(
        layer: u16,
        variant_order: u32,
        utility_order: u32,
        modifier_order: u16,
        candidate_tiebreaker: u64,
    ) -> Self {
        Self {
            layer,
            variant_order,
            width_order: 0,
            container_width_order: CONTAINER_WIDTH_ORDER_ZERO,
            utility_order,
            modifier_order,
            candidate_tiebreaker,
        }
    }

    /// Returns a copy with an explicit responsive-width interval ordering component.
    #[must_use]
    pub const fn with_width_order(mut self, width_order: u64) -> Self {
        self.width_order = width_order;
        self
    }

    /// Returns a copy with an explicit container-width ordering component.
    #[must_use]
    pub fn with_container_width_order(
        mut self,
        container_width_order: ContainerWidthOrder,
    ) -> Self {
        self.container_width_order = container_width_order;
        self
    }

    /// Converts this key to the compact CSS IR key when all ranks fit in `u16`.
    #[must_use]
    pub fn compact(self) -> Option<OrderKey> {
        if self.variant_order > u16::MAX as u32 || self.utility_order > u16::MAX as u32 {
            return None;
        }
        Some(OrderKey {
            layer: self.layer,
            variant: self.variant_order as u16,
            width_order: self.width_order,
            container_width_order: self.container_width_order,
            utility: self.utility_order as u16,
            modifier: self.modifier_order,
            tie_breaker: self.candidate_tiebreaker,
        })
    }
}

/// A custom-property dependency used by a CSS declaration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CssDependency {
    /// Referenced custom-property name, including its leading `--`.
    pub name: String,
}

impl CssDependency {
    /// Creates a dependency reference for a custom property.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }
}

/// One CSS declaration in a style rule.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CssDeclaration {
    property: String,
    value: String,
    important: bool,
    dependencies: Vec<CssDependency>,
}

impl CssDeclaration {
    /// Creates a declaration from a property and value.
    #[must_use]
    pub fn new(property: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            property: property.into(),
            value: value.into(),
            important: false,
            dependencies: Vec::new(),
        }
    }

    /// Marks or unmarks the declaration as important.
    #[must_use]
    pub fn with_important(mut self, important: bool) -> Self {
        self.important = important;
        self
    }

    /// Adds a custom-property dependency to this declaration.
    #[must_use]
    pub fn with_dependency(mut self, dependency: impl Into<String>) -> Self {
        self.dependencies.push(CssDependency::new(dependency));
        self
    }

    /// Returns the declaration property.
    #[must_use]
    pub fn property(&self) -> &str {
        &self.property
    }

    /// Returns the declaration value.
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Returns whether the declaration is marked important.
    #[must_use]
    pub const fn is_important(&self) -> bool {
        self.important
    }

    /// Returns custom-property dependencies in declaration order.
    #[must_use]
    pub fn dependencies(&self) -> &[CssDependency] {
        &self.dependencies
    }

    /// Returns browser-sensitive features used by this declaration.
    #[must_use]
    pub fn required_features(&self) -> Vec<CssFeature> {
        declaration_features(&self.property, &self.value)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum RuleKind {
    Style { selector: String, declarations: Vec<CssDeclaration> },
    AtRule { name: String, prelude: String, children: Vec<CssRule> },
}

/// A CSS rule with an explicit ordering key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CssRule {
    order: OrderKey,
    stacked_variant_order: Vec<u16>,
    varianted: bool,
    kind: RuleKind,
}

impl CssRule {
    /// Creates a style rule.
    #[must_use]
    pub fn style(
        order: OrderKey,
        selector: impl Into<String>,
        declarations: Vec<CssDeclaration>,
    ) -> Self {
        Self {
            order,
            stacked_variant_order: Vec::new(),
            varianted: false,
            kind: RuleKind::Style { selector: selector.into(), declarations },
        }
    }

    /// Creates an at-rule containing nested rules.
    #[must_use]
    pub fn at_rule(
        order: OrderKey,
        name: impl Into<String>,
        prelude: impl Into<String>,
        children: Vec<Self>,
    ) -> Self {
        Self {
            order,
            stacked_variant_order: Vec::new(),
            varianted: false,
            kind: RuleKind::AtRule { name: name.into(), prelude: prelude.into(), children },
        }
    }

    /// Returns this rule's compact ordering key. Use [Self::compare_order] for cascade sorting.
    #[must_use]
    pub fn order(&self) -> OrderKey {
        self.order.clone()
    }

    /// Sets the remaining variant ranks, highest first, after the compact key's primary rank.
    #[must_use]
    pub fn with_stacked_variant_order(mut self, ranks: Vec<u16>) -> Self {
        self.stacked_variant_order = ranks;
        self
    }

    /// Records whether this rule was generated in an explicit variant context.
    ///
    /// This semantic marker is independent of the numeric variant rank: custom variants may
    /// legitimately use rank zero, but they still must serialize after the unvarianted body.
    #[must_use]
    pub fn with_variant_context(mut self, varianted: bool) -> Self {
        self.varianted = varianted;
        self
    }

    /// Returns whether this rule was generated in an explicit variant context.
    #[must_use]
    pub const fn has_variant_context(&self) -> bool {
        self.varianted
    }

    /// Reorders a composed rule to its authored composition index while preserving its
    /// layer, variant, responsive-width, and container-width ordering context.
    pub fn set_composition_order(&mut self, index: u64) {
        self.order.utility = 0;
        self.order.modifier = 0;
        self.order.tie_breaker = index;
    }

    /// Compares cascade ordering, including the extra ranks of stacked variants.
    #[must_use]
    pub fn compare_order(&self, other: &Self) -> Ordering {
        let a = &self.order;
        let b = &other.order;
        self.compare_variant_order(other).then_with(|| {
            (a.utility, a.modifier, a.tie_breaker).cmp(&(b.utility, b.modifier, b.tie_breaker))
        })
    }

    /// Compares layer and variant cascade context, allowing callers to keep declaration order
    /// within the same context.
    #[must_use]
    pub fn compare_variant_order(&self, other: &Self) -> Ordering {
        let a = &self.order;
        let b = &other.order;
        (a.layer, a.variant, a.width_order, &a.container_width_order)
            .cmp(&(b.layer, b.variant, b.width_order, &b.container_width_order))
            // A varianted rule whose rank is zero ties with the unvarianted body
            // on every numeric component; the semantic context breaks the tie so
            // the varianted rule still serializes after the body.
            .then_with(|| self.varianted.cmp(&other.varianted))
            .then_with(|| self.stacked_variant_order.len().cmp(&other.stacked_variant_order.len()))
            // For equally deep stacks, higher secondary ranks precede lower
            // ones, so md:focus comes before md:hover regardless of the hash.
            .then_with(|| other.stacked_variant_order.cmp(&self.stacked_variant_order))
    }

    /// Returns the style selector when this is a style rule.
    #[must_use]
    pub fn selector(&self) -> Option<&str> {
        match &self.kind {
            RuleKind::Style { selector, .. } => Some(selector),
            RuleKind::AtRule { .. } => None,
        }
    }

    /// Returns the declarations when this is a style rule.
    #[must_use]
    pub fn declarations(&self) -> Option<&[CssDeclaration]> {
        match &self.kind {
            RuleKind::Style { declarations, .. } => Some(declarations),
            RuleKind::AtRule { .. } => None,
        }
    }

    /// Returns the at-rule prelude when this is an at-rule.
    #[must_use]
    pub fn prelude(&self) -> Option<&str> {
        match &self.kind {
            RuleKind::Style { .. } => None,
            RuleKind::AtRule { prelude, .. } => Some(prelude),
        }
    }

    /// Returns the at-rule name when this is an at-rule.
    #[must_use]
    pub fn at_rule_name(&self) -> Option<&str> {
        match &self.kind {
            RuleKind::Style { .. } => None,
            RuleKind::AtRule { name, .. } => Some(name),
        }
    }

    /// Returns nested rules when this is an at-rule.
    #[must_use]
    pub fn children(&self) -> Option<&[CssRule]> {
        match &self.kind {
            RuleKind::Style { .. } => None,
            RuleKind::AtRule { children, .. } => Some(children),
        }
    }

    /// Returns browser-sensitive features used by this rule and its descendants.
    #[must_use]
    pub fn required_features(&self) -> Vec<CssFeature> {
        let mut features = Vec::new();
        match &self.kind {
            RuleKind::Style { declarations, .. } => {
                for declaration in declarations {
                    features.extend(declaration.required_features());
                }
            }
            RuleKind::AtRule { name, prelude, children } => {
                if name.eq_ignore_ascii_case("layer") {
                    features.push(CssFeature::CascadeLayers);
                }
                let prelude = prelude.to_ascii_lowercase();
                if name.eq_ignore_ascii_case("supports") {
                    let mut input = cssparser::ParserInput::new(&prelude);
                    supports_features(
                        &mut cssparser::Parser::new(&mut input),
                        0,
                        true,
                        &mut features,
                    );
                } else {
                    features.extend(scanned_value_features(&prelude));
                }
                for child in children {
                    features.extend(child.required_features());
                }
            }
        }
        features.sort_unstable();
        features.dedup();
        features
    }

    /// Analyzes this rule and its descendants against a browser target.
    #[must_use]
    pub fn browser_support(&self, target: BrowserTarget) -> BrowserSupportReport {
        let required = self.required_features();
        let unsupported =
            required.iter().copied().filter(|feature| !target.supports(*feature)).collect();
        BrowserSupportReport { target, required, unsupported }
    }

    /// Creates a copy of a style rule with a new selector.
    #[must_use]
    pub fn with_selector(&self, selector: impl Into<String>) -> Option<Self> {
        match &self.kind {
            RuleKind::Style { declarations, .. } => Some(
                Self::style(self.order.clone(), selector, declarations.clone())
                    .with_stacked_variant_order(self.stacked_variant_order.clone())
                    .with_variant_context(self.varianted),
            ),
            RuleKind::AtRule { .. } => None,
        }
    }

    /// Creates a copy with a different explicit ordering key.
    #[must_use]
    pub fn with_order(&self, order: OrderKey) -> Self {
        Self {
            order,
            stacked_variant_order: self.stacked_variant_order.clone(),
            varianted: self.varianted,
            kind: self.kind.clone(),
        }
    }

    /// Returns a copy with every declaration marked important or unimportant.
    #[must_use]
    pub fn with_important(&self, important: bool) -> Self {
        Self {
            order: self.order.clone(),
            stacked_variant_order: self.stacked_variant_order.clone(),
            varianted: self.varianted,
            kind: map_important(&self.kind, important),
        }
    }

    /// Transforms or removes the immediate children of an at-rule, preserving its ordering.
    #[must_use]
    pub fn filter_map_children(mut self, mapper: impl FnMut(Self) -> Option<Self>) -> Self {
        if let RuleKind::AtRule { children, .. } = &mut self.kind {
            *children = std::mem::take(children).into_iter().filter_map(mapper).collect();
        }
        self
    }

    /// Maps every nested style selector while preserving the rule structure.
    #[must_use]
    pub fn map_selectors<F>(&self, mut mapper: F) -> Self
    where
        F: FnMut(&str) -> String,
    {
        Self {
            order: self.order.clone(),
            stacked_variant_order: self.stacked_variant_order.clone(),
            varianted: self.varianted,
            kind: map_rule_kind(&self.kind, &mut mapper),
        }
    }
}

/// A collection of CSS rules that serializes in deterministic order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CssDocument {
    rules: Vec<CssRule>,
}

impl CssDocument {
    /// Creates an empty CSS document.
    #[must_use]
    pub const fn new() -> Self {
        Self { rules: Vec::new() }
    }

    /// Adds a rule to the document.
    pub fn push(&mut self, rule: CssRule) {
        self.rules.push(rule);
    }

    /// Returns the rules in insertion order.
    #[must_use]
    pub fn rules(&self) -> &[CssRule] {
        &self.rules
    }

    /// Returns whether the document has no rules.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Returns browser-sensitive features used by the document.
    #[must_use]
    pub fn required_features(&self) -> Vec<CssFeature> {
        let mut features =
            self.rules.iter().flat_map(CssRule::required_features).collect::<Vec<_>>();
        features.sort_unstable();
        features.dedup();
        features
    }

    /// Analyzes the document against a deterministic browser target.
    #[must_use]
    pub fn browser_support(&self, target: BrowserTarget) -> BrowserSupportReport {
        let required = self.required_features();
        let unsupported =
            required.iter().copied().filter(|feature| !target.supports(*feature)).collect();
        BrowserSupportReport { target, required, unsupported }
    }

    /// Serializes the document using deterministic ordering.
    #[must_use]
    pub fn to_css(&self, mode: CssSerializationMode) -> String {
        render_rules(&self.rules, mode, 0)
    }

    /// Serializes borrowed rules in deterministic order, optionally scoping style selectors.
    ///
    /// An unscoped serialization reads the rule tree directly. If a scope is provided,
    /// selectors are transformed before sorting in the same way as [`Self::scoped`].
    #[must_use]
    pub fn serialize_rules<'a>(
        rules: impl IntoIterator<Item = &'a CssRule>,
        mode: CssSerializationMode,
        scope: Option<&str>,
    ) -> String {
        if let Some(scope) = scope {
            let scoped = rules.into_iter().map(|rule| scope_rule(rule, scope)).collect::<Vec<_>>();
            render_rules(&scoped, mode, 0)
        } else {
            render_rules(rules, mode, 0)
        }
    }

    /// Serializes top-level rules in the order supplied by the caller.
    /// Nested rules retain their normal canonical order.
    #[must_use]
    pub fn serialize_rules_in_order<'a>(
        rules: impl IntoIterator<Item = &'a CssRule>,
        mode: CssSerializationMode,
        scope: Option<&str>,
    ) -> String {
        let separator = if mode == CssSerializationMode::Pretty { "\n" } else { "" };
        rules
            .into_iter()
            .map(|rule| match scope {
                Some(scope) => render_rule(&scope_rule(rule, scope), mode, 0),
                None => render_rule(rule, mode, 0),
            })
            .collect::<Vec<_>>()
            .join(separator)
    }

    /// Returns a copy with every style selector scoped under `scope`.
    ///
    /// Scoping prefixes each complex selector in a selector list with the scope as a
    /// descendant ancestor (`.flex` becomes `<scope> .flex`), so rules only match inside
    /// the scoped subtree. Document-level selectors are folded onto the scope itself
    /// because the scope element is the document root of the scoped subtree: `:root`,
    /// `html` and `body` all become `<scope>`, and selectors combining them drop their
    /// document-level part. `@keyframes` subtrees are left untouched: keyframe names are
    /// global by specification and their `from`/`to`/percentage selectors must not be
    /// rewritten.
    #[must_use]
    pub fn scoped(&self, scope: &str) -> Self {
        Self { rules: self.rules.iter().map(|rule| scope_rule(rule, scope)).collect() }
    }
}

fn scope_rule(rule: &CssRule, scope: &str) -> CssRule {
    match (rule.at_rule_name(), rule.children()) {
        (Some(name), Some(_))
            if ["keyframes", "-webkit-keyframes", "-moz-keyframes"]
                .iter()
                .any(|keyword| name.trim_start_matches('@').eq_ignore_ascii_case(keyword)) =>
        {
            rule.clone()
        }
        (Some(_), Some(children)) => CssRule::at_rule(
            rule.order(),
            rule.at_rule_name().unwrap_or_default(),
            rule.prelude().unwrap_or_default(),
            children.iter().map(|child| scope_rule(child, scope)).collect(),
        )
        .with_stacked_variant_order(rule.stacked_variant_order.clone())
        .with_variant_context(rule.varianted),
        _ => match rule.selector() {
            Some(selector) => rule
                .with_selector(scope_selector_list(scope, selector))
                .unwrap_or_else(|| rule.clone()),
            None => rule.clone(),
        },
    }
}

/// Scopes one comma-separated selector list. Commas nested inside functional
/// pseudo-classes (`:is()`, `:where()`, `:not()`) or attribute selectors do not split
/// the list, so `.a:is(.x, .y)` is rewritten as one selector.
/// When `scope` is also a list, each selector is rewritten under each scope.
#[must_use]
pub fn scope_selector_list(scope: &str, selector: &str) -> String {
    let scopes = split_selector_list(scope);
    let selectors = split_selector_list(selector);
    let mut combined = Vec::new();
    for scope_part in &scopes {
        for selector_part in &selectors {
            combined.push(scope_complex_selector(scope_part, selector_part));
        }
    }
    combined.join(", ")
}

// Yield unescaped characters outside CSS strings and nested selector functions.
// Treat the optional whitespace after a hex escape as part of the escape.
fn selector_top_level(selector: &str) -> impl Iterator<Item = (usize, char)> + '_ {
    let mut chars = selector.char_indices().peekable();
    let mut depth = 0_u32;
    let mut quote = None;
    std::iter::from_fn(move || {
        while let Some((offset, character)) = chars.next() {
            if character == '\\' {
                if chars.peek().is_some_and(|(_, next)| next.is_ascii_hexdigit()) {
                    for _ in 0..6 {
                        if !chars.peek().is_some_and(|(_, next)| next.is_ascii_hexdigit()) {
                            break;
                        }
                        chars.next();
                    }
                    if chars.peek().is_some_and(|(_, next)| is_css_whitespace(*next))
                        && chars.next().is_some_and(|(_, next)| next == '\r')
                        && chars.peek().is_some_and(|(_, next)| *next == '\n')
                    {
                        chars.next();
                    }
                } else {
                    chars.next();
                }
                continue;
            }
            if let Some(active) = quote {
                if active == character {
                    quote = None;
                }
                continue;
            }
            if character == '/' && chars.peek().is_some_and(|(_, next)| *next == '*') {
                chars.next();
                while let Some((_, next)) = chars.next() {
                    if next == '*' && chars.peek().is_some_and(|(_, next)| *next == '/') {
                        chars.next();
                        break;
                    }
                }
                continue;
            }
            match character {
                '"' | '\'' => quote = Some(character),
                '(' | '[' => depth += 1,
                ')' | ']' => depth = depth.saturating_sub(1),
                _ if depth == 0 => return Some((offset, character)),
                _ => {}
            }
        }
        None
    })
}

fn trim_selector(selector: &str) -> &str {
    let selector = selector.trim_start_matches(is_css_whitespace);
    // Trim only a contiguous run of unescaped whitespace at the end.
    // Whitespace ending an escape belongs to the selector.
    if !selector.ends_with(is_css_whitespace) {
        return selector;
    }
    let mut whitespace_start = 0;
    let mut previous_end = 0;
    for (offset, character) in selector_top_level(selector) {
        if !is_css_whitespace(character) || previous_end != offset {
            whitespace_start = offset;
        }
        previous_end = offset + character.len_utf8();
        if !is_css_whitespace(character) {
            whitespace_start = previous_end;
        }
    }
    if previous_end == selector.len() {
        &selector[..whitespace_start]
    } else {
        selector
    }
}

fn split_selector_list(selector: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    for (offset, character) in selector_top_level(selector) {
        if character == ',' {
            parts.push(trim_selector(&selector[start..offset]));
            start = offset + 1;
        }
    }
    parts.push(trim_selector(&selector[start..]));
    parts.into_iter().filter(|part| !part.is_empty()).collect()
}

fn document_prefix(selector: &str) -> Option<usize> {
    [":root", "html", "body"].into_iter().find_map(|prefix| {
        let head = selector.get(..prefix.len())?;
        let after = &selector[prefix.len()..];
        (head.eq_ignore_ascii_case(prefix)
            && (after.starts_with("/*")
                || after.chars().next().is_none_or(|c| {
                    is_css_whitespace(c) || matches!(c, '.' | '#' | '[' | ':' | '>' | '+' | '~')
                })))
        .then_some(prefix.len())
    })
}

fn trim_leading_selector_trivia(mut selector: &str) -> &str {
    loop {
        selector = selector.trim_start_matches(is_css_whitespace);
        let Some(comment) = selector.strip_prefix("/*") else { return selector };
        let Some(end) = comment.find("*/") else { return selector };
        selector = &comment[end + 2..];
    }
}

fn scope_complex_selector(scope: &str, selector: &str) -> String {
    let original = trim_selector(selector);
    let mut rest = original;
    let mut scoped = scope.to_owned();
    while let Some(prefix_len) = document_prefix(rest) {
        let compound = &rest[prefix_len..];
        let end = selector_top_level(compound)
            .find(|(_, c)| is_css_whitespace(*c) || matches!(c, '>' | '+' | '~'))
            .map_or(compound.len(), |(offset, _)| offset);
        scoped.push_str(&compound[..end]);
        rest = compound[end..].trim_start_matches(is_css_whitespace);
        let next = trim_leading_selector_trivia(rest);
        if next.starts_with(['+', '~']) {
            // A document element's sibling is outside its subtree. Preserve the original
            // selector specificity without making the scoped selector match anything.
            return format!("{scope} :is({original}):not(*)");
        }
        if let Some(child) = next.strip_prefix('>') {
            let child = trim_leading_selector_trivia(child);
            if document_prefix(child).is_some() {
                rest = child;
            } else {
                break;
            }
        } else if document_prefix(next).is_some() {
            rest = next;
        }
    }
    if !rest.is_empty() {
        scoped.push(' ');
        scoped.push_str(rest);
    }
    scoped
}

fn is_css_whitespace(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\r' | '\u{000c}')
}

/// Checks balance and rejects tokens that cannot safely be embedded in a CSS fragment.
/// Callers still validate the grammar of the specific CSS context.
#[must_use]
pub fn is_safe_css_fragment(value: &str) -> bool {
    if value.as_bytes().windows(7).any(|bytes| bytes.eq_ignore_ascii_case(b"</style")) {
        return false;
    }
    let mut closing = Vec::new();
    let mut quote = None;
    let mut escaped = false;
    for (offset, character) in value.char_indices() {
        if character.is_control()
            && character != '\t'
            && !(quote.is_none() && is_css_whitespace(character))
        {
            return false;
        }
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if let Some(active_quote) = quote {
            if character == active_quote {
                quote = None;
            }
            continue;
        }
        if value[offset..].starts_with("/*") || value[offset..].starts_with("*/") {
            return false;
        }
        match character {
            '\'' | '"' => quote = Some(character),
            ';' | '{' | '}' => return false,
            '(' => closing.push(')'),
            '[' => closing.push(']'),
            ')' | ']' if closing.pop() != Some(character) => return false,
            _ => {}
        }
    }
    !escaped && quote.is_none() && closing.is_empty()
}

/// Checks the inside of an attribute selector for one name and optional matcher and value.
///
/// Numeric and dimension values are quoted in the returned normalization because they are
/// accepted by the parser for validation but are not valid unquoted CSS attribute values.
#[must_use]
pub fn normalize_attribute_selector_body(value: &str) -> Option<std::borrow::Cow<'_, str>> {
    use cssparser::Token;

    if !is_safe_css_fragment(value) {
        return None;
    }
    let mut input = cssparser::ParserInput::new(value);
    let mut parser = cssparser::Parser::new(&mut input);

    fn next_token<'i>(
        parser: &mut cssparser::Parser<'i, '_>,
    ) -> Result<(usize, usize, Token<'i>), cssparser::BasicParseError<'i>> {
        parser.skip_whitespace();
        let start = parser.position().byte_index();
        let token = parser.next()?.clone();
        Ok((start, parser.position().byte_index(), token))
    }

    let Ok((_, mut previous_end, first)) = next_token(&mut parser) else {
        return None;
    };
    let name_valid = match first {
        Token::Ident(_) => {
            let state = parser.state();
            match next_token(&mut parser) {
                Ok((start, end, Token::Delim('|'))) if start == previous_end => {
                    previous_end = end;
                    matches!(next_token(&mut parser), Ok((start, _, Token::Ident(_))) if start == previous_end)
                }
                _ => {
                    parser.reset(&state);
                    true
                }
            }
        }
        Token::Delim('|') => {
            matches!(next_token(&mut parser), Ok((start, _, Token::Ident(_))) if start == previous_end)
        }
        Token::Delim('*') => match next_token(&mut parser) {
            Ok((start, end, Token::Delim('|'))) if start == previous_end => {
                previous_end = end;
                matches!(next_token(&mut parser), Ok((start, _, Token::Ident(_))) if start == previous_end)
            }
            _ => false,
        },
        _ => false,
    };
    if !name_valid {
        return None;
    }
    if parser.is_exhausted() {
        return Some(std::borrow::Cow::Borrowed(value));
    }
    if !matches!(
        next_token(&mut parser),
        Ok((
            _,
            _,
            Token::Delim('=')
                | Token::IncludeMatch
                | Token::DashMatch
                | Token::PrefixMatch
                | Token::SuffixMatch
                | Token::SubstringMatch
        ))
    ) {
        return None;
    }
    let Ok((value_start, value_end, value_token)) = next_token(&mut parser) else {
        return None;
    };
    if !matches!(
        value_token,
        Token::Ident(_) | Token::QuotedString(_) | Token::Number { .. } | Token::Dimension { .. }
    ) {
        return None;
    }
    let valid = if parser.is_exhausted() {
        true
    } else {
        matches!(parser.next(), Ok(Token::Ident(flag)) if flag.eq_ignore_ascii_case("i") || flag.eq_ignore_ascii_case("s"))
            && parser.is_exhausted()
    };
    if !valid {
        return None;
    }
    if matches!(value_token, Token::Number { .. } | Token::Dimension { .. }) {
        return Some(std::borrow::Cow::Owned(format!(
            "{}\"{}\"{}",
            &value[..value_start],
            &value[value_start..value_end],
            &value[value_end..]
        )));
    }
    Some(std::borrow::Cow::Borrowed(value))
}

/// Checks the inside of an attribute selector for one name and optional matcher and value.
#[must_use]
pub fn is_attribute_selector_body(value: &str) -> bool {
    normalize_attribute_selector_body(value).is_some()
}

/// Returns whether `value` is exactly one CSS attribute name.
#[must_use]
pub fn is_attribute_name(value: &str) -> bool {
    if value.trim_matches(is_css_whitespace) != value || !is_safe_css_fragment(value) {
        return false;
    }
    let mut input = cssparser::ParserInput::new(value);
    let mut parser = cssparser::Parser::new(&mut input);
    parser.expect_ident().is_ok() && parser.is_exhausted()
}

fn declaration_features(property: &str, value: &str) -> Vec<CssFeature> {
    let lower_property = property.to_ascii_lowercase();
    let lower_value = value.to_ascii_lowercase();
    let unprefixed_property = if lower_property.starts_with('-') {
        ["-webkit-", "-moz-", "-ms-", "-o-"]
            .into_iter()
            .find_map(|prefix| lower_property.strip_prefix(prefix))
            .unwrap_or(&lower_property)
    } else {
        &lower_property
    };
    let mut features = Vec::new();
    if lower_property == "content-visibility" {
        features.push(CssFeature::ContentVisibility);
    }
    if lower_property == "field-sizing" {
        features.push(CssFeature::FieldSizing);
    }
    if unprefixed_property == "backdrop-filter" {
        features.push(CssFeature::BackdropFilter);
    }
    if unprefixed_property.starts_with("mask-") || unprefixed_property == "mask" {
        features.push(CssFeature::Masking);
    }
    if lower_property == "forced-color-adjust" {
        features.push(CssFeature::ForcedColorAdjust);
    }
    features.extend(scanned_value_features(&lower_value));
    features.sort_unstable();
    features.dedup();
    features
}

fn supports_features(
    parser: &mut cssparser::Parser<'_, '_>,
    depth: usize,
    positive: bool,
    features: &mut Vec<CssFeature>,
) {
    use cssparser::Token;

    if depth >= 128 {
        // Consume the nested input without growing the Rust stack further.
        while parser.next().is_ok() {}
        return;
    }

    let mut negate_next = false;
    while parser.try_parse(|parser| parser.expect_ident_matching("not")).is_ok() {
        negate_next = !negate_next;
    }

    let property = parser.try_parse(|parser| {
        let property = parser.expect_ident_cloned()?;
        parser.expect_colon()?;
        Ok::<_, cssparser::BasicParseError<'_>>(property)
    });
    if let Ok(property) = property {
        let value_start = parser.position();
        while parser.next().is_ok() {}
        if positive ^ std::mem::take(&mut negate_next) {
            features.extend(declaration_features(&property, parser.slice_from(value_start)));
        }
        return;
    }

    while let Ok(token) = parser.next() {
        if matches!(token, Token::Ident(name) if name.eq_ignore_ascii_case("not")) {
            negate_next = !negate_next;
            continue;
        }
        // An arbitrary variant can spell `not(...)` without whitespace, which
        // CSS tokenization reports as a function rather than an identifier.
        let negated_block =
            matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("not"));
        if negated_block || matches!(token, Token::ParenthesisBlock) {
            let nested_positive = positive ^ std::mem::take(&mut negate_next) ^ negated_block;
            let _ = parser.parse_nested_block(|nested| {
                supports_features(nested, depth + 1, nested_positive, features);
                Ok::<_, cssparser::ParseError<'_, ()>>(())
            });
        } else if matches!(token, Token::Function(_)) {
            let function_positive = positive ^ std::mem::take(&mut negate_next);
            if function_positive {
                let _ = parser.parse_nested_block(|nested| {
                    let start = nested.position();
                    while nested.next().is_ok() {}
                    features.extend(scanned_value_features(nested.slice_from(start)));
                    Ok::<_, cssparser::ParseError<'_, ()>>(())
                });
            } else {
                let _ = parser.parse_nested_block(|nested| {
                    while nested.next().is_ok() {}
                    Ok::<_, cssparser::ParseError<'_, ()>>(())
                });
            }
        }
    }
}

fn scanned_value_features(value: &str) -> Vec<CssFeature> {
    let value_scan = scan_css_value(value);
    let mut features = value_scan.functions.into_iter().flatten().collect::<Vec<_>>();
    if value_scan.container_units {
        features.push(CssFeature::ContainerUnits);
    }
    if value_scan.viewport_unit_variants {
        features.push(CssFeature::ViewportUnitVariants);
    }
    if value_scan.calc_keywords {
        features.push(CssFeature::CalcKeywords);
    }
    features
}

#[derive(Clone, Copy, Default)]
struct CssValueFeatureScan {
    container_units: bool,
    viewport_unit_variants: bool,
    calc_keywords: bool,
    functions: [Option<CssFeature>; 4],
}

fn scan_css_value(mut value: &str) -> CssValueFeatureScan {
    use cssparser::Token;
    let mut scan = CssValueFeatureScan::default();
    let mut depth = 0_usize;
    let mut outer_math = None;
    let mut env_name_depth = None;

    // A parser skips the body of a block on its next read. Restart immediately
    // after each opening token instead. Each byte is consumed once, regardless
    // of nesting depth, and strings, comments and URLs still use CSS tokenization.
    loop {
        let mut input = cssparser::ParserInput::new(value);
        let mut parser = cssparser::Parser::new(&mut input);
        loop {
            let Ok(token) = parser.next() else { return scan };
            match token {
                Token::Dimension { unit, .. } => {
                    scan.container_units |=
                        matches!(unit.as_ref(), "cqw" | "cqh" | "cqi" | "cqb" | "cqmin" | "cqmax");
                    scan.viewport_unit_variants |= matches!(
                        unit.as_ref(),
                        "svw"
                            | "svh"
                            | "svb"
                            | "svi"
                            | "svmax"
                            | "svmin"
                            | "lvw"
                            | "lvh"
                            | "lvb"
                            | "lvi"
                            | "lvmax"
                            | "lvmin"
                            | "dvw"
                            | "dvh"
                            | "dvb"
                            | "dvi"
                            | "dvmax"
                            | "dvmin"
                            | "vb"
                            | "vi"
                    );
                }
                Token::Ident(ident) => {
                    scan.calc_keywords |= outer_math.is_some()
                        && env_name_depth.is_none()
                        && matches!(ident.as_ref(), "infinity" | "-infinity" | "pi" | "e" | "nan");
                }
                Token::Comma if env_name_depth == Some(depth) => env_name_depth = None,
                Token::Function(_)
                | Token::ParenthesisBlock
                | Token::SquareBracketBlock
                | Token::CurlyBracketBlock => {
                    depth += 1;
                    if let Token::Function(name) = token {
                        match name.as_ref() {
                            "color-mix" => scan.functions[0] = Some(CssFeature::ColorMix),
                            "light-dark" => scan.functions[1] = Some(CssFeature::LightDark),
                            "oklch" => scan.functions[2] = Some(CssFeature::Oklch),
                            "backdrop-filter" => {
                                scan.functions[3] = Some(CssFeature::BackdropFilter)
                            }
                            // The name and optional indices precede the first comma.
                            // The fallback after it can supply part of the math expression.
                            "env" if env_name_depth.is_none() => env_name_depth = Some(depth),
                            "calc" | "min" | "max" | "clamp" | "round" | "mod" | "rem" | "sin"
                            | "cos" | "tan" | "asin" | "acos" | "atan" | "atan2" | "pow"
                            | "sqrt" | "hypot" | "log" | "exp" | "abs" | "sign"
                                if outer_math.is_none() =>
                            {
                                outer_math = Some(depth);
                            }
                            _ => {}
                        }
                    }
                    value = &value[parser.position().byte_index()..];
                    break;
                }
                Token::CloseParenthesis | Token::CloseSquareBracket | Token::CloseCurlyBracket => {
                    if env_name_depth == Some(depth) {
                        env_name_depth = None;
                    }
                    if outer_math == Some(depth) {
                        outer_math = None;
                    }
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
        }
    }
}

fn map_rule_kind<F>(kind: &RuleKind, mapper: &mut F) -> RuleKind
where
    F: FnMut(&str) -> String,
{
    match kind {
        RuleKind::Style { selector, declarations } => {
            RuleKind::Style { selector: mapper(selector), declarations: declarations.clone() }
        }
        RuleKind::AtRule { name, prelude, children } => RuleKind::AtRule {
            name: name.clone(),
            prelude: prelude.clone(),
            children: children
                .iter()
                .map(|child| CssRule {
                    order: child.order.clone(),
                    stacked_variant_order: child.stacked_variant_order.clone(),
                    varianted: child.varianted,
                    kind: map_rule_kind(&child.kind, mapper),
                })
                .collect(),
        },
    }
}

fn map_important(kind: &RuleKind, important: bool) -> RuleKind {
    match kind {
        RuleKind::Style { selector, declarations } => RuleKind::Style {
            selector: selector.clone(),
            declarations: declarations
                .iter()
                .cloned()
                .map(|declaration| declaration.with_important(important))
                .collect(),
        },
        RuleKind::AtRule { name, prelude, children } => RuleKind::AtRule {
            name: name.clone(),
            prelude: prelude.clone(),
            children: children.iter().map(|child| child.with_important(important)).collect(),
        },
    }
}

fn render_rules<'a>(
    rules: impl IntoIterator<Item = &'a CssRule>,
    mode: CssSerializationMode,
    indent: usize,
) -> String {
    let mut ordered =
        rules.into_iter().map(|rule| (rule, std::cell::OnceCell::new())).collect::<Vec<_>>();
    ordered.sort_by(|(left, left_css), (right, right_css)| {
        left.compare_order(right).then_with(|| {
            left_css
                .get_or_init(|| render_rule(left, mode, indent))
                .cmp(right_css.get_or_init(|| render_rule(right, mode, indent)))
        })
    });

    let separator = match mode {
        CssSerializationMode::Pretty => "\n",
        CssSerializationMode::Minified => "",
    };

    ordered
        .into_iter()
        .map(|(rule, css)| css.into_inner().unwrap_or_else(|| render_rule(rule, mode, indent)))
        .collect::<Vec<_>>()
        .join(separator)
}

fn render_rule(rule: &CssRule, mode: CssSerializationMode, indent: usize) -> String {
    match &rule.kind {
        RuleKind::Style { selector, declarations } => {
            render_style_rule(selector, declarations, mode, indent)
        }
        RuleKind::AtRule { name, prelude, children } => {
            let prefix =
                if prelude.is_empty() { format!("@{name}") } else { format!("@{name} {prelude}") };
            let body = render_rules(children, mode, indent + 2);

            match mode {
                CssSerializationMode::Pretty => {
                    if body.is_empty() {
                        format!("{}{} {{}}", indentation(indent), prefix)
                    } else {
                        format!(
                            "{}{} {{\n{}\n{}}}",
                            indentation(indent),
                            prefix,
                            body,
                            indentation(indent)
                        )
                    }
                }
                CssSerializationMode::Minified => format!("{prefix}{{{body}}}"),
            }
        }
    }
}

fn render_style_rule(
    selector: &str,
    declarations: &[CssDeclaration],
    mode: CssSerializationMode,
    indent: usize,
) -> String {
    match mode {
        CssSerializationMode::Pretty => {
            let mut output = format!("{}{} {{", indentation(indent), selector);
            if declarations.is_empty() {
                output.push('}');
                return output;
            }

            output.push('\n');
            for declaration in declarations {
                output.push_str(&indentation(indent + 2));
                output.push_str(declaration.property());
                output.push_str(": ");
                output.push_str(declaration.value());
                if declaration.is_important() {
                    output.push_str(" !important");
                }
                output.push_str(";\n");
            }
            output.push_str(&indentation(indent));
            output.push('}');
            output
        }
        CssSerializationMode::Minified => {
            let mut output = format!("{selector}{{");
            for declaration in declarations {
                output.push_str(declaration.property());
                output.push(':');
                output.push_str(declaration.value());
                if declaration.is_important() {
                    output.push_str("!important");
                }
                output.push(';');
            }
            output.push('}');
            output
        }
    }
}

fn indentation(width: usize) -> String {
    " ".repeat(width)
}

#[cfg(test)]
mod tests {
    use super::{
        BrowserTarget, CssDeclaration, CssDocument, CssFeature, CssRule, CssSerializationMode,
        OrderKey, RuleOrderKey,
    };

    fn rule(order: OrderKey, selector: &str, property: &str, value: &str) -> CssRule {
        CssRule::style(order, selector, vec![CssDeclaration::new(property, value)])
    }

    #[test]
    fn serialization_is_independent_of_insertion_order() {
        let first = rule(OrderKey::new(0, 0, 2, 0), ".p-4", "padding", "1rem");
        let second = rule(OrderKey::new(0, 0, 1, 0), ".flex", "display", "flex");

        let mut left = CssDocument::new();
        left.push(first.clone());
        left.push(second.clone());

        let mut right = CssDocument::new();
        right.push(second);
        right.push(first);

        assert_eq!(
            left.to_css(CssSerializationMode::Minified),
            right.to_css(CssSerializationMode::Minified)
        );
        assert_eq!(
            left.to_css(CssSerializationMode::Minified),
            ".flex{display:flex;}.p-4{padding:1rem;}"
        );
    }

    #[test]
    fn container_order_serializes_as_two_flat_rows() {
        let order = super::ContainerWidthOrder::from_constraints([(false, 49, 17), (true, 50, 23)]);
        let json = serde_json::to_value(OrderKey::default().with_container_width_order(order))
            .expect("order serializes");
        assert_eq!(json["container_width_order"][0][49], 17);
        assert_eq!(json["container_width_order"][1][50], 23);
        assert_eq!(json["container_width_order"][0].as_array().unwrap().len(), 51);
    }

    #[test]
    fn sparse_container_order_matches_dense_comparison_and_keeps_tightest_bounds() {
        use super::{ContainerWidthOrder, CONTAINER_WIDTH_UNIT_SLOTS};

        assert!(std::mem::size_of::<OrderKey>() <= 48);
        let samples: &[&[(bool, usize, u32)]] = &[
            &[],
            &[(false, 0, 0)],
            &[(false, 0, 1)],
            &[(false, 1, 25)],
            &[(true, 0, 15)],
            &[(true, 50, 15)],
            &[(true, 50, 15), (false, 1, 25)],
            &[(false, 1, 25), (true, 50, 15), (false, 1, 10)],
            &[(false, 0, 1), (false, 50, 255), (true, 50, 30)],
            &[(false, 50, 255), (false, 0, 1), (true, 50, 30), (true, 50, 2)],
            &[(false, 50, 1), (true, 49, 30), (true, 50, 30)],
        ];
        let keys: Vec<_> = samples
            .iter()
            .map(|sample| {
                let mut dense = [[0; CONTAINER_WIDTH_UNIT_SLOTS]; 2];
                for &(upper, unit, rank) in *sample {
                    let raw = &mut dense[usize::from(upper)][unit];
                    *raw = (*raw).max(rank);
                }
                (ContainerWidthOrder::from_constraints(sample.iter().copied()), dense)
            })
            .collect();
        for (left, dense_left) in &keys {
            for (right, dense_right) in &keys {
                assert_eq!(left.cmp(right), dense_left.cmp(dense_right));
            }
        }
    }

    #[test]
    fn rank_zero_varianted_rule_serializes_after_the_unvarianted_body() {
        // The varianted rule has the lower utility rank, so it would sort
        // first on utility alone; its semantic variant context must win.
        let varianted = rule(OrderKey::new(0, 0, 0, 0), ".zero\\:p-4", "padding", "1rem")
            .with_variant_context(true);
        let plain = rule(OrderKey::new(0, 0, 9, 0), ".p-4", "padding", "2rem");

        assert_eq!(plain.compare_order(&varianted), std::cmp::Ordering::Less);
        assert_eq!(varianted.compare_order(&plain), std::cmp::Ordering::Greater);

        let mut document = CssDocument::new();
        document.push(varianted);
        document.push(plain);
        assert_eq!(
            document.to_css(CssSerializationMode::Minified),
            ".p-4{padding:2rem;}.zero\\:p-4{padding:1rem;}"
        );
    }

    #[test]
    fn pretty_serialization_supports_nested_at_rules_and_important_values() {
        let style = CssRule::style(
            OrderKey::default(),
            ".p-4",
            vec![CssDeclaration::new("padding", "1rem").with_important(true)],
        );
        let media =
            CssRule::at_rule(OrderKey::new(0, 1, 0, 0), "media", "(min-width: 768px)", vec![style]);
        let mut document = CssDocument::new();
        document.push(media);

        assert_eq!(
            document.to_css(CssSerializationMode::Pretty),
            "@media (min-width: 768px) {\n  .p-4 {\n    padding: 1rem !important;\n  }\n}"
        );
    }

    #[test]
    fn wide_order_keys_and_dependencies_round_trip() {
        let key = RuleOrderKey::new(1, 2, 3, 4, 5);
        assert_eq!(key.clone().compact().expect("ranks fit").rule_order(), key);
        let declaration =
            CssDeclaration::new("background", "var(--stops)").with_dependency("--stops");
        assert_eq!(declaration.dependencies()[0].name, "--stops");
    }

    #[test]
    fn safari_target_flags_forced_color_adjust() {
        let mut document = CssDocument::new();
        document.push(CssRule::style(
            OrderKey::default(),
            ".x",
            vec![CssDeclaration::new("forced-color-adjust", "none")],
        ));

        assert_eq!(
            document.browser_support(BrowserTarget::Safari15).unsupported,
            vec![CssFeature::ForcedColorAdjust]
        );
    }

    #[test]
    fn browser_support_analysis_is_recursive_and_deterministic() {
        let style = CssRule::style(
            OrderKey::default(),
            ".demo",
            vec![
                CssDeclaration::new("color", "color-mix(in srgb, red 50%, transparent)"),
                CssDeclaration::new("field-sizing", "content"),
            ],
        );
        let media = CssRule::at_rule(OrderKey::new(0, 1, 0, 0), "media", "print", vec![style]);
        let mut document = CssDocument::new();
        document.push(media);

        let report = document.browser_support(BrowserTarget::Safari15);
        assert_eq!(report.required, vec![CssFeature::ColorMix, CssFeature::FieldSizing]);
        assert_eq!(report.unsupported, report.required);
        assert!(!report.is_supported());
        assert_eq!(BrowserTarget::parse("safari-15"), Ok(BrowserTarget::Safari15));
    }

    #[test]
    fn browser_checks_keep_features_inside_deep_values_and_restore_math_context() {
        let value = format!("{}1cqw{} pi", "calc(".repeat(10_000), ")".repeat(10_000));
        let rule =
            CssRule::style(OrderKey::default(), ".deep", vec![CssDeclaration::new("width", value)]);
        assert_eq!(
            rule.browser_support(BrowserTarget::Safari15).unsupported,
            vec![CssFeature::ContainerUnits]
        );
    }

    #[test]
    fn deep_value_blocks_do_not_hide_features_in_sibling_tokens() {
        for (prefix, suffix) in [("f(", ")"), ("[", "]")] {
            let value = format!("{}1px{} 2cqw", prefix.repeat(10_000), suffix.repeat(10_000));
            assert!(super::scan_css_value(&value).container_units);
        }
    }

    #[test]
    fn container_unit_detection_ignores_url_contents() {
        let compatible_url = CssRule::style(
            OrderKey::default(),
            ".icon",
            vec![CssDeclaration::new("background-image", "url(/icons/2cqw.svg)")],
        );
        assert!(compatible_url.browser_support(BrowserTarget::Safari15).unsupported.is_empty());

        let container_length = CssRule::style(
            OrderKey::default(),
            ".box",
            vec![CssDeclaration::new("width", "calc(2cqw + 1px)")],
        );
        assert_eq!(
            container_length.browser_support(BrowserTarget::Safari15).unsupported,
            vec![CssFeature::ContainerUnits]
        );

        let parenthesized_url = CssRule::style(
            OrderKey::default(),
            ".icon",
            vec![CssDeclaration::new("background-image", "url(\"icons/(x.svg\") 2cqw")],
        );
        assert_eq!(
            parenthesized_url.browser_support(BrowserTarget::Safari15).unsupported,
            vec![CssFeature::ContainerUnits]
        );
    }

    #[test]
    fn modern_viewport_unit_detection_ignores_url_contents() {
        let compatible_url = CssRule::style(
            OrderKey::default(),
            ".icon",
            vec![CssDeclaration::new("background-image", "url(/icons/2dvh.svg)")],
        );
        assert!(compatible_url.browser_support(BrowserTarget::Safari15).unsupported.is_empty());

        let classic_viewport_length = CssRule::style(
            OrderKey::default(),
            ".box",
            vec![CssDeclaration::new("width", "calc(100vw + 100vh)")],
        );
        assert!(classic_viewport_length
            .browser_support(BrowserTarget::Safari15)
            .unsupported
            .is_empty());

        let viewport_length = CssRule::style(
            OrderKey::default(),
            ".box",
            vec![CssDeclaration::new("height", "calc(100dvh - 1px)")],
        );
        assert_eq!(
            viewport_length.browser_support(BrowserTarget::Safari15).unsupported,
            vec![CssFeature::ViewportUnitVariants]
        );
    }

    #[test]
    fn browser_support_does_not_treat_quoted_text_as_functions() {
        let literal = CssDeclaration::new("content", r#""oklch(""#);
        assert!(literal.required_features().is_empty());
        let width = CssDeclaration::new("width", "min(infinity, 1px)");
        assert_eq!(width.required_features(), vec![CssFeature::CalcKeywords]);
        assert_eq!(BrowserTarget::parse("legacy-typo").unwrap_err().input(), "legacy-typo");
    }

    #[test]
    fn embedded_fragments_require_closed_groups_and_strings() {
        assert!(super::is_safe_css_fragment("calc(1px + var(--offset))"));
        assert!(!super::is_safe_css_fragment("calc(1px"));
        assert!(!super::is_safe_css_fragment("'unfinished"));
        assert!(super::is_attribute_selector_body("data-state"));
        assert!(super::is_attribute_selector_body(r#"data-state="open" i"#));
        assert!(!super::is_attribute_selector_body("data-state="));
    }

    #[test]
    fn safe_fragments_allow_tabs_in_quotes_but_not_literal_newlines_or_other_controls() {
        assert!(super::is_safe_css_fragment("\"one\ttwo\""));
        assert!(super::is_safe_css_fragment("'one\ttwo'"));
        assert!(super::is_safe_css_fragment("calc(1px\t+\n2px)"));
        assert!(super::is_safe_css_fragment("calc(1px\u{000c}+\u{000c}2px)"));
        assert!(!super::is_safe_css_fragment("calc(1px\u{8}+2px)"));
        assert!(!super::is_safe_css_fragment("\"one\ntwo\""));
        assert!(!super::is_safe_css_fragment("'one\rtwo'"));
        assert!(!super::is_safe_css_fragment("'one\u{000c}two'"));
    }

    #[test]
    fn attribute_selector_bodies_accept_numbers_dimensions_and_namespaces() {
        for body in [
            "data-count=5",
            "data-count=+5.25",
            "data-w=5px",
            "data-w=-0.5em i",
            "ns|data-state",
            "*|data-state=open",
            "|data-state|=open",
        ] {
            assert!(super::is_attribute_selector_body(body), "{body}");
        }
        for body in ["ns |data-state", "ns| data-state", "* |data-state", "data-state=5%"] {
            assert!(!super::is_attribute_selector_body(body), "{body}");
        }
        assert!(super::is_attribute_name("data-count"));
        assert!(super::is_attribute_name("--data-count"));
        assert!(super::is_attribute_name("data-"));
        assert!(super::is_attribute_name("\u{1680}data"));
        assert!(super::is_attribute_name("data\u{1680}"));
        assert!(!super::is_attribute_name("data-a=b"));
        assert!(!super::is_attribute_name("data-a b"));
        assert!(!super::is_attribute_name(" data-a"));
        assert!(!super::is_attribute_name("data-a "));
        assert!(!super::is_attribute_name("\u{000c}data-a"));
    }

    #[test]
    fn attribute_normalization_quotes_only_numeric_tokens() {
        assert_eq!(
            super::normalize_attribute_selector_body("data-state=-pending").as_deref(),
            Some(std::borrow::Cow::Borrowed("data-state=-pending")).as_deref()
        );
        assert_eq!(
            super::normalize_attribute_selector_body(r"data-a\=b=5").as_deref(),
            Some(std::borrow::Cow::Owned(r#"data-a\=b="5""#.to_owned())).as_deref()
        );
        assert_eq!(
            super::normalize_attribute_selector_body("data-count=5").as_deref(),
            Some(std::borrow::Cow::Owned(r#"data-count="5""#.to_owned())).as_deref()
        );
    }

    #[test]
    fn vendor_prefixed_mask_and_backdrop_features_are_normalized() {
        for (property, feature) in [
            ("-webkit-mask-image", super::CssFeature::Masking),
            ("-webkit-backdrop-filter", super::CssFeature::BackdropFilter),
            ("-moz-mask", super::CssFeature::Masking),
            ("-MOZ-Backdrop-Filter", super::CssFeature::BackdropFilter),
            ("-o-mask-image", super::CssFeature::Masking),
            ("-ms-backdrop-filter", super::CssFeature::BackdropFilter),
        ] {
            let declaration = CssDeclaration::new(property, "none");
            assert_eq!(declaration.required_features(), vec![feature], "{property}");
        }
        for property in ["--webkit-mask-image", "--moz-backdrop-filter", "-other-mask-image"] {
            assert!(CssDeclaration::new(property, "none").required_features().is_empty());
        }
    }

    #[test]
    fn supports_only_counts_positive_conditions() {
        let rule = CssRule::at_rule(
            OrderKey::new(0, 0, 0, 0),
            "supports",
            "(not (width: 1cqw)) and (height: 100dvh)",
            Vec::new(),
        );
        assert_eq!(rule.required_features(), vec![CssFeature::ViewportUnitVariants]);
    }

    #[test]
    fn supports_double_negation_counts_as_a_positive_condition() {
        let rule = CssRule::at_rule(
            OrderKey::default(),
            "supports",
            "not (not (height: 100dvh))",
            Vec::new(),
        );
        assert_eq!(rule.required_features(), vec![CssFeature::ViewportUnitVariants]);
    }

    #[test]
    fn supports_not_inverts_only_the_next_operand() {
        for combiner in ["and", "or"] {
            let rule = CssRule::at_rule(
                OrderKey::default(),
                "supports",
                format!("not (height: 100dvh) {combiner} (width: 1cqw)"),
                Vec::new(),
            );
            assert_eq!(rule.required_features(), vec![CssFeature::ContainerUnits], "{combiner}");
        }
    }

    #[test]
    fn negated_supports_fallbacks_do_not_require_the_tested_feature() {
        let style = CssRule::style(
            OrderKey::default(),
            ".box",
            vec![CssDeclaration::new("padding", "1rem")],
        );
        let supports = CssRule::at_rule(
            OrderKey::default(),
            "supports",
            "(not (height: 100dvh))",
            vec![style],
        );

        assert!(supports.browser_support(BrowserTarget::Safari15).unsupported.is_empty());

        let positive = CssRule::at_rule(
            OrderKey::default(),
            "supports",
            "(height: 100dvh)",
            vec![CssRule::style(
                OrderKey::default(),
                ".box",
                vec![CssDeclaration::new("padding", "1rem")],
            )],
        );
        assert_eq!(
            positive.browser_support(BrowserTarget::Safari15).unsupported,
            vec![CssFeature::ViewportUnitVariants]
        );
    }

    #[test]
    fn at_rule_preconditions_contribute_browser_features() {
        let style = CssRule::style(
            OrderKey::default(),
            ".box",
            vec![CssDeclaration::new("padding", "1rem")],
        );
        let media =
            CssRule::at_rule(OrderKey::default(), "media", "(min-width: 100dvh)", vec![style]);

        assert_eq!(
            media.browser_support(BrowserTarget::Safari15).unsupported,
            vec![CssFeature::ViewportUnitVariants]
        );
    }

    #[test]
    fn calc_keyword_detection_is_scoped_to_math_functions() {
        let font_name = CssRule::style(
            OrderKey::default(),
            ".demo",
            vec![CssDeclaration::new("font-family", "infinity")],
        );
        assert!(font_name.browser_support(BrowserTarget::Safari15).unsupported.is_empty());

        let radius = CssRule::style(
            OrderKey::default(),
            ".demo",
            vec![CssDeclaration::new("border-radius", "calc(infinity * 1px)")],
        );
        assert_eq!(
            radius.browser_support(BrowserTarget::Safari15).unsupported,
            vec![CssFeature::CalcKeywords]
        );
    }

    #[test]
    fn reports_math_constants_in_newer_math_functions() {
        for value in [
            "POW(2, PI)",
            "sqrt(e)",
            "hypot(pi, 3)",
            "round(up, pi, 1)",
            "mod(pi, 2)",
            "rem(infinity, 2)",
            "sin(pi)",
            "cos(pi)",
            "tan(pi)",
            "asin(nan)",
            "acos(nan)",
            "atan(infinity)",
            "atan2(-infinity, 2)",
            "log(e)",
            "exp(e)",
            "abs(-infinity)",
            "sign(nan)",
            "calc(pow(2, pi) * 1px)",
        ] {
            let rule = CssRule::style(
                OrderKey::default(),
                ".box",
                vec![CssDeclaration::new("width", value)],
            );
            assert_eq!(
                rule.browser_support(BrowserTarget::Safari15).unsupported,
                vec![CssFeature::CalcKeywords],
                "{value}",
            );
        }
        for value in ["pow(2, 3) pi", "not-a-math-function(pi)", "var(--name, e)"] {
            assert!(CssDeclaration::new("width", value).required_features().is_empty(), "{value}");
        }
    }

    #[test]
    fn environment_variable_names_are_not_math_constants() {
        for value in [
            "round(env(e, 10px), 1px)",
            "calc(1px + env(pi 0 1))",
            "min(env(e, env(pi, 1px)), env(nan, 2px))",
        ] {
            assert!(CssDeclaration::new("width", value).required_features().is_empty(), "{value}");
        }
        for value in [
            "round(env(e, 1px * pi), 1px)",
            "calc(env(nan) * e)",
            "round(env(pi, env(e, calc(1px * e))), 1px)",
            "env(e, round(1px * pi, 1px))",
        ] {
            assert_eq!(
                CssDeclaration::new("width", value).required_features(),
                vec![CssFeature::CalcKeywords],
                "{value}",
            );
        }
    }

    #[test]
    fn safari15_support_matches_safari_15_0_floors() {
        // Floors verified against MDN browser-compat-data for Safari 15.0
        // (September 2021), the 15.x series floor: oklch()/masking 15.4,
        // color-mix() 16.2, light-dark() 17.5, content-visibility and
        // unprefixed backdrop-filter 18.0, field-sizing 26.2.
        for feature in [
            CssFeature::ColorMix,
            CssFeature::LightDark,
            CssFeature::Oklch,
            CssFeature::ContentVisibility,
            CssFeature::FieldSizing,
            CssFeature::BackdropFilter,
            CssFeature::Masking,
            CssFeature::ContainerUnits,
            CssFeature::ViewportUnitVariants,
            CssFeature::CalcKeywords,
            CssFeature::CascadeLayers,
        ] {
            assert!(!BrowserTarget::Safari15.supports(feature), "{feature:?} is newer than 15.0");
            assert!(BrowserTarget::Modern.supports(feature));
            assert!(BrowserTarget::Evergreen.supports(feature));
            assert!(!BrowserTarget::Legacy.supports(feature));
        }
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    fn style(selector: &str) -> CssRule {
        CssRule::style(
            OrderKey::new(0, 0, 0, 0),
            selector,
            vec![CssDeclaration::new("display", "flex")],
        )
    }

    #[test]
    fn prefixes_complex_selectors_with_the_scope() {
        let mut document = CssDocument::new();
        document.push(style(".flex"));
        document.push(style(".hover\\:bg-red-500:hover"));
        let scoped =
            document.scoped("[data-plugin-scope=\"a\"]").to_css(CssSerializationMode::Minified);
        assert!(scoped.contains("[data-plugin-scope=\"a\"] .flex"), "{scoped}");
        assert!(scoped.contains("[data-plugin-scope=\"a\"] .hover\\:bg-red-500:hover"), "{scoped}");
    }

    #[test]
    fn folds_document_level_selectors_onto_the_scope() {
        let mut document = CssDocument::new();
        document.push(style(":root"));
        document.push(style("html"));
        let scoped =
            document.scoped("[data-plugin-scope=\"a\"]").to_css(CssSerializationMode::Minified);
        assert!(!scoped.contains(":root"), "{scoped}");
        assert!(!scoped.contains(" html"), "{scoped}");
        assert!(scoped.contains("[data-plugin-scope=\"a\"]{"), "{scoped}");
    }

    #[test]
    fn keeps_comma_lists_inside_functional_pseudo_classes_atomic() {
        let mut document = CssDocument::new();
        document.push(style(".a:is(.x, .y), .b"));
        let scoped =
            document.scoped("[data-plugin-scope=\"a\"]").to_css(CssSerializationMode::Minified);
        assert!(
            scoped
                .contains("[data-plugin-scope=\"a\"] .a:is(.x, .y), [data-plugin-scope=\"a\"] .b"),
            "{scoped}"
        );
    }

    #[test]
    fn keeps_escaped_selector_list_delimiters_and_strings_atomic() {
        assert_eq!(
            scope_selector_list(".scope", r#".x\,y, [data-label="a\",b"], .c"#),
            r#".scope .x\,y, .scope [data-label="a\",b"], .scope .c"#
        );
        assert_eq!(
            scope_selector_list(
                r".first\,part, .second",
                r#":is([data-label='a\'b,c'], .nested), .x\2c name, .last"#,
            ),
            r#".first\,part :is([data-label='a\'b,c'], .nested), .first\,part .x\2c name, .first\,part .last, .second :is([data-label='a\'b,c'], .nested), .second .x\2c name, .second .last"#
        );
        assert_eq!(scope_selector_list(".scope", r".x\ , .y"), r".scope .x\ , .scope .y");
        assert_eq!(scope_selector_list(".scope", r".x\2c , .y"), r".scope .x\2c , .scope .y");
    }

    #[test]
    fn chained_document_selectors_keep_all_compound_conditions() {
        for (selector, expected) in [
            ("html body.dark .x", ".scope.dark .x"),
            ("html/**/.dark body/**/.class .x", ".scope/**/.dark/**/.class .x"),
            ("HTML.night>BoDy.dark > .x", ".scope.night.dark > .x"),
            ("html > body .x", ".scope .x"),
            ("html>body", ".scope"),
            ("html >/**/ body.dark .x", ".scope.dark .x"),
            ("html /* between */ body.dark > .x", ".scope.dark > .x"),
            ("html /* before child */ > .x", ".scope /* before child */ > .x"),
            (r#"html[lang="en US"] > body:is(.a, .b) .x"#, r#".scope[lang="en US"]:is(.a, .b) .x"#),
            (r"html.dark\ mode body.foo\>bar", r".scope.dark\ mode.foo\>bar"),
            ("body > .card", ".scope > .card"),
        ] {
            assert_eq!(scope_selector_list(".scope", selector), expected, "{selector}");
        }
    }

    #[test]
    fn never_rewrites_keyframe_offsets() {
        let keyframes = CssRule::at_rule(
            OrderKey::new(0, 0, 0, 0),
            "keyframes",
            "spin",
            vec![style("from"), style("to")],
        );
        let mut document = CssDocument::new();
        document.push(keyframes);
        let scoped =
            document.scoped("[data-plugin-scope=\"a\"]").to_css(CssSerializationMode::Minified);
        assert!(scoped.contains("from{"), "{scoped}");
        assert!(!scoped.contains("[data-plugin-scope=\"a\"] from"), "{scoped}");
    }

    #[test]
    fn distributes_scope_lists_over_every_selector() {
        let mut document = CssDocument::new();
        document.push(style(".flex"));
        let scoped = document.scoped(".widget-a, .widget-b").to_css(CssSerializationMode::Minified);
        assert!(scoped.contains(".widget-a .flex"), "{scoped}");
        assert!(scoped.contains(".widget-b .flex"), "{scoped}");
        assert!(!scoped.contains(".widget-a,"), "{scoped}");
    }

    #[test]
    fn strips_chained_document_prefixes_from_compound_selectors() {
        let mut document = CssDocument::new();
        document.push(style("html body .flex"));
        let scoped =
            document.scoped("[data-plugin-scope=\"a\"]").to_css(CssSerializationMode::Minified);
        assert!(scoped.contains("[data-plugin-scope=\"a\"] .flex"), "{scoped}");
        assert!(!scoped.contains("body"), "{scoped}");
    }

    #[test]
    fn folds_compound_document_selectors_onto_the_scope() {
        let mut document = CssDocument::new();
        document.push(style("html.dark .flex"));
        let scoped =
            document.scoped("[data-plugin-scope=\"a\"]").to_css(CssSerializationMode::Minified);
        assert!(scoped.contains("[data-plugin-scope=\"a\"].dark .flex"), "{scoped}");
    }

    #[test]
    fn strips_root_combinator_prefixes() {
        let mut document = CssDocument::new();
        document.push(style(":root .flex"));
        let scoped =
            document.scoped("[data-plugin-scope=\"a\"]").to_css(CssSerializationMode::Minified);
        assert!(scoped.contains("[data-plugin-scope=\"a\"] .flex"), "{scoped}");
        assert!(!scoped.contains(":root"), "{scoped}");
    }

    #[test]
    fn keeps_child_combinators_after_document_prefixes() {
        let mut document = CssDocument::new();
        document.push(style("body > .card"));
        let scoped = document.scoped(".widget").to_css(CssSerializationMode::Minified);
        assert!(scoped.contains(".widget > .card"), "{scoped}");
        assert!(!scoped.contains(".widget .card{"), "{scoped}");
    }

    #[test]
    fn sibling_combinators_after_document_elements_never_match() {
        let mut document = CssDocument::new();
        document.push(style("body + .card"));
        document.push(style("html body ~ .card"));
        let scoped = document.scoped(".widget").to_css(CssSerializationMode::Minified);
        assert!(!scoped.contains(".widget + .card"), "{scoped}");
        assert!(!scoped.contains(".widget ~ .card"), "{scoped}");
        assert!(scoped.contains(".widget :is(body + .card):not(*)"), "{scoped}");
    }

    #[test]
    fn folds_trailing_document_elements_onto_compound_scope() {
        let mut document = CssDocument::new();
        document.push(style("html.dark body"));
        let scoped = document.scoped(".widget").to_css(CssSerializationMode::Minified);
        assert!(scoped.contains(".widget.dark{"), "{scoped}");
        assert!(!scoped.contains(" body"), "{scoped}");
    }

    #[test]
    fn scoped_vendor_keyframes_keep_their_offset_selectors() {
        for name in ["keyframes", "-webkit-keyframes", "-moz-keyframes", "@-MOZ-keyframes"] {
            let mut document = CssDocument::new();
            document.push(CssRule::at_rule(
                OrderKey::new(0, 0, 0, 0),
                name,
                "spin",
                vec![style("from"), style("50%")],
            ));
            assert_eq!(document.scoped(".scope"), document);
        }
    }

    #[test]
    fn scopes_selectors_inside_media_queries_but_not_offsets() {
        let media = CssRule::at_rule(
            OrderKey::new(0, 0, 0, 0),
            "media",
            "(min-width: 768px)",
            vec![style(".md\\:flex")],
        );
        let mut document = CssDocument::new();
        document.push(media);
        let scoped =
            document.scoped("[data-plugin-scope=\"a\"]").to_css(CssSerializationMode::Minified);
        assert!(scoped.contains("[data-plugin-scope=\"a\"] .md\\:flex"), "{scoped}");
    }
}
