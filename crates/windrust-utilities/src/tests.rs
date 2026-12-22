use super::values::top_level_comma_parts;
#[test]
fn fingerprint_distinguishes_equal_order_definition_types() {
    assert_ne!(
        super::UtilityDefinition::DivideStyleColor { order: 45 }.fingerprint(),
        super::UtilityDefinition::ObjectPosition { order: 45 }.fingerprint(),
    );
}

#[test]
fn negative_padding_is_rejected_while_negative_margin_remains_supported() {
    let theme = windrust_theme::Theme::default();
    let registry = super::UtilityRegistry::new();

    for raw in ["-p-4", "-px-4", "-py-4", "-ps-4", "-pe-4", "-pt-4", "-pr-4", "-pb-4", "-pl-4"] {
        let ast = windrust_syntax::parse(raw).expect("valid candidate syntax");
        let err = super::resolve(&ast, &theme, &registry).expect_err("padding cannot be negative");
        assert_eq!(err.kind(), super::UtilityErrorKind::UnsupportedNegative, "{raw}");
    }

    for raw in ["-m-4", "-mx-4", "-my-4", "-ms-4", "-me-4", "-mt-4", "-mr-4", "-mb-4", "-ml-4"] {
        let ast = windrust_syntax::parse(raw).expect("valid candidate syntax");
        super::resolve(&ast, &theme, &registry).expect("margin supports negative values");
    }

    assert_eq!(
        registry.descriptor("p").expect("padding descriptor").negative_policy,
        super::NegativePolicy::Unsupported
    );
    assert_eq!(
        registry.descriptor("m").expect("margin descriptor").negative_policy,
        super::NegativePolicy::Allowed
    );
}

#[test]
fn scale_descriptor_matches_negative_resolution() {
    let registry = UtilityRegistry::new();
    assert_eq!(
        registry.descriptor("scale").expect("scale descriptor").negative_policy,
        super::NegativePolicy::Allowed
    );
    resolve(&parse("-scale-50").expect("valid candidate"), &Theme::default(), &registry)
        .expect("negative scale resolves");
}

#[test]
fn negative_spacing_rejects_keyword_values() {
    let theme = windrust_theme::Theme::default();
    let registry = super::UtilityRegistry::new();
    for raw in ["-ml-auto", "-m-[min-content]", "-m-[inherit]"] {
        let ast = windrust_syntax::parse(raw).expect("valid candidate syntax");
        let err = super::resolve(&ast, &theme, &registry).expect_err("keywords cannot be negated");
        assert_eq!(err.kind(), super::UtilityErrorKind::InvalidValue, "{raw}");
    }
}

use windrust_syntax::parse;
use windrust_theme::Theme;

use super::{
    escape_class_selector, resolve, UtilityDefinition, UtilityErrorKind, UtilityRegistry,
    ValueNamespace,
};

#[test]
fn resolves_match_utility_templates_with_typed_values() {
    let mut registry = UtilityRegistry::new();
    registry.register(
        "scroll-m",
        UtilityDefinition::match_utility(
            vec![
                ("scroll-margin-top".to_owned(), "calc({{value}} + 1px)".to_owned()),
                ("scroll-margin-bottom".to_owned(), "{{value}}".to_owned()),
            ],
            ValueNamespace::Length,
            true,
            true,
            240,
        ),
    );
    let theme = Theme::default();

    let resolved = resolve(&parse("-scroll-m-[2rem]").expect("valid candidate"), &theme, &registry)
        .expect("match utility resolves");
    assert_eq!(resolved.declarations()[0].value(), "calc(-2rem + 1px)");
    assert_eq!(resolved.declarations()[1].value(), "-2rem");

    let custom = resolve(
        &parse("scroll-m-(length:--scroll-offset)").expect("valid candidate"),
        &theme,
        &registry,
    )
    .expect("typed custom property resolves");
    assert_eq!(custom.declarations()[1].value(), "var(--scroll-offset)");
    assert!(
        resolve(&parse("scroll-m").expect("candidate syntax is valid"), &theme, &registry).is_err()
    );
}

#[test]
fn custom_object_registrations_can_use_named_values() {
    let mut registry = UtilityRegistry::new();
    registry.register(
        "object",
        UtilityDefinition::functional("object-position", ValueNamespace::Keyword, true, false, 20),
    );
    let theme = Theme::default();

    let resolved = resolve(&parse("object-hero").expect("valid candidate"), &theme, &registry)
        .expect("custom object registration resolves");

    assert_eq!(resolved.declarations()[0].value(), "hero");
}

#[test]
fn comma_splitting_ignores_escaped_quotes() {
    assert_eq!(top_level_comma_parts(r"var(--a,x\'),url(y)"), vec![r"var(--a,x\')", "url(y)"]);
}

#[test]
fn resolves_reverse_space_and_divide_composition() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();

    let spacing = resolve(&parse("space-x-4").expect("valid candidate"), &theme, &registry)
        .expect("space utility resolves");
    assert!(!spacing
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "--tw-space-x-reverse"));
    assert!(spacing
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "margin-right"
            && declaration.value() == "calc(1rem * var(--tw-space-x-reverse, 0))"));
    assert!(spacing
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "margin-left"
            && declaration.value() == "calc(1rem * calc(1 - var(--tw-space-x-reverse, 0)))"));

    let reverse = resolve(&parse("space-y-reverse").expect("valid candidate"), &theme, &registry)
        .expect("reverse utility resolves");
    assert!(reverse.selector().contains("> :not(:last-child) ~ *"));
    assert_eq!(reverse.declarations()[0].property(), "--tw-space-y-reverse");

    let divide = resolve(&parse("divide-y-2").expect("valid candidate"), &theme, &registry)
        .expect("divide utility resolves");
    assert!(divide
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "border-bottom-width"
            && declaration.value() == "calc(2px * var(--tw-divide-y-reverse, 0))"));
}

#[test]
fn divide_uses_axis_specific_widths_and_preserves_explicit_colors() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();

    for raw in [
        "divide-[2px]",
        "divide-[_2px_]",
        "divide-[-2px]",
        "divide-[thick]",
        "divide-[calc(2px_+_1px)]",
    ] {
        let candidate = parse(raw).expect("valid candidate");
        let error = resolve(&candidate, &theme, &registry).expect_err("not a divider color");
        assert_eq!(error.kind(), super::UtilityErrorKind::InvalidValue, "{raw}");
    }

    for (raw, property, value) in [
        ("divide-[red]", "border-color", "red"),
        ("divide-[var(--divider)]", "border-color", "var(--divider)"),
        ("divide-(--divider)", "border-color", "var(--divider)"),
        ("divide-[_var(--divider)_]", "border-color", " var(--divider) "),
        ("divide-[color:var(--divider)]", "border-color", "var(--divider)"),
        ("divide-(color:--divider)", "border-color", "var(--divider)"),
        ("divide-dashed", "border-style", "dashed"),
        (
            "divide-x-[2px]",
            "border-left-width",
            "calc(2px * calc(1 - var(--tw-divide-x-reverse, 0)))",
        ),
    ] {
        let candidate = parse(raw).expect("valid candidate");
        let resolved = resolve(&candidate, &theme, &registry).expect("supported divider");
        assert!(resolved.selector().contains("> :not(:last-child) ~ *"), "{raw}");
        assert!(
            resolved
                .declarations()
                .iter()
                .any(|decl| decl.property() == property && decl.value() == value),
            "{raw}: {:?}",
            resolved.declarations(),
        );
    }
}

#[test]
fn keyword_space_and_divide_values_remain_outside_calc() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();

    let spacing = resolve(&parse("space-x-[auto]").expect("valid candidate"), &theme, &registry)
        .expect("auto spacing resolves");
    assert!(spacing.declarations().iter().any(|declaration| declaration.property()
        == "margin-left"
        && declaration.value() == "auto"));
    assert!(spacing
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "margin-right" && declaration.value() == "0"));
    assert!(!spacing
        .declarations()
        .iter()
        .any(|declaration| declaration.value().contains("calc(auto")));

    let divide = resolve(&parse("divide-x-[thick]").expect("valid candidate"), &theme, &registry)
        .expect("keyword divider resolves");
    assert!(divide
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "border-left-width"
            && declaration.value() == "thick"));
    assert!(divide
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "border-right-width"
            && declaration.value() == "0"));
    assert!(!divide
        .declarations()
        .iter()
        .any(|declaration| declaration.value().contains("calc(thick")));
}

#[test]
fn css_math_sizes_use_reverse_composition() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();

    let spacing =
        resolve(&parse("space-x-[min(1rem,2vw)]").expect("valid candidate"), &theme, &registry)
            .expect("math spacing resolves");

    assert!(spacing
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "margin-right"
            && declaration.value().contains("calc(min(1rem,2vw) * var(--tw-space-x-reverse, 0))")));
}

#[test]
fn custom_reverse_composites_use_their_own_selector() {
    let mut registry = UtilityRegistry::default();
    registry.register(
        "space-x-reverse",
        UtilityDefinition::composite(vec![("color".to_owned(), "red".to_owned())], 24),
    );
    let theme = Theme::default();

    let resolved = resolve(&parse("space-x-reverse").expect("valid candidate"), &theme, &registry)
        .expect("custom composite resolves");

    assert_eq!(resolved.selector(), ".space-x-reverse");
}

#[test]
fn resolves_static_spacing_and_color_utilities() {
    let registry = UtilityRegistry::new();
    let theme = Theme::default();

    let padding = resolve(&parse("p-4").expect("valid candidate"), &theme, &registry)
        .expect("known spacing value");
    let color = resolve(&parse("bg-red-500").expect("valid candidate"), &theme, &registry)
        .expect("known color value");

    assert_eq!(padding.selector(), ".p-4");
    assert_eq!(padding.declarations()[0].value(), "1rem");
    assert_eq!(color.declarations()[0].value(), "#ef4444");
}

#[test]
fn resolves_variants_ready_selectors_and_arbitrary_values() {
    let registry = UtilityRegistry::new();
    let theme = Theme::default();
    let candidate = parse("!hover:bg-[rgb(1_2_3)]").expect("valid candidate");
    let resolved = resolve(&candidate, &theme, &registry).expect("safe arbitrary color");

    assert_eq!(resolved.selector(), r".\!hover\:bg-\[rgb\(1_2_3\)\]");
    assert_eq!(resolved.declarations()[0].value(), "rgb(1 2 3)");
    assert!(resolved.declarations()[0].is_important());
}

#[test]
fn resolves_text_wrap_snap_and_column_width_utilities() {
    let registry = UtilityRegistry::new();
    let theme = Theme::default();
    for (candidate, value) in [
        ("bg-linear-45", "linear-gradient(45deg, var(--tw-gradient-stops))"),
        ("-bg-linear-45", "linear-gradient(calc(-1 * 45deg), var(--tw-gradient-stops))"),
        ("bg-conic-45", "conic-gradient(from 45deg, var(--tw-gradient-stops))"),
        ("bg-radial", "radial-gradient(var(--tw-gradient-stops))"),
        (
            "bg-radial-[circle_at_center]",
            "radial-gradient(circle at center, var(--tw-gradient-stops))",
        ),
    ] {
        let resolved =
            resolve(&parse(candidate).expect("gradient image is valid"), &theme, &registry)
                .expect("gradient image resolves");
        let image = resolved
            .declarations()
            .iter()
            .find(|declaration| declaration.property() == "background-image")
            .expect("gradient image declaration is present");
        assert_eq!(image.value(), value);
        assert!(resolved
            .declarations()
            .iter()
            .any(|declaration| declaration.property() == "--tw-gradient-via-stops"));
    }

    for (candidate, property, value) in [
        ("text-wrap", "text-wrap", "wrap"),
        ("text-nowrap", "text-wrap", "nowrap"),
        ("columns-xs", "columns", "20rem"),
        ("columns-7xl", "columns", "80rem"),
        ("snap-none", "scroll-snap-type", "none"),
        ("snap-mandatory", "--tw-scroll-snap-strictness", "mandatory"),
    ] {
        let resolved = resolve(&parse(candidate).expect("valid candidate"), &theme, &registry)
            .expect("utility resolves");
        assert_eq!(resolved.declarations()[0].property(), property);
        assert_eq!(resolved.declarations()[0].value(), value);
    }
    let snap_x = resolve(&parse("snap-x").expect("valid candidate"), &theme, &registry)
        .expect("snap axis resolves");
    assert_eq!(snap_x.declarations()[0].value(), "x var(--tw-scroll-snap-strictness, mandatory)");
}

