//! Built-in utility registration, descriptor synthesis and validation.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;

use super::definitions::{
    ArbitraryPolicy, ColorKind, CssProperty, Dimension, FilterKind, MaskGradient, MaskKind,
    MaskStop, ModifierSchema, NegativePolicy, SpacingEdge, Stability, TransformOperation,
    UtilityCategory, UtilityDefinition, UtilityDescriptor, UtilityExample, UtilityId,
    ValueNamespace, ValueSchema,
};
use super::values::{
    contain_composition, css_dependencies, functional_bare_default, gradient_context_declarations,
    namespace_has_theme_defaults, ring_composition, safe_property, transform_composition,
};

fn register_extended_utilities(registry: &mut UtilityRegistry) {
    for (name, property, value, order) in [
        ("inline-block", "display", "inline-block", 10),
        ("table", "display", "table", 10),
        ("inline-table", "display", "inline-table", 10),
        ("table-caption", "display", "table-caption", 10),
        ("table-cell", "display", "table-cell", 10),
        ("table-column", "display", "table-column", 10),
        ("table-column-group", "display", "table-column-group", 10),
        ("table-footer-group", "display", "table-footer-group", 10),
        ("table-header-group", "display", "table-header-group", 10),
        ("table-row-group", "display", "table-row-group", 10),
        ("table-row", "display", "table-row", 10),
        ("flow-root", "display", "flow-root", 10),
        ("list-item", "display", "list-item", 10),
        ("contents", "display", "contents", 10),
        ("inline-flex", "display", "inline-flex", 10),
        ("inline-grid", "display", "inline-grid", 10),
        ("static", "position", "static", 13),
        ("fixed", "position", "fixed", 13),
        ("absolute", "position", "absolute", 13),
        ("relative", "position", "relative", 13),
        ("sticky", "position", "sticky", 13),
        ("visible", "visibility", "visible", 14),
        ("invisible", "visibility", "hidden", 14),
        ("collapse", "visibility", "collapse", 14),
        ("isolate", "isolation", "isolate", 15),
        ("isolation-auto", "isolation", "auto", 15),
        ("float-right", "float", "right", 16),
        ("float-left", "float", "left", 16),
        ("float-start", "float", "inline-start", 16),
        ("float-end", "float", "inline-end", 16),
        ("float-none", "float", "none", 16),
        ("clear-left", "clear", "left", 17),
        ("clear-right", "clear", "right", 17),
        ("clear-start", "clear", "inline-start", 17),
        ("clear-end", "clear", "inline-end", 17),
        ("clear-both", "clear", "both", 17),
        ("clear-none", "clear", "none", 17),
        ("box-border", "box-sizing", "border-box", 18),
        ("box-content", "box-sizing", "content-box", 18),
        ("object-contain", "object-fit", "contain", 19),
        ("object-cover", "object-fit", "cover", 19),
        ("object-fill", "object-fit", "fill", 19),
        ("object-none", "object-fit", "none", 19),
        ("object-scale-down", "object-fit", "scale-down", 19),
        ("object-bottom", "object-position", "bottom", 20),
        ("object-center", "object-position", "center", 20),
        ("object-left", "object-position", "left", 20),
        ("object-right", "object-position", "right", 20),
        ("object-top", "object-position", "top", 20),
        ("object-left-top", "object-position", "left top", 20),
        ("object-left-bottom", "object-position", "left bottom", 20),
        ("object-right-top", "object-position", "right top", 20),
        ("object-right-bottom", "object-position", "right bottom", 20),
        ("overflow-auto", "overflow", "auto", 24),
        ("overflow-hidden", "overflow", "hidden", 24),
        ("overflow-clip", "overflow", "clip", 24),
        ("overflow-visible", "overflow", "visible", 24),
        ("overflow-scroll", "overflow", "scroll", 24),
        ("overscroll-auto", "overscroll-behavior", "auto", 25),
        ("overscroll-contain", "overscroll-behavior", "contain", 25),
        ("overscroll-none", "overscroll-behavior", "none", 25),
        ("aspect-auto", "aspect-ratio", "auto", 26),
        ("aspect-square", "aspect-ratio", "1 / 1", 26),
        ("aspect-video", "aspect-ratio", "16 / 9", 26),
        ("flex-row", "flex-direction", "row", 70),
        ("flex-row-reverse", "flex-direction", "row-reverse", 70),
        ("flex-col", "flex-direction", "column", 70),
        ("flex-col-reverse", "flex-direction", "column-reverse", 70),
        ("flex-wrap", "flex-wrap", "wrap", 71),
        ("flex-wrap-reverse", "flex-wrap", "wrap-reverse", 71),
        ("flex-nowrap", "flex-wrap", "nowrap", 71),
        ("flex-1", "flex", "1 1 0%", 72),
        ("flex-auto", "flex", "1 1 auto", 72),
        ("flex-initial", "flex", "0 1 auto", 72),
        ("flex-none", "flex", "none", 72),
        ("order-first", "order", "-9999", 77),
        ("order-last", "order", "9999", 77),
        ("order-none", "order", "0", 77),
        ("grid-flow-row", "grid-auto-flow", "row", 75),
        ("grid-flow-col", "grid-auto-flow", "column", 75),
        ("grid-flow-dense", "grid-auto-flow", "dense", 75),
        ("grid-flow-row-dense", "grid-auto-flow", "row dense", 75),
        ("grid-flow-col-dense", "grid-auto-flow", "column dense", 75),
        ("table-auto", "table-layout", "auto", 110),
        ("table-fixed", "table-layout", "fixed", 110),
        ("border-collapse", "border-collapse", "collapse", 111),
        ("border-separate", "border-collapse", "separate", 111),
        ("caption-top", "caption-side", "top", 112),
        ("caption-bottom", "caption-side", "bottom", 112),
        ("italic", "font-style", "italic", 120),
        ("not-italic", "font-style", "normal", 120),
        ("antialiased", "-webkit-font-smoothing", "antialiased", 121),
        ("subpixel-antialiased", "-webkit-font-smoothing", "auto", 121),
        ("uppercase", "text-transform", "uppercase", 130),
        ("lowercase", "text-transform", "lowercase", 130),
        ("capitalize", "text-transform", "capitalize", 130),
        ("normal-case", "text-transform", "none", 130),
        ("text-ellipsis", "text-overflow", "ellipsis", 134),
        ("text-clip", "text-overflow", "clip", 134),
        ("whitespace-normal", "white-space", "normal", 135),
        ("whitespace-nowrap", "white-space", "nowrap", 135),
        ("whitespace-pre", "white-space", "pre", 135),
        ("whitespace-pre-line", "white-space", "pre-line", 135),
        ("whitespace-pre-wrap", "white-space", "pre-wrap", 135),
        ("break-normal", "overflow-wrap", "normal", 136),
        ("break-words", "overflow-wrap", "break-word", 136),
        ("wrap-break-word", "overflow-wrap", "break-word", 136),
        ("wrap-anywhere", "overflow-wrap", "anywhere", 136),
        ("overflow-wrap-anywhere", "overflow-wrap", "anywhere", 136),
        ("wrap-normal", "overflow-wrap", "normal", 136),
        ("break-all", "word-break", "break-all", 136),
        ("align-sub", "vertical-align", "sub", 139),
        ("align-super", "vertical-align", "super", 139),
        ("hyphens-none", "hyphens", "none", 139),
        ("hyphens-manual", "hyphens", "manual", 139),
        ("hyphens-auto", "hyphens", "auto", 139),
        ("underline", "text-decoration-line", "underline", 140),
        ("overline", "text-decoration-line", "overline", 140),
        ("line-through", "text-decoration-line", "line-through", 140),
        ("no-underline", "text-decoration-line", "none", 140),
        ("decoration-solid", "text-decoration-style", "solid", 141),
        ("decoration-double", "text-decoration-style", "double", 141),
        ("decoration-dotted", "text-decoration-style", "dotted", 141),
        ("decoration-dashed", "text-decoration-style", "dashed", 141),
        ("decoration-wavy", "text-decoration-style", "wavy", 141),
        ("bg-fixed", "background-attachment", "fixed", 150),
        ("bg-local", "background-attachment", "local", 150),
        ("bg-scroll", "background-attachment", "scroll", 150),
        ("bg-clip-border", "background-clip", "border-box", 151),
        ("bg-clip-padding", "background-clip", "padding-box", 151),
        ("bg-clip-content", "background-clip", "content-box", 151),
        ("bg-clip-text", "background-clip", "text", 151),
        ("bg-origin-border", "background-origin", "border-box", 152),
        ("bg-origin-padding", "background-origin", "padding-box", 152),
        ("bg-origin-content", "background-origin", "content-box", 152),
        ("bg-no-repeat", "background-repeat", "no-repeat", 153),
        ("bg-repeat", "background-repeat", "repeat", 153),
        ("bg-repeat-x", "background-repeat", "repeat-x", 153),
        ("bg-repeat-y", "background-repeat", "repeat-y", 153),
        ("bg-repeat-round", "background-repeat", "round", 153),
        ("bg-repeat-space", "background-repeat", "space", 153),
        ("bg-cover", "background-size", "cover", 154),
        ("bg-contain", "background-size", "contain", 154),
        ("bg-auto", "background-size", "auto", 154),
        ("bg-none", "background-image", "none", 155),
        ("bg-bottom", "background-position", "bottom", 149),
        ("bg-center", "background-position", "center", 149),
        ("bg-left", "background-position", "left", 149),
        ("bg-left-bottom", "background-position", "left bottom", 149),
        ("bg-left-top", "background-position", "left top", 149),
        ("bg-right", "background-position", "right", 149),
        ("bg-right-bottom", "background-position", "right bottom", 149),
        ("bg-right-top", "background-position", "right top", 149),
        ("bg-top", "background-position", "top", 149),
        ("bg-top-left", "background-position", "left top", 149),
        ("bg-top-right", "background-position", "right top", 149),
        ("bg-bottom-left", "background-position", "left bottom", 149),
        ("bg-bottom-right", "background-position", "right bottom", 149),
        ("border-solid", "border-style", "solid", 160),
        ("border-dashed", "border-style", "dashed", 160),
        ("border-dotted", "border-style", "dotted", 160),
        ("border-double", "border-style", "double", 160),
        ("border-hidden", "border-style", "hidden", 160),
        ("border-none", "border-style", "none", 160),
        ("outline-none", "outline", "2px solid transparent", 170),
        ("outline", "outline-style", "solid", 170),
        ("shadow-none", "box-shadow", "none", 180),
        ("shadow", "box-shadow", "0 1px 3px 0 rgb(0 0 0 / 0.1)", 180),
        ("shadow-sm", "box-shadow", "0 1px 2px 0 rgb(0 0 0 / 0.05)", 180),
        ("shadow-md", "box-shadow", "0 4px 6px -1px rgb(0 0 0 / 0.1)", 180),
        ("shadow-lg", "box-shadow", "0 10px 15px -3px rgb(0 0 0 / 0.1)", 180),
        ("shadow-xl", "box-shadow", "0 20px 25px -5px rgb(0 0 0 / 0.1)", 180),
        ("shadow-2xl", "box-shadow", "0 25px 50px -12px rgb(0 0 0 / 0.25)", 180),
        ("shadow-inner", "box-shadow", "inset 0 2px 4px 0 rgb(0 0 0 / 0.05)", 180),
        ("filter-none", "filter", "none", 182),
        ("backdrop-filter-none", "backdrop-filter", "none", 184),
        ("transform-none", "transform", "none", 196),
        ("transform-border", "transform-box", "border-box", 190),
        ("transform-content", "transform-box", "content-box", 190),
        ("transform-fill", "transform-box", "fill-box", 190),
        ("transform-stroke", "transform-box", "stroke-box", 190),
        ("transform-view", "transform-box", "view-box", 190),
        ("rotate-none", "rotate", "none", 193),
        ("scale-none", "scale", "none", 194),
        ("translate-none", "translate", "none", 192),
        ("container-type-normal", "container-type", "normal", 31),
        ("container-type-inline-size", "container-type", "inline-size", 31),
        ("container-type-size", "container-type", "size", 31),
        ("perspective-none", "perspective", "none", 191),
        ("perspective-dramatic", "perspective", "100px", 191),
        ("perspective-near", "perspective", "300px", 191),
        ("perspective-normal", "perspective", "500px", 191),
        ("perspective-midrange", "perspective", "800px", 191),
        ("perspective-distant", "perspective", "1200px", 191),
        ("backface-hidden", "backface-visibility", "hidden", 192),
        ("backface-visible", "backface-visibility", "visible", 192),
        ("transform-flat", "transform-style", "flat", 191),
        ("transform-3d", "transform-style", "preserve-3d", 191),
        ("transition-none", "transition-property", "none", 200),
        ("transition-all", "transition-property", "all", 200),
        ("transition", "transition-property", "color, background-color, border-color, outline-color, text-decoration-color, fill, stroke, opacity, box-shadow, transform, filter, backdrop-filter", 200),
        ("transition-colors", "transition-property", "color, background-color, border-color, outline-color, text-decoration-color, fill, stroke", 200),
        ("transition-opacity", "transition-property", "opacity", 200),
        ("transition-shadow", "transition-property", "box-shadow", 200),
        ("transition-transform", "transition-property", "transform", 200),
        ("transition-discrete", "transition-behavior", "allow-discrete", 201),
        ("transition-normal", "transition-behavior", "normal", 201),
        ("ease-linear", "transition-timing-function", "linear", 202),
        ("ease-in", "transition-timing-function", "cubic-bezier(0.4, 0, 1, 1)", 202),
        ("ease-out", "transition-timing-function", "cubic-bezier(0, 0, 0.2, 1)", 202),
        ("ease-in-out", "transition-timing-function", "cubic-bezier(0.4, 0, 0.2, 1)", 202),
        ("animate-none", "animation", "none", 210),
        ("animate-spin", "animation", "spin 1s linear infinite", 210),
        ("animate-ping", "animation", "ping 1s cubic-bezier(0, 0, 0.2, 1) infinite", 210),
        ("animate-pulse", "animation", "pulse 2s cubic-bezier(0.4, 0, 0.6, 1) infinite", 210),
        ("animate-bounce", "animation", "bounce 1s infinite", 210),
        ("pointer-events-none", "pointer-events", "none", 220),
        ("pointer-events-auto", "pointer-events", "auto", 220),
        ("select-none", "user-select", "none", 221),
        ("select-text", "user-select", "text", 221),
        ("select-all", "user-select", "all", 221),
        ("select-auto", "user-select", "auto", 221),
        ("resize-none", "resize", "none", 222),
        ("resize-y", "resize", "vertical", 222),
        ("resize-x", "resize", "horizontal", 222),
        ("resize", "resize", "both", 222),
        ("scroll-auto", "scroll-behavior", "auto", 223),
        ("scroll-smooth", "scroll-behavior", "smooth", 223),
        ("touch-auto", "touch-action", "auto", 224),
        ("touch-none", "touch-action", "none", 224),
        ("touch-pan-x", "touch-action", "pan-x", 224),
        ("touch-pan-y", "touch-action", "pan-y", 224),
        ("touch-pan-left", "touch-action", "pan-left", 224),
        ("touch-pan-right", "touch-action", "pan-right", 224),
        ("touch-pan-up", "touch-action", "pan-up", 224),
        ("touch-pan-down", "touch-action", "pan-down", 224),
        ("touch-pinch-zoom", "touch-action", "pinch-zoom", 224),
        ("touch-manipulation", "touch-action", "manipulation", 224),
        ("snap-start", "scroll-snap-align", "start", 225),
        ("snap-end", "scroll-snap-align", "end", 225),
        ("snap-center", "scroll-snap-align", "center", 225),
        ("snap-align-none", "scroll-snap-align", "none", 225),
        ("snap-none", "scroll-snap-type", "none", 226),
        ("snap-x", "scroll-snap-type", "x var(--tw-scroll-snap-strictness, mandatory)", 226),
        ("snap-y", "scroll-snap-type", "y var(--tw-scroll-snap-strictness, mandatory)", 226),
        ("snap-mandatory", "--tw-scroll-snap-strictness", "mandatory", 226),
        ("snap-proximity", "--tw-scroll-snap-strictness", "proximity", 226),
        ("snap-normal", "scroll-snap-stop", "normal", 225),
        ("snap-always", "scroll-snap-stop", "always", 225),
        ("text-nowrap", "text-wrap", "nowrap", 127),
        ("columns-xs", "columns", "20rem", 27),
        ("columns-sm", "columns", "24rem", 27),
        ("columns-md", "columns", "28rem", 27),
        ("columns-lg", "columns", "32rem", 27),
        ("columns-xl", "columns", "36rem", 27),
        ("columns-2xl", "columns", "42rem", 27),
        ("columns-3xl", "columns", "48rem", 27),
        ("columns-4xl", "columns", "56rem", 27),
        ("columns-5xl", "columns", "64rem", 27),
        ("columns-6xl", "columns", "72rem", 27),
        ("columns-7xl", "columns", "80rem", 27),
        ("appearance-none", "appearance", "none", 225),
        ("appearance-auto", "appearance", "auto", 225),
        ("forced-color-adjust-auto", "forced-color-adjust", "auto", 225),
        ("forced-color-adjust-none", "forced-color-adjust", "none", 225),
        ("scheme-normal", "color-scheme", "normal", 225),
        ("scheme-dark", "color-scheme", "dark", 225),
        ("scheme-light", "color-scheme", "light", 225),
        ("scheme-light-dark", "color-scheme", "light dark", 225),
        ("scheme-only-dark", "color-scheme", "only dark", 225),
        ("scheme-only-light", "color-scheme", "only light", 225),
        ("scrollbar-auto", "scrollbar-width", "auto", 225),
        ("scrollbar-thin", "scrollbar-width", "thin", 225),
        ("scrollbar-none", "scrollbar-width", "none", 225),
        ("scrollbar-gutter-auto", "scrollbar-gutter", "auto", 225),
        ("scrollbar-gutter-stable", "scrollbar-gutter", "stable", 225),
        ("scrollbar-gutter-both", "scrollbar-gutter", "stable both-edges", 225),
        ("accent-auto", "accent-color", "auto", 229),
        ("duration-initial", "transition-duration", "initial", 176),
        ("shadow-initial", "--tw-shadow-color", "initial", 180),
        ("inset-shadow-initial", "--tw-inset-shadow-color", "initial", 180),
        ("text-shadow-initial", "--tw-text-shadow-color", "initial", 188),
        ("bg-inherit", "background-color", "inherit", 40),
        ("bg-current", "background-color", "currentColor", 40),
        ("text-inherit", "color", "inherit", 41),
        ("text-current", "color", "currentColor", 41),
        ("text-transparent", "color", "transparent", 41),
        ("border-transparent", "border-color", "transparent", 42),
        ("border-current", "border-color", "currentColor", 42),
        ("content-none", "content", "none", 240),
        ("content-auto", "content-visibility", "auto", 241),
        ("contain-none", "contain", "none", 242),
        ("contain-content", "contain", "content", 242),
        ("contain-strict", "contain", "strict", 242),
        ("field-sizing-content", "field-sizing", "content", 243),
        ("field-sizing-fixed", "field-sizing", "fixed", 243),
        ("text-xs", "font-size", "0.75rem", 124),
        ("text-sm", "font-size", "0.875rem", 124),
        ("text-base", "font-size", "1rem", 124),
        ("text-lg", "font-size", "1.125rem", 124),
        ("text-xl", "font-size", "1.25rem", 124),
        ("text-2xl", "font-size", "1.5rem", 124),
        ("text-3xl", "font-size", "1.875rem", 124),
        ("text-4xl", "font-size", "2.25rem", 124),
        ("text-5xl", "font-size", "3rem", 124),
        ("text-6xl", "font-size", "3.75rem", 124),
        ("text-7xl", "font-size", "4.5rem", 124),
        ("text-8xl", "font-size", "6rem", 124),
        ("text-9xl", "font-size", "8rem", 124),
    ] {
        registry.register_builtin(name, UtilityDefinition::static_declaration(property, value, order));
    }

    for (name, value) in [
        ("mask-add", "add"),
        ("mask-subtract", "subtract"),
        ("mask-intersect", "intersect"),
        ("mask-exclude", "exclude"),
    ] {
        registry.register_builtin(
            name,
            UtilityDefinition::composite(
                vec![
                    (
                        "mask-composite".to_owned(),
                        format!("var(--tw-mask-composite-layers,{value})"),
                    ),
                    ("--tw-mask-composite".to_owned(), value.to_owned()),
                ],
                229,
            ),
        );
    }

    registry.register_builtin(
        "container",
        UtilityDefinition::composite(vec![("width".to_owned(), "100%".to_owned())], 9),
    );

    for (name, variable, value) in [
        ("contain-size", "--tw-contain-size", "size"),
        ("contain-inline-size", "--tw-contain-size", "inline-size"),
        ("contain-layout", "--tw-contain-layout", "layout"),
        ("contain-paint", "--tw-contain-paint", "paint"),
        ("contain-style", "--tw-contain-style", "style"),
    ] {
        registry.register_builtin(
            name,
            UtilityDefinition::composite(
                vec![
                    (variable.to_owned(), value.to_owned()),
                    ("contain".to_owned(), contain_composition().to_owned()),
                ],
                242,
            ),
        );
    }

    for (name, value, order) in [
        ("transform-cpu", transform_composition().to_owned(), 190),
        ("transform-gpu", format!("translateZ(0) {}", transform_composition()), 190),
        ("translate-3d", transform_composition().to_owned(), 192),
        ("scale-3d", transform_composition().to_owned(), 194),
    ] {
        registry.register_builtin(
            name,
            UtilityDefinition::composite(vec![("transform".to_owned(), value)], order),
        );
    }

    for (family, kind) in [
        ("blur", FilterKind::Blur),
        ("brightness", FilterKind::Brightness),
        ("contrast", FilterKind::Contrast),
        ("grayscale", FilterKind::Grayscale),
        ("hue-rotate", FilterKind::HueRotate),
        ("invert", FilterKind::Invert),
        ("saturate", FilterKind::Saturate),
        ("sepia", FilterKind::Sepia),
    ] {
        registry.register_builtin(family, UtilityDefinition::filter(kind, false, 181));
    }
    registry.register_builtin("drop-shadow", UtilityDefinition::drop_shadow(181));
    registry.register_builtin(
        "inset-shadow",
        UtilityDefinition::functional("box-shadow", ValueNamespace::InsetShadow, false, false, 180),
    );
    registry.register_builtin("ring", UtilityDefinition::ring(false, 181));
    registry.register_builtin("ring-offset", UtilityDefinition::ring(true, 181));
    registry.register_builtin("inset-ring", UtilityDefinition::inset_ring(181));
    registry.register_builtin(
        "ring-inset",
        UtilityDefinition::composite(
            vec![
                ("--tw-ring-inset".to_owned(), "inset".to_owned()),
                ("box-shadow".to_owned(), ring_composition().to_owned()),
            ],
            181,
        ),
    );
    for (family, kind) in [
        ("backdrop-blur", FilterKind::Blur),
        ("backdrop-brightness", FilterKind::Brightness),
        ("backdrop-contrast", FilterKind::Contrast),
        ("backdrop-grayscale", FilterKind::Grayscale),
        ("backdrop-hue-rotate", FilterKind::HueRotate),
        ("backdrop-invert", FilterKind::Invert),
        ("backdrop-opacity", FilterKind::Opacity),
        ("backdrop-saturate", FilterKind::Saturate),
        ("backdrop-sepia", FilterKind::Sepia),
    ] {
        registry.register_builtin(family, UtilityDefinition::filter(kind, true, 183));
    }

    registry.register_builtin(
        "transform",
        UtilityDefinition::static_declaration("transform", transform_composition(), 190),
    );
    for (family, operation, order) in [
        ("translate", TransformOperation::Translate, 192),
        ("translate-x", TransformOperation::TranslateX, 192),
        ("translate-y", TransformOperation::TranslateY, 192),
        ("translate-z", TransformOperation::TranslateZ, 192),
        ("rotate", TransformOperation::Rotate, 193),
        ("rotate-x", TransformOperation::RotateX, 193),
        ("rotate-y", TransformOperation::RotateY, 193),
        ("rotate-z", TransformOperation::RotateZ, 193),
        ("scale", TransformOperation::Scale, 194),
        ("scale-x", TransformOperation::ScaleX, 194),
        ("scale-y", TransformOperation::ScaleY, 194),
        ("scale-z", TransformOperation::ScaleZ, 194),
        ("skew", TransformOperation::Skew, 195),
        ("skew-x", TransformOperation::SkewX, 195),
        ("skew-y", TransformOperation::SkewY, 195),
    ] {
        registry.register_builtin(family, UtilityDefinition::transform(operation, order));
    }

    for (name, property, namespace, negative, order) in [
        ("aspect", "aspect-ratio", ValueNamespace::Raw, false, 26),
        ("container-name", "container-name", ValueNamespace::Raw, true, 31),
        ("columns", "columns", ValueNamespace::Number, false, 27),
        ("break-after", "break-after", ValueNamespace::Raw, false, 28),
        ("break-before", "break-before", ValueNamespace::Raw, false, 28),
        ("break-inside", "break-inside", ValueNamespace::Raw, false, 28),
        ("object-position", "object-position", ValueNamespace::Raw, false, 29),
        ("overflow-x", "overflow-x", ValueNamespace::Raw, false, 24),
        ("overflow-y", "overflow-y", ValueNamespace::Raw, false, 24),
        ("overscroll-x", "overscroll-behavior-x", ValueNamespace::Raw, false, 25),
        ("overscroll-y", "overscroll-behavior-y", ValueNamespace::Raw, false, 25),
        ("inset", "inset", ValueNamespace::Spacing, true, 31),
        ("inset-x", "inset-inline", ValueNamespace::Spacing, true, 31),
        ("inset-y", "inset-block", ValueNamespace::Spacing, true, 31),
        ("top", "top", ValueNamespace::Spacing, true, 31),
        ("right", "right", ValueNamespace::Spacing, true, 31),
        ("bottom", "bottom", ValueNamespace::Spacing, true, 31),
        ("left", "left", ValueNamespace::Spacing, true, 31),
        ("start", "inset-inline-start", ValueNamespace::Spacing, true, 31),
        ("end", "inset-inline-end", ValueNamespace::Spacing, true, 31),
        ("basis", "flex-basis", ValueNamespace::Width, false, 76),
        ("order", "order", ValueNamespace::Integer, false, 77),
        ("grow", "flex-grow", ValueNamespace::Number, false, 73),
        ("shrink", "flex-shrink", ValueNamespace::Number, false, 74),
        ("z", "z-index", ValueNamespace::ZIndex, true, 78),
        ("grid-rows", "grid-template-rows", ValueNamespace::Raw, false, 78),
        ("grid-flow", "grid-auto-flow", ValueNamespace::Raw, false, 79),
        ("auto-cols", "grid-auto-columns", ValueNamespace::Raw, false, 80),
        ("auto-rows", "grid-auto-rows", ValueNamespace::Raw, false, 80),
        ("grid-column", "grid-column", ValueNamespace::Raw, false, 81),
        ("grid-row", "grid-row", ValueNamespace::Raw, false, 81),
        ("justify-items", "justify-items", ValueNamespace::Raw, false, 82),
        ("justify-self", "justify-self", ValueNamespace::Raw, false, 83),
        ("align-content", "align-content", ValueNamespace::Raw, false, 84),
        ("align-self", "align-self", ValueNamespace::Raw, false, 85),
        ("list-image", "list-style-image", ValueNamespace::Raw, false, 137),
        ("content", "content", ValueNamespace::Raw, false, 240),
        ("contain", "contain", ValueNamespace::Raw, false, 242),
        ("filter", "filter", ValueNamespace::Raw, false, 181),
        ("backdrop-filter", "backdrop-filter", ValueNamespace::Raw, false, 182),
        ("zoom", "zoom", ValueNamespace::Number, false, 196),
        ("place-content", "place-content", ValueNamespace::Raw, false, 86),
        ("place-items", "place-items", ValueNamespace::Raw, false, 87),
        ("place-self", "place-self", ValueNamespace::Raw, false, 88),
        ("font", "font-family", ValueNamespace::FontFamily, false, 122),
        ("font-family", "font-family", ValueNamespace::FontFamily, false, 122),
        ("font-size", "font-size", ValueNamespace::FontSize, false, 124),
        ("leading", "line-height", ValueNamespace::LineHeight, false, 123),
        ("line-height", "line-height", ValueNamespace::LineHeight, false, 123),
        ("tracking", "letter-spacing", ValueNamespace::LetterSpacing, false, 124),
        ("letter-spacing", "letter-spacing", ValueNamespace::LetterSpacing, false, 124),
        ("font-stretch", "font-stretch", ValueNamespace::Raw, false, 125),
        ("font-variant", "font-variant", ValueNamespace::Raw, false, 123),
        ("indent", "text-indent", ValueNamespace::Spacing, false, 131),
        ("text-indent", "text-indent", ValueNamespace::Spacing, false, 131),
        ("text-wrap", "text-wrap", ValueNamespace::Raw, false, 132),
        ("tab", "tab-size", ValueNamespace::Raw, false, 132),
        ("font-features", "font-feature-settings", ValueNamespace::Raw, false, 125),
        ("text-decoration", "text-decoration-color", ValueNamespace::Color, false, 142),
        ("text-underline-offset", "text-underline-offset", ValueNamespace::Raw, false, 143),
        ("text-underline", "text-underline-offset", ValueNamespace::Raw, false, 143),
        ("decoration", "text-decoration-thickness", ValueNamespace::Raw, false, 142),
        ("underline-offset", "text-underline-offset", ValueNamespace::Raw, false, 143),
        ("bg-position", "background-position", ValueNamespace::Raw, false, 149),
        ("bg-size", "background-size", ValueNamespace::Raw, false, 154),
        ("border-spacing", "border-spacing", ValueNamespace::Spacing, false, 162),
        ("outline-width", "outline-width", ValueNamespace::PixelLength, false, 170),
        ("outline-offset", "outline-offset", ValueNamespace::PixelLength, true, 171),
        ("stroke-width", "stroke-width", ValueNamespace::PixelLength, false, 229),
        ("opacity", "opacity", ValueNamespace::Percentage, false, 185),
        ("mix-blend", "mix-blend-mode", ValueNamespace::Raw, false, 186),
        ("bg-blend", "background-blend-mode", ValueNamespace::Raw, false, 187),
        ("perspective", "perspective", ValueNamespace::Length, false, 191),
        ("perspective-origin", "perspective-origin", ValueNamespace::Raw, false, 191),
        ("origin", "transform-origin", ValueNamespace::Raw, false, 192),
        ("animate", "animation", ValueNamespace::Raw, false, 210),
        ("delay", "transition-delay", ValueNamespace::Duration, false, 203),
        ("duration", "transition-duration", ValueNamespace::Duration, false, 204),
        ("cursor", "cursor", ValueNamespace::Raw, false, 225),
        ("will-change", "will-change", ValueNamespace::Raw, false, 226),
        ("scroll-m", "scroll-margin", ValueNamespace::Spacing, true, 227),
        ("scroll-mx", "scroll-margin-inline", ValueNamespace::Spacing, true, 227),
        ("scroll-my", "scroll-margin-block", ValueNamespace::Spacing, true, 227),
        ("scroll-mt", "scroll-margin-top", ValueNamespace::Spacing, true, 227),
        ("scroll-mr", "scroll-margin-right", ValueNamespace::Spacing, true, 227),
        ("scroll-mb", "scroll-margin-bottom", ValueNamespace::Spacing, true, 227),
        ("scroll-ml", "scroll-margin-left", ValueNamespace::Spacing, true, 227),
        ("scroll-p", "scroll-padding", ValueNamespace::Spacing, false, 228),
        ("scroll-px", "scroll-padding-inline", ValueNamespace::Spacing, false, 228),
        ("scroll-py", "scroll-padding-block", ValueNamespace::Spacing, false, 228),
        ("scroll-pt", "scroll-padding-top", ValueNamespace::Spacing, false, 228),
        ("scroll-pr", "scroll-padding-right", ValueNamespace::Spacing, false, 228),
        ("scroll-pb", "scroll-padding-bottom", ValueNamespace::Spacing, false, 228),
        ("scroll-pl", "scroll-padding-left", ValueNamespace::Spacing, false, 228),
        ("fill", "fill", ValueNamespace::Color, false, 229),
        ("stroke", "stroke", ValueNamespace::Color, false, 229),
        ("accent", "accent-color", ValueNamespace::Color, false, 229),
        ("caret", "caret-color", ValueNamespace::Color, false, 229),
        ("bg-linear", "background-image", ValueNamespace::Raw, true, 156),
        ("bg-radial", "background-image", ValueNamespace::Raw, false, 156),
        ("bg-conic", "background-image", ValueNamespace::Raw, true, 156),
        ("from", "--tw-gradient-from", ValueNamespace::Color, false, 157),
        ("via", "--tw-gradient-stops", ValueNamespace::Color, false, 158),
        ("to", "--tw-gradient-to", ValueNamespace::Color, false, 159),
        ("col", "grid-column", ValueNamespace::Raw, false, 89),
        ("row", "grid-row", ValueNamespace::Raw, false, 89),
        ("mask", "mask-image", ValueNamespace::Raw, false, 230),
        ("mask-type", "mask-type", ValueNamespace::Raw, false, 230),
        ("mask-clip", "mask-clip", ValueNamespace::Raw, false, 230),
        ("mask-mode", "mask-mode", ValueNamespace::Raw, false, 230),
        ("mask-composite", "mask-composite", ValueNamespace::Raw, false, 230),
        ("mask-origin", "mask-origin", ValueNamespace::Raw, false, 230),
        ("mask-position", "mask-position", ValueNamespace::Raw, false, 230),
        ("mask-repeat", "mask-repeat", ValueNamespace::Raw, false, 230),
        ("mask-size", "mask-size", ValueNamespace::Raw, false, 230),
    ] {
        registry.register_builtin(
            name,
            UtilityDefinition::functional(
                property,
                namespace,
                !matches!(name, "mask-repeat" | "text-wrap" | "grow" | "shrink" | "content"),
                negative,
                order,
            ),
        );
    }
    registry.register_builtin(
        "ease",
        UtilityDefinition::functional(
            "transition-timing-function",
            ValueNamespace::Ease,
            true,
            false,
            202,
        ),
    );
    registry.register_builtin(
        "text-shadow",
        UtilityDefinition::functional("text-shadow", ValueNamespace::TextShadow, false, false, 188),
    );

    registry
        .register_builtin("mask-linear", UtilityDefinition::mask(MaskKind::LinearPosition, 230));
    registry.register_builtin("mask-radial", UtilityDefinition::mask(MaskKind::RadialSize, 230));
    registry
        .register_builtin("mask-radial-at", UtilityDefinition::mask(MaskKind::RadialPosition, 230));
    registry.register_builtin("mask-conic", UtilityDefinition::mask(MaskKind::ConicPosition, 230));
    for (family, gradient, stop) in [
        ("mask-linear-from", MaskGradient::Linear, MaskStop::From),
        ("mask-linear-to", MaskGradient::Linear, MaskStop::To),
        ("mask-radial-from", MaskGradient::Radial, MaskStop::From),
        ("mask-radial-to", MaskGradient::Radial, MaskStop::To),
        ("mask-conic-from", MaskGradient::Conic, MaskStop::From),
        ("mask-conic-to", MaskGradient::Conic, MaskStop::To),
    ] {
        registry.register_builtin(
            family,
            UtilityDefinition::mask(MaskKind::GradientStop { gradient, stop }, 230),
        );
    }
    for (family, edges, stop) in [
        ("mask-x-from", &["right", "left"][..], MaskStop::From),
        ("mask-x-to", &["right", "left"][..], MaskStop::To),
        ("mask-y-from", &["top", "bottom"][..], MaskStop::From),
        ("mask-y-to", &["top", "bottom"][..], MaskStop::To),
        ("mask-t-from", &["top"][..], MaskStop::From),
        ("mask-t-to", &["top"][..], MaskStop::To),
        ("mask-r-from", &["right"][..], MaskStop::From),
        ("mask-r-to", &["right"][..], MaskStop::To),
        ("mask-b-from", &["bottom"][..], MaskStop::From),
        ("mask-b-to", &["bottom"][..], MaskStop::To),
        ("mask-l-from", &["left"][..], MaskStop::From),
        ("mask-l-to", &["left"][..], MaskStop::To),
    ] {
        registry.register_builtin(
            family,
            UtilityDefinition::mask(MaskKind::EdgeStop { edges, stop }, 231),
        );
    }

    for (name, property, value, order) in [
        ("text-left", "text-align", "left", 125),
        ("text-center", "text-align", "center", 125),
        ("text-right", "text-align", "right", 125),
        ("text-justify", "text-align", "justify", 125),
        ("text-start", "text-align", "start", 125),
        ("text-end", "text-align", "end", 125),
        ("font-thin", "font-weight", "100", 126),
        ("font-extralight", "font-weight", "200", 126),
        ("font-light", "font-weight", "300", 126),
        ("font-normal", "font-weight", "400", 126),
        ("font-medium", "font-weight", "500", 126),
        ("font-semibold", "font-weight", "600", 126),
        ("font-bold", "font-weight", "700", 126),
        ("font-extrabold", "font-weight", "800", 126),
        ("font-black", "font-weight", "900", 126),
        ("font-sans", "font-family", "ui-sans-serif, system-ui, sans-serif", 122),
        ("font-serif", "font-family", "ui-serif, Georgia, serif", 122),
        ("font-mono", "font-family", "ui-monospace, SFMono-Regular, monospace", 122),
        ("leading-none", "line-height", "1", 123),
        ("leading-tight", "line-height", "1.25", 123),
        ("leading-snug", "line-height", "1.375", 123),
        ("leading-normal", "line-height", "1.5", 123),
        ("leading-relaxed", "line-height", "1.625", 123),
        ("leading-loose", "line-height", "2", 123),
    ] {
        registry
            .register_builtin(name, UtilityDefinition::static_declaration(property, value, order));
    }

    for (name, property, value, order) in [
        ("grid-cols-none", "grid-template-columns", "none", 62),
        ("grid-cols-subgrid", "grid-template-columns", "subgrid", 62),
        ("grid-rows-none", "grid-template-rows", "none", 78),
        ("grid-rows-subgrid", "grid-template-rows", "subgrid", 78),
        ("auto-cols-auto", "grid-auto-columns", "auto", 80),
        ("auto-cols-min", "grid-auto-columns", "min-content", 80),
        ("auto-cols-max", "grid-auto-columns", "max-content", 80),
        ("auto-cols-fr", "grid-auto-columns", "minmax(0, 1fr)", 80),
        ("auto-rows-auto", "grid-auto-rows", "auto", 80),
        ("auto-rows-min", "grid-auto-rows", "min-content", 80),
        ("auto-rows-max", "grid-auto-rows", "max-content", 80),
        ("auto-rows-fr", "grid-auto-rows", "minmax(0, 1fr)", 80),
        ("basis-auto", "flex-basis", "auto", 76),
        ("basis-full", "flex-basis", "100%", 76),
        ("items-start", "align-items", "flex-start", 60),
        ("items-end", "align-items", "flex-end", 60),
        ("items-center", "align-items", "center", 60),
        ("items-center-safe", "align-items", "safe center", 60),
        ("items-end-safe", "align-items", "safe flex-end", 60),
        ("items-baseline", "align-items", "baseline", 60),
        ("items-baseline-first", "align-items", "first baseline", 60),
        ("items-baseline-last", "align-items", "last baseline", 60),
        ("items-stretch", "align-items", "stretch", 60),
        ("self-auto", "align-self", "auto", 64),
        ("self-start", "align-self", "flex-start", 64),
        ("self-end", "align-self", "flex-end", 64),
        ("self-center", "align-self", "center", 64),
        ("self-center-safe", "align-self", "safe center", 64),
        ("self-end-safe", "align-self", "safe flex-end", 64),
        ("self-stretch", "align-self", "stretch", 64),
        ("self-baseline", "align-self", "baseline", 64),
        ("self-baseline-first", "align-self", "first baseline", 64),
        ("self-baseline-last", "align-self", "last baseline", 64),
        ("justify-normal", "justify-content", "normal", 61),
        ("justify-start", "justify-content", "flex-start", 61),
        ("justify-end", "justify-content", "flex-end", 61),
        ("justify-center", "justify-content", "center", 61),
        ("justify-center-safe", "justify-content", "safe center", 61),
        ("justify-end-safe", "justify-content", "safe flex-end", 61),
        ("justify-baseline", "justify-content", "baseline", 61),
        ("justify-between", "justify-content", "space-between", 61),
        ("justify-around", "justify-content", "space-around", 61),
        ("justify-evenly", "justify-content", "space-evenly", 61),
        ("justify-stretch", "justify-content", "stretch", 61),
        ("content-normal", "align-content", "normal", 63),
        ("content-center", "align-content", "center", 63),
        ("content-start", "align-content", "flex-start", 63),
        ("content-end", "align-content", "flex-end", 63),
        ("content-between", "align-content", "space-between", 63),
        ("content-around", "align-content", "space-around", 63),
        ("content-evenly", "align-content", "space-evenly", 63),
        ("content-baseline", "align-content", "baseline", 63),
        ("content-stretch", "align-content", "stretch", 63),
        ("mask-none", "mask-image", "none", 232),
        ("mask-clip-border", "mask-clip", "border-box", 230),
        ("mask-clip-padding", "mask-clip", "padding-box", 230),
        ("mask-clip-content", "mask-clip", "content-box", 230),
        ("mask-clip-fill", "mask-clip", "fill-box", 230),
        ("mask-clip-stroke", "mask-clip", "stroke-box", 230),
        ("mask-clip-view", "mask-clip", "view-box", 230),
        ("mask-origin-border", "mask-origin", "border-box", 230),
        ("mask-origin-padding", "mask-origin", "padding-box", 230),
        ("mask-origin-content", "mask-origin", "content-box", 230),
        ("mask-origin-fill", "mask-origin", "fill-box", 230),
        ("mask-origin-stroke", "mask-origin", "stroke-box", 230),
        ("mask-origin-view", "mask-origin", "view-box", 230),
        ("mask-alpha", "mask-mode", "alpha", 230),
        ("mask-luminance", "mask-mode", "luminance", 230),
        ("mask-match", "mask-mode", "match-source", 230),
        ("mask-type-alpha", "mask-type", "alpha", 230),
        ("mask-type-luminance", "mask-type", "luminance", 230),
        ("mask-auto", "mask-size", "auto", 230),
        ("mask-cover", "mask-size", "cover", 230),
        ("mask-contain", "mask-size", "contain", 230),
        ("mask-top", "mask-position", "top", 230),
        ("mask-top-left", "mask-position", "left top", 230),
        ("mask-top-right", "mask-position", "right top", 230),
        ("mask-bottom", "mask-position", "bottom", 230),
        ("mask-bottom-left", "mask-position", "left bottom", 230),
        ("mask-bottom-right", "mask-position", "right bottom", 230),
        ("mask-left", "mask-position", "left", 230),
        ("mask-right", "mask-position", "right", 230),
        ("mask-center", "mask-position", "center", 230),
        ("mask-no-repeat", "mask-repeat", "no-repeat", 230),
        ("mask-repeat-x", "mask-repeat", "repeat-x", 230),
        ("mask-repeat-y", "mask-repeat", "repeat-y", 230),
        ("mask-repeat-round", "mask-repeat", "round", 230),
        ("mask-repeat-space", "mask-repeat", "space", 230),
        ("mask-no-clip", "mask-clip", "no-clip", 230),
        ("mask-circle", "--tw-mask-radial-shape", "circle", 230),
        ("mask-ellipse", "--tw-mask-radial-shape", "ellipse", 230),
        ("mask-radial-closest-side", "--tw-mask-radial-size", "closest-side", 230),
        ("mask-radial-farthest-side", "--tw-mask-radial-size", "farthest-side", 230),
        ("mask-radial-closest-corner", "--tw-mask-radial-size", "closest-corner", 230),
        ("mask-radial-farthest-corner", "--tw-mask-radial-size", "farthest-corner", 230),
        ("mask-radial-at-top", "--tw-mask-radial-position", "top", 230),
        ("mask-radial-at-top-left", "--tw-mask-radial-position", "top left", 230),
        ("mask-radial-at-top-right", "--tw-mask-radial-position", "top right", 230),
        ("mask-radial-at-bottom", "--tw-mask-radial-position", "bottom", 230),
        ("mask-radial-at-bottom-left", "--tw-mask-radial-position", "bottom left", 230),
        ("mask-radial-at-bottom-right", "--tw-mask-radial-position", "bottom right", 230),
        ("mask-radial-at-left", "--tw-mask-radial-position", "left", 230),
        ("mask-radial-at-right", "--tw-mask-radial-position", "right", 230),
        ("mask-radial-at-center", "--tw-mask-radial-position", "center", 230),
        ("fill-none", "fill", "none", 229),
        ("stroke-none", "stroke", "none", 229),
        ("stroke-0", "stroke-width", "0", 229),
        ("stroke-1", "stroke-width", "1", 229),
        ("stroke-2", "stroke-width", "2", 229),
        ("text-balance", "text-wrap", "balance", 132),
        ("text-pretty", "text-wrap", "pretty", 132),
        ("decoration-auto", "text-decoration-thickness", "auto", 142),
        ("decoration-from-font", "text-decoration-thickness", "from-font", 142),
        ("underline-offset-auto", "text-underline-offset", "auto", 143),
        ("list-none", "list-style-type", "none", 137),
        ("list-image-none", "list-style-image", "none", 137),
        ("list-disc", "list-style-type", "disc", 137),
        ("list-decimal", "list-style-type", "decimal", 137),
        ("list-inside", "list-style-position", "inside", 138),
        ("list-outside", "list-style-position", "outside", 138),
        ("align-baseline", "vertical-align", "baseline", 139),
        ("align-top", "vertical-align", "top", 139),
        ("align-middle", "vertical-align", "middle", 139),
        ("align-bottom", "vertical-align", "bottom", 139),
        ("align-text-top", "vertical-align", "text-top", 139),
        ("align-text-bottom", "vertical-align", "text-bottom", 139),
        ("whitespace-break-spaces", "white-space", "break-spaces", 135),
        ("break-keep", "word-break", "keep-all", 136),
    ] {
        registry
            .register_builtin(name, UtilityDefinition::static_declaration(property, value, order));
    }

    registry.register_builtin(
        "sr-only",
        UtilityDefinition::composite(
            vec![
                ("position".to_owned(), "absolute".to_owned()),
                ("width".to_owned(), "1px".to_owned()),
                ("height".to_owned(), "1px".to_owned()),
                ("padding".to_owned(), "0".to_owned()),
                ("margin".to_owned(), "-1px".to_owned()),
                ("overflow".to_owned(), "hidden".to_owned()),
                ("clip-path".to_owned(), "inset(50%)".to_owned()),
                ("white-space".to_owned(), "nowrap".to_owned()),
                ("border-width".to_owned(), "0".to_owned()),
            ],
            11,
        ),
    );
    registry.register_builtin(
        "not-sr-only",
        UtilityDefinition::composite(
            vec![
                ("position".to_owned(), "static".to_owned()),
                ("width".to_owned(), "auto".to_owned()),
                ("height".to_owned(), "auto".to_owned()),
                ("padding".to_owned(), "0".to_owned()),
                ("margin".to_owned(), "0".to_owned()),
                ("overflow".to_owned(), "visible".to_owned()),
                ("clip-path".to_owned(), "none".to_owned()),
                ("white-space".to_owned(), "normal".to_owned()),
            ],
            12,
        ),
    );

    registry.register_builtin(
        "truncate",
        UtilityDefinition::composite(
            vec![
                ("overflow".to_owned(), "hidden".to_owned()),
                ("text-overflow".to_owned(), "ellipsis".to_owned()),
                ("white-space".to_owned(), "nowrap".to_owned()),
            ],
            134,
        ),
    );
    for (name, value) in [("box-decoration-clone", "clone"), ("box-decoration-slice", "slice")] {
        registry.register_builtin(
            name,
            UtilityDefinition::composite(
                vec![
                    ("-webkit-box-decoration-break".to_owned(), value.to_owned()),
                    ("box-decoration-break".to_owned(), value.to_owned()),
                ],
                136,
            ),
        );
    }
    registry.register_builtin("object", UtilityDefinition::object_position(20));
    for (name, variable) in [
        ("space-x-reverse", "--tw-space-x-reverse"),
        ("space-y-reverse", "--tw-space-y-reverse"),
        ("divide-x-reverse", "--tw-divide-x-reverse"),
        ("divide-y-reverse", "--tw-divide-y-reverse"),
    ] {
        registry.register_builtin(name, UtilityDefinition::reverse(variable, 24));
    }
    registry.register_builtin("line-clamp", UtilityDefinition::line_clamp(137));

    for (name, direction) in [
        ("bg-gradient-to-t", "to top"),
        ("bg-gradient-to-tr", "to top right"),
        ("bg-gradient-to-r", "to right"),
        ("bg-gradient-to-br", "to bottom right"),
        ("bg-gradient-to-b", "to bottom"),
        ("bg-gradient-to-bl", "to bottom left"),
        ("bg-gradient-to-l", "to left"),
        ("bg-gradient-to-tl", "to top left"),
    ] {
        registry.register_builtin(
            name,
            UtilityDefinition::composite(
                gradient_context_declarations(format!(
                    "linear-gradient({direction}, var(--tw-gradient-stops))"
                )),
                156,
            ),
        );
        registry.register_builtin(
            name.replacen("bg-gradient", "bg-linear", 1),
            UtilityDefinition::composite(
                gradient_context_declarations(format!(
                    "linear-gradient({direction}, var(--tw-gradient-stops))"
                )),
                156,
            ),
        );
    }
    const NUMERIC_VARIANT_COMPOSITION: &str = "var(--tw-ordinal,) var(--tw-slashed-zero,) var(--tw-numeric-figure,) var(--tw-numeric-spacing,) var(--tw-numeric-fraction,)";
    for (name, variable, keyword) in [
        ("ordinal", "--tw-ordinal", "ordinal"),
        ("slashed-zero", "--tw-slashed-zero", "slashed-zero"),
        ("lining-nums", "--tw-numeric-figure", "lining-nums"),
        ("oldstyle-nums", "--tw-numeric-figure", "oldstyle-nums"),
        ("proportional-nums", "--tw-numeric-spacing", "proportional-nums"),
        ("tabular-nums", "--tw-numeric-spacing", "tabular-nums"),
        ("diagonal-fractions", "--tw-numeric-fraction", "diagonal-fractions"),
        ("stacked-fractions", "--tw-numeric-fraction", "stacked-fractions"),
    ] {
        registry.register_builtin(
            name,
            UtilityDefinition::composite(
                vec![
                    (variable.to_owned(), keyword.to_owned()),
                    ("font-variant-numeric".to_owned(), NUMERIC_VARIANT_COMPOSITION.to_owned()),
                ],
                125,
            ),
        );
    }
    registry.register_builtin(
        "normal-nums",
        UtilityDefinition::composite(
            vec![
                ("--tw-ordinal".to_owned(), "initial".to_owned()),
                ("--tw-slashed-zero".to_owned(), "initial".to_owned()),
                ("--tw-numeric-figure".to_owned(), "initial".to_owned()),
                ("--tw-numeric-spacing".to_owned(), "initial".to_owned()),
                ("--tw-numeric-fraction".to_owned(), "initial".to_owned()),
                ("font-variant-numeric".to_owned(), "normal".to_owned()),
            ],
            124,
        ),
    );
}

