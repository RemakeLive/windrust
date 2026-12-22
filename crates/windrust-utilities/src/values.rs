//! CSS value parsing, validation and declaration construction for utility resolution.

use std::collections::BTreeMap;
use windrust_css_ir::CssDeclaration;
use windrust_syntax::{decode_arbitrary, ValueAst};
use windrust_theme::Theme;

use super::definitions::{
    ColorKind, Dimension, FilterKind, MaskGradient, MaskKind, MaskStop, SpacingEdge,
    TransformOperation, UtilityDefinition, ValueNamespace,
};
use super::resolve::{ResolvedValue, UtilityError, UtilityErrorKind};

pub(super) fn gradient_context_declarations(image: String) -> Vec<(String, String)> {
    vec![
        ("--tw-gradient-from".to_owned(), "transparent".to_owned()),
        ("--tw-gradient-via".to_owned(), "transparent".to_owned()),
        (
            "--tw-gradient-to".to_owned(),
            "color-mix(in srgb, var(--tw-gradient-from) 0%, transparent)".to_owned(),
        ),
        ("--tw-gradient-from-position".to_owned(), "0%".to_owned()),
        ("--tw-gradient-via-position".to_owned(), "50%".to_owned()),
        ("--tw-gradient-to-position".to_owned(), "100%".to_owned()),
        (
            "--tw-gradient-via-stops".to_owned(),
            "var(--tw-gradient-from) var(--tw-gradient-from-position), var(--tw-gradient-to) var(--tw-gradient-to-position)".to_owned(),
        ),
        ("--tw-gradient-stops".to_owned(), "var(--tw-gradient-via-stops)".to_owned()),
        ("background-image".to_owned(), image),
    ]
}

fn mask_base_pairs() -> Vec<(String, String)> {
    vec![
        (
            "mask-image".to_owned(),
            "var(--tw-mask-linear,linear-gradient(transparent,transparent)), var(--tw-mask-radial,linear-gradient(transparent,transparent)), var(--tw-mask-conic,linear-gradient(transparent,transparent)), var(--tw-mask-left,linear-gradient(transparent,transparent)), var(--tw-mask-right,linear-gradient(transparent,transparent)), var(--tw-mask-bottom,linear-gradient(transparent,transparent)), var(--tw-mask-top,linear-gradient(transparent,transparent))".to_owned(),
        ),
        (
            "mask-composite".to_owned(),
            "var(--tw-mask-composite-layers)".to_owned(),
        ),
        (
            "--tw-mask-composite-layers".to_owned(),
            "var(--tw-mask-linear-composite,add), var(--tw-mask-radial-composite,add), var(--tw-mask-conic-composite,add), var(--tw-mask-left-composite,add), var(--tw-mask-right-composite,add), var(--tw-mask-bottom-composite,add), var(--tw-mask-top-composite,add)".to_owned(),
        ),
    ]
}

fn mask_activation_pair(name: &str) -> (String, String) {
    (format!("--tw-mask-{name}-composite"), "var(--tw-mask-composite,intersect)".to_owned())
}

fn mask_angle_value(
    value: ValueAst<'_>,
    negative: bool,
    family: &str,
) -> Result<String, UtilityError> {
    let value = match value {
        ValueAst::CustomProperty { name, .. } => custom_property_reference(name),
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            safe_arbitrary(content, family)?
        }
        ValueAst::Named(number) if finite_number(number).is_some() => {
            if number == "0" {
                "0deg".to_owned()
            } else if number == "1" {
                "1deg".to_owned()
            } else {
                format!("calc(1deg * {number})")
            }
        }
        ValueAst::Named(value) => {
            return Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(value)))
        }
        ValueAst::Fraction { numerator, .. } => {
            return Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(numerator)))
        }
    };
    negate_if(value, negative, family)
}

fn mask_position_value(
    value: ValueAst<'_>,
    theme: &Theme,
    family: &str,
) -> Result<String, UtilityError> {
    if let ValueAst::Named(key) = value {
        if key.strip_suffix('%').is_some_and(|number| finite_number(number).is_some()) {
            return Ok(key.to_owned());
        }
    }
    spacing_value(value, theme, family)
}

fn mask_stop_is_color(value: ValueAst<'_>, theme: &Theme) -> bool {
    if value.type_hint() == Some("color") {
        return true;
    }
    if matches!(value.type_hint(), Some("length" | "percentage" | "number")) {
        return false;
    }
    match value {
        ValueAst::Named(key) => {
            theme.color(key).is_some()
                || matches!(key, "current" | "currentcolor" | "transparent" | "inherit")
        }
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            let lower = content.to_ascii_lowercase();
            lower.starts_with('#')
                || lower.starts_with("rgb")
                || lower.starts_with("hsl")
                || lower.starts_with("oklch")
                || lower.starts_with("oklab")
                || lower.starts_with("color-mix")
                || lower.starts_with("light-dark")
                || lower
                    .bytes()
                    .all(|byte| byte.is_ascii_alphabetic() || matches!(byte, b'-' | b' '))
        }
        ValueAst::CustomProperty { .. } | ValueAst::Fraction { .. } => false,
    }
}

fn mask_stop_value(
    value: ValueAst<'_>,
    modifier: Option<ValueAst<'_>>,
    theme: &Theme,
    family: &str,
) -> Result<(String, bool), UtilityError> {
    if mask_stop_is_color(value, theme) {
        let mut color = match value {
            ValueAst::Named(key)
                if matches!(key, "current" | "currentcolor" | "transparent" | "inherit")
                    && theme.color(key).is_none() =>
            {
                if key == "currentcolor" {
                    "currentcolor".to_owned()
                } else {
                    key.to_owned()
                }
            }
            _ => color_value(value, theme, family, ColorKind::Background)?,
        };
        if let Some(modifier) = modifier {
            let (alpha, _) = color_modifier(modifier, family)?;
            color = format!("color-mix(in srgb, {color} {alpha}, transparent)");
        }
        Ok((color, true))
    } else {
        ensure_no_modifier(modifier, family)?;
        Ok((mask_position_value(value, theme, family)?, false))
    }
}

fn mask_radial_raw_value(value: ValueAst<'_>, family: &str) -> Result<String, UtilityError> {
    match value {
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            safe_arbitrary(content, family)
        }
        ValueAst::Named(key) => validated_theme_value(key, family),
        ValueAst::Fraction { numerator, .. } => {
            Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(numerator)))
        }
    }
}

fn mask_stop_declarations(
    gradient: MaskGradient,
    stop: MaskStop,
    value: String,
    color: bool,
) -> Vec<(String, String)> {
    let name = gradient.name();
    let component = if color { "color" } else { "position" };
    let stops = match gradient {
        MaskGradient::Linear => {
            "var(--tw-mask-linear-position,0deg), var(--tw-mask-linear-from-color,black) var(--tw-mask-linear-from-position,0%), var(--tw-mask-linear-to-color,transparent) var(--tw-mask-linear-to-position,100%)"
        }
        MaskGradient::Radial => {
            "var(--tw-mask-radial-shape, ) var(--tw-mask-radial-size,farthest-corner) at var(--tw-mask-radial-position,center), var(--tw-mask-radial-from-color,black) var(--tw-mask-radial-from-position,0%), var(--tw-mask-radial-to-color,transparent) var(--tw-mask-radial-to-position,100%)"
        }
        MaskGradient::Conic => {
            "from var(--tw-mask-conic-position,0deg), var(--tw-mask-conic-from-color,black) var(--tw-mask-conic-from-position,0%), var(--tw-mask-conic-to-color,transparent) var(--tw-mask-conic-to-position,100%)"
        }
    };
    let mut pairs = mask_base_pairs();
    pairs.push((format!("--tw-mask-{name}-stops"), stops.to_owned()));
    pairs.push((
        format!("--tw-mask-{name}"),
        format!("{name}-gradient(var(--tw-mask-{name}-stops))"),
    ));
    pairs.push(mask_activation_pair(name));
    pairs.push((format!("--tw-mask-{name}-{}-{component}", stop.name()), value));
    pairs
}