#[test]
fn resolves_border_spacing_and_flex_defaults() {
    let registry = UtilityRegistry::new();
    let theme = Theme::default();

    let bare_border = resolve(&parse("border-t").expect("bare border is valid"), &theme, &registry)
        .expect("bare directional border resolves to the default width");
    assert_eq!(bare_border.declarations()[0].property(), "border-top-width");
    assert_eq!(bare_border.declarations()[0].value(), "1px");

    let horizontal_auto =
        resolve(&parse("mx-auto").expect("margin auto is valid"), &theme, &registry)
            .expect("horizontal margin auto resolves");
    assert_eq!(horizontal_auto.declarations()[0].property(), "margin-left");
    assert_eq!(horizontal_auto.declarations()[0].value(), "auto");
    assert_eq!(horizontal_auto.declarations()[1].property(), "margin-right");

    let vertical_auto =
        resolve(&parse("my-auto").expect("margin auto is valid"), &theme, &registry)
            .expect("vertical margin auto resolves");
    assert_eq!(vertical_auto.declarations()[0].property(), "margin-top");
    assert_eq!(vertical_auto.declarations()[1].property(), "margin-bottom");

    let bare_flex = resolve(&parse("flex").expect("bare flex is valid"), &theme, &registry)
        .expect("bare flex remains the display utility");
    assert_eq!(bare_flex.declarations()[0].property(), "display");
    assert_eq!(bare_flex.declarations()[0].value(), "flex");

    let arbitrary_flex =
        resolve(&parse("flex-[1_1_0%]").expect("arbitrary flex is valid"), &theme, &registry)
            .expect("arbitrary flex shorthand resolves");
    assert_eq!(arbitrary_flex.declarations()[0].property(), "flex");
    assert_eq!(arbitrary_flex.declarations()[0].value(), "1 1 0%");

    let static_flex =
        resolve(&parse("flex-1").expect("static flex preset is valid"), &theme, &registry)
            .expect("the exact static flex preset still wins");
    assert_eq!(static_flex.declarations()[0].property(), "flex");
    assert_eq!(static_flex.declarations()[0].value(), "1 1 0%");

    let themed_margin_theme = Theme::builder().spacing("auto", "1rem").build();
    let themed_margin =
        resolve(&parse("mx-auto").expect("margin auto is valid"), &themed_margin_theme, &registry)
            .expect("theme-backed margin auto resolves");
    assert_eq!(themed_margin.declarations()[0].value(), "1rem");

    let mut custom_registry = UtilityRegistry::new();
    custom_registry.register(
        "flex",
        UtilityDefinition::functional("flex", ValueNamespace::Color, true, false, 99),
    );
    let custom = resolve(
        &parse("flex-brand-600").expect("custom flex candidate is valid"),
        &theme,
        &custom_registry,
    )
    .expect("custom flex registrations keep their namespace semantics");
    assert_eq!(custom.declarations()[0].value(), "oklch(55% 0.2 260)");
    let missing = resolve(&parse("flex").expect("bare flex parses"), &theme, &custom_registry)
        .expect_err("custom required registrations do not inherit the built-in bare form");
    assert_eq!(missing.kind(), UtilityErrorKind::MissingValue);
}

#[test]
fn resolves_directional_border_width_style_and_color() {
    let registry = UtilityRegistry::new();
    let theme = Theme::default();

    let width = resolve(&parse("border-x-4").expect("valid candidate"), &theme, &registry)
        .expect("directional width resolves");
    assert_eq!(width.declarations()[0].property(), "border-left-width");
    assert_eq!(width.declarations()[0].value(), "4px");
    assert_eq!(width.declarations()[1].property(), "border-right-width");

    let style = resolve(&parse("border-y-dashed").expect("valid candidate"), &theme, &registry)
        .expect("directional style resolves");
    assert_eq!(style.declarations()[0].property(), "border-top-style");
    assert_eq!(style.declarations()[0].value(), "dashed");
    assert_eq!(style.declarations()[1].property(), "border-bottom-style");

    let color = resolve(&parse("border-r-red-500/50").expect("valid candidate"), &theme, &registry)
        .expect("directional color resolves");
    assert_eq!(color.declarations()[0].property(), "border-right-color");
    assert_eq!(color.declarations()[0].value(), "color-mix(in srgb, #ef4444 50%, transparent)");

    let arbitrary_width =
        resolve(&parse("border-t-[2px]").expect("valid candidate"), &theme, &registry)
            .expect("arbitrary width remains a width");
    assert_eq!(arbitrary_width.declarations()[0].property(), "border-top-width");
    let arbitrary_color =
        resolve(&parse("border-t-[red]").expect("valid candidate"), &theme, &registry)
            .expect("arbitrary non-length resolves as a color");
    assert_eq!(arbitrary_color.declarations()[0].property(), "border-top-color");
    for candidate in ["border-t-[thick]", "border-t-[2svmin]"] {
        let resolved = resolve(&parse(candidate).expect("valid candidate"), &theme, &registry)
            .expect("valid border width keyword or viewport unit resolves as width");
        assert_eq!(resolved.declarations()[0].property(), "border-top-width");
    }
    let typed_color =
        resolve(&parse("border-t-(color:--edge)").expect("valid candidate"), &theme, &registry)
            .expect("typed custom property color resolves");
    assert_eq!(typed_color.declarations()[0].property(), "border-top-color");
    assert_eq!(typed_color.declarations()[0].value(), "var(--edge)");

    let logical = resolve(&parse("border-s-dashed").expect("valid candidate"), &theme, &registry)
        .expect("logical inline-start style resolves");
    assert_eq!(logical.declarations()[0].property(), "border-inline-start-style");
    let logical_color =
        resolve(&parse("border-e-red-500").expect("valid candidate"), &theme, &registry)
            .expect("logical inline-end color resolves");
    assert_eq!(logical_color.declarations()[0].property(), "border-inline-end-color");
}

#[test]
fn resolves_logical_and_default_directional_radius() {
    let registry = UtilityRegistry::new();
    let theme = Theme::default();

    let start = resolve(&parse("rounded-s-lg").expect("valid candidate"), &theme, &registry)
        .expect("logical radius resolves");
    assert_eq!(start.declarations()[0].property(), "border-start-start-radius");
    assert_eq!(start.declarations()[1].property(), "border-end-start-radius");
    let end = resolve(&parse("rounded-e-sm").expect("valid candidate"), &theme, &registry)
        .expect("logical end radius resolves");
    assert_eq!(end.declarations()[0].property(), "border-start-end-radius");
    assert_eq!(end.declarations()[1].property(), "border-end-end-radius");
    let default = resolve(&parse("rounded-t").expect("valid candidate"), &theme, &registry)
        .expect("bare directional radius uses the default radius");
    assert_eq!(default.declarations()[0].value(), theme.radius("DEFAULT").expect("default radius"));
    assert_eq!(start.order(), 51);
    assert!(
        !registry
            .descriptor("rounded-s")
            .expect("logical radius descriptor exists")
            .value_schema
            .required
    );
}

#[test]
fn exact_legacy_logical_radius_theme_tokens_keep_all_corner_semantics() {
    let registry = UtilityRegistry::default();
    let theme = Theme::builder().radius("s", "7px").radius("e-lg", "9px").build();

    let bare = resolve(&parse("rounded-s").expect("valid candidate"), &theme, &registry)
        .expect("legacy bare token resolves");
    assert_eq!(bare.declarations()[0].property(), "border-radius");
    assert_eq!(bare.declarations()[0].value(), "7px");
    let nested = resolve(&parse("rounded-e-lg").expect("valid candidate"), &theme, &registry)
        .expect("legacy compound token resolves");
    assert_eq!(nested.declarations()[0].property(), "border-radius");
    assert_eq!(nested.declarations()[0].value(), "9px");
    assert_eq!(nested.order(), 50);
    assert!(registry
        .descriptor("rounded-e")
        .expect("logical radius descriptor exists")
        .emitted_properties
        .iter()
        .any(|property| property.as_str() == "border-radius"));
}

#[test]
fn max_width_tokens_do_not_leak_into_width() {
    let registry = UtilityRegistry::default();
    let theme =
        Theme::builder().width("prose", "10rem").token("max-width", "prose", "65ch").build();

    let max_width = resolve(&parse("max-w-prose").expect("valid candidate"), &theme, &registry)
        .expect("max-width token resolves");
    assert_eq!(max_width.declarations()[0].value(), "65ch");
    let width = resolve(&parse("w-prose").expect("valid candidate"), &theme, &registry)
        .expect("width token resolves");
    assert_eq!(width.declarations()[0].value(), "10rem");
}

#[test]
fn resolves_layout_coverage_gap_utilities() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    for (candidate, property, value) in [
        ("float-start", "float", "inline-start"),
        ("clear-end", "clear", "inline-end"),
        ("ms-4", "margin-inline-start", "1rem"),
        ("pe-4", "padding-inline-end", "1rem"),
        ("col-span-full", "grid-column", "1 / -1"),
        ("row-span-full", "grid-row", "1 / -1"),
        ("w-dvw", "width", "100dvw"),
        ("h-svh", "height", "100svh"),
        ("w-fit", "width", "fit-content"),
        ("max-w-prose", "max-width", "65ch"),
        ("max-w-screen-sm", "max-width", "640px"),
        ("align-sub", "vertical-align", "sub"),
        ("hyphens-auto", "hyphens", "auto"),
        ("bg-repeat-space", "background-repeat", "space"),
        ("outline-2", "outline-width", "2px"),
        ("outline-dashed", "outline-style", "dashed"),
        ("transition-colors", "transition-property", "color, background-color, border-color, outline-color, text-decoration-color, fill, stroke"),
        ("wrap-break-word", "overflow-wrap", "break-word"),
        ("overflow-wrap-anywhere", "overflow-wrap", "anywhere"),
        ("backface-hidden", "backface-visibility", "hidden"),
    ] {
        let resolved = resolve(&parse(candidate).expect("candidate is valid"), &theme, &registry)
            .expect("coverage utility resolves");
        assert_eq!(resolved.declarations()[0].property(), property, "{candidate}");
        assert_eq!(resolved.declarations()[0].value(), value, "{candidate}");
    }
}

#[test]
fn outline_hidden_preserves_forced_color_focus_visibility() {
    let registry = UtilityRegistry::default();
    let resolved = resolve(
        &parse("outline-hidden").expect("outline-hidden is valid"),
        &Theme::default(),
        &registry,
    )
    .expect("outline-hidden resolves");
    assert_eq!(resolved.declarations()[0].property(), "outline");
    assert_eq!(resolved.declarations()[0].value(), "2px solid transparent");
    assert_eq!(resolved.declarations()[1].property(), "outline-offset");
    assert_eq!(resolved.declarations()[1].value(), "2px");
}

#[test]
fn custom_spacing_wins_over_new_default_size_scale_collisions() {
    let registry = UtilityRegistry::default();
    let theme = Theme::builder().spacing("sm", "18rem").build();
    for candidate in ["w-sm", "h-sm"] {
        let resolved = resolve(&parse(candidate).expect("size is valid"), &theme, &registry)
            .expect("size resolves");
        assert_eq!(resolved.declarations()[0].value(), "18rem");
    }
}

