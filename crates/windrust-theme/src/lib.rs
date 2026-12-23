//! Typed, deterministic theme tokens used during semantic utility resolution.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::{collections::BTreeMap, error::Error, fmt};

use serde::Serialize;

/// Design tokens consumed by the initial utility compiler.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Theme {
    colors: BTreeMap<String, String>,
    spacing: BTreeMap<String, String>,
    breakpoints: BTreeMap<String, String>,
    ordered_breakpoints: Vec<(String, Option<u32>)>,
    breakpoint_indices: BTreeMap<String, usize>,
    radii: BTreeMap<String, String>,
    widths: BTreeMap<String, String>,
    heights: BTreeMap<String, String>,
    font_families: BTreeMap<String, String>,
    font_sizes: BTreeMap<String, String>,
    line_heights: BTreeMap<String, String>,
    letter_spacings: BTreeMap<String, String>,
    shadows: BTreeMap<String, String>,
    durations: BTreeMap<String, String>,
    easings: BTreeMap<String, String>,
    z_indices: BTreeMap<String, String>,
    custom: BTreeMap<String, BTreeMap<String, String>>,
}

/// One deterministic theme token with its namespace and provenance key.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ThemeToken {
    /// Token namespace, such as `color` or `spacing`.
    pub namespace: String,
    /// Token key within the namespace.
    pub key: String,
    /// CSS value.
    pub value: String,
}

/// A blank or unsafe theme token.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThemeValidationError {
    namespace: String,
    key: String,
    reason: &'static str,
}

impl ThemeValidationError {
    /// Returns the namespace of the invalid token.
    #[must_use]
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// Returns the key of the invalid token.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }
}

impl fmt::Display for ThemeValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "theme token `{}:{}` {}", self.namespace, self.key, self.reason)
    }
}

impl Error for ThemeValidationError {}

impl Theme {
    /// Returns a builder pre-populated with the built-in baseline tokens.
    #[must_use]
    pub fn builder() -> ThemeBuilder {
        ThemeBuilder::with_defaults()
    }

    /// Looks up a color token by name.
    #[must_use]
    pub fn color(&self, key: &str) -> Option<&str> {
        self.colors.get(key).map(String::as_str)
    }

    /// Looks up a spacing token by name.
    #[must_use]
    pub fn spacing(&self, key: &str) -> Option<&str> {
        self.spacing.get(key).map(String::as_str)
    }

    /// Looks up a responsive breakpoint by name.
    #[must_use]
    pub fn breakpoint(&self, key: &str) -> Option<&str> {
        self.breakpoints.get(key).map(String::as_str)
    }

    /// Looks up a border-radius token by name.
    #[must_use]
    pub fn radius(&self, key: &str) -> Option<&str> {
        self.radii.get(key).map(String::as_str)
    }

    /// Looks up a width token by name.
    #[must_use]
    pub fn width(&self, key: &str) -> Option<&str> {
        self.widths.get(key).map(String::as_str)
    }

    /// Looks up a height token by name.
    #[must_use]
    pub fn height(&self, key: &str) -> Option<&str> {
        self.heights.get(key).map(String::as_str)
    }

    /// Looks up a font-family token by name.
    #[must_use]
    pub fn font_family(&self, key: &str) -> Option<&str> {
        self.font_families.get(key).map(String::as_str)
    }

    /// Looks up a font-size token by name.
    #[must_use]
    pub fn font_size(&self, key: &str) -> Option<&str> {
        self.font_sizes.get(key).map(String::as_str)
    }

    /// Looks up a line-height token by name.
    #[must_use]
    pub fn line_height(&self, key: &str) -> Option<&str> {
        self.line_heights.get(key).map(String::as_str)
    }

    /// Looks up a letter-spacing token by name.
    #[must_use]
    pub fn letter_spacing(&self, key: &str) -> Option<&str> {
        self.letter_spacings.get(key).map(String::as_str)
    }

    /// Looks up a token in a named namespace.
    #[must_use]
    pub fn token(&self, namespace: &str, key: &str) -> Option<&str> {
        self.namespace(namespace).and_then(|tokens| tokens.get(key).map(String::as_str))
    }

    /// Returns all keys and values in a namespace in deterministic order.
    #[must_use]
    pub fn namespace(&self, namespace: &str) -> Option<&BTreeMap<String, String>> {
        match namespace {
            "color" | "colors" => Some(&self.colors),
            "spacing" => Some(&self.spacing),
            "breakpoint" | "breakpoints" => Some(&self.breakpoints),
            "radius" | "radii" => Some(&self.radii),
            "width" | "widths" => Some(&self.widths),
            "height" | "heights" => Some(&self.heights),
            "font" | "font-family" => Some(&self.font_families),
            "font-size" => Some(&self.font_sizes),
            "line-height" => Some(&self.line_heights),
            "letter-spacing" => Some(&self.letter_spacings),
            "shadow" | "shadows" => Some(&self.shadows),
            "duration" | "durations" => Some(&self.durations),
            "ease" | "easings" => Some(&self.easings),
            "z" | "z-index" => Some(&self.z_indices),
            _ => self.custom.get(namespace),
        }
    }