pub(super) fn mask_value_pairs(
    kind: MaskKind,
    value: ValueAst<'_>,
    modifier: Option<ValueAst<'_>>,
    negative: bool,
    theme: &Theme,
    family: &str,
) -> Result<Vec<(String, String)>, UtilityError> {
    match kind {
        MaskKind::LinearPosition => {
            ensure_no_modifier(modifier, family)?;
            let angle = mask_angle_value(value, negative, family)?;
            let mut pairs = mask_base_pairs();
            pairs.push((
                "--tw-mask-linear".to_owned(),
                "linear-gradient(var(--tw-mask-linear-stops,var(--tw-mask-linear-position,0deg), black 0%, transparent 100%))"
                    .to_owned(),
            ));
            pairs.push(mask_activation_pair("linear"));
            pairs.push(("--tw-mask-linear-position".to_owned(), angle));
            Ok(pairs)
        }
        MaskKind::RadialSize => {
            ensure_no_modifier(modifier, family)?;
            let size = mask_radial_raw_value(value, family)?;
            let mut pairs = mask_base_pairs();
            pairs.push((
                "--tw-mask-radial".to_owned(),
                "radial-gradient(var(--tw-mask-radial-stops,var(--tw-mask-radial-size,farthest-corner), black 0%, transparent 100%))".to_owned(),
            ));
            pairs.push(mask_activation_pair("radial"));
            pairs.push(("--tw-mask-radial-size".to_owned(), size));
            Ok(pairs)
        }
        MaskKind::RadialPosition => {
            ensure_no_modifier(modifier, family)?;
            Ok(vec![(
                "--tw-mask-radial-position".to_owned(),
                mask_radial_raw_value(value, family)?,
            )])
        }
        MaskKind::ConicPosition => {
            ensure_no_modifier(modifier, family)?;
            let angle = mask_angle_value(value, negative, family)?;
            let mut pairs = mask_base_pairs();
            pairs.push((
                "--tw-mask-conic".to_owned(),
                "conic-gradient(var(--tw-mask-conic-stops,from var(--tw-mask-conic-position,0deg), black 0%, transparent 100%))"
                    .to_owned(),
            ));
            pairs.push(mask_activation_pair("conic"));
            pairs.push(("--tw-mask-conic-position".to_owned(), angle));
            Ok(pairs)
        }
        MaskKind::GradientStop { gradient, stop } => {
            let (stop_value, color) = mask_stop_value(value, modifier, theme, family)?;
            Ok(mask_stop_declarations(gradient, stop, stop_value, color))
        }
        MaskKind::EdgeStop { edges, stop } => {
            let (stop_value, color) = mask_stop_value(value, modifier, theme, family)?;
            let component = if color { "color" } else { "position" };
            let mut pairs = mask_base_pairs();
            for edge in edges {
                pairs.push(mask_activation_pair(edge));
                pairs.push((
                    format!("--tw-mask-{edge}"),
                    format!(
                        "linear-gradient(to {edge}, var(--tw-mask-{edge}-from-color,black) var(--tw-mask-{edge}-from-position,0%), var(--tw-mask-{edge}-to-color,transparent) var(--tw-mask-{edge}-to-position,100%))"
                    ),
                ));
                pairs.push((
                    format!("--tw-mask-{edge}-{}-{component}", stop.name()),
                    stop_value.clone(),
                ));
            }
            Ok(pairs)
        }
    }
}

pub(super) fn is_css_wide_keyword(value: &str) -> bool {
    ["inherit", "initial", "revert", "revert-layer", "unset"]
        .into_iter()
        .any(|keyword| value.trim().eq_ignore_ascii_case(keyword))
}

pub(super) fn is_reverting_keyword(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("revert") || value.trim().eq_ignore_ascii_case("revert-layer")
}

pub(super) fn is_blend_mode(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "normal"
            | "multiply"
            | "screen"
            | "overlay"
            | "darken"
            | "lighten"
            | "color-dodge"
            | "color-burn"
            | "hard-light"
            | "soft-light"
            | "difference"
            | "exclusion"
            | "hue"
            | "saturation"
            | "color"
            | "luminosity"
    )
}

pub(super) fn is_none_shadow(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("none")
}

pub(super) fn ring_composition() -> &'static str {
    "var(--tw-ring-inset,) 0 0 0 var(--tw-ring-offset-width,0px) var(--tw-ring-offset-color,#fff), var(--tw-ring-inset,) 0 0 0 calc(var(--tw-ring-offset-width,0px) + var(--tw-ring-width,0px)) var(--tw-ring-color,rgb(59 130 246 / 0.5)), inset 0 0 0 var(--tw-inset-ring-width,0px) var(--tw-inset-ring-color,currentColor), var(--tw-inset-shadow,0 0 #0000), var(--tw-shadow,0 0 #0000)"
}

pub(super) fn ring_declarations(
    property: &str,
    value: &str,
    important: bool,
) -> Vec<CssDeclaration> {
    vec![
        CssDeclaration::new(property, value).with_important(important),
        declaration_with_dependencies("box-shadow", ring_composition(), important),
    ]
}

pub(super) fn ring_value_is_width(value: ValueAst<'_>, theme: &Theme) -> bool {
    match value {
        ValueAst::Named(key) => finite_number(key).is_some() && theme.color(key).is_none(),
        ValueAst::Arbitrary { content, .. } => {
            safe_arbitrary(content, "ring").is_ok_and(|value| valid_length_value(&value, true))
        }
        ValueAst::TypedArbitrary { hint, .. } => hint == "length",
        ValueAst::CustomProperty { hint, .. } => hint != Some("color"),
        ValueAst::Fraction { .. } => false,
    }
}

pub(super) fn ring_width_value(value: ValueAst<'_>, family: &str) -> Result<String, UtilityError> {
    match value {
        ValueAst::Named(key) => {
            let numeric = key
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite() && *value >= 0.0)
                .ok_or_else(|| {
                    UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(key))
                })?;
            Ok(format!("{}px", css_number(numeric)))
        }
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            let value = safe_arbitrary(content, family)?;
            if valid_length_value(&value, true) {
                Ok(if value == "0" { "0px".to_owned() } else { value })
            } else {
                Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(content)))
            }
        }
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Fraction { numerator, .. } => {
            Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(numerator)))
        }
    }
}

pub(super) fn contain_composition() -> &'static str {
    "var(--tw-contain-size, ) var(--tw-contain-layout, ) var(--tw-contain-paint, ) var(--tw-contain-style, )"
}

pub(super) fn transform_composition() -> &'static str {
    "translate3d(var(--tw-translate-x,0), var(--tw-translate-y,0), var(--tw-translate-z,0)) rotateX(var(--tw-rotate-x,0deg)) rotateY(var(--tw-rotate-y,0deg)) rotateZ(var(--tw-rotate-z,0deg)) skewX(var(--tw-skew-x,0deg)) skewY(var(--tw-skew-y,0deg)) scale3d(var(--tw-scale-x,1), var(--tw-scale-y,1), var(--tw-scale-z,1))"
}

pub(super) fn transform_operation_value(
    operation: TransformOperation,
    value: ValueAst<'_>,
    theme: &Theme,
    family: &str,
) -> Result<String, UtilityError> {
    if operation.is_angle() {
        transform_angle_value(value, family)
    } else if operation.is_scale() {
        transform_scale_value(value, family)
    } else {
        if operation == TransformOperation::TranslateZ && matches!(value, ValueAst::Fraction { .. })
        {
            return Err(UtilityError::new(
                UtilityErrorKind::InvalidValue,
                family,
                value_text(value),
            ));
        }
        if matches!(
            operation,
            TransformOperation::Translate
                | TransformOperation::TranslateX
                | TransformOperation::TranslateY
        ) && matches!(value, ValueAst::Named("full"))
        {
            return Ok("100%".to_owned());
        }
        let resolved = spacing_value(value, theme, family)?;
        if operation == TransformOperation::TranslateZ && contains_percentage_outside_var(&resolved)
        {
            return Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(&resolved)));
        }
        Ok(resolved)
    }
}

fn contains_percentage_outside_var(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            return true;
        }
        if index + 4 <= bytes.len() && bytes[index..index + 4].eq_ignore_ascii_case(b"var(") {
            index = skip_balanced_css_block(bytes, index + 3);
        } else {
            index += 1;
        }
    }
    false
}

fn skip_balanced_css_block(bytes: &[u8], open: usize) -> usize {
    let mut depth = 0_i32;
    let mut quote = None;
    let mut escaped = false;
    let mut index = open;
    while index < bytes.len() {
        let byte = bytes[index];
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if let Some(active_quote) = quote {
            if byte == active_quote {
                quote = None;
            }
        } else {
            match byte {
                b'\'' | b'"' => quote = Some(byte),
                b'(' | b'[' => depth += 1,
                b')' | b']' => {
                    depth -= 1;
                    if depth == 0 {
                        return index + 1;
                    }
                }
                _ => {}
            }
        }
        index += 1;
    }
    bytes.len()
}

pub(super) fn transform_component_values(
    operation: TransformOperation,
    value: &str,
    family: &str,
) -> Result<Vec<String>, UtilityError> {
    let components = split_css_components(value);
    let variable_count = operation.variables().len();
    if components.len() == 1 {
        return Ok(vec![components[0].to_owned(); variable_count]);
    }
    if components.len() == 2
        && variable_count == 2
        && matches!(operation, TransformOperation::Translate | TransformOperation::Scale)
    {
        return Ok(components.iter().map(|component| (*component).to_owned()).collect());
    }
    Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(value)))
}

fn split_css_components(value: &str) -> Vec<&str> {
    let mut components = Vec::new();
    let mut start = None;
    let mut depth = 0_i32;
    let mut quote = None;
    let mut escaped = false;
    for (index, character) in value.char_indices() {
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
        match character {
            '\'' | '"' => quote = Some(character),
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if character.is_whitespace() && depth == 0 => {
                if let Some(start_index) = start.take() {
                    components.push(&value[start_index..index]);
                }
                continue;
            }
            _ => {}
        }
        if start.is_none() && !character.is_whitespace() {
            start = Some(index);
        }
    }
    if let Some(start_index) = start {
        components.push(&value[start_index..]);
    }
    components
}

pub(super) fn box_shadow_color_value(
    value: ValueAst<'_>,
    theme: &Theme,
    family: &str,
    namespace: &str,
) -> Result<Option<String>, UtilityError> {
    match value {
        ValueAst::Named(key) if theme.token(namespace, key).is_none() => {
            theme.color(key).map(|color| validated_theme_value(color, family)).transpose()
        }
        ValueAst::TypedArbitrary { hint: "color", content, .. } => {
            safe_arbitrary(content, family).map(Some)
        }
        ValueAst::CustomProperty { hint: Some("color"), name, .. } => {
            Ok(Some(custom_property_reference(name)))
        }
        _ => Ok(None),
    }
}