#[test]
fn composes_gradient_directions_and_color_stops() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    let from = resolve(&parse("from-red-500").expect("from stop is valid"), &theme, &registry)
        .expect("from stop resolves");
    assert_eq!(from.declarations()[0].property(), "--tw-gradient-from");
    assert_eq!(from.declarations()[0].value(), "#ef4444");
    assert!(from.declarations()[1].value().contains("var(--tw-gradient-from)"));
    assert!(from.declarations()[1].value().contains("var(--tw-gradient-to,"));

    let via = resolve(&parse("via-blue-500").expect("via stop is valid"), &theme, &registry)
        .expect("via stop resolves");
    assert_eq!(via.declarations()[0].property(), "--tw-gradient-via");
    assert_eq!(via.declarations()[0].value(), "#3b82f6");
    assert_eq!(via.declarations()[1].property(), "--tw-gradient-via-stops");
    assert!(via.declarations()[1].value().contains("var(--tw-gradient-via)"));
    assert_eq!(via.declarations()[2].property(), "--tw-gradient-stops");

    let alpha =
        resolve(&parse("from-red-500/50").expect("alpha from stop is valid"), &theme, &registry)
            .expect("alpha from stop resolves");
    assert!(alpha.declarations()[0].value().contains("color-mix(in srgb, #ef4444 50%"));

    for (candidate, property, value) in [
        ("from-10%", "--tw-gradient-from-position", "10%"),
        ("via-30%", "--tw-gradient-via-position", "30%"),
        ("to-90%", "--tw-gradient-to-position", "90%"),
        ("from-[2rem]", "--tw-gradient-from-position", "2rem"),
        ("from-[var(--offset)]", "--tw-gradient-from-position", "var(--offset)"),
        ("via-[VAR(--offset,_25%)]", "--tw-gradient-via-position", "VAR(--offset, 25%)"),
        ("from-[percentage:20%]", "--tw-gradient-from-position", "20%"),
        ("to-[percentage:120%]", "--tw-gradient-to-position", "120%"),
        ("from-(length:--start)", "--tw-gradient-from-position", "var(--start)"),
        ("to-(percentage:--end)", "--tw-gradient-to-position", "var(--end)"),
    ] {
        let resolved =
            resolve(&parse(candidate).expect("gradient position is valid"), &theme, &registry)
                .expect("gradient position resolves");
        assert_eq!(resolved.declarations()[0].property(), property);
        assert_eq!(resolved.declarations()[0].value(), value);
    }

    for candidate in [
        "bg-gradient-to-t",
        "bg-gradient-to-tr",
        "bg-gradient-to-br",
        "bg-gradient-to-bl",
        "bg-gradient-to-l",
        "bg-gradient-to-tl",
        "bg-linear-to-r",
        "bg-radial",
        "bg-conic",
    ] {
        resolve(&parse(candidate).expect("gradient direction is valid"), &theme, &registry)
            .expect("gradient direction resolves");
    }
}

#[test]
fn gradient_positions_reject_malformed_variable_references() {
    for candidate in [
        "from-[var(--a)junk]",
        "via-[var(--a)var(--b)]",
        "to-[var(--)]",
        "from-[var(not-a-custom-property)]",
        "via-[var(--a_--b)]",
    ] {
        let parsed = parse(candidate).expect("candidate structure is valid");
        let err = resolve(&parsed, &Theme::default(), &UtilityRegistry::default())
            .expect_err("a malformed reference is not a gradient stop");
        assert_eq!(err.kind(), UtilityErrorKind::InvalidValue, "{candidate}");
    }
}

#[test]
fn rejects_unsafe_arbitrary_values() {
    let registry = UtilityRegistry::new();
    let error = resolve(
        &parse("w-[1rem;display:block]").expect("brackets are structurally valid"),
        &Theme::default(),
        &registry,
    )
    .expect_err("declaration delimiters are unsafe");

    assert_eq!(error.kind(), UtilityErrorKind::InvalidArbitraryValue);
}

#[test]
fn rejects_control_comment_and_style_termination_sequences() {
    for candidate in ["w-[1rem\u{0000}]", "w-[1rem/*comment*/]", "w-[1rem</STYLE>]"] {
        let error = resolve(
            &parse(candidate).expect("candidate structure is valid"),
            &Theme::default(),
            &UtilityRegistry::default(),
        )
        .expect_err("unsafe CSS value is rejected");
        assert_eq!(error.kind(), UtilityErrorKind::InvalidArbitraryValue);
    }

    resolve(
        &parse("w-[calc(1rem\t+\n1px)]").expect("candidate structure is valid"),
        &Theme::default(),
        &UtilityRegistry::default(),
    )
    .expect("unquoted horizontal whitespace is valid inside calc");
}

#[test]
fn arbitrary_fragment_validation_omits_only_the_provably_redundant_scan() {
    use super::values::safe_arbitrary_with_raw_error;
    use windrust_css_ir::is_safe_css_fragment;
    use windrust_syntax::decode_arbitrary;

    fn reference(input: &str) -> Result<String, UtilityErrorKind> {
        if !is_safe_css_fragment(input) {
            return Err(UtilityErrorKind::InvalidDeclaration);
        }
        let decoded =
            decode_arbitrary(input).map_err(|_| UtilityErrorKind::InvalidArbitraryValue)?;
        if decoded != input && !is_safe_css_fragment(&decoded) {
            return Err(UtilityErrorKind::InvalidArbitraryValue);
        }
        Ok(decoded)
    }

    let check = |input: &str| {
        let actual =
            safe_arbitrary_with_raw_error(input, "fixture", UtilityErrorKind::InvalidDeclaration)
                .map_err(|err| err.kind());
        assert_eq!(actual, reference(input), "{input:?}");
    };
    for input in [
        "calc(100%_-_2rem)",
        "url(images/theme_dark.svg)",
        "color-mix(in_srgb,_red_50%,_blue)",
        "rgb(0_0_0_/_0.5)",
        "var(--café,_red)",
        r"font\_name",
        r"url(images/theme\)dark.svg)",
        r#"'quoted_value'"#,
        "calc(100%_-_2rem",
        "rgb(1_2_3)\n",
        "rgb(1_2_3)\u{0008}",
    ] {
        check(input);
    }
    // Compare short structural combinations too, including every single-byte
    // escape context; assertions cover output as well as rejection category.
    let alphabet = ['_', 'a', ' ', '\\', '\'', '"', '(', ')', '[', ']'];
    let mut input = String::new();
    for first in alphabet {
        for second in alphabet {
            for third in alphabet {
                for fourth in alphabet {
                    input.clear();
                    input.extend([first, second, third, fourth]);
                    check(&input);
                }
            }
        }
    }
}

#[test]
fn arbitrary_properties_decode_once_and_report_invalid_raw_declarations() {
    let theme = Theme::default();
    let registry = UtilityRegistry::default();

    let resolved = resolve(
        &parse("[width:calc(100%_-_1rem)]").expect("arbitrary property syntax is valid"),
        &theme,
        &registry,
    )
    .expect("ordinary arbitrary property is safe");
    assert_eq!(resolved.declarations()[0].property(), "width");
    assert_eq!(resolved.declarations()[0].value(), "calc(100% - 1rem)");

    let invalid_raw = resolve(
        &parse("[width:1rem;display:block]").expect("arbitrary property syntax is valid"),
        &theme,
        &registry,
    )
    .expect_err("raw declaration delimiters are invalid declarations");
    assert_eq!(invalid_raw.kind(), UtilityErrorKind::InvalidDeclaration);

    let invalid_decoded = resolve(
        &parse(r"[width:1rem/\*]").expect("arbitrary property syntax is valid"),
        &theme,
        &registry,
    )
    .expect_err("decoded comment delimiters are invalid arbitrary values");
    assert_eq!(invalid_decoded.kind(), UtilityErrorKind::InvalidArbitraryValue);
}

#[test]
fn invalid_reverse_and_functional_property_definitions_are_rejected_before_use() {
    let theme = Theme::default();
    let mut registry = UtilityRegistry::new();
    registry.register("bad-reverse", UtilityDefinition::reverse("--bad;property", 1));
    registry.register(
        "bad-functional",
        UtilityDefinition::functional("bad;property", ValueNamespace::Length, false, false, 1),
    );

    for raw in ["bad-reverse", "bad-functional"] {
        let error = resolve(&parse(raw).expect("candidate syntax is valid"), &theme, &registry)
            .expect_err("invalid definition property is rejected");
        assert_eq!(error.kind(), UtilityErrorKind::InvalidDeclaration, "{raw}");
    }
}

#[test]
fn custom_static_definitions_extend_the_registry() {
    let mut registry = UtilityRegistry::new();
    registry.register(
        "content-center",
        UtilityDefinition::static_declaration("place-content", "center", 63),
    );
    let resolved =
        resolve(&parse("content-center").expect("valid candidate"), &Theme::default(), &registry)
            .expect("custom utility is registered");

    assert_eq!(resolved.declarations()[0].property(), "place-content");
}

#[test]
fn rejects_unsafe_custom_static_declarations() {
    let mut registry = UtilityRegistry::new();
    registry
        .register("unsafe", UtilityDefinition::static_declaration("display; color", "block", 99));

    let error =
        resolve(&parse("unsafe").expect("candidate is valid"), &Theme::default(), &registry)
            .expect_err("unsafe custom declaration is rejected");

    assert_eq!(error.kind(), UtilityErrorKind::InvalidDeclaration);
    assert!(registry.validate().is_err());
}

#[test]
fn utility_fingerprints_include_utility_kind_and_fields() {
    assert_ne!(
        UtilityDefinition::static_declaration("display", "block", 1).fingerprint(),
        UtilityDefinition::static_declaration("display", "flex", 1).fingerprint()
    );
    assert_ne!(
        UtilityDefinition::static_declaration("display", "block", 1).fingerprint(),
        UtilityDefinition::functional("display", ValueNamespace::Keyword, false, false, 1,)
            .fingerprint()
    );
}

#[test]
fn rejects_unsafe_theme_values_and_property_identifiers() {
    let theme = Theme::builder().color("unsafe", "red; display:block").build();
    let error = resolve(
        &parse("bg-unsafe").expect("candidate is syntactically valid"),
        &theme,
        &UtilityRegistry::default(),
    )
    .expect_err("theme values cannot terminate declarations");
    assert_eq!(error.kind(), UtilityErrorKind::InvalidDeclaration);

    let error = resolve(
        &parse("rounded").expect("default radius candidate is valid"),
        &Theme::builder().radius("DEFAULT", "0px;display:block").build(),
        &UtilityRegistry::default(),
    )
    .expect_err("the default radius token is validated at its sink");
    assert_eq!(error.kind(), UtilityErrorKind::InvalidDeclaration);

    let error = resolve(
        &parse("[1color:red]").expect("arbitrary property structure is valid"),
        &Theme::default(),
        &UtilityRegistry::default(),
    )
    .expect_err("property names must start with a CSS identifier character");
    assert_eq!(error.kind(), UtilityErrorKind::InvalidDeclaration);
}

#[test]
fn escapes_css_punctuation() {
    assert_eq!(escape_class_selector("md:hover:bg-red-500/50"), r".md\:hover\:bg-red-500\/50");
}

#[test]
fn escapes_leading_digit_breakpoints() {
    assert_eq!(escape_class_selector("2xl:p-4"), r".\32 xl\:p-4");
    assert_eq!(escape_class_selector("2xl:grid"), r".\32 xl\:grid");
    assert_eq!(escape_class_selector("2xl"), r".\32 xl");
}