/// Built-in utility definitions indexed by family.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UtilityRegistry {
    definitions: BTreeMap<String, UtilityDefinition>,
    order_aliases: BTreeMap<String, String>,
}

impl UtilityRegistry {
    /// Creates a registry containing the initial built-in utility set.
    #[must_use]
    pub fn new() -> Self {
        let mut registry = Self { definitions: BTreeMap::new(), order_aliases: BTreeMap::new() };
        registry.register_builtin(
            "block",
            UtilityDefinition::static_declaration("display", "block", 10),
        );
        registry.register_builtin(
            "inline",
            UtilityDefinition::static_declaration("display", "inline", 10),
        );
        registry.register_builtin("flex", UtilityDefinition::flex(10));
        registry
            .register_builtin("grid", UtilityDefinition::static_declaration("display", "grid", 10));
        registry.register_builtin(
            "hidden",
            UtilityDefinition::static_declaration("display", "none", 10),
        );

        for (family, edge) in [
            ("p", SpacingEdge::All),
            ("px", SpacingEdge::X),
            ("py", SpacingEdge::Y),
            ("ps", SpacingEdge::Start),
            ("pe", SpacingEdge::End),
            ("pt", SpacingEdge::Top),
            ("pr", SpacingEdge::Right),
            ("pb", SpacingEdge::Bottom),
            ("pl", SpacingEdge::Left),
        ] {
            registry.register_builtin(
                family,
                UtilityDefinition::Spacing { margin: false, edge, order: 20 },
            );
        }
        for (family, edge) in [
            ("m", SpacingEdge::All),
            ("mx", SpacingEdge::X),
            ("my", SpacingEdge::Y),
            ("ms", SpacingEdge::Start),
            ("me", SpacingEdge::End),
            ("mt", SpacingEdge::Top),
            ("mr", SpacingEdge::Right),
            ("mb", SpacingEdge::Bottom),
            ("ml", SpacingEdge::Left),
        ] {
            registry.register_builtin(
                family,
                UtilityDefinition::Spacing { margin: true, edge, order: 21 },
            );
        }
        for (family, edge) in
            [("gap", SpacingEdge::All), ("gap-x", SpacingEdge::X), ("gap-y", SpacingEdge::Y)]
        {
            let order = if edge == SpacingEdge::All { 22 } else { 23 };
            registry.register_builtin(family, UtilityDefinition::Gap { edge, order });
        }

        for (family, dimension) in [
            ("w", Dimension::Width),
            ("h", Dimension::Height),
            ("min-w", Dimension::MinWidth),
            ("max-w", Dimension::MaxWidth),
            ("min-h", Dimension::MinHeight),
            ("max-h", Dimension::MaxHeight),
        ] {
            registry.register_builtin(family, UtilityDefinition::Size { dimension, order: 30 });
        }

        registry.register_builtin(
            "bg",
            UtilityDefinition::Color { kind: ColorKind::Background, order: 40 },
        );
        registry.register_builtin(
            "text",
            UtilityDefinition::Color { kind: ColorKind::Text, order: 41 },
        );
        registry.register_builtin(
            "border",
            UtilityDefinition::Color { kind: ColorKind::Border, order: 42 },
        );
        registry.register_builtin("rounded", UtilityDefinition::Radius { order: 50 });
        for (family, edge) in [
            ("rounded-s", SpacingEdge::Start),
            ("rounded-e", SpacingEdge::End),
            ("rounded-t", SpacingEdge::Top),
            ("rounded-r", SpacingEdge::Right),
            ("rounded-b", SpacingEdge::Bottom),
            ("rounded-l", SpacingEdge::Left),
        ] {
            registry.register_builtin(family, UtilityDefinition::RadiusEdge { edge, order: 51 });
        }
        for (family, edge) in [
            ("border-x", SpacingEdge::X),
            ("border-y", SpacingEdge::Y),
            ("border-s", SpacingEdge::Start),
            ("border-e", SpacingEdge::End),
            ("border-t", SpacingEdge::Top),
            ("border-r", SpacingEdge::Right),
            ("border-b", SpacingEdge::Bottom),
            ("border-l", SpacingEdge::Left),
        ] {
            registry.register_builtin(family, UtilityDefinition::BorderWidth { edge, order: 43 });
        }
        for (family, edge) in [("space-x", SpacingEdge::X), ("space-y", SpacingEdge::Y)] {
            registry.register_builtin(family, UtilityDefinition::Space { edge, order: 23 });
        }
        for (family, edge) in [("divide-x", SpacingEdge::X), ("divide-y", SpacingEdge::Y)] {
            registry.register_builtin(family, UtilityDefinition::Divide { edge, order: 44 });
        }
        registry.register_builtin("divide", UtilityDefinition::DivideStyleColor { order: 45 });
        registry.register_builtin("size", UtilityDefinition::SizeBoth { order: 32 });
        for (family, row) in [("col-span", false), ("row-span", true)] {
            registry.register_builtin(family, UtilityDefinition::GridSpan { row, order: 89 });
        }
        for (family, row, start) in [
            ("col-start", false, true),
            ("col-end", false, false),
            ("row-start", true, true),
            ("row-end", true, false),
        ] {
            registry
                .register_builtin(family, UtilityDefinition::GridLine { row, start, order: 90 });
        }
        registry.register_builtin("items", UtilityDefinition::AlignItems { order: 60 });
        registry.register_builtin("justify", UtilityDefinition::JustifyContent { order: 61 });
        registry.register_builtin("grid-cols", UtilityDefinition::GridColumns { order: 62 });
        register_extended_utilities(&mut registry);
        registry.register_order_alias("overflow-wrap-anywhere", "wrap-anywhere");
        registry
    }