    /// Iterates over breakpoints by ascending pixel width, then name.
    /// Unresolvable widths appear last and carry no pixel value.
    pub fn ordered_breakpoints(&self) -> impl DoubleEndedIterator<Item = (&str, Option<f32>)> {
        self.ordered_breakpoints
            .iter()
            .map(|(key, width)| (key.as_str(), width.map(f32::from_bits)))
    }

    /// Returns the cached pixel width for a configured breakpoint, if resolvable.
    #[must_use]
    pub fn resolved_breakpoint_width(&self, name: &str) -> Option<f32> {
        self.breakpoint_width_at(self.breakpoint_index(name)?)
    }

    /// Returns the position of a named breakpoint in ascending breakpoint order.
    #[must_use]
    pub fn breakpoint_index(&self, name: &str) -> Option<usize> {
        self.breakpoint_indices.get(name).copied()
    }

    /// Returns the resolved pixel width at an ordered breakpoint position.
    #[must_use]
    pub fn breakpoint_width_at(&self, index: usize) -> Option<f32> {
        self.ordered_breakpoints.get(index).and_then(|(_, width)| width.map(f32::from_bits))
    }

    /// Returns the number of breakpoints with resolvable pixel widths.
    #[must_use]
    pub fn resolved_breakpoint_count(&self) -> usize {
        self.ordered_breakpoints.partition_point(|(_, width)| width.is_some())
    }

    fn namespaces(&self) -> impl Iterator<Item = (&str, &BTreeMap<String, String>)> {
        [
            ("color", &self.colors),
            ("spacing", &self.spacing),
            ("breakpoint", &self.breakpoints),
            ("radius", &self.radii),
            ("width", &self.widths),
            ("height", &self.heights),
            ("font-family", &self.font_families),
            ("font-size", &self.font_sizes),
            ("line-height", &self.line_heights),
            ("letter-spacing", &self.letter_spacings),
            ("shadow", &self.shadows),
            ("duration", &self.durations),
            ("ease", &self.easings),
            ("z-index", &self.z_indices),
        ]
        .into_iter()
        .chain(self.custom.iter().map(|(name, values)| (name.as_str(), values)))
    }

    /// Returns tokens in built-in namespace order, then custom namespaces in
    /// lexical order. Keys within each namespace are sorted lexically.
    #[must_use]
    pub fn tokens(&self) -> Vec<ThemeToken> {
        self.namespaces()
            .flat_map(|(namespace, values)| {
                values.iter().map(move |(key, value)| ThemeToken {
                    namespace: namespace.to_owned(),
                    key: key.clone(),
                    value: value.clone(),
                })
            })
            .collect()
    }

    /// Overlays explicitly authored tokens without rebuilding or cloning existing tokens.
    pub fn extend(&mut self, overlay: &Self) {
        extend_tokens(&mut self.colors, &overlay.colors);
        extend_tokens(&mut self.spacing, &overlay.spacing);
        if !overlay.breakpoints.is_empty() {
            extend_tokens(&mut self.breakpoints, &overlay.breakpoints);
            self.ordered_breakpoints = order_breakpoints(&self.breakpoints);
            self.breakpoint_indices = breakpoint_indices(&self.ordered_breakpoints);
        }
        extend_tokens(&mut self.radii, &overlay.radii);
        extend_tokens(&mut self.widths, &overlay.widths);
        extend_tokens(&mut self.heights, &overlay.heights);
        extend_tokens(&mut self.font_families, &overlay.font_families);
        extend_tokens(&mut self.font_sizes, &overlay.font_sizes);
        extend_tokens(&mut self.line_heights, &overlay.line_heights);
        extend_tokens(&mut self.letter_spacings, &overlay.letter_spacings);
        extend_tokens(&mut self.shadows, &overlay.shadows);
        extend_tokens(&mut self.durations, &overlay.durations);
        extend_tokens(&mut self.easings, &overlay.easings);
        extend_tokens(&mut self.z_indices, &overlay.z_indices);
        for (namespace, values) in &overlay.custom {
            extend_tokens(self.custom.entry(namespace.clone()).or_default(), values);
        }
    }