pub(super) fn shadow_color_custom_properties(
    shadow: &str,
    color_variable: &str,
) -> Option<(String, String)> {
    let layers = top_level_comma_parts(shadow);
    let mut fallback_layers = Vec::with_capacity(layers.len());
    let mut colored_layers = Vec::with_capacity(layers.len());
    let mut replaced = false;
    for layer in layers {
        let trimmed = layer.trim();
        let mut fallback = String::with_capacity(trimmed.len() + 32);
        let mut colored = String::with_capacity(trimmed.len() + 24);
        let mut cursor = 0;
        let mut layer_replaced = false;
        while let Some((start, end)) = next_shadow_color(trimmed, cursor) {
            fallback.push_str(&trimmed[cursor..start]);
            fallback.push_str("var(");
            fallback.push_str(color_variable);
            fallback.push_str(", ");
            fallback.push_str(&trimmed[start..end]);
            fallback.push(')');
            colored.push_str(&trimmed[cursor..start]);
            colored.push_str("var(");
            colored.push_str(color_variable);
            colored.push(')');
            cursor = end;
            layer_replaced = true;
            replaced = true;
        }
        fallback.push_str(&trimmed[cursor..]);
        colored.push_str(&trimmed[cursor..]);
        let whole_custom_property = trimmed.starts_with("var(")
            && matching_parenthesis(trimmed, 4).is_some_and(|close| close + 1 == trimmed.len());
        if !layer_replaced
            && !trimmed.is_empty()
            && !is_none_shadow(trimmed)
            && !whole_custom_property
        {
            fallback.push_str(" var(");
            fallback.push_str(color_variable);
            fallback.push_str(", currentColor)");
            colored.push_str(" var(");
            colored.push_str(color_variable);
            colored.push(')');
            replaced = true;
        }
        fallback_layers.push(fallback);
        colored_layers.push(colored);
    }
    if !replaced {
        return None;
    }
    Some((fallback_layers.join(","), colored_layers.join(",")))
}

fn next_shadow_color(shadow: &str, cursor: usize) -> Option<(usize, usize)> {
    let bytes = shadow.as_bytes();
    let mut index = cursor;
    let mut parentheses = 0_u32;
    let mut quote = None;
    while index < bytes.len() {
        if let Some(active_quote) = quote {
            if bytes[index] == b'\\' {
                index += 2;
                continue;
            }
            if bytes[index] == active_quote {
                quote = None;
            }
            index += 1;
            continue;
        }
        match bytes[index] {
            b'\'' | b'"' => {
                quote = Some(bytes[index]);
                index += 1;
                continue;
            }
            b'\\' => {
                index += 2;
                continue;
            }
            b'(' => parentheses = parentheses.saturating_add(1),
            b')' => parentheses = parentheses.saturating_sub(1),
            b'#' if parentheses == 0 && shadow_color_boundary(shadow, index) => {
                if let Some(end) = hex_shadow_color_end(shadow, index) {
                    return Some((index, end));
                }
            }
            _ if parentheses == 0 => {
                if let Some(end) = rgb_shadow_color_end(shadow, index) {
                    return Some((index, end));
                }
                if bytes[index].is_ascii_alphabetic() && shadow_color_boundary(shadow, index) {
                    let mut end = index + 1;
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'-')
                    {
                        end += 1;
                    }
                    let ident = &shadow[index..end];
                    if cssparser::color::parse_named_color(ident).is_ok()
                        || ident.eq_ignore_ascii_case("currentcolor")
                    {
                        return Some((index, end));
                    }
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn shadow_color_boundary(shadow: &str, index: usize) -> bool {
    shadow[..index]
        .chars()
        .next_back()
        .is_none_or(|character| character.is_whitespace() || character == ',')
}

fn hex_shadow_color_end(shadow: &str, start: usize) -> Option<usize> {
    let bytes = shadow.as_bytes();
    let mut end = start + 1;
    while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
        end += 1;
    }
    let digits = end - start - 1;
    if !matches!(digits, 3 | 4 | 6 | 8) {
        return None;
    }
    if end < bytes.len()
        && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'-' | b'_'))
    {
        return None;
    }
    Some(end)
}

fn rgb_shadow_color_end(shadow: &str, start: usize) -> Option<usize> {
    let tail = shadow.get(start..)?;
    let function_len = if tail.get(..5).is_some_and(|prefix| prefix.eq_ignore_ascii_case("rgba(")) {
        5
    } else if tail.get(..4).is_some_and(|prefix| prefix.eq_ignore_ascii_case("rgb(")) {
        4
    } else {
        return None;
    };
    if start > 0
        && shadow[..start].chars().next_back().is_some_and(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
        })
    {
        return None;
    }
    matching_parenthesis(shadow, start + function_len).map(|close| close + 1)
}

pub(super) fn inset_shadow_layers(shadow: &str) -> String {
    let trimmed = shadow.trim();
    if is_none_shadow(trimmed) || is_css_wide_keyword(trimmed) {
        return trimmed.to_owned();
    }
    top_level_comma_parts(trimmed)
        .iter()
        .map(|layer| {
            let layer = layer.trim();
            let lower = layer.to_ascii_lowercase();
            if layer.is_empty()
                || lower.starts_with("inset ")
                || lower == "inset"
                || lower.split_whitespace().last() == Some("inset")
                || (lower.starts_with("var(")
                    && matching_parenthesis(layer, 4).is_some_and(|close| close + 1 == layer.len()))
            {
                layer.to_owned()
            } else {
                format!("inset {layer}")
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn shadow_value(
    value: ValueAst<'_>,
    theme: &Theme,
    family: &str,
) -> Result<String, UtilityError> {
    shadow_value_in_namespace(value, theme, family, "shadow")
}

pub(super) fn shadow_value_in_namespace(
    value: ValueAst<'_>,
    theme: &Theme,
    family: &str,
    namespace: &str,
) -> Result<String, UtilityError> {
    match value {
        ValueAst::Named(key) => {
            let value = theme.token(namespace, key).ok_or_else(|| {
                UtilityError::new(UtilityErrorKind::UnknownThemeValue, family, Some(key))
            })?;
            validated_theme_value(value, family)
        }
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            safe_arbitrary(content, family)
        }
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Fraction { numerator, .. } => {
            Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(numerator)))
        }
    }
}

pub(super) fn is_background_image_value(value: &str) -> bool {
    top_level_comma_parts(value).iter().any(|part| {
        let part = part.trim_start().to_ascii_lowercase();
        part == "none"
            || [
                "url(",
                "image-set(",
                "-webkit-image-set(",
                "linear-gradient(",
                "radial-gradient(",
                "conic-gradient(",
                "repeating-linear-gradient(",
                "repeating-radial-gradient(",
                "repeating-conic-gradient(",
                "cross-fade(",
                "element(",
                "paint(",
            ]
            .iter()
            .any(|prefix| part.starts_with(prefix))
    })
}

pub(super) fn top_level_comma_parts(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0_u32;
    let mut quote = None;
    let mut escaped = false;
    for (index, character) in value.char_indices() {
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
        match character {
            '\'' | '"' => quote = Some(character),
            '(' | '[' => depth = depth.saturating_add(1),
            ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&value[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&value[start..]);
    parts
}

pub(super) fn custom_property_reference(name: &str) -> String {
    format!("var({name})")
}

fn value_text(value: ValueAst<'_>) -> Option<&str> {
    match value {
        ValueAst::Named(value) => Some(value),
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            Some(content)
        }
        ValueAst::CustomProperty { raw, .. } => Some(raw),
        ValueAst::Fraction { numerator, .. } => Some(numerator),
    }
}

fn transform_angle_value(value: ValueAst<'_>, family: &str) -> Result<String, UtilityError> {
    match value {
        ValueAst::Named(key) => {
            let numeric =
                key.parse::<f64>().ok().filter(|value| value.is_finite()).ok_or_else(|| {
                    UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(key))
                })?;
            Ok(format!("{}deg", css_number(numeric)))
        }
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            let value = safe_arbitrary(content, family)?;
            if valid_angle_value(&value) {
                Ok(value)
            } else {
                Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(content)))
            }
        }
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Fraction { numerator, .. } => {
            Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(numerator)))
        }
    }
}

fn transform_scale_value(value: ValueAst<'_>, family: &str) -> Result<String, UtilityError> {
    let invalid =
        |content: &str| UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(content));
    match value {
        ValueAst::Named(key) => {
            let numeric = key
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .ok_or_else(|| invalid(key))?;
            Ok(css_number(numeric / 100.0))
        }
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            let value = safe_arbitrary(content, family)?;
            if is_css_function_value(&value) {
                return Ok(value);
            }
            let components = split_css_components(&value);
            if components.is_empty() || components.len() > 2 {
                return Err(invalid(content));
            }
            components
                .iter()
                .map(|component| {
                    if is_css_function_value(component) {
                        return Ok((*component).to_owned());
                    }
                    let numeric = component
                        .strip_suffix('%')
                        .unwrap_or(component)
                        .parse::<f64>()
                        .ok()
                        .filter(|value| value.is_finite())
                        .ok_or_else(|| invalid(content))?;
                    let factor = if component.ends_with('%') { numeric / 100.0 } else { numeric };
                    Ok(css_number(factor))
                })
                .collect::<Result<Vec<_>, _>>()
                .map(|components| components.join(" "))
        }
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Fraction { numerator, denominator, .. } => {
            let percentage = fraction_percentage(numerator, denominator, family)?;
            let numeric = percentage
                .strip_suffix('%')
                .and_then(|value| value.parse::<f64>().ok())
                .filter(|value| value.is_finite())
                .ok_or_else(|| invalid(numerator))?;
            Ok(css_number(numeric / 100.0))
        }
    }
}