#[test]
fn escapes_lone_dash_and_dash_digit_starts() {
    assert_eq!(escape_class_selector("-"), r".\-");
    assert_eq!(escape_class_selector("-2x"), r".-\32 x");
    assert_eq!(escape_class_selector("-md:p-4"), r".-md\:p-4");
}

#[test]
fn escapes_control_and_null_characters() {
    assert_eq!(escape_class_selector("a\x01b"), ".a\\1 b");
    let nul_escaped = escape_class_selector("a\0b");
    assert!(nul_escaped.starts_with(".a"));
    assert_eq!(nul_escaped.chars().nth(2), Some(char::REPLACEMENT_CHARACTER));
    assert!(nul_escaped.ends_with("b"));
    assert_eq!(escape_class_selector("a\x7fb"), ".a\\7f b");
}

#[test]
fn preserves_non_ascii_identifier_characters() {
    assert_eq!(escape_class_selector("café"), ".café");
    assert_eq!(escape_class_selector("日本語"), ".日本語");
}

#[test]
fn configured_font_weight_overrides_the_built_in_font_class() {
    let theme = Theme::builder().token("font-weight", "bold", "650").build();
    let registry = UtilityRegistry::default();
    let resolved = resolve(&parse("font-bold").expect("valid font utility"), &theme, &registry)
        .expect("font weight resolves");
    assert_eq!(resolved.declarations()[0].property(), "font-weight");
    assert_eq!(resolved.declarations()[0].value(), "650");
}

#[test]
fn resolves_vnext_layout_typography_and_grid_families() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    for (candidate, property, expected) in [
        ("aspect-square", "aspect-ratio", "1 / 1"),
        ("overflow-hidden", "overflow", "hidden"),
        ("font-bold", "font-weight", "700"),
        ("text-center", "text-align", "center"),
        ("size-4", "width", "1rem"),
        ("col-span-2", "grid-column", "span 2 / span 2"),
        ("opacity-50", "opacity", "50%"),
    ] {
        let resolved = resolve(&parse(candidate).expect("candidate is valid"), &theme, &registry)
            .expect("extended utility is registered");
        assert!(resolved.declarations().iter().any(|declaration| declaration.property()
            == property
            && declaration.value() == expected));
    }
}

#[test]
fn resolves_interactivity_and_directional_scroll_utilities() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    for (candidate, property, expected) in [
        ("cursor-pointer", "cursor", "pointer"),
        ("touch-pinch-zoom", "touch-action", "pinch-zoom"),
        ("snap-center", "scroll-snap-align", "center"),
        ("scroll-mx-4", "scroll-margin-inline", "1rem"),
        ("-scroll-mt-4", "scroll-margin-top", "-1rem"),
        ("scroll-py-8", "scroll-padding-block", "2rem"),
        ("scroll-pl-2", "scroll-padding-left", "0.5rem"),
    ] {
        let resolved = resolve(&parse(candidate).expect("candidate is valid"), &theme, &registry)
            .expect("interactivity utility is registered");
        assert!(resolved.declarations().iter().any(|declaration| declaration.property()
            == property
            && declaration.value() == expected));
    }
}

#[test]
fn escaped_parentheses_do_not_unbalance_css_fragments() {
    assert!(windrust_css_ir::is_safe_css_fragment(r"url(image\)foo)"));
    assert!(!windrust_css_ir::is_safe_css_fragment("calc(0.25rem"));
}

#[test]
fn rejects_unbalanced_spacing_fallbacks() {
    let registry = UtilityRegistry::default();
    let theme = Theme::builder().spacing("DEFAULT", "calc(0.25rem").build();
    let error = resolve(&parse("p-5").expect("candidate is valid"), &theme, &registry)
        .expect_err("unbalanced spacing base is rejected");
    assert_eq!(error.kind(), UtilityErrorKind::InvalidDeclaration);
}

#[test]
fn resolves_complete_screen_reader_composites() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    let hidden = resolve(&parse("sr-only").expect("candidate is valid"), &theme, &registry)
        .expect("sr-only is registered");
    for (property, expected) in [
        ("position", "absolute"),
        ("width", "1px"),
        ("height", "1px"),
        ("padding", "0"),
        ("margin", "-1px"),
        ("overflow", "hidden"),
        ("clip-path", "inset(50%)"),
        ("white-space", "nowrap"),
        ("border-width", "0"),
    ] {
        assert!(hidden.declarations().iter().any(
            |declaration| declaration.property() == property && declaration.value() == expected
        ));
    }

    let visible = resolve(&parse("not-sr-only").expect("candidate is valid"), &theme, &registry)
        .expect("not-sr-only is registered");
    for (property, expected) in [
        ("position", "static"),
        ("width", "auto"),
        ("height", "auto"),
        ("overflow", "visible"),
        ("clip-path", "none"),
        ("white-space", "normal"),
    ] {
        assert!(visible.declarations().iter().any(|declaration| declaration.property()
            == property
            && declaration.value() == expected));
    }
}

#[test]
fn resolves_composable_filter_functions() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    let blur = resolve(&parse("blur-md").expect("candidate is valid"), &theme, &registry)
        .expect("blur is registered");
    assert!(blur
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "--tw-blur"
            && declaration.value() == "blur(12px)"));
    let filter = blur
        .declarations()
        .iter()
        .find(|declaration| declaration.property() == "filter")
        .expect("filter composition is emitted");
    assert!(filter.value().contains("var(--tw-blur,)"));
    assert!(filter.value().contains("var(--tw-brightness,)"));

    for (candidate, variable, function) in [
        ("brightness-50", "--tw-brightness", "brightness(0.5)"),
        ("contrast-125", "--tw-contrast", "contrast(1.25)"),
        ("grayscale", "--tw-grayscale", "grayscale(100%)"),
        ("-hue-rotate-15", "--tw-hue-rotate", "hue-rotate(-15deg)"),
        ("invert-0", "--tw-invert", "invert(0%)"),
        ("saturate-150", "--tw-saturate", "saturate(1.5)"),
        ("sepia", "--tw-sepia", "sepia(100%)"),
    ] {
        let resolved = resolve(&parse(candidate).expect("candidate is valid"), &theme, &registry)
            .expect("filter utility is registered");
        assert!(resolved.declarations().iter().any(|declaration| declaration.property()
            == variable
            && declaration.value() == function));
    }

    let backdrop =
        resolve(&parse("backdrop-opacity-50").expect("candidate is valid"), &theme, &registry)
            .expect("backdrop filter is registered");
    assert!(backdrop
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "--tw-backdrop-opacity"
            && declaration.value() == "opacity(0.5)"));
    assert!(backdrop
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "backdrop-filter"
            && declaration.value().contains("var(--tw-backdrop-opacity,)")));
}

#[test]
fn resolves_composable_drop_shadows() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    for (candidate, expected) in [
        ("drop-shadow", "drop-shadow(0 1px 2px rgb(0 0 0 / 0.1))"),
        ("drop-shadow-md", "drop-shadow(0 4px 3px rgb(0 0 0 / 0.07))"),
        ("drop-shadow-none", " "),
    ] {
        let resolved = resolve(&parse(candidate).expect("candidate is valid"), &theme, &registry)
            .expect("drop-shadow utility is registered");
        assert!(resolved
            .declarations()
            .iter()
            .any(|declaration| declaration.property() == "--tw-drop-shadow"
                && declaration.value() == expected));
        assert!(resolved
            .declarations()
            .iter()
            .any(|declaration| declaration.property() == "filter"
                && declaration.value().contains("var(--tw-drop-shadow,)")));
    }
}

#[test]
fn comma_separated_drop_shadows_become_separate_filter_functions() {
    let registry = UtilityRegistry::default();
    let theme = Theme::builder()
        .token("drop-shadow", "md", "0 4px 3px rgb(0 0 0 / 0.07), 0 2px 2px rgb(0 0 0 / 0.06)")
        .build();
    let resolved =
        resolve(&parse("drop-shadow-md").expect("candidate is valid"), &theme, &registry)
            .expect("drop-shadow utility is registered");

    assert!(resolved.declarations().iter().any(|declaration| {
        declaration.property() == "--tw-drop-shadow"
            && declaration.value()
                == "drop-shadow(0 4px 3px rgb(0 0 0 / 0.07)) drop-shadow(0 2px 2px rgb(0 0 0 / 0.06))"
    }));
}

#[test]
fn wraps_arbitrary_drop_shadow_arguments() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    let resolved = resolve(
        &parse("drop-shadow-[0_4px_8px_#000]").expect("candidate is valid"),
        &theme,
        &registry,
    )
    .expect("arbitrary drop-shadow is valid");

    assert!(resolved.declarations().iter().any(|declaration| {
        declaration.property() == "--tw-drop-shadow"
            && declaration.value() == "drop-shadow(0 4px 8px #000)"
    }));
}

#[test]
fn multibyte_drop_shadow_values_do_not_panic() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    let _ = resolve(
        &parse("drop-shadow-[0_0_var(--aé)]").expect("candidate is valid"),
        &theme,
        &registry,
    );
}

#[test]
fn resolves_composable_inset_shadow_sizes_and_colors() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();

    let bare = resolve(&parse("inset-shadow").expect("candidate is valid"), &theme, &registry)
        .expect("bare inset shadow resolves");
    assert_eq!(bare.declarations()[0].property(), "--tw-inset-shadow");
    assert!(bare.declarations()[0].value().starts_with("inset 0 2px 4px"));
    assert_eq!(bare.declarations()[2].property(), "box-shadow");
    assert!(bare.declarations()[2].value().contains("var(--tw-inset-shadow,0 0 #0000)"));

    let color =
        resolve(&parse("inset-shadow-red-500").expect("candidate is valid"), &theme, &registry)
            .expect("inset shadow color resolves");
    assert_eq!(color.declarations()[0].property(), "--tw-inset-shadow-color");
    assert_eq!(color.declarations()[0].value(), "#ef4444");
    assert_eq!(color.declarations()[1].value(), "var(--tw-inset-shadow-colored)");

    let modified =
        resolve(&parse("inset-shadow/50").expect("candidate is valid"), &theme, &registry)
            .expect("bare inset shadow accepts opacity modifiers");
    assert_eq!(modified.declarations()[0].property(), "--tw-inset-shadow");
    assert!(modified.declarations()[0].value().contains("color-mix"));

    let arbitrary = resolve(
        &parse("inset-shadow-[0_2px_4px_#000]").expect("candidate is valid"),
        &theme,
        &registry,
    )
    .expect("arbitrary inset shadow resolves");
    assert!(arbitrary.declarations()[0].value().starts_with("inset 0 2px 4px"));

    let custom =
        resolve(&parse("inset-shadow-(--depth)").expect("candidate is valid"), &theme, &registry)
            .expect("custom-property inset shadow resolves");
    assert_eq!(custom.declarations()[0].value(), "var(--depth)");
    assert_eq!(custom.declarations()[1].value(), "var(--depth)");

    let variable_offset = resolve(
        &parse("inset-shadow-[var(--x)_2px_4px_#000]").expect("candidate is valid"),
        &theme,
        &registry,
    )
    .expect("variable-offset inset shadow resolves");
    assert!(variable_offset.declarations()[0].value().starts_with("inset var(--x)"));

    let trailing_inset = resolve(
        &parse("inset-shadow-[var(--x)_2px_4px_#000_inset]").expect("candidate is valid"),
        &theme,
        &registry,
    )
    .expect("trailing inset keyword is preserved");
    assert!(!trailing_inset.declarations()[0].value().starts_with("inset inset"));
}

