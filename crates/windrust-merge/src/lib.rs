//! Semantic conflict merging for utility class lists.
//!
//! The merger is intentionally conservative: it removes an earlier class only when every CSS
//! dimension produced by that class is produced again by a later class in the same variant and
//! importance scope. Composable custom properties therefore merge independently while unrelated
//! classes are preserved.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

use windrust_css_ir::CssDeclaration;
use windrust_syntax::{parse, CandidateAst, ValueAst};
use windrust_theme::Theme;
use windrust_utilities::{resolve, ResolvedUtility, UtilityRegistry};

static BUILTIN_REGISTRY: LazyLock<UtilityRegistry> = LazyLock::new(UtilityRegistry::new);

/// Merges conflicting classes in `input` using the semantic utility registry.
///
/// Variants must match exactly for two classes to conflict. Unknown or invalid classes are
/// preserved because the merger cannot prove which declarations they control. Whitespace is
/// normalized to single spaces.
#[must_use]
pub fn merge_classes(input: &str, theme: &Theme, registry: &UtilityRegistry) -> String {
    let tokens = input.split_whitespace().collect::<Vec<_>>();
    if tokens.len() < 2 {
        return tokens.join(" ");
    }

    let classes =
        tokens.iter().map(|token| ClassDimensions::new(token, theme, registry)).collect::<Vec<_>>();
    let mut covered_by_scope = HashMap::<&str, ScopeCoverage<'_>>::new();
    let mut keep = vec![true; classes.len()];

    for index in (0..classes.len()).rev() {
        let Some(class) = classes[index].as_ref() else {
            continue;
        };
        let covered = covered_by_scope.entry(&class.scope).or_default();
        if class
            .outline_style_dimension
            .as_ref()
            .is_some_and(|dimension| covered.direct.contains(dimension.as_str()))
            || class.dimensions.iter().all(|dimension| dimension_covered(covered, dimension))
        {
            keep[index] = false;
        } else {
            covered.direct.extend(class.coverage.iter().map(String::as_str));
            if class.safe_cross_edge_source {
                covered.cross_edges.extend(class.dimensions.iter().map(String::as_str));
            }
        }
    }

    tokens
        .into_iter()
        .zip(keep)
        .filter_map(|(token, keep)| keep.then_some(token))
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Default)]
struct ScopeCoverage<'a> {
    direct: HashSet<&'a str>,
    cross_edges: HashSet<&'a str>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ClassDimensions {
    scope: String,
    dimensions: HashSet<String>,
    coverage: HashSet<String>,
    outline_style_dimension: Option<String>,
    safe_cross_edge_source: bool,
}

impl ClassDimensions {
    fn new(token: &str, theme: &Theme, registry: &UtilityRegistry) -> Option<Self> {
        let candidate = parse(token).ok()?;
        let resolved = resolve(&candidate, theme, registry).ok()?;
        if resolved.declarations().is_empty() {
            return None;
        }
        let mut scope =
            candidate.variants().iter().map(|variant| variant.raw()).collect::<Vec<_>>().join(":");
        scope.push_str(if candidate.is_important() { "|important" } else { "|normal" });
        let target = selector_target(resolved.selector()).to_owned();
        let outline_style_dimension = is_builtin_outline_style(&candidate, theme, &resolved)
            .then(|| format!("{target}|outline-style"));
        let builtin_container = candidate.utility().raw() == "container"
            && resolved.order() == 9
            && resolved.declarations().len() == 1
            && resolved.declarations()[0].property() == "width"
            && resolved.declarations()[0].value() == "100%";
        let mut dimensions: HashSet<String> = resolved
            .declarations()
            .iter()
            .flat_map(declaration_dimensions)
            .map(|dimension| format!("{target}|{dimension}"))
            .collect();
        let mut coverage = dimensions.clone();
        for declaration in resolved.declarations() {
            add_physical_shorthand_coverage(&mut coverage, &target, declaration.property());
        }
        let safe_cross_edge_source = candidate.utility().arbitrary_property().is_none()
            && !matches!(
                candidate.utility().value(),
                Some(
                    ValueAst::Arbitrary { .. }
                        | ValueAst::TypedArbitrary { .. }
                        | ValueAst::CustomProperty { .. }
                )
            );
        if builtin_container {
            dimensions.insert("container-responsive-max-widths".to_owned());
            coverage.insert("container-responsive-max-widths".to_owned());
        }
        if is_builtin_gradient(&candidate, theme, &resolved) {
            strip_gradient_infrastructure(&mut dimensions, is_gradient_image(&candidate));
            strip_gradient_infrastructure(&mut coverage, is_gradient_image(&candidate));
        }
        if resolved.declarations().iter().any(|declaration| {
            declaration.property() == "background-image"
                && !declaration.value().contains("--tw-gradient")
        }) {
            coverage.insert(format!("{target}|--tw-gradient-stops"));
            coverage.insert(format!("{target}|--tw-gradient-via-stops"));
        }
        Some(Self { scope, dimensions, coverage, outline_style_dimension, safe_cross_edge_source })
    }
}