    /// Rejects blank token namespaces, keys and values and validates values
    /// against the compiler's structural CSS safety policy.
    ///
    /// This check is intentionally conservative. Theme values are untrusted configuration and
    /// are eventually embedded in declarations, selectors, or at-rule preludes. Individual
    /// semantic sinks still validate values as defense in depth.
    pub fn validate(&self) -> Result<(), ThemeValidationError> {
        for (namespace, values) in self.namespaces() {
            for (key, value) in values {
                let reason = if namespace.trim().is_empty() {
                    "has a blank namespace"
                } else if key.trim().is_empty() {
                    "has a blank key"
                } else if value.trim().is_empty() {
                    "has a blank value"
                } else if !windrust_css_ir::is_safe_css_fragment(value) {
                    "contains an unsafe CSS fragment"
                } else {
                    continue;
                };
                return Err(ThemeValidationError {
                    namespace: namespace.to_owned(),
                    key: key.clone(),
                    reason,
                });
            }
        }
        Ok(())
    }

    /// Returns a stable fingerprint for all theme tokens.
    #[must_use]
    pub fn fingerprint(&self) -> u64 {
        let mut hash = 0xcbf29ce484222325_u64;
        for (namespace, values) in self.namespaces() {
            hash = hash_text(hash, namespace);
            hash = fnv1a(hash, &(values.len() as u64).to_le_bytes());
            for (key, value) in values {
                hash = hash_text(hash_text(hash, key), value);
            }
        }
        hash
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::builder().build()
    }
}

/// A builder for deterministic theme tokens.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ThemeBuilder {
    colors: BTreeMap<String, String>,
    spacing: BTreeMap<String, String>,
    breakpoints: BTreeMap<String, String>,
    radii: BTreeMap<String, String>,
    widths: BTreeMap<String, String>,
    heights: BTreeMap<String, String>,
    font_families: BTreeMap<String, String>,
    font_sizes: BTreeMap<String, String>,
    line_heights: BTreeMap<String, String>,
    letter_spacings: BTreeMap<String, String>,
    shadows: BTreeMap<String, String>,
    durations: BTreeMap<String, String>,
    easings: BTreeMap<String, String>,
    z_indices: BTreeMap<String, String>,
    custom: BTreeMap<String, BTreeMap<String, String>>,
}

impl ThemeBuilder {
    /// Creates a builder with the built-in baseline tokens.
    #[must_use]
    pub fn new() -> Self {
        Self::with_defaults()
    }