pub(super) fn filter_composition(backdrop: bool) -> &'static str {
    if backdrop {
        "var(--tw-backdrop-blur,) var(--tw-backdrop-brightness,) var(--tw-backdrop-contrast,) var(--tw-backdrop-grayscale,) var(--tw-backdrop-hue-rotate,) var(--tw-backdrop-invert,) var(--tw-backdrop-opacity,) var(--tw-backdrop-saturate,) var(--tw-backdrop-sepia,)"
    } else {
        "var(--tw-blur,) var(--tw-brightness,) var(--tw-contrast,) var(--tw-drop-shadow,) var(--tw-grayscale,) var(--tw-hue-rotate,) var(--tw-invert,) var(--tw-saturate,) var(--tw-sepia,)"
    }
}

pub(super) fn filter_function_value(
    value: Option<ValueAst<'_>>,
    kind: FilterKind,
    family: &str,
) -> Result<String, UtilityError> {
    let Some(value) = value else {
        return match kind {
            FilterKind::Blur => Ok("8px".to_owned()),
            FilterKind::Grayscale | FilterKind::Invert | FilterKind::Sepia => Ok("100%".to_owned()),
            _ => Err(UtilityError::new(UtilityErrorKind::MissingValue, family, None)),
        };
    };
    match value {
        ValueAst::Named(key) => filter_named_value(kind, key, family),
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            let value = safe_arbitrary(content, family)?;
            if valid_filter_arbitrary_value(kind, &value) {
                Ok(value)
            } else {
                Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(content)))
            }
        }
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Fraction { numerator, .. } => {
            Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(numerator)))
        }
    }
}

fn valid_filter_arbitrary_value(kind: FilterKind, value: &str) -> bool {
    match kind {
        FilterKind::Blur => valid_length_value(value, true),
        FilterKind::HueRotate => valid_angle_value(value),
        _ => valid_number_or_percentage_value(value),
    }
}

fn valid_length_value(value: &str, non_negative: bool) -> bool {
    const UNITS: &[&str] = &[
        "cap", "ch", "em", "ex", "ic", "lh", "rem", "rlh", "vb", "vi", "vh", "vw", "vmin", "vmax",
        "svb", "svi", "svh", "svw", "svmin", "svmax", "lvb", "lvi", "lvh", "lvw", "lvmin", "lvmax",
        "dvb", "dvi", "dvh", "dvw", "dvmin", "dvmax", "px", "cm", "mm", "q", "in", "pc", "pt",
        "cqw", "cqh", "cqi", "cqb", "cqmin", "cqmax",
    ];
    if value == "0" {
        return true;
    }
    numeric_with_unit(&value.to_ascii_lowercase(), UNITS)
        .is_some_and(|numeric| !non_negative || numeric >= 0.0)
        || is_css_function_value(value)
}

fn valid_angle_value(value: &str) -> bool {
    numeric_with_unit(&value.to_ascii_lowercase(), &["deg", "grad", "rad", "turn"]).is_some()
        || is_css_function_value(value)
}

fn valid_number_or_percentage_value(value: &str) -> bool {
    let numeric = value
        .strip_suffix('%')
        .unwrap_or(value)
        .parse::<f64>()
        .ok()
        .filter(|numeric| numeric.is_finite() && *numeric >= 0.0);
    numeric.is_some() || is_css_function_value(value)
}

pub(super) fn valid_container_name(value: &str) -> bool {
    value == "none"
        || value.split_whitespace().all(|name| {
            !name.is_empty()
                && !matches!(
                    name,
                    "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default"
                )
                && !name.bytes().next().is_some_and(|byte| byte.is_ascii_digit())
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
}

pub(super) fn valid_perspective_value(value: &str) -> bool {
    value == "none" || valid_length_value(value, true)
}

fn numeric_with_unit(value: &str, units: &[&str]) -> Option<f64> {
    units.iter().find_map(|unit| {
        value.strip_suffix(unit).and_then(|numeric| {
            if numeric.is_empty() {
                None
            } else {
                numeric.parse::<f64>().ok().filter(|numeric| numeric.is_finite())
            }
        })
    })
}

pub(super) fn is_css_function_value(value: &str) -> bool {
    let value = value.to_ascii_lowercase();
    (value.starts_with("var(")
        || value.starts_with("calc(")
        || value.starts_with("min(")
        || value.starts_with("max(")
        || value.starts_with("clamp("))
        && value.ends_with(')')
}

fn filter_named_value(kind: FilterKind, key: &str, family: &str) -> Result<String, UtilityError> {
    let invalid = || UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(key));
    match kind {
        FilterKind::Blur => match key {
            "none" => Ok("0".to_owned()),
            "sm" => Ok("4px".to_owned()),
            "md" => Ok("12px".to_owned()),
            "lg" => Ok("16px".to_owned()),
            "xl" => Ok("24px".to_owned()),
            "2xl" => Ok("40px".to_owned()),
            "3xl" => Ok("64px".to_owned()),
            _ => Err(invalid()),
        },
        FilterKind::Brightness
        | FilterKind::Contrast
        | FilterKind::Opacity
        | FilterKind::Saturate => filter_factor_value(key).ok_or_else(invalid),
        FilterKind::Grayscale | FilterKind::Invert | FilterKind::Sepia => {
            let numeric = key.parse::<f64>().ok().filter(|value| (0.0..=100.0).contains(value));
            numeric.map(|value| format!("{}%", css_number(value))).ok_or_else(invalid)
        }
        FilterKind::HueRotate => key
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .map(|value| format!("{}deg", css_number(value)))
            .ok_or_else(invalid),
    }
}

fn filter_factor_value(key: &str) -> Option<String> {
    let value = key.parse::<f64>().ok().filter(|value| value.is_finite() && *value >= 0.0)?;
    Some(css_number(value / 100.0))
}

fn css_number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value}")
    }
}

pub(super) fn required_value<'source>(
    value: Option<ValueAst<'source>>,
    family: &str,
) -> Result<ValueAst<'source>, UtilityError> {
    value.ok_or_else(|| UtilityError::new(UtilityErrorKind::MissingValue, family, None))
}

pub(super) fn validate_typed_value(
    value: Option<ValueAst<'_>>,
    definition: &UtilityDefinition,
    family: &str,
) -> Result<(), UtilityError> {
    let Some(hint) = value.and_then(ValueAst::type_hint) else {
        return Ok(());
    };
    let valid = match definition {
        UtilityDefinition::Color { kind: ColorKind::Background, .. } => {
            matches!(hint, "color" | "image")
        }
        UtilityDefinition::Color { kind: ColorKind::Text, .. } => {
            matches!(hint, "color" | "length" | "number")
        }
        UtilityDefinition::Color { kind: ColorKind::Border, .. } => {
            matches!(hint, "color" | "length")
        }
        UtilityDefinition::Spacing { .. }
        | UtilityDefinition::Gap { .. }
        | UtilityDefinition::Space { .. } => matches!(hint, "length" | "percentage"),
        UtilityDefinition::Size { .. } | UtilityDefinition::SizeBoth { .. } => {
            matches!(hint, "length" | "percentage" | "number")
        }
        UtilityDefinition::Radius { .. } | UtilityDefinition::RadiusEdge { .. } => {
            matches!(hint, "length" | "percentage")
        }
        UtilityDefinition::BorderWidth { .. } => matches!(hint, "length" | "number" | "color"),
        UtilityDefinition::Divide { .. } => matches!(hint, "length" | "number"),
        UtilityDefinition::DivideStyleColor { .. } => hint == "color",
        UtilityDefinition::LineClamp { .. } => hint == "number",
        UtilityDefinition::Filter { kind, .. } => match kind {
            FilterKind::Blur => hint == "length",
            FilterKind::HueRotate => hint == "angle",
            _ => matches!(hint, "number" | "percentage"),
        },
        UtilityDefinition::DropShadow { .. } | UtilityDefinition::Flex { .. } => true,
        UtilityDefinition::Transform { operation, .. } => {
            if operation.is_angle() {
                hint == "angle"
            } else if operation.is_scale() {
                matches!(hint, "number" | "percentage")
            } else {
                matches!(hint, "length" | "percentage")
            }
        }
        UtilityDefinition::Ring { .. } => matches!(hint, "length" | "color"),
        UtilityDefinition::ObjectPosition { .. } | UtilityDefinition::Reverse { .. } => true,
        UtilityDefinition::Mask { kind, .. } => match kind {
            MaskKind::LinearPosition | MaskKind::ConicPosition => hint == "angle",
            MaskKind::RadialSize | MaskKind::RadialPosition => true,
            MaskKind::GradientStop { .. } | MaskKind::EdgeStop { .. } => {
                matches!(hint, "color" | "length" | "percentage" | "number")
            }
        },
        UtilityDefinition::Match { namespace, .. } => typed_namespace_accepts(namespace, hint),
        UtilityDefinition::Functional { namespace, .. } => {
            (matches!(family, "from" | "via" | "to") && matches!(hint, "length" | "percentage"))
                || typed_namespace_accepts(namespace, hint)
        }
        UtilityDefinition::Static { .. }
        | UtilityDefinition::Composite { .. }
        | UtilityDefinition::AlignItems { .. }
        | UtilityDefinition::JustifyContent { .. }
        | UtilityDefinition::GridColumns { .. }
        | UtilityDefinition::GridSpan { .. }
        | UtilityDefinition::GridLine { .. } => true,
    };
    if valid {
        Ok(())
    } else {
        Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(hint)))
    }
}