fn is_builtin_gradient(
    candidate: &CandidateAst<'_>,
    theme: &Theme,
    resolved: &ResolvedUtility,
) -> bool {
    let family = candidate.utility().family();
    let gradient_image = is_gradient_image(candidate);
    if !(gradient_image || matches!(family, "from" | "via" | "to")) {
        return false;
    }
    resolve(candidate, theme, &BUILTIN_REGISTRY).is_ok_and(|builtin| &builtin == resolved)
}

fn is_gradient_image(candidate: &CandidateAst<'_>) -> bool {
    matches!(candidate.utility().family(), "bg-linear" | "bg-radial" | "bg-conic")
        || candidate.utility().raw().starts_with("bg-linear-to-")
        || candidate.utility().raw().starts_with("bg-gradient-to-")
}

fn strip_gradient_infrastructure(dimensions: &mut HashSet<String>, image_context: bool) {
    dimensions.retain(|dimension| {
        dimension.split_once('|').is_none_or(|(_, property)| {
            if image_context {
                !property.starts_with("gradient-")
            } else {
                !property.starts_with("--tw-gradient-")
            }
        })
    });
}

fn is_builtin_outline_style(
    candidate: &CandidateAst<'_>,
    theme: &Theme,
    resolved: &ResolvedUtility,
) -> bool {
    if outline_style_group(candidate).is_none() {
        return false;
    }
    resolve(candidate, theme, &BUILTIN_REGISTRY).is_ok_and(|builtin| &builtin == resolved)
}