#[test]
fn resolves_text_shadow_scale_and_arbitrary_values() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    for (candidate, expected) in [
        ("text-shadow", "0 2px 4px rgb(0 0 0 / 0.2)"),
        ("text-shadow-sm", "0 1px 2px rgb(0 0 0 / 0.2)"),
        ("text-shadow-none", "none"),
        ("text-shadow-[0_1px_2px_red]", "0 1px 2px red"),
    ] {
        let resolved = resolve(&parse(candidate).expect("candidate is valid"), &theme, &registry)
            .expect("text-shadow utility is registered");
        assert_eq!(resolved.declarations()[0].property(), "--tw-text-shadow");
        let expected_variable = if expected == "none" { "0 0 #0000" } else { expected };
        assert_eq!(resolved.declarations()[0].value(), expected_variable);
        assert!(resolved
            .declarations()
            .iter()
            .any(|declaration| declaration.property() == "text-shadow"
                && declaration.value() == "var(--tw-text-shadow,0 0 #0000)"));
    }
}

#[test]
fn text_shadow_colors_compose_through_custom_properties() {
    let theme = Theme::builder().color("shadow-500", "#123456").build();
    let registry = UtilityRegistry::default();
    let resolved =
        resolve(&parse("text-shadow-500").expect("candidate is valid"), &theme, &registry)
            .expect("legacy shadow color token remains a text-shadow color");
    assert_eq!(resolved.declarations()[0].property(), "--tw-text-shadow-color");
    assert_eq!(resolved.declarations()[0].value(), "#123456");
    assert_eq!(resolved.declarations()[1].value(), "var(--tw-text-shadow-colored)");

    let resolved = resolve(
        &parse("text-shadow-red-500").expect("candidate is valid"),
        &Theme::default(),
        &registry,
    )
    .expect("theme color composes with text shadows");
    assert_eq!(resolved.declarations()[0].value(), "#ef4444");

    let typed = resolve(
        &parse("text-shadow-[color:red]").expect("candidate is valid"),
        &Theme::default(),
        &registry,
    )
    .expect("typed text-shadow color resolves");
    assert_eq!(typed.declarations()[0].property(), "--tw-text-shadow-color");

    let arbitrary = resolve(
        &parse("text-shadow-[0_1px_2px_red]").expect("candidate is valid"),
        &Theme::default(),
        &registry,
    )
    .expect("arbitrary named-color shadow resolves");
    assert!(arbitrary.declarations()[1].value().contains("var(--tw-text-shadow-color)"));

    let modified = resolve(
        &parse("text-shadow-[0_1px_2px_#000]/50").expect("candidate is valid"),
        &Theme::default(),
        &registry,
    )
    .expect("hex shadow accepts alpha modifiers");
    assert!(modified.declarations()[0].value().contains("color-mix"));
}

#[test]
fn resolves_composable_box_shadow_colors() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();

    let size = resolve(&parse("shadow-md").expect("shadow size is valid"), &theme, &registry)
        .expect("shadow size resolves");
    assert_eq!(size.declarations()[0].value(), "0 4px 6px -1px rgb(0 0 0 / 0.1)");
    let variant_size = resolve(
        &parse("hover:shadow-md").expect("variant shadow size is valid"),
        &theme,
        &registry,
    )
    .expect("variant shadow size resolves");
    assert_eq!(
        variant_size.declarations()[0].value(),
        "0 4px 6px -1px var(--tw-shadow-color, rgb(0 0 0 / 0.1))"
    );
    assert_eq!(size.declarations()[1].property(), "--tw-shadow-colored");
    assert_eq!(size.declarations()[1].value(), "0 4px 6px -1px var(--tw-shadow-color)");
    let uppercase_theme = Theme::builder().shadow("md", "0 1px 2px RGB(0 0 0 / 0.2)").build();
    let uppercase =
        resolve(&parse("shadow-md").expect("shadow size is valid"), &uppercase_theme, &registry)
            .expect("uppercase rgb shadow resolves");
    assert!(uppercase.declarations()[0].value().contains("RGB(0 0 0 / 0.2)"));
    assert!(uppercase.declarations()[1].value().contains("var(--tw-shadow-color)"));

    let color =
        resolve(&parse("shadow-red-500").expect("shadow color is valid"), &theme, &registry)
            .expect("named shadow color resolves");
    assert_eq!(color.order(), 182);
    assert_eq!(color.declarations()[0].property(), "--tw-shadow-color");
    assert_eq!(color.declarations()[0].value(), "#ef4444");
    assert_eq!(color.declarations()[1].value(), "var(--tw-shadow-colored)");

    let alpha = resolve(
        &parse("shadow-red-500/50").expect("alpha shadow color is valid"),
        &theme,
        &registry,
    )
    .expect("alpha modifier resolves");
    assert_eq!(alpha.declarations()[0].value(), "color-mix(in srgb, #ef4444 50%, transparent)");

    let typed = resolve(
        &parse("shadow-(color:--edge)").expect("typed shadow color is valid"),
        &theme,
        &registry,
    )
    .expect("typed custom-property shadow color resolves");
    assert_eq!(typed.declarations()[0].value(), "var(--edge)");

    let hex =
        resolve(&parse("shadow-[0_1px_4px_#000]").expect("hex shadow is valid"), &theme, &registry)
            .expect("hex shadow resolves");
    assert_eq!(hex.declarations()[0].value(), "0 1px 4px #000");
    assert_eq!(hex.declarations()[1].value(), "0 1px 4px var(--tw-shadow-color)");
}

#[test]
fn optional_raw_functional_values_do_not_use_literal_defaults() {
    let mut registry = UtilityRegistry::new();
    registry.register(
        "optionalraw",
        UtilityDefinition::functional("display", ValueNamespace::Raw, false, false, 1),
    );

    let error =
        resolve(&parse("optionalraw").expect("candidate is valid"), &Theme::default(), &registry)
            .expect_err("raw values have no theme DEFAULT token");
    assert_eq!(error.kind(), UtilityErrorKind::MissingValue);
}

#[test]
fn text_shadow_descriptor_marks_value_optional() {
    assert!(
        !UtilityRegistry::default()
            .descriptor("text-shadow")
            .expect("text-shadow descriptor exists")
            .value_schema
            .required
    );
}

#[test]
fn custom_text_shadow_properties_do_not_use_builtin_color_fallback() {
    let theme = Theme::builder().color("shadow-500", "#123456").build();
    let mut registry = UtilityRegistry::new();
    registry.register(
        "customshadow",
        UtilityDefinition::functional("text-shadow", ValueNamespace::Raw, true, false, 1),
    );
    let resolved = resolve(
        &parse("customshadow-[0_1px_2px_red]").expect("candidate is valid"),
        &theme,
        &registry,
    )
    .expect("custom text-shadow utility resolves independently");

    assert_eq!(resolved.declarations()[0].property(), "text-shadow");
}

#[test]
fn raw_functional_descriptor_reports_effective_required_value() {
    let mut registry = UtilityRegistry::new();
    registry.register(
        "optionalraw",
        UtilityDefinition::functional("display", ValueNamespace::Raw, false, false, 1),
    );

    assert!(registry.descriptor("optionalraw").expect("descriptor exists").value_schema.required);
}

#[test]
fn resolves_composable_transform_operations() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    for (candidate, property, expected) in [
        ("translate-x-4", "--tw-translate-x", "1rem"),
        ("-translate-y-1/2", "--tw-translate-y", "-50%"),
        ("translate-z-8", "--tw-translate-z", "2rem"),
        ("translate-z-[var(--depth,50%)]", "--tw-translate-z", "var(--depth,50%)"),
        ("rotate-x-45", "--tw-rotate-x", "45deg"),
        ("rotate-z-[0.25turn]", "--tw-rotate-z", "0.25turn"),
        ("scale-50", "--tw-scale-x", "0.5"),
        ("-scale-50", "--tw-scale-x", "-0.5"),
        ("translate-full", "--tw-translate-x", "100%"),
        ("-translate-full", "--tw-translate-x", "-100%"),
        ("scale-x-[150%]", "--tw-scale-x", "1.5"),
        ("scale-z-110", "--tw-scale-z", "1.1"),
        ("translate-[10px_20px]", "--tw-translate-x", "10px"),
        ("scale-[1.2_1.5]", "--tw-scale-x", "1.2"),
        ("scale-[1.2_var(--scale-y)]", "--tw-scale-x", "1.2"),
        ("-translate-[10px_20px]", "--tw-translate-x", "-10px"),
        ("-skew-y-6", "--tw-skew-y", "-6deg"),
    ] {
        let resolved = resolve(&parse(candidate).expect("candidate is valid"), &theme, &registry)
            .expect("transform utility is registered");
        assert!(resolved.declarations().iter().any(|declaration| declaration.property()
            == property
            && declaration.value() == expected));
        assert!(resolved
            .declarations()
            .iter()
            .any(|declaration| declaration.property() == "transform"
                && declaration.value().contains("translate3d(")
                && declaration.value().contains("scale3d(")));
    }

    for (candidate, property, expected) in [
        ("translate-x-[length:2rem]", "--tw-translate-x", "2rem"),
        ("rotate-x-[angle:0.5turn]", "--tw-rotate-x", "0.5turn"),
        ("scale-x-[number:1.5]", "--tw-scale-x", "1.5"),
    ] {
        let resolved = resolve(&parse(candidate).expect("candidate is valid"), &theme, &registry)
            .expect("typed transform value resolves");
        assert!(resolved.declarations().iter().any(|declaration| declaration.property()
            == property
            && declaration.value() == expected));
    }

    assert_eq!(
        resolve(&parse("transform-3d").expect("candidate is valid"), &theme, &registry)
            .expect("transform style resolves")
            .declarations()[0]
            .value(),
        "preserve-3d"
    );
    assert_eq!(
        resolve(&parse("transform-flat").expect("candidate is valid"), &theme, &registry)
            .expect("transform style resolves")
            .declarations()[0]
            .value(),
        "flat"
    );

    let uniform = resolve(&parse("scale-50").expect("candidate is valid"), &theme, &registry)
        .expect("scale resolves");
    assert!(uniform.declarations().iter().any(|declaration| declaration.property()
        == "--tw-scale-y"
        && declaration.value() == "0.5"));

    let translate =
        resolve(&parse("translate-[10px_20px]").expect("candidate is valid"), &theme, &registry)
            .expect("two-axis translate resolves");
    assert!(translate
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "--tw-translate-y"
            && declaration.value() == "20px"));
    let scale = resolve(&parse("scale-[1.2_1.5]").expect("candidate is valid"), &theme, &registry)
        .expect("two-axis scale resolves");
    assert!(scale.declarations().iter().any(|declaration| declaration.property()
        == "--tw-scale-y"
        && declaration.value() == "1.5"));
    let mixed_scale = resolve(
        &parse("scale-[1.2_var(--scale-y)]").expect("candidate is valid"),
        &theme,
        &registry,
    )
    .expect("mixed function scale resolves");
    assert!(mixed_scale
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "--tw-scale-y"
            && declaration.value() == "var(--scale-y)"));
}

#[test]
fn rejects_invalid_transform_values() {
    for candidate in [
        "rotate-[10px]",
        "skew-x-1/2",
        "translate-z-1/2",
        "translate-z-[50%]",
        "translate-z-[calc(50%_-_1rem)]",
        "translate-x-[10px_20px]",
        "scale-x-[1.2_1.5]",
    ] {
        assert!(resolve(
            &parse(candidate).expect("candidate is valid"),
            &Theme::default(),
            &UtilityRegistry::default(),
        )
        .is_err());
    }
}

#[test]
fn resolves_perspective_keywords_and_arbitrary_lengths() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    for (candidate, expected) in [
        ("perspective-none", "none"),
        ("perspective-normal", "500px"),
        ("perspective-[20rem]", "20rem"),
        ("perspective-[50vmin]", "50vmin"),
        ("perspective-[10cm]", "10cm"),
        ("perspective-[30cqw]", "30cqw"),
    ] {
        let resolved = resolve(&parse(candidate).expect("candidate is valid"), &theme, &registry)
            .expect("perspective utility is registered");
        assert!(resolved
            .declarations()
            .iter()
            .any(|declaration| declaration.property() == "perspective"
                && declaration.value() == expected));
    }
}