fn typed_namespace_accepts(namespace: &ValueNamespace, hint: &str) -> bool {
    match namespace {
        ValueNamespace::Raw | ValueNamespace::Keyword => true,
        ValueNamespace::Spacing
        | ValueNamespace::Width
        | ValueNamespace::Height
        | ValueNamespace::Radius => matches!(hint, "length" | "percentage" | "number"),
        ValueNamespace::Color => hint == "color",
        ValueNamespace::FontFamily
        | ValueNamespace::Duration
        | ValueNamespace::Ease
        | ValueNamespace::ZIndex => false,
        ValueNamespace::Shadow | ValueNamespace::InsetShadow | ValueNamespace::TextShadow => {
            hint == "color"
        }
        ValueNamespace::FontSize | ValueNamespace::LineHeight => {
            matches!(hint, "length" | "number")
        }
        ValueNamespace::LetterSpacing => hint == "length",
        ValueNamespace::Number => hint == "number",
        ValueNamespace::Length => hint == "length",
        ValueNamespace::PixelLength => matches!(hint, "length" | "number"),
        ValueNamespace::Percentage => hint == "percentage",
        ValueNamespace::Integer => hint == "number",
    }
}

pub(super) fn ensure_no_modifier(
    modifier: Option<ValueAst<'_>>,
    family: &str,
) -> Result<(), UtilityError> {
    modifier.map_or(Ok(()), |modifier| {
        Err(UtilityError::new(
            UtilityErrorKind::UnsupportedModifier,
            family,
            Some(modifier.content()),
        ))
    })
}

pub(super) fn finite_number(value: &str) -> Option<f64> {
    value.parse::<f64>().ok().filter(|number| number.is_finite())
}

fn numeric_spacing_value(theme: &Theme, key: &str, family: &str) -> Result<String, UtilityError> {
    let base = validated_theme_value(theme.spacing("DEFAULT").unwrap_or("0.25rem"), family)?;
    Ok(format!("calc(var(--spacing, {base}) * {key})"))
}

pub(super) fn spacing_value(
    value: ValueAst<'_>,
    theme: &Theme,
    family: &str,
) -> Result<String, UtilityError> {
    match value {
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            safe_arbitrary(content, family)
        }
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Fraction { numerator, denominator, .. } => {
            fraction_percentage(numerator, denominator, family)
        }
        ValueAst::Named(key) => {
            if let Some(value) = theme.spacing(key) {
                validated_theme_value(value, family)
            } else if finite_number(key).is_some() {
                numeric_spacing_value(theme, key, family)
            } else {
                Err(UtilityError::new(UtilityErrorKind::UnknownThemeValue, family, Some(key)))
            }
        }
    }
}

pub(super) fn size_value(
    value: ValueAst<'_>,
    theme: &Theme,
    dimension: Dimension,
    family: &str,
) -> Result<String, UtilityError> {
    match value {
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            safe_arbitrary(content, family)
        }
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Fraction { numerator, denominator, .. } => {
            fraction_percentage(numerator, denominator, family)
        }
        ValueAst::Named(key) => {
            let token = match dimension {
                Dimension::Width | Dimension::MinWidth | Dimension::MaxWidth => theme
                    .spacing(key)
                    .or_else(|| {
                        (family == "max-w").then(|| theme.token("max-width", key)).flatten()
                    })
                    .or_else(|| theme.width(key))
                    .or_else(|| {
                        (family == "max-w")
                            .then(|| {
                                key.strip_prefix("screen-").and_then(|key| theme.breakpoint(key))
                            })
                            .flatten()
                    }),
                Dimension::Height | Dimension::MinHeight | Dimension::MaxHeight => {
                    theme.spacing(key).or_else(|| theme.height(key))
                }
            };
            if let Some(token) = token {
                validated_theme_value(token, family)
            } else if finite_number(key).is_some() {
                numeric_spacing_value(theme, key, family)
            } else {
                Err(UtilityError::new(UtilityErrorKind::UnknownThemeValue, family, Some(key)))
            }
        }
    }
}

pub(super) fn color_value(
    value: ValueAst<'_>,
    theme: &Theme,
    family: &str,
    _kind: ColorKind,
) -> Result<String, UtilityError> {
    match value {
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            safe_arbitrary(content, family)
        }
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Fraction { numerator, denominator, .. } => {
            fraction_percentage(numerator, denominator, family)
        }
        ValueAst::Named(key) => {
            let value = theme.color(key).ok_or_else(|| {
                UtilityError::new(UtilityErrorKind::UnknownThemeValue, family, Some(key))
            })?;
            validated_theme_value(value, family)
        }
    }
}

pub(super) fn legacy_logical_radius_key(
    family: &str,
    value: Option<ValueAst<'_>>,
) -> Option<String> {
    let side = family.strip_prefix("rounded-")?;
    if !matches!(side, "s" | "e") {
        return None;
    }
    match value {
        None => Some(side.to_owned()),
        Some(ValueAst::Named(value)) => Some(format!("{side}-{value}")),
        Some(_) => None,
    }
}

pub(super) fn directional_radius_value(
    value: Option<ValueAst<'_>>,
    theme: &Theme,
    family: &str,
    value_text: Option<&str>,
) -> Result<String, UtilityError> {
    match value {
        Some(value) => radius_value(value, theme, family),
        None => theme
            .radius("DEFAULT")
            .map(|value| validated_theme_value(value, family))
            .transpose()?
            .ok_or_else(|| {
                UtilityError::new(UtilityErrorKind::UnknownThemeValue, family, value_text)
            }),
    }
}

pub(super) fn radius_value(
    value: ValueAst<'_>,
    theme: &Theme,
    family: &str,
) -> Result<String, UtilityError> {
    match value {
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            safe_arbitrary(content, family)
        }
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Fraction { numerator, denominator, .. } => {
            fraction_percentage(numerator, denominator, family)
        }
        ValueAst::Named(key) => {
            let value = theme.radius(key).ok_or_else(|| {
                UtilityError::new(UtilityErrorKind::UnknownThemeValue, family, Some(key))
            })?;
            validated_theme_value(value, family)
        }
    }
}

pub(super) fn named_choice(
    value: Option<ValueAst<'_>>,
    family: &str,
    choices: &[&str],
) -> Result<String, UtilityError> {
    let value = required_value(value, family)?;
    let ValueAst::Named(name) = value else {
        return Err(UtilityError::new(
            UtilityErrorKind::InvalidValue,
            family,
            Some(value.content()),
        ));
    };
    if choices.contains(&name) {
        Ok(name.to_owned())
    } else {
        Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(name)))
    }
}

pub(super) fn grid_columns_value(
    value: ValueAst<'_>,
    family: &str,
) -> Result<String, UtilityError> {
    match value {
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            safe_arbitrary(content, family)
        }
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Fraction { numerator, .. } => {
            Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(numerator)))
        }
        ValueAst::Named(columns) if columns.parse::<u16>().is_ok() => {
            Ok(format!("repeat({columns}, minmax(0, 1fr))"))
        }
        ValueAst::Named(columns) => {
            Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(columns)))
        }
    }
}

pub(super) fn safe_arbitrary(content: &str, family: &str) -> Result<String, UtilityError> {
    safe_arbitrary_with_raw_error(content, family, UtilityErrorKind::InvalidArbitraryValue)
}

pub(super) fn safe_arbitrary_with_raw_error(
    content: &str,
    family: &str,
    raw_error: UtilityErrorKind,
) -> Result<String, UtilityError> {
    if !windrust_css_ir::is_safe_css_fragment(content) {
        return Err(UtilityError::new(raw_error, family, Some(content)));
    }
    let decoded = decode_arbitrary(content).map_err(|_| {
        UtilityError::new(UtilityErrorKind::InvalidArbitraryValue, family, Some(content))
    })?;
    // Without escapes, decoding only turns underscores into ASCII spaces outside
    // quotes/URLs. Neither byte can change the fragment guard's structural state
    // or form a rejected delimiter. Escapes can expose new syntax, so keep both
    // checks whenever an escape actually changes the value.
    if content.as_bytes().contains(&b'\\')
        && decoded != content
        && !windrust_css_ir::is_safe_css_fragment(&decoded)
    {
        return Err(UtilityError::new(
            UtilityErrorKind::InvalidArbitraryValue,
            family,
            Some(content),
        ));
    }
    Ok(decoded)
}

fn fraction_percentage(
    numerator: &str,
    denominator: &str,
    family: &str,
) -> Result<String, UtilityError> {
    let numerator = finite_number(numerator);
    let denominator = finite_number(denominator);
    let Some((numerator, denominator)) = numerator.zip(denominator) else {
        return Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some("fraction")));
    };
    if denominator == 0.0 {
        return Err(UtilityError::new(
            UtilityErrorKind::InvalidValue,
            family,
            Some("fraction with zero denominator"),
        ));
    }
    let percentage = numerator / denominator * 100.0;
    if !percentage.is_finite() {
        return Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some("fraction")));
    }
    let rendered_number = if percentage.fract() == 0.0 {
        format!("{percentage:.0}")
    } else {
        format!("{percentage:.4}").trim_end_matches('0').trim_end_matches('.').to_owned()
    };
    let rendered = format!("{rendered_number}%");
    Ok(rendered)
}