fn outline_style_group(candidate: &CandidateAst<'_>) -> Option<&'static str> {
    let utility = candidate.utility();
    if utility.family() != "outline" {
        return None;
    }
    match utility.value() {
        None => Some("style"),
        Some(ValueAst::Named("solid" | "dashed" | "dotted" | "double" | "hidden" | "none")) => {
            Some("style")
        }
        _ => None,
    }
}
fn dimension_covered(covered: &ScopeCoverage<'_>, dimension: &str) -> bool {
    if covered.direct.contains(dimension) {
        return true;
    }
    let Some((target, property)) = dimension.split_once('|') else { return false };
    let Some((family, side, suffix)) = edge_dimension(property) else { return false };
    // Which physical side an inline/block edge represents depends on writing mode and
    // direction. Only a complete opposite set is guaranteed to cover the dimension.
    let opposite = if side.contains('-') {
        ["top", "right", "bottom", "left"]
    } else {
        ["inline-start", "inline-end", "block-start", "block-end"]
    };
    opposite.iter().all(|opposite_side| {
        covered
            .cross_edges
            .contains(format!("{target}|{}", edge_property(family, opposite_side, suffix)).as_str())
    })
}

fn edge_dimension(property: &str) -> Option<(&str, &str, &str)> {
    const SIDES: &[&str] = &[
        "top",
        "right",
        "bottom",
        "left",
        "inline-start",
        "inline-end",
        "block-start",
        "block-end",
    ];
    if SIDES[..4].contains(&property) {
        return Some(("inset", property, ""));
    }
    for family in ["margin", "padding", "inset", "scroll-margin", "scroll-padding", "border"] {
        let Some(tail) = property.strip_prefix(family).and_then(|tail| tail.strip_prefix('-'))
        else {
            continue;
        };
        if family == "border" {
            for suffix in ["width", "style", "color"] {
                if let Some(side) =
                    tail.strip_suffix(suffix).and_then(|tail| tail.strip_suffix('-'))
                {
                    if SIDES.contains(&side) {
                        return Some((family, side, suffix));
                    }
                }
            }
        } else if SIDES.contains(&tail) {
            return Some((family, tail, ""));
        }
    }
    None
}

fn edge_property(family: &str, side: &str, suffix: &str) -> String {
    if family == "inset" && !side.contains('-') {
        side.to_owned()
    } else if suffix.is_empty() {
        format!("{family}-{side}")
    } else {
        format!("{family}-{side}-{suffix}")
    }
}

// Preserve existing direct coverage from a single physical shorthand to logical edges.
// Composite cross-edge coverage is separately gated on known utility values.
fn add_physical_shorthand_coverage(coverage: &mut HashSet<String>, target: &str, property: &str) {
    let (family, suffix) = match property {
        "margin" | "padding" | "inset" | "scroll-margin" | "scroll-padding" => (property, ""),
        "border-width" => ("border", "width"),
        "border-style" => ("border", "style"),
        "border-color" => ("border", "color"),
        _ => return,
    };
    for side in ["inline-start", "inline-end", "block-start", "block-end"] {
        coverage.insert(format!("{target}|{}", edge_property(family, side, suffix)));
    }
}

fn selector_target(selector: &str) -> &str {
    let bytes = selector.as_bytes();
    let mut index = 0;
    let mut parentheses = 0_u32;
    let mut brackets = 0_u32;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => {
                index += 1;
                if index < bytes.len() {
                    if bytes[index].is_ascii_hexdigit() {
                        let mut digits = 0;
                        while index < bytes.len() && digits < 6 && bytes[index].is_ascii_hexdigit()
                        {
                            index += 1;
                            digits += 1;
                        }
                        if index < bytes.len() && bytes[index].is_ascii_whitespace() {
                            index += 1;
                        }
                    } else {
                        index += 1;
                    }
                }
            }
            b'(' if brackets == 0 => {
                parentheses = parentheses.saturating_add(1);
                index += 1;
            }
            b')' if parentheses > 0 => {
                parentheses -= 1;
                index += 1;
            }
            b'[' => {
                brackets = brackets.saturating_add(1);
                index += 1;
            }
            b']' if brackets > 0 => {
                brackets -= 1;
                index += 1;
            }
            b'>' | b'+' | b'~' if parentheses == 0 && brackets == 0 => {
                return &selector[index..];
            }
            byte if byte.is_ascii_whitespace() && parentheses == 0 && brackets == 0 => {
                return &selector[index..];
            }
            _ => index += 1,
        }
    }
    ""
}

fn declaration_dimensions(declaration: &CssDeclaration) -> Vec<String> {
    declaration_dimension_names(declaration.property())
}

fn logical_shorthand(property: &str) -> Option<(&str, &str, &str)> {
    let (base, suffix) = match property.strip_prefix("border-") {
        Some(_) => property.rsplit_once('-')?,
        None => (property, ""),
    };
    if !matches!(suffix, "" | "width" | "style" | "color") {
        return None;
    }
    let (family, axis) = base.rsplit_once('-')?;
    if !matches!(axis, "inline" | "block")
        || !matches!(
            family,
            "margin" | "padding" | "inset" | "scroll-margin" | "scroll-padding" | "border"
        )
    {
        return None;
    }
    Some((family, axis, suffix))
}