#[test]
fn rejects_invalid_perspective_lengths() {
    for candidate in ["perspective-[50%]", "perspective-[-20px]"] {
        assert!(resolve(
            &parse(candidate).expect("candidate is valid"),
            &Theme::default(),
            &UtilityRegistry::default(),
        )
        .is_err());
    }
}

#[test]
fn rejects_negation_of_alignment_and_containment() {
    let theme = Theme::default();
    let registry = UtilityRegistry::default();

    for (positive, property, expected) in [
        ("items-center", "align-items", "center"),
        ("justify-between", "justify-content", "space-between"),
        ("contain-[size]", "contain", "size"),
    ] {
        let resolved =
            resolve(&parse(positive).expect("candidate syntax is valid"), &theme, &registry)
                .expect("positive utility resolves");
        assert_eq!(resolved.declarations()[0].property(), property);
        assert_eq!(resolved.declarations()[0].value(), expected);

        let negative = format!("-{positive}");
        let error =
            resolve(&parse(&negative).expect("candidate syntax is valid"), &theme, &registry)
                .expect_err("utility does not support negatives");
        assert_eq!(error.kind(), UtilityErrorKind::UnsupportedNegative, "{negative}");
    }
}

#[test]
fn rejects_non_finite_numbers_in_numeric_utilities() {
    let theme = Theme::default();
    let registry = UtilityRegistry::default();

    for candidate in [
        "p-inf",
        "w-NaN",
        "inset-x-1e999",
        "outline-offset-1e999",
        "outline-width-[number:inf]",
        "grow-NaN",
        "grow-[number:1e999]",
        "bg-linear-NaN",
        "mask-linear-inf",
        "mask-linear-from-inf%",
    ] {
        assert!(
            resolve(&parse(candidate).expect("candidate syntax is valid"), &theme, &registry)
                .is_err(),
            "{candidate} should reject non-finite values"
        );
    }

    for candidate in ["p-2.5", "w-1/2", "outline-offset-[number:1.5]", "grow-[number:0.5]"] {
        assert!(
            resolve(&parse(candidate).expect("candidate syntax is valid"), &theme, &registry)
                .is_ok(),
            "{candidate} should accept finite values"
        );
    }
}

#[test]
fn rejects_non_finite_fraction_operands_and_results() {
    let theme = Theme::default();
    let registry = UtilityRegistry::default();
    let overflowing_operand = "9".repeat(400);
    // This decimal is finite when parsed as f64, but multiplying by 100 overflows it.
    let overflowing_percentage = "9".repeat(308);

    for candidate in [
        format!("w-{overflowing_operand}/1"),
        format!("w-1/{overflowing_operand}"),
        format!("w-{overflowing_percentage}/1"),
    ] {
        let error =
            resolve(&parse(&candidate).expect("candidate syntax is valid"), &theme, &registry)
                .expect_err("non-finite fraction should fail to resolve");
        assert_eq!(error.kind(), UtilityErrorKind::InvalidValue, "{candidate}");
    }
}

#[test]
fn rejects_negative_non_angle_filters() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    let error = resolve(&parse("-brightness-50").expect("candidate is valid"), &theme, &registry)
        .expect_err("negative brightness is unsupported");
    assert_eq!(error.kind(), UtilityErrorKind::UnsupportedNegative);
}

#[test]
fn rejects_unitless_arbitrary_filter_lengths() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    let error = resolve(&parse("blur-[2]").expect("candidate is valid"), &theme, &registry)
        .expect_err("unitless nonzero blur radius is invalid");
    assert_eq!(error.kind(), UtilityErrorKind::InvalidValue);
    for valid in ["blur-[2px]", "blur-[2cqw]", "blur-[2PX]"] {
        assert!(resolve(&parse(valid).expect("candidate is valid"), &theme, &registry).is_ok());
    }
}

#[test]
fn resolves_typography_layout_and_composite_coverage() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    for (candidate, property, expected) in [
        ("gap-x-4", "column-gap", "1rem"),
        ("leading-4", "line-height", "1rem"),
        ("indent-4", "text-indent", "1rem"),
        ("outline-width-2", "outline-width", "2px"),
        ("outline-offset-2", "outline-offset", "2px"),
        ("text-underline-offset-4", "text-underline-offset", "4"),
        ("stroke-width-2", "stroke-width", "2px"),
        ("box-decoration-clone", "box-decoration-break", "clone"),
    ] {
        let resolved = resolve(&parse(candidate).expect("candidate is valid"), &theme, &registry)
            .expect("utility coverage is registered");
        assert!(resolved.declarations().iter().any(|declaration| declaration.property()
            == property
            && declaration.value() == expected));
    }

    let negative_offset = resolve(
        &parse("-outline-offset-[var(--offset)]").expect("candidate is valid"),
        &theme,
        &registry,
    )
    .expect("negative arbitrary outline offset is registered");
    assert_eq!(negative_offset.declarations()[0].value(), "calc(-1 * var(--offset))");

    let gap = resolve(&parse("gap-4").expect("candidate is valid"), &theme, &registry)
        .expect("gap is registered");
    let gap_x = resolve(&parse("gap-x-4").expect("candidate is valid"), &theme, &registry)
        .expect("directional gap is registered");
    assert!(gap.order() < gap_x.order());

    let clamped = resolve(&parse("line-clamp-3").expect("candidate is valid"), &theme, &registry)
        .expect("line-clamp is registered");
    for (property, expected) in [
        ("overflow", "hidden"),
        ("display", "-webkit-box"),
        ("-webkit-box-orient", "vertical"),
        ("-webkit-line-clamp", "3"),
    ] {
        assert!(clamped.declarations().iter().any(|declaration| declaration.property()
            == property
            && declaration.value() == expected));
    }

    let truncate = resolve(&parse("truncate").expect("candidate is valid"), &theme, &registry)
        .expect("truncate is registered");
    for (property, expected) in
        [("overflow", "hidden"), ("text-overflow", "ellipsis"), ("white-space", "nowrap")]
    {
        assert!(truncate.declarations().iter().any(|declaration| declaration.property()
            == property
            && declaration.value() == expected));
    }
}

#[test]
fn resolves_custom_property_value_references() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    for (candidate, property, expected) in [
        ("bg-(--brand)", "background-color", "var(--brand)"),
        ("p-(--gap)", "padding", "var(--gap)"),
        ("w-(--width)", "width", "var(--width)"),
        ("text-(length:--size)", "font-size", "var(--size)"),
        ("rounded-(--radius)", "border-radius", "var(--radius)"),
        ("opacity-(--alpha)", "opacity", "var(--alpha)"),
        ("bg-(image:--hero)", "background-image", "var(--hero)"),
        ("border-(length:--border-width)", "border-width", "var(--border-width)"),
    ] {
        let resolved = resolve(&parse(candidate).expect("candidate is valid"), &theme, &registry)
            .expect("custom property reference resolves");
        assert!(resolved.declarations().iter().any(|declaration| declaration.property()
            == property
            && declaration.value() == expected));
    }

    let shadow = resolve(
        &parse("shadow-(--shadow)").expect("shadow custom property is valid"),
        &theme,
        &registry,
    )
    .expect("shadow custom property resolves");
    assert!(shadow
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "--tw-shadow"
            && declaration.value() == "var(--shadow)"));

    let ease =
        resolve(&parse("ease-(--ease)").expect("ease custom property is valid"), &theme, &registry)
            .expect("ease custom property resolves");
    assert_eq!(ease.declarations()[0].property(), "transition-timing-function");
    assert_eq!(ease.declarations()[0].value(), "var(--ease)");

    let ring = resolve(
        &parse("ring-(color:--ring-color)").expect("ring color is valid"),
        &theme,
        &registry,
    )
    .expect("typed ring custom property resolves");
    assert!(ring
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "--tw-ring-color"
            && declaration.value() == "var(--ring-color)"));

    let alpha = resolve(
        &parse("bg-(--brand)/(--alpha)").expect("alpha custom property is valid"),
        &theme,
        &registry,
    )
    .expect("custom property alpha modifier resolves");
    assert!(alpha.declarations()[0].value().contains("var(--alpha)"));
}

#[test]
fn converts_number_hinted_custom_properties_to_pixel_lengths() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    let width = resolve(
        &parse("outline-width-(number:--width)").expect("candidate is valid"),
        &theme,
        &registry,
    )
    .expect("number-hinted custom property resolves");
    assert_eq!(width.declarations()[0].value(), "calc(var(--width) * 1px)");

    let offset = resolve(
        &parse("-outline-offset-(number:--offset)").expect("candidate is valid"),
        &theme,
        &registry,
    )
    .expect("negative number-hinted custom property resolves");
    assert_eq!(offset.declarations()[0].value(), "calc(-1 * calc(var(--offset) * 1px))");
}

#[test]
fn prefers_theme_colors_for_non_blend_bg_blend_names() {
    let registry = UtilityRegistry::default();
    let theme = Theme::builder().color("blend-blue", "rgb(0 0 255)").build();
    let color = resolve(&parse("bg-blend-blue").expect("candidate is valid"), &theme, &registry)
        .expect("blend-prefixed theme color resolves");
    assert_eq!(color.declarations()[0].property(), "background-color");
    assert_eq!(color.declarations()[0].value(), "rgb(0 0 255)");
}

#[test]
fn resolves_compound_family_custom_property_values() {
    let theme = Theme::default();
    let registry = UtilityRegistry::default();
    let blend =
        resolve(&parse("bg-blend-(--blend)").expect("candidate is valid"), &theme, &registry)
            .expect("background blend custom property resolves");
    assert_eq!(blend.declarations()[0].property(), "background-blend-mode");
    assert_eq!(blend.declarations()[0].value(), "var(--blend)");

    let named =
        resolve(&parse("bg-blend-multiply").expect("candidate is valid"), &theme, &registry)
            .expect("named compound blend resolves");
    assert_eq!(named.declarations()[0].value(), "multiply");

    let mut custom_registry = UtilityRegistry::default();
    custom_registry.register(
        "example-compound",
        UtilityDefinition::functional("example-property", ValueNamespace::Raw, true, false, 900),
    );
    let custom = resolve(
        &parse("example-compound-(--value)").expect("candidate is valid"),
        &theme,
        &custom_registry,
    )
    .expect("user-registered compound custom property resolves");
    assert_eq!(custom.declarations()[0].value(), "var(--value)");
}