pub(super) fn color_modifier(
    modifier: ValueAst<'_>,
    family: &str,
) -> Result<(String, ResolvedValue), UtilityError> {
    let content = match modifier {
        ValueAst::Named(value) => value.to_owned(),
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            decode_arbitrary(content).map_err(|_| {
                UtilityError::new(UtilityErrorKind::InvalidModifier, family, Some(content))
            })?
        }
        ValueAst::CustomProperty { name, .. } => custom_property_reference(name),
        ValueAst::Fraction { numerator, .. } => {
            return Err(UtilityError::new(
                UtilityErrorKind::InvalidModifier,
                family,
                Some(numerator),
            ))
        }
    };
    if is_css_function_value(&content) {
        if !windrust_css_ir::is_safe_css_fragment(&content) {
            return Err(UtilityError::new(
                UtilityErrorKind::InvalidModifier,
                family,
                Some(&content),
            ));
        }
        return Ok((content.clone(), ResolvedValue::RawCss(content)));
    }
    let numeric = content.strip_suffix('%').unwrap_or(&content).parse::<f64>().ok();
    let Some(numeric) = numeric.filter(|value| (0.0..=100.0).contains(value)) else {
        return Err(UtilityError::new(UtilityErrorKind::InvalidModifier, family, Some(&content)));
    };
    let css = if numeric.fract() == 0.0 { format!("{numeric:.0}%") } else { format!("{numeric}%") };
    Ok((css.clone(), ResolvedValue::Percentage(css)))
}

pub(super) fn namespace_has_theme_defaults(namespace: &ValueNamespace) -> bool {
    matches!(
        namespace,
        ValueNamespace::Spacing
            | ValueNamespace::Color
            | ValueNamespace::Width
            | ValueNamespace::Height
            | ValueNamespace::Radius
            | ValueNamespace::FontFamily
            | ValueNamespace::FontSize
            | ValueNamespace::LineHeight
            | ValueNamespace::LetterSpacing
            | ValueNamespace::Shadow
            | ValueNamespace::TextShadow
            | ValueNamespace::Duration
            | ValueNamespace::Ease
            | ValueNamespace::ZIndex
    )
}

pub(super) fn resolve_namespace_value(
    value: ValueAst<'_>,
    theme: &Theme,
    namespace: &ValueNamespace,
    family: &str,
) -> Result<String, UtilityError> {
    match namespace {
        ValueNamespace::Spacing => spacing_value(value, theme, family),
        ValueNamespace::Color => color_value(value, theme, family, ColorKind::Text),
        ValueNamespace::Width => size_value(value, theme, Dimension::Width, family),
        ValueNamespace::Height => size_value(value, theme, Dimension::Height, family),
        ValueNamespace::Radius => radius_value(value, theme, family),
        ValueNamespace::FontFamily => named_theme_value(value, theme, "font-family", family),
        ValueNamespace::FontSize => named_theme_value(value, theme, "font-size", family),
        ValueNamespace::LineHeight => line_height_value(value, theme, family),
        ValueNamespace::LetterSpacing => named_theme_value(value, theme, "letter-spacing", family),
        ValueNamespace::Shadow => named_theme_value(value, theme, "shadow", family),
        ValueNamespace::InsetShadow => named_theme_value(value, theme, "inset-shadow", family),
        ValueNamespace::TextShadow => named_theme_value(value, theme, "text-shadow", family),
        ValueNamespace::Duration => named_theme_value(value, theme, "duration", family),
        ValueNamespace::Ease => named_theme_value(value, theme, "ease", family),
        ValueNamespace::ZIndex => match value {
            ValueAst::Named(key) => {
                let value = theme
                    .token("z-index", key)
                    .map(str::to_owned)
                    .or_else(|| key.parse::<i32>().ok().map(|_| key.to_owned()))
                    .ok_or_else(|| {
                        UtilityError::new(UtilityErrorKind::UnknownThemeValue, family, Some(key))
                    })?;
                validated_theme_value(&value, family)
            }
            ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
                safe_arbitrary(content, family)
            }
            ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
            ValueAst::Fraction { numerator, .. } => {
                Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(numerator)))
            }
        },
        ValueNamespace::PixelLength => pixel_length_value(value, family),
        ValueNamespace::Number
        | ValueNamespace::Percentage
        | ValueNamespace::Integer
        | ValueNamespace::Length => primitive_value(value, namespace, family),
        ValueNamespace::Raw | ValueNamespace::Keyword => raw_value(value, family),
    }
}

fn line_height_value(
    value: ValueAst<'_>,
    theme: &Theme,
    family: &str,
) -> Result<String, UtilityError> {
    if let ValueAst::Named(key) = value {
        if theme.token("line-height", key).is_none() {
            return spacing_value(value, theme, family);
        }
    }
    named_theme_value(value, theme, "line-height", family)
}

fn named_theme_value(
    value: ValueAst<'_>,
    theme: &Theme,
    namespace: &str,
    family: &str,
) -> Result<String, UtilityError> {
    match value {
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Named(key) => {
            let value = theme.token(namespace, key).map(str::to_owned).ok_or_else(|| {
                UtilityError::new(UtilityErrorKind::UnknownThemeValue, family, Some(key))
            })?;
            validated_theme_value(&value, family)
        }
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            safe_arbitrary(content, family)
        }
        ValueAst::Fraction { numerator, .. } => {
            Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(numerator)))
        }
    }
}

fn pixel_length_value(value: ValueAst<'_>, family: &str) -> Result<String, UtilityError> {
    match value {
        ValueAst::Named(value) if finite_number(value).is_some() => Ok(format!("{value}px")),
        ValueAst::TypedArbitrary { hint: "number", content, .. } => {
            let content = safe_arbitrary(content, family)?;
            if finite_number(&content).is_some() {
                Ok(format!("{content}px"))
            } else {
                Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(&content)))
            }
        }
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            safe_arbitrary(content, family)
        }
        ValueAst::CustomProperty { hint: Some("number"), name, .. } => {
            Ok(format!("calc({} * 1px)", custom_property_reference(name)))
        }
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Fraction { numerator, .. } => {
            Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(numerator)))
        }
        ValueAst::Named(value) => {
            Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(value)))
        }
    }
}

fn primitive_value(
    value: ValueAst<'_>,
    namespace: &ValueNamespace,
    family: &str,
) -> Result<String, UtilityError> {
    let is_arbitrary = value.is_arbitrary();
    let content = match value {
        ValueAst::Named(value) => value.to_owned(),
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            safe_arbitrary(content, family)?
        }
        ValueAst::CustomProperty { name, .. } => custom_property_reference(name),
        ValueAst::Fraction { numerator, denominator, .. } => format!("{numerator}/{denominator}"),
    };
    if !windrust_css_ir::is_safe_css_fragment(&content) {
        return Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(&content)));
    }
    let valid = match namespace {
        ValueNamespace::Integer => {
            content.parse::<i32>().is_ok() || is_css_function_value(&content)
        }
        ValueNamespace::Number => {
            finite_number(&content).is_some() || is_css_function_value(&content)
        }
        ValueNamespace::Percentage => {
            is_css_function_value(&content)
                || content
                    .strip_suffix('%')
                    .unwrap_or(&content)
                    .parse::<f64>()
                    .is_ok_and(|value| (0.0..=100.0).contains(&value))
        }
        _ => true,
    };
    if valid {
        if *namespace == ValueNamespace::Percentage && !is_arbitrary && !content.ends_with('%') {
            Ok(format!("{content}%"))
        } else {
            Ok(content)
        }
    } else {
        Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(&content)))
    }
}

pub(super) fn static_theme_value(
    raw: &str,
    property: &str,
    fallback: &str,
    theme: &Theme,
) -> String {
    let token = if property == "font-size" {
        raw.strip_prefix("text-").and_then(|key| theme.token("font-size", key))
    } else if property == "font-family" {
        raw.strip_prefix("font-").and_then(|key| theme.token("font-family", key))
    } else if property == "font-weight" {
        raw.strip_prefix("font-").and_then(|key| theme.token("font-weight", key))
    } else if property == "line-height" {
        raw.strip_prefix("leading-").and_then(|key| theme.token("line-height", key))
    } else if property == "box-shadow" {
        let key =
            if raw == "shadow" { "DEFAULT" } else { raw.strip_prefix("shadow-").unwrap_or(raw) };
        theme.token("shadow", key)
    } else {
        None
    };
    token.unwrap_or(fallback).to_owned()
}