fn declaration_dimension_names(property: &str) -> Vec<String> {
    // Expand logical shorthands into their individual logical edges, so a combination of
    // inline/block longhands can replace a shorthand without assuming one writing mode.
    if let Some((family, axis, suffix)) = logical_shorthand(property) {
        return ["start", "end"]
            .into_iter()
            .map(|side| edge_property(family, &format!("{axis}-{side}"), suffix))
            .collect();
    }
    match property {
        "--tw-gradient-from" => vec!["gradient-from".to_owned()],
        "--tw-gradient-via" => vec!["gradient-via".to_owned()],
        "--tw-gradient-to" => vec!["gradient-to".to_owned()],
        "--tw-gradient-from-position" => vec!["gradient-from-position".to_owned()],
        "--tw-gradient-via-position" => vec!["gradient-via-position".to_owned()],
        "--tw-gradient-to-position" => vec!["gradient-to-position".to_owned()],
        "margin" => ["margin-top", "margin-right", "margin-bottom", "margin-left"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        "padding" => ["padding-top", "padding-right", "padding-bottom", "padding-left"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        "inset" => ["top", "right", "bottom", "left"].into_iter().map(str::to_owned).collect(),
        "border-width" | "border-style" | "border-color" => {
            let kind = property.strip_prefix("border-").unwrap_or_default();
            ["top", "right", "bottom", "left"]
                .into_iter()
                .map(|side| format!("border-{side}-{kind}"))
                .collect()
        }
        "overflow" => ["overflow-x", "overflow-y"].into_iter().map(str::to_owned).collect(),
        "gap" => ["row-gap", "column-gap"].into_iter().map(str::to_owned).collect(),
        "scroll-margin" => [
            "scroll-margin-top",
            "scroll-margin-right",
            "scroll-margin-bottom",
            "scroll-margin-left",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        "scroll-padding" => [
            "scroll-padding-top",
            "scroll-padding-right",
            "scroll-padding-bottom",
            "scroll-padding-left",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        "outline" => ["outline-width", "outline-style", "outline-color"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        "grid-column" => {
            ["grid-column-start", "grid-column-end"].into_iter().map(str::to_owned).collect()
        }
        "grid-row" => ["grid-row-start", "grid-row-end"].into_iter().map(str::to_owned).collect(),
        _ => vec![property.to_owned()],
    }
}

#[cfg(test)]
mod tests {
    use windrust_theme::Theme;
    use windrust_utilities::UtilityRegistry;

    use super::merge_classes;

    fn merge(input: &str) -> String {
        merge_classes(input, &Theme::default(), &UtilityRegistry::new())
    }

    #[test]
    fn keeps_custom_classes_that_emit_no_declarations() {
        let mut registry = UtilityRegistry::new();
        registry
            .register("ghost", windrust_utilities::UtilityDefinition::composite(Vec::new(), 500));
        assert_eq!(merge_classes("p-2 ghost p-4", &Theme::default(), &registry), "ghost p-4");
    }

    #[test]
    fn gradient_and_outline_classification_reuse_the_builtin_registry() {
        use super::BUILTIN_REGISTRY;

        let first = std::sync::LazyLock::force(&BUILTIN_REGISTRY);
        assert_eq!(
            merge("from-red-500 from-blue-500 outline-solid outline-dashed"),
            "from-blue-500 outline-dashed"
        );
        assert!(std::ptr::eq(first, std::sync::LazyLock::force(&BUILTIN_REGISTRY)));
    }

    #[test]
    fn later_border_or_inset_shorthand_covers_earlier_edges() {
        assert_eq!(merge("border-t-2 border-4"), "border-4");
        assert_eq!(merge("border-t-red-500 border-blue-500"), "border-blue-500");
        assert_eq!(merge("inset-x-2 inset-y-2 inset-4"), "inset-4");
        assert_eq!(merge("inset-4 inset-x-2"), "inset-4 inset-x-2");
    }

    #[test]
    fn later_shorthand_overrides_earlier_axis_padding() {
        assert_eq!(merge("px-2 p-4"), "p-4");
        assert_eq!(merge("p-4 px-2"), "p-4 px-2");
        assert_eq!(merge("pt-1 px-2 p-4"), "p-4");
    }

    #[test]
    fn composable_custom_properties_merge_independently() {
        assert_eq!(merge("translate-x-2 translate-x-4"), "translate-x-4");
        assert_eq!(merge("translate-x-2 rotate-45"), "translate-x-2 rotate-45");
        assert_eq!(merge("ring-2 ring-4"), "ring-4");
        assert_eq!(merge("ring-2 ring-red-500"), "ring-2 ring-red-500");
        assert_eq!(merge("blur-sm brightness-50"), "blur-sm brightness-50");
    }

    #[test]
    fn variants_and_importance_scope_conflicts() {
        assert_eq!(merge("hover:p-2 hover:p-4"), "hover:p-4");
        assert_eq!(merge("2xl:p-2 2xl:p-4"), "2xl:p-4");
        assert_eq!(merge("p-2 hover:p-4"), "p-2 hover:p-4");
        assert_eq!(merge("p-2 p-4!"), "p-2 p-4!");
    }

    #[test]
    fn relational_and_composite_utilities_are_not_overmerged() {
        assert_eq!(merge("space-x-2 ml-4"), "space-x-2 ml-4");
        assert_eq!(merge("space-x-2 space-x-4"), "space-x-4");
        assert_eq!(merge("container w-full"), "container w-full");
        assert_eq!(merge("container container w-full"), "container w-full");
    }

    #[test]
    fn grid_and_logical_shorthands_cover_their_longhands() {
        assert_eq!(merge("col-start-2 col-end-3 col-span-full"), "col-span-full");
        assert_eq!(merge("row-start-2 row-end-3 row-span-full"), "row-span-full");
        assert_eq!(merge("ms-4 me-2 m-4"), "m-4");
        assert_eq!(merge("ps-4 pe-2 p-4"), "p-4");
        assert_eq!(merge("p-8 px-4 py-4"), "px-4 py-4");
        assert_eq!(merge("m-8 mx-4 my-4"), "mx-4 my-4");
        assert_eq!(merge("ps-8 p-4 px-2 py-2"), "px-2 py-2");
        assert_eq!(merge("ms-8 m-4 mx-2 my-2"), "mx-2 my-2");
    }

    #[test]
    fn physical_shorthands_cover_logical_properties_only_in_the_forward_direction() {
        for (physical, logical) in [
            ("border-width", "border-inline-start-width"),
            ("border-style", "border-block-end-style"),
            ("border-color", "border-inline-color"),
            ("scroll-padding", "scroll-padding-block-start"),
            ("scroll-margin", "scroll-margin-inline"),
            ("margin", "margin-block-end"),
            ("padding", "padding-block"),
            ("inset", "inset-inline-start"),
        ] {
            let full = format!("[{physical}:1px]");
            let part = format!("[{logical}:2px]");
            assert_eq!(merge(&format!("{part} {full}")), full, "{physical} {logical}");
            assert_eq!(
                merge(&format!("{full} {part}")),
                format!("{full} {part}"),
                "{physical} {logical}"
            );
        }
    }

    #[test]
    fn complete_logical_and_physical_edges_replace_one_another_but_partial_sets_do_not() {
        assert_eq!(merge("ms-4 my-2 mx-2"), "my-2 mx-2");
        assert_eq!(merge("start-4 top-2 right-2 bottom-2 left-2"), "top-2 right-2 bottom-2 left-2");
        assert_eq!(
            merge("[scroll-margin-block:1px] scroll-mx-2 scroll-my-2"),
            "scroll-mx-2 scroll-my-2"
        );
        assert_eq!(
            merge("[border-inline-start-width:1px] border-t-2 border-r-2 border-b-2 border-l-2"),
            "border-t-2 border-r-2 border-b-2 border-l-2"
        );
        assert_eq!(merge("scroll-m-4 scroll-mx-2 scroll-my-2"), "scroll-mx-2 scroll-my-2");
        assert_eq!(merge("ms-4 mx-2"), "ms-4 mx-2");
        assert_eq!(merge("p-4 [padding-inline:1rem]"), "p-4 [padding-inline:1rem]");
        assert_eq!(merge("hover:ms-4 my-2 mx-2"), "hover:ms-4 my-2 mx-2");
    }

    #[test]
    fn arbitrary_composite_edges_do_not_claim_cross_domain_coverage() {
        for input in [
            "pt-4 [padding-inline:invalid] [padding-block:invalid]",
            "ms-4 mx-[invalid] my-[invalid]",
            "scroll-mt-4 scroll-mx-(--x) scroll-my-(--y)",
        ] {
            assert_eq!(merge(input), input);
        }
    }

    #[test]
    fn later_outline_styles_replace_composite_hidden_outlines() {
        assert_eq!(merge("focus:outline-hidden focus:outline-dashed"), "focus:outline-dashed");
        assert_eq!(
            merge("focus-visible:outline-none focus-visible:outline-dashed"),
            "focus-visible:outline-dashed"
        );
        assert_eq!(merge("outline-2 outline-dashed"), "outline-2 outline-dashed");
        assert_eq!(merge("outline-hidden [outline-style:dashed]"), "[outline-style:dashed]");
    }

    #[test]
    fn custom_outline_redefinitions_disable_builtin_style_grouping() {
        let mut registry = UtilityRegistry::new();
        registry.register(
            "outline-dashed",
            windrust_utilities::UtilityDefinition::static_declaration("opacity", "0.5", 170),
        );
        assert_eq!(
            merge_classes("outline outline-dashed", &Theme::default(), &registry),
            "outline outline-dashed"
        );
    }

    #[test]
    fn independent_numeric_font_variants_are_composable() {
        assert_eq!(merge("slashed-zero tabular-nums"), "slashed-zero tabular-nums");
        assert_eq!(merge("lining-nums oldstyle-nums"), "oldstyle-nums");
        assert_eq!(merge("proportional-nums tabular-nums"), "tabular-nums");
        assert_eq!(merge("slashed-zero normal-nums tabular-nums"), "normal-nums tabular-nums");
    }

    #[test]
    fn gradient_stops_merge_by_composed_slot_not_infrastructure() {
        assert_eq!(merge("via-blue-500 from-red-500"), "via-blue-500 from-red-500");
        assert_eq!(merge("from-red-500 via-blue-500"), "from-red-500 via-blue-500");
        assert_eq!(merge("via-blue-500 via-red-500"), "via-red-500");
        assert_eq!(merge("from-red-500 from-blue-500"), "from-blue-500");
        assert_eq!(merge("from-red-500 from-10%"), "from-red-500 from-10%");
    }

    #[test]
    fn gradient_image_local_context_does_not_replace_explicit_stops() {
        assert_eq!(
            merge("from-red-500 to-blue-500 bg-linear-to-r"),
            "from-red-500 to-blue-500 bg-linear-to-r"
        );
        assert_eq!(
            merge("bg-linear-to-r from-red-500 to-blue-500"),
            "bg-linear-to-r from-red-500 to-blue-500"
        );
    }

    #[test]
    fn non_gradient_background_image_replaces_gradient_initialization() {
        assert_eq!(merge("bg-linear-to-r bg-none"), "bg-none");
        assert_eq!(
            merge("bg-linear-to-r [background-image:url(image.png)]"),
            "[background-image:url(image.png)]"
        );
    }

    #[test]
    fn custom_gradient_image_preserves_native_stop_initialization() {
        assert_eq!(
            merge("bg-linear-to-r [background-image:linear-gradient(var(--tw-gradient-stops))]"),
            "bg-linear-to-r [background-image:linear-gradient(var(--tw-gradient-stops))]"
        );
    }

    #[test]
    fn arbitrary_gradient_endpoint_properties_merge_by_composed_slot() {
        assert_eq!(merge("to-blue-500 [--tw-gradient-to:red]"), "[--tw-gradient-to:red]");
        assert_eq!(merge("[--tw-gradient-to:red] to-blue-500"), "to-blue-500");
        assert_eq!(
            merge("from-red-500 [--tw-gradient-from-position:20%]"),
            "from-red-500 [--tw-gradient-from-position:20%]"
        );
    }

    #[test]
    fn custom_object_classes_do_not_cover_valid_positions() {
        assert_eq!(merge("object-left object-thumbnail"), "object-left object-thumbnail");
    }

    #[test]
    fn unknown_classes_are_preserved() {
        assert_eq!(merge("p-2 unknown-class p-4"), "unknown-class p-4");
    }
}