#[test]
fn composes_gradient_and_edge_mask_utilities() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();

    let linear = resolve(&parse("mask-linear-45").expect("candidate is valid"), &theme, &registry)
        .expect("linear mask resolves");
    assert!(linear.declarations().iter().any(|declaration| {
        declaration.property() == "--tw-mask-linear-position"
            && declaration.value() == "calc(1deg * 45)"
    }));

    let stop =
        resolve(&parse("mask-linear-from-red-500").expect("candidate is valid"), &theme, &registry)
            .expect("color stop resolves");
    assert!(stop.declarations().iter().any(|declaration| {
        declaration.property() == "--tw-mask-linear-from-color" && declaration.value() == "#ef4444"
    }));

    let radial =
        resolve(&parse("mask-radial-from-50%").expect("candidate is valid"), &theme, &registry)
            .expect("radial stop resolves");
    assert!(radial.declarations().iter().any(|declaration| {
        declaration.property() == "--tw-mask-radial-from-position" && declaration.value() == "50%"
    }));

    let edge = resolve(&parse("mask-x-to-20%").expect("candidate is valid"), &theme, &registry)
        .expect("edge stop resolves");
    for property in ["--tw-mask-right-to-position", "--tw-mask-left-to-position"] {
        assert!(edge.declarations().iter().any(|declaration| {
            declaration.property() == property && declaration.value() == "20%"
        }));
    }

    let named_color = resolve(
        &parse("mask-linear-from-[red]/50").expect("candidate is valid"),
        &theme,
        &registry,
    )
    .expect("arbitrary named color resolves as a color");
    assert!(named_color.declarations().iter().any(|declaration| {
        declaration.property() == "--tw-mask-linear-from-color"
            && declaration.value().contains("color-mix")
    }));

    let edge = resolve(&parse("mask-t-from-10%").expect("candidate is valid"), &theme, &registry)
        .expect("single-edge mask resolves");
    assert!(edge.declarations().iter().any(|declaration| {
        declaration.property() == "--tw-mask-top-composite"
            && declaration.value() == "var(--tw-mask-composite,intersect)"
    }));
    let linear_only =
        resolve(&parse("mask-linear-from-25%").expect("candidate is valid"), &theme, &registry)
            .expect("linear mask resolves");
    let edge_image = edge
        .declarations()
        .iter()
        .find(|declaration| declaration.property() == "mask-image")
        .expect("edge mask image exists");
    let linear_image = linear_only
        .declarations()
        .iter()
        .find(|declaration| declaration.property() == "mask-image")
        .expect("linear mask image exists");
    assert_eq!(edge_image.value(), linear_image.value());
    assert!(linear_image.value().contains("--tw-mask-top"));

    let radial_stops =
        resolve(&parse("mask-radial-from-50%").expect("candidate is valid"), &theme, &registry)
            .expect("radial mask stop resolves");
    assert!(radial_stops.declarations().iter().any(|declaration| {
        declaration.property() == "--tw-mask-radial-stops"
            && declaration.value().contains("var(--tw-mask-radial-shape, )")
    }));

    let standalone =
        resolve(&parse("mask-linear-45").expect("candidate is valid"), &theme, &registry)
            .expect("standalone linear mask resolves");
    assert!(standalone.declarations().iter().any(|declaration| {
        declaration.property() == "--tw-mask-linear"
            && declaration.value().contains("black 0%, transparent 100%")
    }));

    let custom = resolve(
        &parse("mask-conic-to-(color:--edge-color)").expect("candidate is valid"),
        &theme,
        &registry,
    )
    .expect("typed custom-property color resolves");
    assert!(custom.declarations().iter().any(|declaration| {
        declaration.property() == "--tw-mask-conic-to-color"
            && declaration.value() == "var(--edge-color)"
    }));
}

#[test]
fn mask_regressions_preserve_repeat_images_and_decoding() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    for candidate in ["mask-repeat", "mask-repeat-(--repeat)", "mask-repeat-[no-repeat,repeat]"] {
        assert!(resolve(&parse(candidate).unwrap(), &theme, &registry).is_ok(), "{candidate}");
    }
    let circle = resolve(&parse("mask-circle").unwrap(), &theme, &registry).unwrap();
    assert_eq!(circle.declarations()[0].value(), "circle");
    let image = resolve(
        &parse("mask-[image-set(url(mask.png)_1x,url(mask@2x.png)_2x)]").unwrap(),
        &theme,
        &registry,
    )
    .unwrap();
    assert!(image.declarations()[0].value().contains("url(mask.png) 1x"));
}

#[test]
fn accepts_escaped_semicolons_inside_mask_urls() {
    let resolved = resolve(
        &parse(r"mask-[url(mask\;small.png)]").unwrap(),
        &Theme::default(),
        &UtilityRegistry::default(),
    )
    .unwrap();
    assert!(resolved.declarations()[0].value().contains(r"mask\;small.png"));
}

#[test]
fn resolves_mask_image_and_clip_utilities() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    for (candidate, property, expected) in [
        ("mask-none", "mask-image", "none"),
        ("mask-alpha", "mask-mode", "alpha"),
        ("mask-cover", "mask-size", "cover"),
        ("mask-top-left", "mask-position", "left top"),
        ("mask-no-repeat", "mask-repeat", "no-repeat"),
        ("mask-no-clip", "mask-clip", "no-clip"),
        ("mask-[url(mask.png)]", "mask-image", "url(mask.png)"),
        ("mask-(--image)", "mask-image", "var(--image)"),
        ("mask-clip-border", "mask-clip", "border-box"),
        ("mask-clip-(--clip)", "mask-clip", "var(--clip)"),
    ] {
        let resolved = resolve(&parse(candidate).expect("candidate is valid"), &theme, &registry)
            .expect("mask utility resolves");
        assert_eq!(resolved.declarations()[0].property(), property);
        assert_eq!(resolved.declarations()[0].value(), expected);
    }

    let custom = resolve(
        &parse("mask-[url(a.png),url(b.png)]").expect("candidate is valid"),
        &theme,
        &registry,
    )
    .expect("custom mask resolves");
    assert!(!custom
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "mask-composite"));
    assert!(custom.declarations().iter().any(|declaration| {
        declaration.property() == "--tw-mask-composite-layers"
            && declaration.value() == "var(--tw-mask-composite,add)"
    }));
    let reverted =
        resolve(&parse("mask-[revert-layer]").expect("candidate is valid"), &theme, &registry)
            .expect("reverting mask resolves");
    assert!(!reverted
        .declarations()
        .iter()
        .any(|declaration| declaration.property() == "--tw-mask-composite-layers"));
    assert!(reverted.declarations().iter().any(|declaration| {
        declaration.property() == "mask-composite" && declaration.value() == "revert-layer"
    }));

    let add = resolve(&parse("mask-add").expect("candidate is valid"), &theme, &registry)
        .expect("mask composite utility resolves");
    assert_eq!(add.declarations()[0].property(), "mask-composite");
    assert_eq!(add.declarations()[0].value(), "var(--tw-mask-composite-layers,add)");
    assert_eq!(add.declarations()[1].property(), "--tw-mask-composite");
    assert_eq!(add.declarations()[1].value(), "add");
}

#[test]
fn rejects_function_like_css_smuggling_in_runtime_values() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();
    for candidate in [
        "bg-red-500/[calc(1);color:red;calc(2)]",
        "order-[calc(1);color:red;calc(2)]",
        "line-clamp-[calc(1);color:red;calc(2)]",
    ] {
        let parsed = parse(candidate).expect("smuggling candidate parses structurally");
        assert!(resolve(&parsed, &theme, &registry).is_err(), "{candidate} must be rejected");
    }
}

#[test]
fn preserves_raw_blend_values_and_rejects_negative_blend_colors() {
    let registry = UtilityRegistry::default();
    let theme = Theme::builder().color("blend-blue", "rgb(0 0 255)").build();
    let uppercase =
        resolve(&parse("bg-blend-MULTIPLY").expect("candidate is valid"), &theme, &registry)
            .expect("case-insensitive blend mode resolves");
    assert_eq!(uppercase.declarations()[0].property(), "background-blend-mode");
    assert_eq!(uppercase.declarations()[0].value(), "MULTIPLY");

    let arbitrary =
        resolve(&parse("bg-blend-[var(--mode)]").expect("candidate is valid"), &theme, &registry)
            .expect("arbitrary blend mode resolves");
    assert_eq!(arbitrary.declarations()[0].value(), "var(--mode)");

    let negative = parse("-bg-blend-blue").expect("candidate is valid");
    assert!(resolve(&negative, &theme, &registry).is_err());
}

#[test]
fn consumes_color_modifiers_and_decodes_arbitrary_properties() {
    let registry = UtilityRegistry::default();
    let color =
        resolve(&parse("bg-red-500/50").expect("candidate is valid"), &Theme::default(), &registry)
            .expect("alpha modifier is supported");
    assert_eq!(color.modifier().map(|value| value.css()), Some("50%"));
    assert!(color.declarations()[0].value().contains("50%"));

    let property = resolve(
        &parse("[color:light-dark(#000,_#fff)]").expect("arbitrary property is valid"),
        &Theme::default(),
        &registry,
    )
    .expect("arbitrary property is safe");
    assert_eq!(property.declarations()[0].property(), "color");
    assert_eq!(property.declarations()[0].value(), "light-dark(#000, #fff)");
}

#[test]
fn typed_color_values_select_semantic_background_image_lowering() {
    let resolved = resolve(
        &parse("bg-[image:url('/hero_art.png')]").expect("candidate is valid"),
        &Theme::default(),
        &UtilityRegistry::default(),
    )
    .expect("typed background image is supported");

    assert_eq!(resolved.declarations()[0].property(), "background-image");
    assert_eq!(resolved.declarations()[0].value(), "url('/hero_art.png')");
    assert!(resolve(
        &parse("bg-[length:2rem]").expect("candidate is valid"),
        &Theme::default(),
        &UtilityRegistry::default(),
    )
    .is_err());
    assert!(resolve(
        &parse("w-[color:red]").expect("candidate is valid"),
        &Theme::default(),
        &UtilityRegistry::default(),
    )
    .is_err());
}

#[test]
fn consumes_shadow_alpha_modifiers_and_exposes_modifier_metadata() {
    let registry = UtilityRegistry::new();
    let resolved = resolve(
        &parse("shadow-xl/30").expect("shadow modifier is syntactically valid"),
        &Theme::default(),
        &registry,
    )
    .expect("shadow alpha modifier is supported");

    assert!(resolved.declarations()[0]
        .value()
        .contains("color-mix(in srgb, rgb(0 0 0 / 0.1) 30%, transparent)"));
    assert_eq!(
        registry.descriptor("shadow-xl").expect("shadow descriptor exists").modifier_schema.kind,
        super::ModifierKind::UtilitySpecific
    );
}

#[test]
fn theme_overrides_backed_static_families() {
    let theme = Theme::builder()
        .font_size("lg", "2rem")
        .font_family("sans", "Custom Sans")
        .line_height("tight", "1.1")
        .shadow("xl", "0 0 4px #000")
        .build();
    let registry = UtilityRegistry::default();

    assert_eq!(
        resolve(&parse("text-lg").expect("text size is valid"), &theme, &registry)
            .expect("text size resolves")
            .declarations()[0]
            .value(),
        "2rem"
    );
    assert_eq!(
        resolve(&parse("font-sans").expect("font family is valid"), &theme, &registry)
            .expect("font family resolves")
            .declarations()[0]
            .value(),
        "Custom Sans"
    );
    assert_eq!(
        resolve(&parse("leading-tight").expect("line height is valid"), &theme, &registry)
            .expect("line height resolves")
            .declarations()[0]
            .value(),
        "1.1"
    );
}

#[test]
fn composite_utilities_expose_variable_dependencies() {
    assert!(UtilityRegistry::default().contains("bg-gradient-to-r"));
    let parsed = parse("bg-gradient-to-r").expect("composite candidate is valid");
    assert_eq!(parsed.utility().raw(), "bg-gradient-to-r");
    assert_eq!(parsed.utility().family(), "bg");
    assert!(matches!(
        UtilityRegistry::default().get(parsed.utility().raw()),
        Some(UtilityDefinition::Composite { .. })
    ));
    let resolved = resolve(&parsed, &Theme::default(), &UtilityRegistry::default())
        .expect("gradient utility is registered");
    let image = resolved
        .declarations()
        .iter()
        .find(|declaration| declaration.property() == "background-image")
        .expect("gradient image declaration is present");
    assert_eq!(image.dependencies()[0].name, "--tw-gradient-stops");
    let descriptor = UtilityRegistry::default()
        .descriptor("bg-gradient-to-r")
        .expect("descriptor is registered");
    assert_eq!(
        descriptor.dependencies,
        vec![
            "--tw-gradient-from",
            "--tw-gradient-from-position",
            "--tw-gradient-stops",
            "--tw-gradient-to",
            "--tw-gradient-to-position",
            "--tw-gradient-via-stops",
        ]
    );
}