pub(super) fn drop_shadow_function_value(value: &str) -> String {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("none") {
        // A blank custom property removes this function without dropping the other filters.
        return " ".to_owned();
    }
    if value.get(..12).is_some_and(|prefix| prefix.eq_ignore_ascii_case("drop-shadow(")) {
        return value.to_owned();
    }

    split_top_level_commas(value)
        .into_iter()
        .map(|shadow| format!("drop-shadow({shadow})"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn split_top_level_commas(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0_u32;
    let mut quote = None;
    let mut escaped = false;

    for (index, character) in value.char_indices() {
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
        match character {
            '\'' | '"' => quote = Some(character),
            '(' | '[' | '{' => depth = depth.saturating_add(1),
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                let part = value[start..index].trim();
                if !part.is_empty() {
                    parts.push(part);
                }
                start = index + 1;
            }
            _ => {}
        }
    }

    let part = value[start..].trim();
    if !part.is_empty() {
        parts.push(part);
    }
    parts
}

pub(super) fn validated_theme_value(value: &str, family: &str) -> Result<String, UtilityError> {
    if !windrust_css_ir::is_safe_css_fragment(value) {
        return Err(UtilityError::new(UtilityErrorKind::InvalidDeclaration, family, Some(value)));
    }
    Ok(value.to_owned())
}

pub(super) fn calc_multiplicable(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if ["calc(", "var(", "min(", "max(", "clamp("].iter().any(|prefix| lower.starts_with(prefix)) {
        return true;
    }
    if finite_number(value).is_some() {
        return true;
    }
    const LENGTH_UNITS: &[&str] = &[
        "cap", "ch", "em", "ex", "ic", "lh", "rcap", "rch", "rem", "rex", "ric", "rlh", "vb", "vi",
        "vmax", "vmin", "vw", "vh", "svw", "svh", "lvw", "lvh", "dvw", "dvh", "cqw", "cqh", "cqi",
        "cqb", "cqmin", "cqmax", "px", "cm", "mm", "q", "in", "pc", "pt", "%",
    ];
    LENGTH_UNITS.iter().any(|unit| {
        lower.strip_suffix(unit).is_some_and(|numeric| finite_number(numeric).is_some())
    })
}

pub(super) fn has_explicit_object_position_value(value: Option<ValueAst<'_>>) -> bool {
    matches!(
        value,
        Some(
            ValueAst::Arbitrary { .. }
                | ValueAst::TypedArbitrary { .. }
                | ValueAst::CustomProperty { .. }
        )
    )
}

pub(super) fn raw_value(value: ValueAst<'_>, family: &str) -> Result<String, UtilityError> {
    match value {
        ValueAst::Named(value) => Ok(value.to_owned()),
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            safe_arbitrary(content, family)
        }
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Fraction { numerator, denominator, .. } => {
            Ok(format!("{numerator}/{denominator}"))
        }
    }
}

pub(super) fn shadow_modifier(
    shadow: &str,
    modifier: ValueAst<'_>,
    family: &str,
) -> Result<(String, ResolvedValue), UtilityError> {
    let (alpha, typed_modifier) = color_modifier(modifier, family)?;
    let layers = top_level_comma_parts(shadow);
    let mut output_layers = Vec::with_capacity(layers.len());
    let mut replaced = false;
    for layer in layers {
        let trimmed = layer.trim();
        let mut output = String::with_capacity(trimmed.len() + alpha.len() + 32);
        let mut cursor = 0;
        let mut layer_replaced = false;
        while let Some((start, end)) = next_shadow_color(trimmed, cursor) {
            output.push_str(&trimmed[cursor..start]);
            output.push_str("color-mix(in srgb, ");
            output.push_str(&trimmed[start..end]);
            output.push(' ');
            output.push_str(&alpha);
            output.push_str(", transparent)");
            cursor = end;
            layer_replaced = true;
            replaced = true;
        }
        output.push_str(&trimmed[cursor..]);
        if !layer_replaced && !trimmed.is_empty() && !is_none_shadow(trimmed) {
            output.push_str(" color-mix(in srgb, currentColor ");
            output.push_str(&alpha);
            output.push_str(", transparent)");
            replaced = true;
        }
        output_layers.push(output);
    }
    if !replaced {
        return Err(UtilityError::new(UtilityErrorKind::InvalidModifier, family, Some(shadow)));
    }
    Ok((output_layers.join(","), typed_modifier))
}

fn matching_parenthesis(input: &str, open_end: usize) -> Option<usize> {
    let mut depth = 1_u32;
    for (relative, character) in input.get(open_end..)?.char_indices() {
        match character {
            '(' => depth = depth.saturating_add(1),
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(open_end + relative);
                }
            }
            _ => {}
        }
    }
    None
}

pub(super) fn resolved_value_for_namespace(
    value: String,
    namespace: &ValueNamespace,
) -> ResolvedValue {
    match namespace {
        ValueNamespace::Spacing
        | ValueNamespace::Width
        | ValueNamespace::Height
        | ValueNamespace::Radius => ResolvedValue::Length(value),
        ValueNamespace::Color => ResolvedValue::Color(value),
        ValueNamespace::FontSize | ValueNamespace::LineHeight | ValueNamespace::LetterSpacing => {
            ResolvedValue::Length(value)
        }
        ValueNamespace::Duration => ResolvedValue::Time(value),
        ValueNamespace::Number => ResolvedValue::Number(value),
        ValueNamespace::Length | ValueNamespace::PixelLength => ResolvedValue::Length(value),
        ValueNamespace::Integer | ValueNamespace::ZIndex => ResolvedValue::Integer(value),
        ValueNamespace::Percentage => ResolvedValue::Percentage(value),
        ValueNamespace::FontFamily | ValueNamespace::Ease | ValueNamespace::Keyword => {
            ResolvedValue::Keyword(value)
        }
        ValueNamespace::Raw
        | ValueNamespace::Shadow
        | ValueNamespace::InsetShadow
        | ValueNamespace::TextShadow => ResolvedValue::RawCss(value),
    }
}

pub(super) fn safe_property(property: &str) -> bool {
    let bytes = property.as_bytes();
    let start = if bytes.starts_with(b"--") {
        2
    } else if bytes.starts_with(b"-") {
        1
    } else {
        0
    };
    bytes.get(start).is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
        && bytes[start..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_'))
}

pub(super) fn declaration_with_dependencies(
    property: impl Into<String>,
    value: impl Into<String>,
    important: bool,
) -> CssDeclaration {
    let value = value.into();
    let mut declaration = CssDeclaration::new(property, value.clone()).with_important(important);
    for name in css_dependencies(&value) {
        declaration = declaration.with_dependency(name);
    }
    declaration
}

pub(super) fn css_dependencies(value: &str) -> Vec<String> {
    let mut dependencies = BTreeMap::new();
    let mut remaining = value;
    while let Some(start) = remaining.find("var(--") {
        let suffix = &remaining[start + 4..];
        let end = suffix
            .char_indices()
            .find(|(_, character)| {
                !character.is_ascii_alphanumeric() && !matches!(*character, '-' | '_')
            })
            .map_or(suffix.len(), |(offset, _)| offset);
        let name = &suffix[..end];
        if name.starts_with("--") {
            dependencies.insert(name.to_owned(), ());
        }
        remaining = suffix.get(end..).unwrap_or_default();
    }
    dependencies.into_keys().collect()
}

pub(super) fn negate_if(
    value: String,
    negative: bool,
    family: &str,
) -> Result<String, UtilityError> {
    if !negative || matches!(value.as_str(), "0" | "0px") {
        return Ok(value);
    }
    if !(calc_multiplicable(&value)
        || numeric_with_unit(&value, &["deg", "grad", "rad", "turn"]).is_some())
    {
        return Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(&value)));
    }
    let negated = match value.as_bytes().first() {
        Some(b'-') => value[1..].to_owned(),
        Some(b'+') => format!("-{}", &value[1..]),
        Some(b'0'..=b'9' | b'.') => format!("-{value}"),
        _ => format!("calc(-1 * {value})"),
    };
    Ok(negated)
}

pub(super) fn spacing_declarations(
    margin: bool,
    edge: SpacingEdge,
    value: String,
    important: bool,
) -> Vec<CssDeclaration> {
    let property = if margin { "margin" } else { "padding" };
    let mut declarations = Vec::new();
    match edge {
        SpacingEdge::All => declarations.push(CssDeclaration::new(property, value.clone())),
        SpacingEdge::X => {
            declarations.push(CssDeclaration::new(format!("{property}-left"), value.clone()));
            declarations.push(CssDeclaration::new(format!("{property}-right"), value.clone()));
        }
        SpacingEdge::Y => {
            declarations.push(CssDeclaration::new(format!("{property}-top"), value.clone()));
            declarations.push(CssDeclaration::new(format!("{property}-bottom"), value.clone()));
        }
        SpacingEdge::Top => {
            declarations.push(CssDeclaration::new(format!("{property}-top"), value.clone()))
        }
        SpacingEdge::Right => {
            declarations.push(CssDeclaration::new(format!("{property}-right"), value.clone()))
        }
        SpacingEdge::Bottom => {
            declarations.push(CssDeclaration::new(format!("{property}-bottom"), value.clone()))
        }
        SpacingEdge::Left => {
            declarations.push(CssDeclaration::new(format!("{property}-left"), value.clone()))
        }
        SpacingEdge::Start => declarations
            .push(CssDeclaration::new(format!("{property}-inline-start"), value.clone())),
        SpacingEdge::End => {
            declarations.push(CssDeclaration::new(format!("{property}-inline-end"), value.clone()))
        }
    }
    declarations.into_iter().map(|declaration| declaration.with_important(important)).collect()
}

pub(super) fn gap_declarations(
    edge: SpacingEdge,
    value: String,
    important: bool,
) -> Vec<CssDeclaration> {
    let property = match edge {
        SpacingEdge::All => "gap",
        SpacingEdge::X => "column-gap",
        SpacingEdge::Y => "row-gap",
        SpacingEdge::Top
        | SpacingEdge::Right
        | SpacingEdge::Bottom
        | SpacingEdge::Left
        | SpacingEdge::Start
        | SpacingEdge::End => "gap",
    };
    vec![CssDeclaration::new(property, value).with_important(important)]
}

pub(super) fn border_width_value(
    value: ValueAst<'_>,
    family: &str,
) -> Result<String, UtilityError> {
    match value {
        ValueAst::Named("0") => Ok("0px".to_owned()),
        ValueAst::Named("DEFAULT") => Ok("1px".to_owned()),
        ValueAst::Named(value) if value.parse::<u16>().is_ok() => Ok(format!("{value}px")),
        ValueAst::Arbitrary { content, .. } | ValueAst::TypedArbitrary { content, .. } => {
            safe_arbitrary(content, family)
        }
        ValueAst::CustomProperty { name, .. } => Ok(custom_property_reference(name)),
        ValueAst::Fraction { numerator, .. } => {
            Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(numerator)))
        }
        ValueAst::Named(value) => {
            Err(UtilityError::new(UtilityErrorKind::InvalidValue, family, Some(value)))
        }
    }
}