    /// Creates an empty builder for explicit preset construction.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    fn with_defaults() -> Self {
        let mut builder = Self::default();
        for (key, value) in [
            ("0", "0px"),
            ("px", "1px"),
            ("0.5", "0.125rem"),
            ("1", "0.25rem"),
            ("2", "0.5rem"),
            ("3", "0.75rem"),
            ("4", "1rem"),
            ("6", "1.5rem"),
            ("8", "2rem"),
            ("12", "3rem"),
            ("16", "4rem"),
            ("24", "6rem"),
            ("32", "8rem"),
            ("40", "10rem"),
            ("48", "12rem"),
            ("56", "14rem"),
            ("64", "16rem"),
            ("72", "18rem"),
            ("80", "20rem"),
            ("96", "24rem"),
        ] {
            builder = builder.spacing(key, value);
        }
        for (key, value) in [
            ("transparent", "transparent"),
            ("black", "#000"),
            ("white", "#fff"),
            ("red-500", "#ef4444"),
            ("red-50", "#fef2f2"),
            ("red-600", "#dc2626"),
            ("orange-500", "#f97316"),
            ("amber-500", "#f59e0b"),
            ("yellow-500", "#eab308"),
            ("green-500", "#22c55e"),
            ("emerald-50", "#ecfdf5"),
            ("emerald-100", "#d1fae5"),
            ("emerald-200", "#a7f3d0"),
            ("emerald-300", "#6ee7b7"),
            ("emerald-400", "#34d399"),
            ("emerald-500", "#10b981"),
            ("emerald-600", "#059669"),
            ("emerald-700", "#047857"),
            ("emerald-800", "#065f46"),
            ("emerald-900", "#064e3b"),
            ("emerald-950", "#022c22"),
            ("teal-500", "#14b8a6"),
            ("cyan-500", "#06b6d4"),
            ("sky-500", "#0ea5e9"),
            ("blue-500", "#3b82f6"),
            ("indigo-50", "#eef2ff"),
            ("indigo-100", "#e0e7ff"),
            ("indigo-200", "#c7d2fe"),
            ("indigo-300", "#a5b4fc"),
            ("indigo-400", "#818cf8"),
            ("indigo-500", "#6366f1"),
            ("indigo-600", "#4f46e5"),
            ("indigo-700", "#4338ca"),
            ("indigo-800", "#3730a3"),
            ("indigo-900", "#312e81"),
            ("indigo-950", "#1e1b4b"),
            ("violet-500", "#8b5cf6"),
            ("purple-500", "#a855f7"),
            ("fuchsia-500", "#d946ef"),
            ("pink-500", "#ec4899"),
            ("rose-500", "#f43f5e"),
            ("gray-50", "#f9fafb"),
            ("gray-100", "#f3f4f6"),
            ("gray-200", "#e5e7eb"),
            ("gray-300", "#d1d5db"),
            ("gray-400", "#9ca3af"),
            ("gray-500", "#6b7280"),
            ("gray-600", "#4b5563"),
            ("gray-700", "#374151"),
            ("gray-800", "#1f2937"),
            ("gray-900", "#111827"),
            ("gray-950", "#030712"),
            ("slate-50", "#f8fafc"),
            ("slate-100", "#f1f5f9"),
            ("slate-200", "#e2e8f0"),
            ("slate-300", "#cbd5e1"),
            ("slate-400", "#94a3b8"),
            ("slate-500", "#64748b"),
            ("slate-600", "#475569"),
            ("slate-700", "#334155"),
            ("slate-800", "#1e293b"),
            ("slate-900", "#0f172a"),
            ("slate-950", "#020617"),
            ("brand-600", "oklch(55% 0.2 260)"),
        ] {
            builder = builder.color(key, value);
        }
        for (key, value) in [("sm", "640px"), ("md", "768px"), ("lg", "1024px"), ("xl", "1280px")] {
            builder = builder.breakpoint(key, value);
        }
        for (key, value) in [
            ("none", "0px"),
            ("sm", "0.125rem"),
            ("DEFAULT", "0.25rem"),
            ("md", "0.375rem"),
            ("lg", "0.5rem"),
            ("xl", "0.75rem"),
            ("2xl", "1rem"),
            ("full", "9999px"),
        ] {
            builder = builder.radius(key, value);
        }
        for (key, value) in [
            ("auto", "auto"),
            ("full", "100%"),
            ("screen", "100vw"),
            ("svw", "100svw"),
            ("lvw", "100lvw"),
            ("dvw", "100dvw"),
            ("min", "min-content"),
            ("max", "max-content"),
            ("fit", "fit-content"),
            ("prose", "65ch"),
            ("xs", "20rem"),
            ("sm", "24rem"),
            ("md", "28rem"),
            ("lg", "32rem"),
            ("xl", "36rem"),
            ("2xl", "42rem"),
            ("3xl", "48rem"),
            ("4xl", "56rem"),
            ("5xl", "64rem"),
            ("6xl", "72rem"),
            ("7xl", "80rem"),
        ] {
            builder = builder.width(key, value);
        }
        for (key, value) in [
            ("3xs", "16rem"),
            ("2xs", "18rem"),
            ("xs", "20rem"),
            ("sm", "24rem"),
            ("md", "28rem"),
            ("lg", "32rem"),
            ("xl", "36rem"),
            ("2xl", "42rem"),
            ("3xl", "48rem"),
            ("4xl", "56rem"),
            ("5xl", "64rem"),
            ("6xl", "72rem"),
            ("7xl", "80rem"),
            ("prose", "65ch"),
            ("none", "none"),
        ] {
            builder = builder.token("max-width", key, value);
        }
        for (key, value) in [
            ("auto", "auto"),
            ("full", "100%"),
            ("screen", "100vh"),
            ("svh", "100svh"),
            ("lvh", "100lvh"),
            ("dvh", "100dvh"),
            ("min", "min-content"),
            ("max", "max-content"),
            ("fit", "fit-content"),
        ] {
            builder = builder.height(key, value);
        }
        for (key, value) in [
            ("sans", "ui-sans-serif, system-ui, sans-serif"),
            ("serif", "ui-serif, Georgia, serif"),
            ("mono", "ui-monospace, SFMono-Regular, monospace"),
        ] {
            builder = builder.font_family(key, value);
        }
        for (key, value) in [
            ("xs", "0.75rem"),
            ("sm", "0.875rem"),
            ("base", "1rem"),
            ("lg", "1.125rem"),
            ("xl", "1.25rem"),
            ("2xl", "1.5rem"),
            ("3xl", "1.875rem"),
            ("4xl", "2.25rem"),
            ("5xl", "3rem"),
            ("6xl", "3.75rem"),
            ("7xl", "4.5rem"),
            ("8xl", "6rem"),
            ("9xl", "8rem"),
        ] {
            builder = builder.font_size(key, value);
        }
        for (key, value) in [
            ("none", "1"),
            ("tight", "1.25"),
            ("snug", "1.375"),
            ("normal", "1.5"),
            ("relaxed", "1.625"),
            ("loose", "2"),
        ] {
            builder = builder.line_height(key, value);
        }
        for (key, value) in [
            ("tighter", "-0.05em"),
            ("tight", "-0.025em"),
            ("normal", "0em"),
            ("wide", "0.025em"),
            ("wider", "0.05em"),
            ("widest", "0.1em"),
        ] {
            builder = builder.letter_spacing(key, value);
        }
        for (key, value) in [
            ("none", "none"),
            ("2xs", "0 1px rgb(0 0 0 / 0.05)"),
            ("xs", "0 1px 2px 0 rgb(0 0 0 / 0.05)"),
            ("sm", "0 1px 2px 0 rgb(0 0 0 / 0.05)"),
            ("DEFAULT", "0 1px 3px 0 rgb(0 0 0 / 0.1)"),
            ("md", "0 4px 6px -1px rgb(0 0 0 / 0.1)"),
            ("inner", "inset 0 2px 4px 0 rgb(0 0 0 / 0.05)"),
        ] {
            builder = builder.shadow(key, value);
        }
        for (key, value) in [
            ("2xs", "inset 0 1px rgb(0 0 0 / 0.05)"),
            ("xs", "inset 0 1px 1px rgb(0 0 0 / 0.05)"),
            ("sm", "inset 0 1px 1px rgb(0 0 0 / 0.1)"),
            ("DEFAULT", "inset 0 2px 4px rgb(0 0 0 / 0.1)"),
            ("md", "inset 0 4px 3px rgb(0 0 0 / 0.07)"),
            ("lg", "inset 0 10px 8px rgb(0 0 0 / 0.04)"),
            ("xl", "inset 0 20px 13px rgb(0 0 0 / 0.03)"),
            ("2xl", "inset 0 25px 25px rgb(0 0 0 / 0.15)"),
            ("none", "none"),
        ] {
            builder = builder.token("inset-shadow", key, value);
        }
        for (key, value) in [
            ("xs", "0 1px 1px rgb(0 0 0 / 0.05)"),
            ("sm", "0 1px 1px rgb(0 0 0 / 0.05)"),
            ("DEFAULT", "0 1px 2px rgb(0 0 0 / 0.1)"),
            ("md", "0 4px 3px rgb(0 0 0 / 0.07)"),
            ("lg", "0 10px 8px rgb(0 0 0 / 0.04)"),
            ("xl", "0 20px 13px rgb(0 0 0 / 0.03)"),
            ("2xl", "0 25px 25px rgb(0 0 0 / 0.15)"),
            ("none", "none"),
        ] {
            builder = builder.token("drop-shadow", key, value);
        }
        for (key, value) in [
            ("2xs", "0 1px 0 rgb(0 0 0 / 0.15)"),
            ("xs", "0 1px 1px rgb(0 0 0 / 0.2)"),
            ("sm", "0 1px 2px rgb(0 0 0 / 0.2)"),
            ("DEFAULT", "0 2px 4px rgb(0 0 0 / 0.2)"),
            ("md", "0 4px 6px rgb(0 0 0 / 0.2)"),
            ("lg", "0 8px 12px rgb(0 0 0 / 0.2)"),
            ("xl", "0 12px 20px rgb(0 0 0 / 0.2)"),
            ("2xl", "0 16px 32px rgb(0 0 0 / 0.25)"),
            ("none", "none"),
        ] {
            builder = builder.token("text-shadow", key, value);
        }
        for (key, value) in [
            ("75", "75ms"),
            ("100", "100ms"),
            ("150", "150ms"),
            ("200", "200ms"),
            ("300", "300ms"),
            ("500", "500ms"),
            ("700", "700ms"),
            ("1000", "1000ms"),
        ] {
            builder = builder.duration(key, value);
        }
        for (key, value) in [
            ("linear", "linear"),
            ("in", "cubic-bezier(0.4, 0, 1, 1)"),
            ("out", "cubic-bezier(0, 0, 0.2, 1)"),
            ("in-out", "cubic-bezier(0.4, 0, 0.2, 1)"),
        ] {
            builder = builder.ease(key, value);
        }
        for (key, value) in [
            ("0", "0"),
            ("10", "10"),
            ("20", "20"),
            ("30", "30"),
            ("40", "40"),
            ("50", "50"),
            ("auto", "auto"),
        ] {
            builder = builder.z_index(key, value);
        }
        builder
    }

    /// Inserts or replaces a color token.
    #[must_use]
    pub fn color(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.colors.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces a spacing token.
    #[must_use]
    pub fn spacing(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.spacing.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces a breakpoint token.
    #[must_use]
    pub fn breakpoint(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.breakpoints.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces a border-radius token.
    #[must_use]
    pub fn radius(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.radii.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces a width token.
    #[must_use]
    pub fn width(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.widths.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces a height token.
    #[must_use]
    pub fn height(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.heights.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces a font-family token.
    #[must_use]
    pub fn font_family(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.font_families.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces a font-size token.
    #[must_use]
    pub fn font_size(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.font_sizes.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces a line-height token.
    #[must_use]
    pub fn line_height(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.line_heights.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces a letter-spacing token.
    #[must_use]
    pub fn letter_spacing(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.letter_spacings.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces a box-shadow token.
    #[must_use]
    pub fn shadow(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.shadows.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces a transition duration token.
    #[must_use]
    pub fn duration(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.durations.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces an easing token.
    #[must_use]
    pub fn ease(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.easings.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces a z-index token.
    #[must_use]
    pub fn z_index(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.z_indices.insert(key.into(), value.into());
        self
    }

    /// Inserts or replaces a token in a named namespace, including built-in aliases.
    #[must_use]
    pub fn token(
        mut self,
        namespace: impl Into<String>,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        let namespace = namespace.into();
        let tokens = match namespace.as_str() {
            "color" | "colors" => &mut self.colors,
            "spacing" => &mut self.spacing,
            "breakpoint" | "breakpoints" => &mut self.breakpoints,
            "radius" | "radii" => &mut self.radii,
            "width" | "widths" => &mut self.widths,
            "height" | "heights" => &mut self.heights,
            "font" | "font-family" => &mut self.font_families,
            "font-size" => &mut self.font_sizes,
            "line-height" => &mut self.line_heights,
            "letter-spacing" => &mut self.letter_spacings,
            "shadow" | "shadows" => &mut self.shadows,
            "duration" | "durations" => &mut self.durations,
            "ease" | "easings" => &mut self.easings,
            "z" | "z-index" => &mut self.z_indices,
            _ => self.custom.entry(namespace).or_default(),
        };
        tokens.insert(key.into(), value.into());
        self
    }

    /// Builds an immutable theme.
    #[must_use]
    pub fn build(self) -> Theme {
        let ordered_breakpoints = order_breakpoints(&self.breakpoints);
        let breakpoint_indices = breakpoint_indices(&ordered_breakpoints);
        Theme {
            colors: self.colors,
            spacing: self.spacing,
            ordered_breakpoints,
            breakpoint_indices,
            breakpoints: self.breakpoints,
            radii: self.radii,
            widths: self.widths,
            heights: self.heights,
            font_families: self.font_families,
            font_sizes: self.font_sizes,
            line_heights: self.line_heights,
            letter_spacings: self.letter_spacings,
            shadows: self.shadows,
            durations: self.durations,
            easings: self.easings,
            z_indices: self.z_indices,
            custom: self.custom,
        }
    }
}

#[derive(Clone, Copy)]
struct CalcValue {
    magnitude: f32,
    length_dimension: i8,
}

impl CalcValue {
    fn length(magnitude: f32) -> Self {
        Self { magnitude, length_dimension: 1 }
    }

    fn number(magnitude: f32) -> Self {
        Self { magnitude, length_dimension: 0 }
    }
}

struct CalcParser<'a> {
    depth: usize,
    input: &'a [u8],
    position: usize,
}

impl<'a> CalcParser<'a> {
    fn new(input: &'a str) -> Self {
        Self { input: input.as_bytes(), position: 0, depth: 0 }
    }

    fn parse(mut self) -> Option<CalcValue> {
        let value = self.expression()?;
        self.whitespace();
        (self.position == self.input.len()).then_some(value)
    }

    fn whitespace(&mut self) {
        while self.input.get(self.position).is_some_and(u8::is_ascii_whitespace) {
            self.position += 1;
        }
    }

    fn consume(&mut self, byte: u8) -> bool {
        self.whitespace();
        if self.input.get(self.position) == Some(&byte) {
            self.position += 1;
            true
        } else {
            false
        }
    }

    fn expression(&mut self) -> Option<CalcValue> {
        let mut value = self.term()?;
        loop {
            if self.consume(b'+') {
                let right = self.term()?;
                if value.length_dimension != right.length_dimension {
                    return None;
                }
                value.magnitude += right.magnitude;
            } else if self.consume(b'-') {
                let right = self.term()?;
                if value.length_dimension != right.length_dimension {
                    return None;
                }
                value.magnitude -= right.magnitude;
            } else {
                return Some(value);
            }
        }
    }

    fn term(&mut self) -> Option<CalcValue> {
        let mut value = self.factor()?;
        loop {
            if self.consume(b'*') {
                let right = self.factor()?;
                let dimension = value.length_dimension + right.length_dimension;
                if dimension > 1 {
                    return None;
                }
                value = CalcValue {
                    magnitude: value.magnitude * right.magnitude,
                    length_dimension: dimension,
                };
            } else if self.consume(b'/') {
                let right = self.factor()?;
                if right.magnitude == 0.0 || right.length_dimension != 0 {
                    return None;
                }
                value.magnitude /= right.magnitude;
            } else {
                return Some(value);
            }
        }
    }

    // Treat over-deep expressions like other unevaluable breakpoints. They retain
    // the original CSS and use the deterministic fallback sort key.
    fn nested_expression(&mut self) -> Option<CalcValue> {
        if self.depth == 32 {
            return None;
        }
        self.depth += 1;
        let value = self.expression();
        self.depth -= 1;
        value
    }

    fn factor(&mut self) -> Option<CalcValue> {
        self.whitespace();
        if self.consume(b'(') {
            let value = self.nested_expression()?;
            return self.consume(b')').then_some(value);
        }
        if self
            .input
            .get(self.position..)
            .is_some_and(|rest| rest.len() >= 5 && rest[..5].eq_ignore_ascii_case(b"calc("))
        {
            self.position += 5;
            let value = self.nested_expression()?;
            return self.consume(b')').then_some(value);
        }
        let negative = if self.consume(b'-') {
            true
        } else {
            self.consume(b'+');
            false
        };
        let start = self.position;
        self.position = number_end(self.input, start);
        let number = std::str::from_utf8(&self.input[start..self.position]).ok()?;
        if number.is_empty() {
            return None;
        }
        let mut magnitude: f32 = number.parse().ok()?;
        if negative {
            magnitude = -magnitude;
        }
        let unit_start = self.position;
        while self.input.get(self.position).is_some_and(u8::is_ascii_alphabetic) {
            self.position += 1;
        }
        let unit = std::str::from_utf8(&self.input[unit_start..self.position]).ok()?;
        if unit.is_empty() {
            return Some(CalcValue::number(magnitude));
        }
        if unit.eq_ignore_ascii_case("px") {
            Some(CalcValue::length(magnitude))
        } else if unit.eq_ignore_ascii_case("rem") || unit.eq_ignore_ascii_case("em") {
            Some(CalcValue::length(magnitude * 16.0))
        } else {
            None
        }
    }
}

fn parse_calc_length(value: &str) -> Option<f32> {
    if !value.get(..5).is_some_and(|prefix| prefix.eq_ignore_ascii_case("calc(")) {
        return None;
    }
    let inner = value.get(5..)?.strip_suffix(')')?;
    let parsed = CalcParser::new(inner).parse()?;
    (parsed.length_dimension == 1 && parsed.magnitude.is_finite()).then_some(parsed.magnitude)
}

/// Parses a breakpoint value into min-width pixels.
///
/// `px` values are used directly, `rem`/`em` scale by the conventional 16px
/// root, unitless numbers are read as pixels, and statically evaluable `calc()`
/// length expressions are reduced. Anything else returns `None` so the
/// breakpoint sorts deterministically after all parseable values.
#[must_use]
pub fn breakpoint_width_px(value: &str) -> Option<f32> {
    let trimmed = value.trim();
    if trimmed.get(..5).is_some_and(|prefix| prefix.eq_ignore_ascii_case("calc(")) {
        return parse_calc_length(trimmed);
    }
    let (magnitude, unit) = split_length(trimmed)?;
    let scale = if unit.eq_ignore_ascii_case("px") || unit.is_empty() {
        1.0
    } else if unit.eq_ignore_ascii_case("rem") || unit.eq_ignore_ascii_case("em") {
        16.0
    } else {
        return None;
    };
    let width = magnitude * scale;
    width.is_finite().then_some(width)
}

fn number_end(input: &[u8], start: usize) -> usize {
    let mut end = start;
    while input.get(end).is_some_and(|byte| byte.is_ascii_digit() || *byte == b'.') {
        end += 1;
    }
    if matches!(input.get(end), Some(b'e' | b'E')) {
        let exponent = end;
        end += 1;
        if matches!(input.get(end), Some(b'+' | b'-')) {
            end += 1;
        }
        let digits = end;
        while input.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if end == digits {
            end = exponent;
        }
    }
    end
}

/// Splits a finite numeric magnitude and its trimmed CSS unit suffix.
#[must_use]
pub fn split_length(value: &str) -> Option<(f32, &str)> {
    let value = value.trim();
    let start = usize::from(matches!(value.as_bytes().first(), Some(b'+' | b'-')));
    let end = number_end(value.as_bytes(), start);
    let magnitude: f32 = value[..end].parse().ok()?;
    magnitude.is_finite().then_some((magnitude, value[end..].trim()))
}

fn extend_tokens(dest: &mut BTreeMap<String, String>, source: &BTreeMap<String, String>) {
    dest.extend(source.iter().map(|(key, value)| (key.clone(), value.clone())));
}

fn breakpoint_indices(ordered: &[(String, Option<u32>)]) -> BTreeMap<String, usize> {
    ordered.iter().enumerate().map(|(index, (name, _))| (name.clone(), index)).collect()
}

fn order_breakpoints(values: &BTreeMap<String, String>) -> Vec<(String, Option<u32>)> {
    let mut ordered: Vec<_> =
        values.iter().map(|(key, value)| (key.clone(), breakpoint_width_px(value))).collect();
    ordered.sort_by(|(left_name, left), (right_name, right)| {
        match (left, right) {
            (Some(left), Some(right)) => {
                left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal)
            }
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| left_name.cmp(right_name))
    });
    ordered.into_iter().map(|(key, width)| (key, width.map(f32::to_bits))).collect()
}

fn hash_text(hash: u64, value: &str) -> u64 {
    fnv1a(fnv1a(hash, &(value.len() as u64).to_le_bytes()), value.as_bytes())
}

fn fnv1a(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    #[test]
    fn breakpoint_index_tracks_replacements_and_unresolved_values() {
        let mut theme = super::ThemeBuilder::empty()
            .breakpoint("a", "2em")
            .breakpoint("b", "32px")
            .breakpoint("unresolved", "var(--width)")
            .build();
        assert_eq!(theme.resolved_breakpoint_count(), 2);
        assert_eq!(theme.breakpoint_index("a"), Some(0));
        assert_eq!(theme.breakpoint_index("b"), Some(1));
        assert_eq!(theme.breakpoint_width_at(1), Some(32.0));
        assert_eq!(theme.resolved_breakpoint_width("unresolved"), None);
        theme.extend(&super::ThemeBuilder::empty().breakpoint("a", "4em").build());
        assert_eq!(theme.breakpoint_index("b"), Some(0));
        assert_eq!(theme.breakpoint_index("a"), Some(1));
        assert_eq!(theme.resolved_breakpoint_width("a"), Some(64.0));
        assert_eq!(theme.breakpoint_index("unresolved"), Some(2));
    }

    #[test]
    fn lengths_support_exponents_and_em_units() {
        for (value, expected) in
            [("1e2px", 100.0), ("+1.5e+1px", 15.0), ("2em", 32.0), ("1e-1rem", 1.6)]
        {
            assert_eq!(super::breakpoint_width_px(value), Some(expected), "{value}");
        }
        assert_eq!(super::breakpoint_width_px("calc(1e2px + 2em)"), Some(132.0));
        assert_eq!(super::split_length(" 2em "), Some((2.0, "em")));
        assert_eq!(super::split_length("1e999px"), None);
    }
    use super::Theme;

    #[test]
    fn builtins_provide_initial_tokens() {
        let theme = Theme::default();

        assert_eq!(theme.spacing("4"), Some("1rem"));
        assert_eq!(theme.color("red-500"), Some("#ef4444"));
        assert_eq!(theme.breakpoint("md"), Some("768px"));
        assert_eq!(theme.radius("DEFAULT"), Some("0.25rem"));

        // Full slate/indigo/emerald scales and the missing gray steps ship
        // by default so everyday Tailwind markup needs no @theme extension.
        for key in ["50", "100", "200", "300", "400", "500", "600", "700", "800", "900", "950"] {
            assert!(theme.color(&format!("slate-{key}")).is_some(), "slate-{key}");
            assert!(theme.color(&format!("indigo-{key}")).is_some(), "indigo-{key}");
            assert!(theme.color(&format!("emerald-{key}")).is_some(), "emerald-{key}");
            assert!(theme.color(&format!("gray-{key}")).is_some(), "gray-{key}");
        }
        assert_eq!(theme.color("slate-50"), Some("#f8fafc"));
        assert_eq!(theme.color("indigo-600"), Some("#4f46e5"));
        assert_eq!(theme.color("emerald-800"), Some("#065f46"));
        assert_eq!(theme.color("gray-600"), Some("#4b5563"));
        assert_eq!(theme.radius("xl"), Some("0.75rem"));
        assert_eq!(theme.radius("2xl"), Some("1rem"));
    }

    #[test]
    fn empty_builder_omits_baseline_tokens() {
        let theme = super::ThemeBuilder::empty().build();

        assert_eq!(theme.color("red-500"), None);
        assert_eq!(theme.spacing("4"), None);
        assert_eq!(theme.breakpoint("md"), None);
    }

    #[test]
    fn token_listing_preserves_built_in_namespace_order_and_sorts_custom_entries() {
        let theme = super::ThemeBuilder::empty()
            .token("z-custom", "a", "1")
            .token("a-custom", "z", "2")
            .token("a-custom", "a", "3")
            .breakpoint("sm", "640px")
            .spacing("2", "0.5rem")
            .color("indigo", "blue")
            .build();
        let tokens = theme.tokens();
        let keys = tokens
            .iter()
            .map(|token| (token.namespace.as_str(), token.key.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            keys,
            [
                ("color", "indigo"),
                ("spacing", "2"),
                ("breakpoint", "sm"),
                ("a-custom", "a"),
                ("a-custom", "z"),
                ("z-custom", "a"),
            ]
        );
    }

    #[test]
    fn custom_tokens_change_a_stable_fingerprint() {
        let first = Theme::default().fingerprint();
        let second = Theme::builder().color("brand-500", "#123456").build().fingerprint();

        assert_ne!(first, second);
    }

    #[test]
    fn rejects_structural_css_fragments_in_theme_values() {
        let theme = Theme::builder().breakpoint("evil", "0px){body{color:red}").build();

        let error = theme.validate().expect_err("unsafe theme values are rejected");

        assert_eq!(error.namespace(), "breakpoint");
        assert_eq!(error.key(), "evil");
    }
}