#[test]
fn unsupported_modifiers_are_reported_instead_of_dropped() {
    let error = resolve(
        &parse("p-4/2").expect("candidate is syntactically valid"),
        &Theme::default(),
        &UtilityRegistry::default(),
    )
    .expect_err("padding does not define a modifier");
    assert_eq!(error.kind(), UtilityErrorKind::UnsupportedModifier);
}
#[test]
fn resolves_composable_ring_utilities() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();

    let ring = resolve(&parse("ring").expect("ring is valid"), &theme, &registry)
        .expect("bare ring resolves");
    assert_eq!(ring.declarations()[0].property(), "--tw-ring-width");
    assert_eq!(ring.declarations()[0].value(), "3px");
    assert_eq!(ring.declarations()[1].property(), "box-shadow");
    let descriptor = registry.descriptor("ring").expect("ring descriptor exists");
    assert!(descriptor
        .emitted_properties
        .iter()
        .any(|property| property.as_str() == "--tw-ring-color"));
    assert!(!descriptor.modifier_schema.required);

    let ring_4 = resolve(&parse("ring-4").expect("ring width is valid"), &theme, &registry)
        .expect("numeric ring width resolves");
    assert_eq!(ring_4.declarations()[0].value(), "4px");

    let arbitrary =
        resolve(&parse("ring-[0.5rem]").expect("arbitrary ring width is valid"), &theme, &registry)
            .expect("arbitrary ring width resolves");
    assert_eq!(arbitrary.declarations()[0].value(), "0.5rem");

    let color = resolve(&parse("ring-red-500/50").expect("ring color is valid"), &theme, &registry)
        .expect("ring color resolves");
    assert_eq!(color.declarations()[0].property(), "--tw-ring-color");
    assert!(color.declarations()[0].value().contains("color-mix"));
    assert_eq!(color.modifier().map(|value| value.css()), Some("50%"));

    let offset_width =
        resolve(&parse("ring-offset-2").expect("ring offset width is valid"), &theme, &registry)
            .expect("ring offset width resolves");
    assert_eq!(offset_width.declarations()[0].property(), "--tw-ring-offset-width");
    assert_eq!(offset_width.declarations()[0].value(), "2px");

    let offset_color = resolve(
        &parse("ring-offset-red-500").expect("ring offset color is valid"),
        &theme,
        &registry,
    )
    .expect("ring offset color resolves");
    assert_eq!(offset_color.declarations()[0].property(), "--tw-ring-offset-color");

    let inset = resolve(&parse("ring-inset").expect("ring inset is valid"), &theme, &registry)
        .expect("ring inset resolves");
    assert_eq!(inset.declarations()[0].property(), "--tw-ring-inset");
    assert_eq!(inset.declarations()[0].value(), "inset");
    assert_eq!(inset.declarations()[1].property(), "box-shadow");

    let typed_width = resolve(
        &parse("ring-[length:var(--ring-size)]").expect("typed ring width is valid"),
        &theme,
        &registry,
    )
    .expect("typed ring width resolves");
    assert_eq!(typed_width.declarations()[0].property(), "--tw-ring-width");

    let typed_color = resolve(
        &parse("ring-[color:var(--brand)]").expect("typed ring color is valid"),
        &theme,
        &registry,
    )
    .expect("typed ring color resolves");
    assert_eq!(typed_color.declarations()[0].property(), "--tw-ring-color");
    assert_eq!(typed_color.declarations()[0].value(), "var(--brand)");

    let zero = resolve(&parse("ring-[0]").expect("zero ring is valid"), &theme, &registry)
        .expect("zero ring width resolves");
    assert_eq!(zero.declarations()[0].value(), "0px");
    let zero_offset =
        resolve(&parse("ring-offset-[0]").expect("zero ring offset is valid"), &theme, &registry)
            .expect("zero ring offset width resolves");
    assert_eq!(zero_offset.declarations()[0].value(), "0px");

    assert!(resolve(&parse("ring-1/2").expect("candidate parses"), &theme, &registry).is_err());
    assert!(resolve(&parse("ring-offset").expect("candidate parses"), &theme, &registry).is_err());
}

#[test]
fn static_preset_names_do_not_capture_longer_theme_keys() {
    let theme = Theme::builder().shadow("sm-raised", "0 2px 8px #000").build();
    let registry = UtilityRegistry::default();

    let resolved =
        resolve(&parse("shadow-sm-raised").expect("candidate is valid"), &theme, &registry)
            .expect("extended shadow token resolves");

    assert_eq!(resolved.declarations()[0].value(), "0 2px 8px #000");
}

#[test]
fn resolves_compound_inset_ring_utilities() {
    let registry = UtilityRegistry::default();
    let theme = Theme::default();

    let bare = resolve(&parse("inset-ring").expect("candidate is valid"), &theme, &registry)
        .expect("bare inset ring resolves");
    assert_eq!(bare.declarations()[0].property(), "--tw-inset-ring-width");
    assert_eq!(bare.declarations()[0].value(), "1px");
    assert_eq!(bare.value(), Some(&super::ResolvedValue::Length("1px".to_owned())));

    let width = resolve(&parse("inset-ring-2").expect("candidate is valid"), &theme, &registry)
        .expect("inset ring width resolves");
    assert_eq!(width.declarations()[0].value(), "2px");

    let color =
        resolve(&parse("inset-ring-red-500").expect("candidate is valid"), &theme, &registry)
            .expect("inset ring color resolves");
    assert_eq!(color.declarations()[0].property(), "--tw-inset-ring-color");
    assert_eq!(color.declarations()[0].value(), "#ef4444");
    assert!(color.declarations()[1].value().contains("--tw-inset-ring-width"));
}

#[test]
fn shadow_utilities_compose_with_ring_variables() {
    let resolved = resolve(
        &parse("shadow-md").expect("shadow is valid"),
        &Theme::default(),
        &UtilityRegistry::default(),
    )
    .expect("shadow resolves");
    assert_eq!(resolved.declarations()[0].property(), "--tw-shadow");
    assert_eq!(resolved.declarations()[1].property(), "--tw-shadow-colored");
    assert_eq!(resolved.declarations()[2].property(), "box-shadow");
    assert!(resolved.declarations()[2].value().contains("--tw-ring-width"));
    assert!(resolved.declarations()[2]
        .dependencies()
        .iter()
        .any(|dependency| dependency.name == "--tw-shadow"));

    let none = resolve(
        &parse("shadow-none").expect("shadow none is valid"),
        &Theme::default(),
        &UtilityRegistry::default(),
    )
    .expect("shadow none resolves");
    assert_eq!(none.declarations().len(), 3);
    assert_eq!(none.declarations()[0].property(), "--tw-shadow");
    assert_eq!(none.declarations()[0].value(), "0 0 #0000");
    assert_eq!(none.declarations()[1].property(), "--tw-shadow-colored");
    assert_eq!(none.declarations()[2].property(), "box-shadow");
    assert!(none.declarations()[2].value().contains("--tw-ring-width"));

    let theme = Theme::builder().shadow("md", "inherit").build();
    let inherited =
        resolve(&parse("shadow-md").expect("shadow is valid"), &theme, &UtilityRegistry::default())
            .expect("inheriting shadow resolves");
    assert_eq!(inherited.declarations().len(), 2);
    assert_eq!(inherited.declarations()[0].property(), "--tw-shadow");
    assert_eq!(inherited.declarations()[0].value(), "0 0 #0000");
    assert_eq!(inherited.declarations()[1].property(), "box-shadow");
    assert_eq!(inherited.declarations()[1].value(), "inherit");

    let uppercase_theme = Theme::builder().shadow("md", " INHERIT ").build();
    let uppercase = resolve(
        &parse("shadow-md").expect("shadow is valid"),
        &uppercase_theme,
        &UtilityRegistry::default(),
    )
    .expect("case-insensitive CSS-wide shadow resolves");
    assert_eq!(uppercase.declarations()[1].value(), " INHERIT ");

    let reverting_theme = Theme::builder().shadow("md", "revert-layer").build();
    let reverting = resolve(
        &parse("shadow-md").expect("shadow is valid"),
        &reverting_theme,
        &UtilityRegistry::default(),
    )
    .expect("reverting shadow resolves");
    assert_eq!(reverting.declarations()[0].value(), "revert-layer");
    assert_eq!(reverting.declarations()[1].value(), "revert-layer");
}

#[test]
fn divide_color_and_style_apply_to_sibling_selector() {
    let theme = Theme::default();
    let registry = UtilityRegistry::default();
    let color = resolve(&parse("divide-red-500/50").expect("candidate parses"), &theme, &registry)
        .expect("divide color resolves");
    assert_eq!(color.selector(), ".divide-red-500\\/50 > :not(:last-child) ~ *");
    assert_eq!(color.declarations()[0].property(), "border-color");
    assert_eq!(color.declarations()[0].value(), "color-mix(in srgb, #ef4444 50%, transparent)");

    let style = resolve(&parse("divide-dashed").expect("candidate parses"), &theme, &registry)
        .expect("divide style resolves");
    assert_eq!(style.selector(), ".divide-dashed > :not(:last-child) ~ *");
    assert_eq!(style.declarations()[0].property(), "border-style");
    assert_eq!(style.declarations()[0].value(), "dashed");

    let current = resolve(&parse("divide-current").expect("candidate parses"), &theme, &registry)
        .expect("current divide color resolves");
    assert_eq!(current.declarations()[0].value(), "currentColor");
    assert!(
        resolve(&parse("-divide-red-500").expect("candidate parses"), &theme, &registry).is_err()
    );

    let width = resolve(&parse("divide-y").expect("candidate parses"), &theme, &registry)
        .expect("divide width resolves");
    assert_eq!(width.selector(), ".divide-y > :not(:last-child) ~ *");
}

#[test]
fn registry_validation_checks_reverse_properties_and_order_alias_graph() {
    let mut registry = UtilityRegistry::new();
    assert!(registry.validate().is_ok());
    registry.register("bad-reverse", UtilityDefinition::reverse("--bad;variable", 1));
    assert!(matches!(
        registry.validate(),
        Err(crate::RegistryError::InvalidDefinition { name, .. }) if name == "bad-reverse"
    ));

    let mut registry = UtilityRegistry::new();
    registry.register_order_alias("m-4", "not-a-real-utility");
    assert!(matches!(
        registry.validate(),
        Err(crate::RegistryError::InvalidDefinition { name, .. }) if name == "m-4"
    ));
    registry.register_order_alias("m-4", "mx-4");
    registry.register_order_alias("mx-4", "mt-4");
    assert!(registry.validate().is_ok());
    assert_eq!(registry.order_key_candidate("m-4"), "mt-4");
    registry.register_order_alias("mt-4", "m-4");
    assert!(matches!(
        registry.validate(),
        Err(crate::RegistryError::InvalidDefinition { message, .. }) if message.contains("cyclic")
    ));
}

#[test]
fn descriptor_matches_bare_defaults_and_arbitrary_box_shadows() {
    let registry = UtilityRegistry::new();
    for (raw, value) in
        [("grow", "1"), ("shrink", "1"), ("mask-repeat", "repeat"), ("text-wrap", "wrap")]
    {
        let descriptor = registry.descriptor(raw).unwrap();
        assert!(!descriptor.value_schema.required, "{raw}");
        let resolved = resolve(&parse(raw).unwrap(), &Theme::default(), &registry).unwrap();
        assert_eq!(resolved.declarations()[0].value(), value, "{raw}");
    }
    let shadow = registry.descriptor("shadow").unwrap();
    assert_eq!(shadow.value_schema.arbitrary, crate::ArbitraryPolicy::Allowed);
    assert!(
        resolve(&parse("shadow-[0_1px_2px_red]").unwrap(), &Theme::default(), &registry).is_ok()
    );
}
