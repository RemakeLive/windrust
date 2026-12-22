//! WHATWG HTML attribute character references, with source mapping for extraction.

use std::{borrow::Cow, ops::Range};

use web_atoms::{C1_REPLACEMENTS, NAMED_ENTITIES};

/// A decoded class attribute and its mapping back to the original attribute bytes.
pub struct DecodedHtmlAttribute<'a> {
    text: Cow<'a, str>,
    replacements: Vec<Replacement>,
}

struct Replacement {
    decoded: Range<usize>,
    source: Range<usize>,
}

impl DecodedHtmlAttribute<'_> {
    /// Returns the decoded text, borrowing the input when no reference changed it.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Converts a decoded byte range to an exact source range, if both boundaries
    /// are representable. Splitting the expansion of one reference returns `None`.
    #[must_use]
    pub fn source_range(&self, decoded: Range<usize>) -> Option<Range<usize>> {
        self.text.get(decoded.clone())?;
        Some(self.source_offset(decoded.start)?..self.source_offset(decoded.end)?)
    }

    fn source_offset(&self, decoded: usize) -> Option<usize> {
        let index =
            self.replacements.partition_point(|replacement| replacement.decoded.end <= decoded);
        if self
            .replacements
            .get(index)
            .is_some_and(|replacement| replacement.decoded.start < decoded)
        {
            return None;
        }
        Some(index.checked_sub(1).map_or(decoded, |previous| {
            let previous = &self.replacements[previous];
            previous.source.end + (decoded - previous.decoded.end)
        }))
    }
}

/// Expands HTML character references with the WHATWG attribute-value rules, without
/// reparsing expansions as markup. Ranges remain relative to the original value.
#[must_use]
pub fn decode_html_attribute(source: &str) -> DecodedHtmlAttribute<'_> {
    let mut output = None;
    let mut replacements = Vec::new();
    let mut cursor = 0;
    let mut copied = 0;
    while let Some(relative) = source[cursor..].find('&') {
        let start = cursor + relative;
        let suffix = &source[start + 1..];
        if let Some((consumed, first, second)) = reference(suffix) {
            let target = output.get_or_insert_with(|| String::with_capacity(source.len()));
            target.push_str(&source[copied..start]);
            let decoded_start = target.len();
            target.push(first);
            if let Some(second) = second {
                target.push(second);
            }
            let end = start + 1 + consumed;
            replacements
                .push(Replacement { decoded: decoded_start..target.len(), source: start..end });
            cursor = end;
            copied = end;
        } else {
            cursor = start + 1;
        }
    }
    let text = if let Some(mut output) = output {
        output.push_str(&source[copied..]);
        Cow::Owned(output)
    } else {
        Cow::Borrowed(source)
    };
    DecodedHtmlAttribute { text, replacements }
}

fn reference(input: &str) -> Option<(usize, char, Option<char>)> {
    if let Some(numeric) = input.strip_prefix('#') {
        return numeric_reference(numeric).map(|(length, value)| (length + 1, value, None));
    }

    let mut matched = None;
    // The generated map includes every proper prefix of every name, so a
    // nonmember stops the longest-match lookup immediately.
    for (index, byte) in input.bytes().enumerate() {
        if !byte.is_ascii_alphanumeric() && byte != b';' {
            break;
        }
        let length = index + 1;
        let Some(&(first, second)) = NAMED_ENTITIES.get(&input[..length]) else { break };
        if first != 0 {
            matched = Some((length, first, second));
        }
        if byte == b';' {
            break;
        }
    }

    let (length, first, second) = matched?;
    if input.as_bytes()[length - 1] != b';'
        && input
            .as_bytes()
            .get(length)
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'=')
    {
        return None;
    }
    Some((length, char::from_u32(first)?, (second != 0).then(|| char::from_u32(second)).flatten()))
}

fn numeric_reference(input: &str) -> Option<(usize, char)> {
    let (radix, prefix) = if input.starts_with(['x', 'X']) { (16_u32, 1) } else { (10, 0) };
    let mut length = prefix;
    let mut codepoint = 0_u32;
    for byte in input.as_bytes()[prefix..].iter().copied() {
        let Some(digit) = char::from(byte).to_digit(radix) else { break };
        codepoint = codepoint.saturating_mul(radix).saturating_add(digit);
        length += 1;
    }
    if length == prefix {
        return None;
    }
    if input.as_bytes().get(length) == Some(&b';') {
        length += 1;
    }
    let value = match codepoint {
        0 => char::REPLACEMENT_CHARACTER,
        0x80..=0x9f => C1_REPLACEMENTS[(codepoint - 0x80) as usize]
            .or_else(|| char::from_u32(codepoint))
            .unwrap_or(char::REPLACEMENT_CHARACTER),
        _ => char::from_u32(codepoint).unwrap_or(char::REPLACEMENT_CHARACTER),
    };
    Some((length, value))
}

#[cfg(test)]
mod tests {
    use super::decode_html_attribute;

    #[test]
    fn maps_entity_expansions_to_complete_original_source_ranges() {
        let input = "p&#45;4&Tab;hover&colon;bg-red-500 &fjlig; &NotEqualTilde;";
        let decoded = decode_html_attribute(input);
        assert_eq!(decoded.text(), "p-4\thover:bg-red-500 fj ≂\u{338}");
        assert_eq!(decoded.source_range(0..3).map(|span| &input[span]), Some("p&#45;4"));
        assert_eq!(
            decoded.source_range(4..20).map(|span| &input[span]),
            Some("hover&colon;bg-red-500")
        );
        let fj = decoded.text().find("fj").unwrap();
        assert!(decoded.source_range(fj..fj + 1).is_none());
        assert_eq!(decoded.source_range(fj..fj + 2).map(|span| &input[span]), Some("&fjlig;"));
    }

    #[test]
    fn preserves_ambiguous_names_and_handles_numeric_recovery() {
        for (input, expected) in [
            ("&ampx=&amp= &amp &amp;", "&ampx=&amp= & &"),
            ("&#x80 &#0; &#xD800; &#9999999999999;", "€ � � �"),
            ("&notin; &notit; &amp;colon;", "∉ &notit; &colon;"),
        ] {
            assert_eq!(decode_html_attribute(input).text(), expected);
        }
    }
}