    fn register_builtin(&mut self, family: impl Into<String>, definition: UtilityDefinition) {
        let family = family.into();
        assert!(!self.definitions.contains_key(&family), "duplicate built-in utility: {family}");
        self.register(family, definition);
    }

    /// Registers or replaces a utility family.
    pub fn register(&mut self, family: impl Into<String>, definition: UtilityDefinition) {
        self.definitions.insert(family.into(), definition);
    }

    /// Registers a utility after validating its public family name.
    pub fn register_checked(
        &mut self,
        family: impl Into<String>,
        definition: UtilityDefinition,
    ) -> Result<(), RegistryError> {
        let family = family.into();
        if family.is_empty()
            || !family
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(RegistryError::InvalidName(family));
        }
        if self.definitions.contains_key(&family) {
            return Err(RegistryError::DuplicateName(family));
        }
        self.definitions.insert(family, definition);
        Ok(())
    }

    /// Returns a registered definition for a utility family.
    #[must_use]
    pub fn get(&self, family: &str) -> Option<&UtilityDefinition> {
        self.definitions.get(family)
    }

    /// Returns whether a utility family is registered.
    #[must_use]
    pub fn contains(&self, family: &str) -> bool {
        self.definitions.contains_key(family)
    }

    /// Returns all registered family names in deterministic order.
    #[must_use]
    pub fn families(&self) -> Vec<&str> {
        self.definitions.keys().map(String::as_str).collect()
    }

    /// Registers a candidate whose cascade tie-breaker follows another candidate.
    pub fn register_order_alias(&mut self, alias: impl Into<String>, canonical: impl Into<String>) {
        self.order_aliases.insert(alias.into(), canonical.into());
    }

    /// Returns the candidate whose ordering key this candidate should share.
    #[must_use]
    pub fn order_key_candidate<'a>(&'a self, candidate: &'a str) -> &'a str {
        let mut key = candidate;
        // Registries may be used without prior validation; bound traversal if aliases cycle.
        for _ in 0..self.order_aliases.len() {
            let Some(next) = self.order_aliases.get(key) else { break };
            key = next;
        }
        key
    }

    /// Returns the configured cascade alias pairs in deterministic alias order.
    pub fn order_aliases(&self) -> impl ExactSizeIterator<Item = (&str, &str)> {
        self.order_aliases.iter().map(|(alias, target)| (alias.as_str(), target.as_str()))
    }

    /// Returns every registered definition in deterministic name order.
    pub fn definitions(&self) -> impl Iterator<Item = (&str, &UtilityDefinition)> {
        self.definitions.iter().map(|(name, definition)| (name.as_str(), definition))
    }

    /// Returns metadata for one utility family.
    #[must_use]
    pub fn descriptor(&self, family: &str) -> Option<UtilityDescriptor> {
        self.get(family).map(|definition| descriptor_for(family, definition))
    }

    /// Returns all utility metadata in deterministic order.
    #[must_use]
    pub fn descriptors(&self) -> Vec<UtilityDescriptor> {
        self.definitions().map(|(name, definition)| descriptor_for(name, definition)).collect()
    }

    /// Validates names and ordering ambiguity in the registry.
    pub fn validate(&self) -> Result<(), RegistryError> {
        for (name, definition) in &self.definitions {
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            {
                return Err(RegistryError::InvalidName(name.clone()));
            }
            match definition {
                UtilityDefinition::Static { property, value, .. } => {
                    validate_declaration(name, property, value)?;
                }
                UtilityDefinition::Flex { .. } => {}
                UtilityDefinition::Composite { declarations, .. } => {
                    for (property, value) in declarations {
                        validate_declaration(name, property, value)?;
                    }
                }
                UtilityDefinition::Functional { property, .. }
                | UtilityDefinition::Reverse { variable: property, .. }
                    if !safe_property(property) =>
                {
                    return Err(RegistryError::InvalidDefinition {
                        name: name.clone(),
                        message: format!("invalid CSS property `{property}`"),
                    });
                }
                UtilityDefinition::Match { declarations, .. } => {
                    if declarations.is_empty()
                        || !declarations.iter().any(|(_, value)| value.contains("{{value}}"))
                    {
                        return Err(RegistryError::InvalidDefinition {
                            name: name.clone(),
                            message: "match utility templates require `{{value}}`".to_owned(),
                        });
                    }
                    for (property, template) in declarations {
                        if !safe_property(property) {
                            return Err(RegistryError::InvalidDefinition {
                                name: name.clone(),
                                message: format!("invalid CSS property `{property}`"),
                            });
                        }
                        let static_template = template.replace("{{value}}", "");
                        if static_template.contains("{{")
                            || static_template.contains("}}")
                            || !windrust_css_ir::is_safe_css_fragment(&static_template)
                        {
                            return Err(RegistryError::InvalidDefinition {
                                name: name.clone(),
                                message: format!("unsafe declaration template `{template}`"),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        for (alias, _) in self.order_aliases() {
            let mut seen = BTreeSet::new();
            let mut target = alias;
            while let Some(next) = self.order_aliases.get(target) {
                if !seen.insert(target) {
                    return Err(RegistryError::InvalidDefinition {
                        name: alias.to_owned(),
                        message: "cyclic utility order alias".to_owned(),
                    });
                }
                target = next;
            }
            if !self.contains(target)
                && !windrust_syntax::parse(target).is_ok_and(|candidate| {
                    candidate.variants().is_empty()
                        && !candidate.is_important()
                        && self.contains(candidate.utility().family())
                })
            {
                return Err(RegistryError::InvalidDefinition {
                    name: alias.to_owned(),
                    message: format!("unknown utility order alias target `{target}`"),
                });
            }
        }
        Ok(())
    }
}

impl Default for UtilityRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Validation errors raised by a utility registry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RegistryError {
    /// A family name contains unsupported characters or is empty.
    InvalidName(String),
    /// A checked registration attempted to reuse an existing name.
    DuplicateName(String),
    /// A definition would emit unsafe CSS.
    InvalidDefinition {
        /// Utility family containing the invalid definition.
        name: String,
        /// Validation failure detail.
        message: String,
    },
}

impl fmt::Display for RegistryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(name) => write!(formatter, "invalid utility name `{name}`"),
            Self::DuplicateName(name) => write!(formatter, "duplicate utility name `{name}`"),
            Self::InvalidDefinition { name, message } => {
                write!(formatter, "invalid utility definition `{name}`: {message}")
            }
        }
    }
}

fn validate_declaration(name: &str, property: &str, value: &str) -> Result<(), RegistryError> {
    if !safe_property(property) {
        return Err(RegistryError::InvalidDefinition {
            name: name.to_owned(),
            message: format!("invalid CSS property `{property}`"),
        });
    }
    if !windrust_css_ir::is_safe_css_fragment(value) {
        return Err(RegistryError::InvalidDefinition {
            name: name.to_owned(),
            message: "CSS declaration value contains an unsafe fragment".to_owned(),
        });
    }
    Ok(())
}

impl Error for RegistryError {}

fn descriptor_for(name: &str, definition: &UtilityDefinition) -> UtilityDescriptor {
    let (value_schema, negative_policy, arbitrary_policy, properties, category, description) =
        match definition {
            UtilityDefinition::Static { property, .. } => {
                let namespace =
                    static_theme_namespace(name, property).unwrap_or(ValueNamespace::Keyword);
                let arbitrary = if property == "box-shadow" {
                    ArbitraryPolicy::Allowed
                } else {
                    ArbitraryPolicy::Unsupported
                };
                (
                    ValueSchema::new(namespace, false, arbitrary),
                    NegativePolicy::Unsupported,
                    arbitrary,
                    vec![CssProperty::new(property)],
                    category_for(name),
                    format!("Sets {property}"),
                )
            }
            UtilityDefinition::Flex { .. } => (
                ValueSchema::new(ValueNamespace::Raw, false, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                vec![CssProperty::new("display"), CssProperty::new("flex")],
                UtilityCategory::Layout,
                "Sets display or the flex shorthand".to_owned(),
            ),
            UtilityDefinition::Composite { declarations, .. } => (
                ValueSchema::new(ValueNamespace::Keyword, false, ArbitraryPolicy::Unsupported),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Unsupported,
                declarations.iter().map(|(property, _)| CssProperty::new(property)).collect(),
                category_for(name),
                "Emits a deterministic declaration bundle".to_owned(),
            ),
            UtilityDefinition::LineClamp { .. } => (
                ValueSchema::new(ValueNamespace::Integer, true, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                ["overflow", "display", "-webkit-box-orient", "-webkit-line-clamp"]
                    .into_iter()
                    .map(CssProperty::new)
                    .collect(),
                UtilityCategory::Typography,
                "Clamps text to a number of lines".to_owned(),
            ),
            UtilityDefinition::Filter { kind, backdrop, .. } => (
                ValueSchema::new(
                    ValueNamespace::Raw,
                    !kind.value_is_optional(),
                    ArbitraryPolicy::Allowed,
                ),
                if matches!(kind, FilterKind::HueRotate) {
                    NegativePolicy::Allowed
                } else {
                    NegativePolicy::Unsupported
                },
                ArbitraryPolicy::Allowed,
                vec![
                    CssProperty::new(kind.variable_name(*backdrop)),
                    CssProperty::new(if *backdrop { "backdrop-filter" } else { "filter" }),
                ],
                UtilityCategory::Effects,
                format!("Emits a composable {}() filter", kind.function_name()),
            ),
            UtilityDefinition::DropShadow { .. } => (
                ValueSchema::new(ValueNamespace::Shadow, false, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                vec![CssProperty::new("--tw-drop-shadow"), CssProperty::new("filter")],
                UtilityCategory::Effects,
                "Emits a composable drop-shadow filter".to_owned(),
            ),
            UtilityDefinition::Transform { operation, .. } => {
                let mut properties = operation
                    .variables()
                    .iter()
                    .map(|property| CssProperty::new(*property))
                    .collect::<Vec<_>>();
                properties.push(CssProperty::new("transform"));
                (
                    ValueSchema::new(
                        if operation.is_scale() {
                            ValueNamespace::Number
                        } else if operation.is_angle() {
                            ValueNamespace::Raw
                        } else {
                            ValueNamespace::Spacing
                        },
                        true,
                        ArbitraryPolicy::Allowed,
                    ),
                    NegativePolicy::Allowed,
                    ArbitraryPolicy::Allowed,
                    properties,
                    UtilityCategory::TransformsTransitions,
                    "Emits a composable transform operation".to_owned(),
                )
            }
            UtilityDefinition::Ring { offset, inset, .. } => (
                ValueSchema::new(ValueNamespace::Raw, !offset && !inset, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                vec![
                    CssProperty::new(if *inset {
                        "--tw-inset-ring-width"
                    } else if *offset {
                        "--tw-ring-offset-width"
                    } else {
                        "--tw-ring-width"
                    }),
                    CssProperty::new(if *inset {
                        "--tw-inset-ring-color"
                    } else if *offset {
                        "--tw-ring-offset-color"
                    } else {
                        "--tw-ring-color"
                    }),
                    CssProperty::new("box-shadow"),
                ],
                UtilityCategory::Effects,
                "Emits a composable ring shadow".to_owned(),
            ),
            UtilityDefinition::Spacing { margin, edge, .. } => (
                ValueSchema::new(ValueNamespace::Spacing, true, ArbitraryPolicy::Allowed),
                if *margin { NegativePolicy::Allowed } else { NegativePolicy::Unsupported },
                ArbitraryPolicy::Allowed,
                spacing_properties(*margin, *edge),
                UtilityCategory::SpacingSizing,
                if *margin { "Sets margin spacing" } else { "Sets padding spacing" }.to_owned(),
            ),
            UtilityDefinition::Reverse { variable, .. } => (
                ValueSchema::new(ValueNamespace::Keyword, false, ArbitraryPolicy::Unsupported),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Unsupported,
                vec![CssProperty::new(variable)],
                UtilityCategory::SpacingSizing,
                "Reverses sibling spacing or divider placement".to_owned(),
            ),
            UtilityDefinition::Gap { edge, .. } => (
                ValueSchema::new(ValueNamespace::Spacing, true, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                gap_properties(*edge),
                UtilityCategory::FlexGrid,
                "Sets a grid or flex gap".to_owned(),
            ),
            UtilityDefinition::Size { dimension, .. } => (
                ValueSchema::new(
                    match dimension {
                        Dimension::Width | Dimension::MinWidth | Dimension::MaxWidth => {
                            ValueNamespace::Width
                        }
                        Dimension::Height | Dimension::MinHeight | Dimension::MaxHeight => {
                            ValueNamespace::Height
                        }
                    },
                    true,
                    ArbitraryPolicy::Allowed,
                ),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                vec![CssProperty::new(dimension.property())],
                UtilityCategory::SpacingSizing,
                "Sets a box dimension".to_owned(),
            ),
            UtilityDefinition::Color { kind, .. } => (
                ValueSchema::new(ValueNamespace::Color, true, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                vec![CssProperty::new(kind.property())],
                UtilityCategory::BackgroundBorder,
                "Sets a color".to_owned(),
            ),
            UtilityDefinition::Radius { .. } => (
                ValueSchema::new(ValueNamespace::Radius, false, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                vec![CssProperty::new("border-radius")],
                UtilityCategory::BackgroundBorder,
                "Sets border radius".to_owned(),
            ),
            UtilityDefinition::AlignItems { .. } => (
                ValueSchema::new(ValueNamespace::Keyword, true, ArbitraryPolicy::Unsupported),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Unsupported,
                vec![CssProperty::new("align-items")],
                UtilityCategory::FlexGrid,
                "Aligns items on the cross axis".to_owned(),
            ),
            UtilityDefinition::JustifyContent { .. } => (
                ValueSchema::new(ValueNamespace::Keyword, true, ArbitraryPolicy::Unsupported),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Unsupported,
                vec![CssProperty::new("justify-content")],
                UtilityCategory::FlexGrid,
                "Justifies content on the main axis".to_owned(),
            ),
            UtilityDefinition::GridColumns { .. } => (
                ValueSchema::new(ValueNamespace::Integer, true, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                vec![CssProperty::new("grid-template-columns")],
                UtilityCategory::FlexGrid,
                "Defines grid columns".to_owned(),
            ),
            UtilityDefinition::BorderWidth { edge, .. } => (
                ValueSchema::new(ValueNamespace::Length, false, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                border_properties(*edge),
                UtilityCategory::BackgroundBorder,
                "Sets border width".to_owned(),
            ),
            UtilityDefinition::RadiusEdge { edge, .. } => (
                ValueSchema::new(ValueNamespace::Radius, false, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                radius_properties(*edge),
                UtilityCategory::BackgroundBorder,
                "Sets directional border radius".to_owned(),
            ),
            UtilityDefinition::Space { edge, .. } => (
                ValueSchema::new(ValueNamespace::Spacing, true, ArbitraryPolicy::Allowed),
                NegativePolicy::Allowed,
                ArbitraryPolicy::Allowed,
                vec![CssProperty::new(match edge {
                    SpacingEdge::X => "margin-left",
                    SpacingEdge::Y => "margin-top",
                    _ => "margin",
                })],
                UtilityCategory::SpacingSizing,
                "Adds spacing between siblings".to_owned(),
            ),
            UtilityDefinition::Divide { edge, .. } => (
                ValueSchema::new(ValueNamespace::Keyword, false, ArbitraryPolicy::Unsupported),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Unsupported,
                vec![CssProperty::new(match edge {
                    SpacingEdge::X => "border-left-width",
                    SpacingEdge::Y => "border-top-width",
                    _ => "border-width",
                })],
                UtilityCategory::BackgroundBorder,
                "Adds borders between siblings".to_owned(),
            ),
            UtilityDefinition::DivideStyleColor { .. } => (
                ValueSchema::new(ValueNamespace::Color, true, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                vec![CssProperty::new("border-color"), CssProperty::new("border-style")],
                UtilityCategory::BackgroundBorder,
                "Sets sibling divider color or style".to_owned(),
            ),
            UtilityDefinition::SizeBoth { .. } => (
                ValueSchema::new(ValueNamespace::Spacing, true, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                vec![CssProperty::new("width"), CssProperty::new("height")],
                UtilityCategory::SpacingSizing,
                "Sets width and height together".to_owned(),
            ),
            UtilityDefinition::GridSpan { row, .. } => (
                ValueSchema::new(ValueNamespace::Integer, true, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                vec![CssProperty::new(if *row { "grid-row" } else { "grid-column" })],
                UtilityCategory::FlexGrid,
                "Sets a grid span".to_owned(),
            ),
            UtilityDefinition::GridLine { row, start, .. } => (
                ValueSchema::new(ValueNamespace::Integer, true, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                vec![CssProperty::new(if *row {
                    if *start {
                        "grid-row-start"
                    } else {
                        "grid-row-end"
                    }
                } else if *start {
                    "grid-column-start"
                } else {
                    "grid-column-end"
                })],
                UtilityCategory::FlexGrid,
                "Sets a grid line".to_owned(),
            ),
            UtilityDefinition::Mask { kind, .. } => (
                ValueSchema::new(ValueNamespace::Raw, true, ArbitraryPolicy::Typed),
                if matches!(kind, MaskKind::LinearPosition | MaskKind::ConicPosition) {
                    NegativePolicy::Allowed
                } else {
                    NegativePolicy::Unsupported
                },
                ArbitraryPolicy::Typed,
                vec![CssProperty::new("mask-image"), CssProperty::new("mask-composite")],
                UtilityCategory::Effects,
                "Composes a CSS mask gradient or edge mask".to_owned(),
            ),
            UtilityDefinition::ObjectPosition { .. } => (
                ValueSchema::new(ValueNamespace::Raw, true, ArbitraryPolicy::Allowed),
                NegativePolicy::Unsupported,
                ArbitraryPolicy::Allowed,
                vec![CssProperty::new("object-position")],
                UtilityCategory::Layout,
                "Sets object-position".to_owned(),
            ),
            UtilityDefinition::Functional { property, namespace, required, negative, .. } => (
                ValueSchema::new(
                    namespace.clone(),
                    *required
                        || (!namespace_has_theme_defaults(namespace)
                            && functional_bare_default(name).is_none()),
                    ArbitraryPolicy::Allowed,
                ),
                if *negative { NegativePolicy::Allowed } else { NegativePolicy::Unsupported },
                ArbitraryPolicy::Allowed,
                vec![CssProperty::new(property)],
                category_for(name),
                format!("Sets {property}"),
            ),
            UtilityDefinition::Match { declarations, namespace, required, negative, .. } => (
                ValueSchema::new(
                    namespace.clone(),
                    *required || !namespace_has_theme_defaults(namespace),
                    ArbitraryPolicy::Allowed,
                ),
                if *negative { NegativePolicy::Allowed } else { NegativePolicy::Unsupported },
                ArbitraryPolicy::Allowed,
                declarations.iter().map(|(property, _)| CssProperty::new(property)).collect(),
                category_for(name),
                "Emits typed multi-declaration templates".to_owned(),
            ),
        };
    let modifier_schema = if matches!(
        definition,
        UtilityDefinition::Color { .. }
            | UtilityDefinition::Ring { .. }
            | UtilityDefinition::DivideStyleColor { .. }
    ) {
        ModifierSchema::optional(ValueNamespace::Percentage, "Optional color alpha modifier")
    } else if name.starts_with("shadow") {
        ModifierSchema::utility_specific("Optional shadow alpha modifier")
    } else {
        ModifierSchema::unsupported()
    };
    let value_schema = if value_schema.description.is_empty() {
        let namespace = value_schema.namespace.as_str();
        value_schema.with_description(format!("{namespace} values"))
    } else {
        value_schema
    };
    let value_schema = match definition {
        UtilityDefinition::AlignItems { .. } => {
            value_schema.with_allowed_values(["start", "end", "center", "baseline", "stretch"])
        }
        UtilityDefinition::JustifyContent { .. } => value_schema.with_allowed_values([
            "normal", "start", "end", "center", "between", "around", "evenly", "stretch",
        ]),
        _ => value_schema,
    };
    let namespaces = match &value_schema.namespace {
        ValueNamespace::Keyword | ValueNamespace::Raw => Vec::new(),
        namespace => vec![namespace.as_str().to_owned()],
    };
    UtilityDescriptor {
        id: UtilityId::new(name),
        names: vec![name.to_owned()],
        category,
        description,
        value_schema,
        modifier_schema,
        negative_policy,
        arbitrary_policy,
        theme_namespaces: namespaces,
        emitted_properties: properties,
        dependencies: descriptor_dependencies(definition),
        ordering_group: u32::from(definition.order()),
        examples: vec![UtilityExample {
            candidate: name.to_owned(),
            description: "Registered utility family".to_owned(),
        }],
        docs_key: format!("utility.{name}"),
        stability: Stability::Stable,
    }
}

fn descriptor_dependencies(definition: &UtilityDefinition) -> Vec<String> {
    let mut dependencies = BTreeMap::new();
    let declarations = match definition {
        UtilityDefinition::Composite { declarations, .. }
        | UtilityDefinition::Match { declarations, .. } => Some(declarations),
        _ => None,
    };
    if let Some(declarations) = declarations {
        for (_, value) in declarations {
            for name in css_dependencies(value) {
                dependencies.insert(name, ());
            }
        }
    }
    dependencies.into_keys().collect()
}

fn static_theme_namespace(name: &str, property: &str) -> Option<ValueNamespace> {
    match property {
        "font-size" if name.starts_with("text-") => Some(ValueNamespace::FontSize),
        "font-family" if name.starts_with("font-") => Some(ValueNamespace::FontFamily),
        "line-height" if name.starts_with("leading-") => Some(ValueNamespace::LineHeight),
        "box-shadow" if name.starts_with("shadow") => Some(ValueNamespace::Shadow),
        _ => None,
    }
}

fn category_for(name: &str) -> UtilityCategory {
    match name {
        name if name.starts_with("text-")
            || matches!(name, "text" | "font" | "leading" | "tracking") =>
        {
            UtilityCategory::Typography
        }
        name if name.starts_with("bg")
            || name.starts_with("border")
            || name.starts_with("rounded") =>
        {
            UtilityCategory::BackgroundBorder
        }
        name if name.starts_with("shadow")
            || name.starts_with("opacity")
            || name.starts_with("filter") =>
        {
            UtilityCategory::Effects
        }
        name if name.starts_with("transition")
            || name.starts_with("duration")
            || name.starts_with("ease")
            || name.starts_with("animate") =>
        {
            UtilityCategory::TransformsTransitions
        }
        name if name.starts_with("grid")
            || name.starts_with("flex")
            || name.starts_with("justify")
            || name.starts_with("items")
            || name.starts_with("gap") =>
        {
            UtilityCategory::FlexGrid
        }
        name if name.starts_with("p")
            || name.starts_with("m")
            || name.starts_with("w")
            || name.starts_with("h")
            || name.starts_with("size") =>
        {
            UtilityCategory::SpacingSizing
        }
        _ => UtilityCategory::Layout,
    }
}

fn spacing_properties(margin: bool, edge: SpacingEdge) -> Vec<CssProperty> {
    let property = if margin { "margin" } else { "padding" };
    match edge {
        SpacingEdge::All => vec![CssProperty::new(property)],
        SpacingEdge::X => vec![
            CssProperty::new(format!("{property}-left")),
            CssProperty::new(format!("{property}-right")),
        ],
        SpacingEdge::Y => vec![
            CssProperty::new(format!("{property}-top")),
            CssProperty::new(format!("{property}-bottom")),
        ],
        SpacingEdge::Top => vec![CssProperty::new(format!("{property}-top"))],
        SpacingEdge::Right => vec![CssProperty::new(format!("{property}-right"))],
        SpacingEdge::Bottom => vec![CssProperty::new(format!("{property}-bottom"))],
        SpacingEdge::Left => vec![CssProperty::new(format!("{property}-left"))],
        SpacingEdge::Start => vec![CssProperty::new(format!("{property}-inline-start"))],
        SpacingEdge::End => vec![CssProperty::new(format!("{property}-inline-end"))],
    }
}

fn gap_properties(edge: SpacingEdge) -> Vec<CssProperty> {
    vec![CssProperty::new(match edge {
        SpacingEdge::All => "gap",
        SpacingEdge::X => "column-gap",
        SpacingEdge::Y => "row-gap",
        SpacingEdge::Top
        | SpacingEdge::Right
        | SpacingEdge::Bottom
        | SpacingEdge::Left
        | SpacingEdge::Start
        | SpacingEdge::End => "gap",
    })]
}

fn border_properties(edge: SpacingEdge) -> Vec<CssProperty> {
    let sides: &[&str] = match edge {
        SpacingEdge::All => &[""],
        SpacingEdge::X => &["left", "right"],
        SpacingEdge::Y => &["top", "bottom"],
        SpacingEdge::Top => &["top"],
        SpacingEdge::Right => &["right"],
        SpacingEdge::Bottom => &["bottom"],
        SpacingEdge::Left => &["left"],
        SpacingEdge::Start => &["inline-start"],
        SpacingEdge::End => &["inline-end"],
    };
    let mut properties = Vec::new();
    for component in ["width", "color", "style"] {
        for side in sides {
            let property = if side.is_empty() {
                format!("border-{component}")
            } else {
                format!("border-{side}-{component}")
            };
            properties.push(CssProperty::new(property));
        }
    }
    properties
}
fn radius_properties(edge: SpacingEdge) -> Vec<CssProperty> {
    match edge {
        SpacingEdge::All => vec![CssProperty::new("border-radius")],
        SpacingEdge::X => vec![
            CssProperty::new("border-start-start-radius"),
            CssProperty::new("border-end-end-radius"),
        ],
        SpacingEdge::Y => vec![
            CssProperty::new("border-start-start-radius"),
            CssProperty::new("border-end-end-radius"),
        ],
        SpacingEdge::Top => vec![
            CssProperty::new("border-top-left-radius"),
            CssProperty::new("border-top-right-radius"),
        ],
        SpacingEdge::Right => vec![
            CssProperty::new("border-top-right-radius"),
            CssProperty::new("border-bottom-right-radius"),
        ],
        SpacingEdge::Bottom => vec![
            CssProperty::new("border-bottom-left-radius"),
            CssProperty::new("border-bottom-right-radius"),
        ],
        SpacingEdge::Left => vec![
            CssProperty::new("border-top-left-radius"),
            CssProperty::new("border-bottom-left-radius"),
        ],
        SpacingEdge::Start => vec![
            CssProperty::new("border-start-start-radius"),
            CssProperty::new("border-end-start-radius"),
            CssProperty::new("border-radius"),
        ],
        SpacingEdge::End => vec![
            CssProperty::new("border-start-end-radius"),
            CssProperty::new("border-end-end-radius"),
            CssProperty::new("border-radius"),
        ],
    }
}

#[cfg(test)]
mod builtin_tests {
    use super::{UtilityDefinition, UtilityRegistry};

    #[test]
    #[should_panic(expected = "duplicate built-in utility")]
    fn duplicate_builtin_utility_panics() {
        let mut registry = UtilityRegistry::new();
        registry.register_builtin("p", UtilityDefinition::static_declaration("color", "red", 0));
    }

    #[test]
    fn public_registration_still_replaces_builtins() {
        let mut registry = UtilityRegistry::new();
        let definition = UtilityDefinition::static_declaration("color", "red", 0);
        registry.register("p", definition.clone());
        assert_eq!(registry.get("p"), Some(&definition));
    }
}