pub(super) fn gradient_image_value(
    family: &str,
    value: Option<ValueAst<'_>>,
    negative: bool,
    error_family: &str,
) -> Result<String, UtilityError> {
    let function = match family {
        "bg-linear" => "linear-gradient",
        "bg-radial" => "radial-gradient",
        "bg-conic" => "conic-gradient",
        _ => unreachable!("caller only dispatches gradient image families"),
    };
    let prelude = match value {
        None => None,
        Some(ValueAst::Named(name)) if family != "bg-radial" => {
            let angle = if finite_number(name).is_some() {
                format!("{name}deg")
            } else if valid_angle_value(name) {
                name.to_owned()
            } else {
                return Err(UtilityError::new(
                    UtilityErrorKind::InvalidValue,
                    error_family,
                    Some(name),
                ));
            };
            let angle = if negative { format!("calc(-1 * {angle})") } else { angle };
            Some(if family == "bg-conic" { format!("from {angle}") } else { angle })
        }
        Some(ValueAst::Named(name)) => {
            return Err(UtilityError::new(
                UtilityErrorKind::InvalidValue,
                error_family,
                Some(name),
            ));
        }
        Some(ValueAst::Arbitrary { content, .. })
        | Some(ValueAst::TypedArbitrary { content, .. }) => {
            if negative {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    error_family,
                    Some(content),
                ));
            }
            Some(safe_arbitrary(content, error_family)?)
        }
        Some(ValueAst::CustomProperty { name, .. }) => {
            if negative {
                return Err(UtilityError::new(
                    UtilityErrorKind::UnsupportedNegative,
                    error_family,
                    Some(name),
                ));
            }
            Some(custom_property_reference(name))
        }
        Some(ValueAst::Fraction { .. }) => {
            return Err(UtilityError::new(UtilityErrorKind::InvalidValue, error_family, None));
        }
    };
    if negative && prelude.is_none() {
        return Err(UtilityError::new(UtilityErrorKind::UnsupportedNegative, error_family, None));
    }
    let stops = "var(--tw-gradient-stops)";
    Ok(match prelude {
        Some(prelude) if !prelude.is_empty() => format!("{function}({prelude}, {stops})"),
        _ => format!("{function}({stops})"),
    })
}

pub(super) fn gradient_stop_position(
    value: ValueAst<'_>,
    family: &str,
) -> Result<Option<String>, UtilityError> {
    let candidate = match value {
        ValueAst::Named(name) => Some(name.to_owned()),
        ValueAst::Arbitrary { content, .. } => Some(safe_arbitrary(content, family)?),
        ValueAst::TypedArbitrary { hint: "length" | "percentage", content, .. } => {
            Some(safe_arbitrary(content, family)?)
        }
        ValueAst::CustomProperty { hint: Some("length" | "percentage"), name, .. } => {
            Some(custom_property_reference(name))
        }
        _ => None,
    };
    let Some(candidate) = candidate else { return Ok(None) };
    let percentage = candidate
        .strip_suffix('%')
        .and_then(|numeric| numeric.parse::<f64>().ok())
        .is_some_and(|numeric| numeric.is_finite());
    // A malformed var() cannot be interpreted as a length *or* a stop color.
    // In particular, do not let the generic CSS function check accept a second
    // function (or other trailing tokens) after the reference.
    if candidate.get(..4).is_some_and(|head| head.eq_ignore_ascii_case("var(")) {
        if !is_complete_var_reference(&candidate) {
            return Err(UtilityError::new(
                UtilityErrorKind::InvalidValue,
                family,
                Some(&candidate),
            ));
        }
        return Ok(Some(candidate));
    }
    Ok((percentage || valid_length_value(&candidate, true)).then_some(candidate))
}

fn is_complete_var_reference(value: &str) -> bool {
    let mut input = cssparser::ParserInput::new(value);
    cssparser::Parser::new(&mut input)
        .parse_entirely(|parser| {
            parser.expect_function_matching("var")?;
            parser.parse_nested_block(|body| {
                let name = body.expect_ident()?;
                if !name.starts_with("--") || name.len() <= 2 {
                    return Err(body.new_custom_error::<_, ()>(()));
                }
                if !body.is_exhausted() {
                    body.expect_comma()?;
                    // A var() fallback is an arbitrary CSS token sequence. The
                    // fragment check has already validated its delimiter balance.
                    while !body.is_exhausted() {
                        body.next()?;
                    }
                }
                Ok(())
            })
        })
        .is_ok()
}

pub(super) fn border_style_value(value: ValueAst<'_>) -> Option<&'static str> {
    let ValueAst::Named(name) = value else { return None };
    match name {
        "solid" | "dashed" | "dotted" | "double" | "hidden" | "none" => Some(match name {
            "solid" => "solid",
            "dashed" => "dashed",
            "dotted" => "dotted",
            "double" => "double",
            "hidden" => "hidden",
            "none" => "none",
            _ => unreachable!(),
        }),
        _ => None,
    }
}

pub(super) fn border_value_is_width(value: ValueAst<'_>) -> bool {
    match value {
        ValueAst::Named(name) => name == "DEFAULT" || name.parse::<u16>().is_ok(),
        ValueAst::Arbitrary { content, .. } => {
            matches!(content, "thin" | "medium" | "thick") || valid_length_value(content, true)
        }
        ValueAst::TypedArbitrary { hint, content, .. } => match hint {
            "length" => true,
            "color" => false,
            _ => valid_length_value(content, true),
        },
        ValueAst::CustomProperty { hint, .. } => hint != Some("color"),
        ValueAst::Fraction { .. } => false,
    }
}

pub(super) fn divide_color_is_width(decoded: &str) -> bool {
    let content = decoded.trim_matches([' ', '\t', '\n', '\r', '\u{000c}']);
    // A color may come from a custom property. Reject known lengths and math,
    // but preserve the original color semantics of var() and its shorthand.
    if content.get(..4).is_some_and(|prefix| prefix.eq_ignore_ascii_case("var(")) {
        return false;
    }
    ["thin", "medium", "thick"].iter().any(|keyword| content.eq_ignore_ascii_case(keyword))
        || valid_length_value(content, false)
}

pub(super) fn border_side_declarations(
    edge: SpacingEdge,
    component: &str,
    value: &str,
    important: bool,
) -> Vec<CssDeclaration> {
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
    sides
        .iter()
        .map(|side| {
            let property = if side.is_empty() {
                format!("border-{component}")
            } else {
                format!("border-{side}-{component}")
            };
            CssDeclaration::new(property, value).with_important(important)
        })
        .collect()
}

pub(super) fn radius_declarations(
    edge: SpacingEdge,
    value: String,
    important: bool,
) -> Vec<CssDeclaration> {
    let properties = match edge {
        SpacingEdge::All => vec!["border-radius"],
        SpacingEdge::X => vec![
            "border-top-left-radius",
            "border-top-right-radius",
            "border-bottom-left-radius",
            "border-bottom-right-radius",
        ],
        SpacingEdge::Y => vec![
            "border-top-left-radius",
            "border-top-right-radius",
            "border-bottom-left-radius",
            "border-bottom-right-radius",
        ],
        SpacingEdge::Top => vec!["border-top-left-radius", "border-top-right-radius"],
        SpacingEdge::Right => vec!["border-top-right-radius", "border-bottom-right-radius"],
        SpacingEdge::Bottom => vec!["border-bottom-left-radius", "border-bottom-right-radius"],
        SpacingEdge::Left => vec!["border-top-left-radius", "border-bottom-left-radius"],
        SpacingEdge::Start => vec!["border-start-start-radius", "border-end-start-radius"],
        SpacingEdge::End => vec!["border-start-end-radius", "border-end-end-radius"],
    };
    properties
        .into_iter()
        .map(|property| CssDeclaration::new(property, value.clone()).with_important(important))
        .collect()
}

/// Escapes a candidate as a CSS class selector.
///
/// Serialization follows the CSS Syntax identifier rules (the same algorithm
/// as `CSS.escape`): a leading digit becomes a hexadecimal code-point escape,
/// a lone leading `-` is backslash-escaped, a digit after a leading `-` is
/// code-point escaped, NULL becomes the replacement character, other control
/// characters become code-point escapes, ASCII punctuation is
/// backslash-escaped, and every other character (including non-ASCII) is
/// emitted literally.
#[must_use]
pub fn escape_class_selector(candidate: &str) -> String {
    let mut selector = String::from(".");
    let mut chars = candidate.chars().peekable();
    let mut index = 0usize;
    while let Some(character) = chars.next() {
        if character == '\0' {
            selector.push(char::REPLACEMENT_CHARACTER);
        } else if (index == 0 && character.is_ascii_digit())
            || (index == 1 && character.is_ascii_digit() && candidate.starts_with('-'))
        {
            push_code_point_escape(&mut selector, character);
        } else if index == 0 && character == '-' && chars.peek().is_none() {
            selector.push_str("\\-");
        } else if character.is_alphanumeric()
            || character == '-'
            || character == '_'
            || !character.is_ascii()
        {
            selector.push(character);
        } else if character.is_ascii_control() {
            push_code_point_escape(&mut selector, character);
        } else {
            selector.push('\\');
            selector.push(character);
        }
        index += 1;
    }
    selector
}

fn push_code_point_escape(selector: &mut String, character: char) {
    selector.push('\\');
    selector.push_str(&format!("{:x} ", character as u32));
}

pub(super) fn functional_bare_default(family: &str) -> Option<&'static str> {
    match family {
        "grow" | "shrink" => Some("1"),
        "mask-repeat" => Some("repeat"),
        "text-wrap" => Some("wrap"),
        _ => None,
    }
}
