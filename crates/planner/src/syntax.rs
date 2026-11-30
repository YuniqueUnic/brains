//! Markdown destination tokens retain spelling that differs from their decoded URL.
use brains_format::{
    markdown::{Markdown, SpanKind},
    split_frontmatter,
};
use std::ops::Range;

pub(crate) fn destinations(text: &str, mut visit: impl FnMut(&str, Option<Range<usize>>, usize)) {
    let (_, body) = split_frontmatter(text);
    let offset = text.len() - body.len();
    for span in Markdown::parse(body).spans {
        if let SpanKind::Link {
            destination,
            destination_range,
        }
        | SpanKind::Image {
            destination,
            destination_range,
        } = span.kind
        {
            visit(
                &destination,
                destination_range.map(|r| offset + r.start..offset + r.end),
                offset + span.range.start,
            );
        }
    }
}

pub(crate) fn uri_scheme(raw: &str) -> bool {
    raw.split_once(':').is_some_and(|(s, _)| {
        s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
    })
}

/// Locate the source spelling of the first decoded '#', including its escape or entity.
pub(crate) fn fragment<'a>(raw: &'a str, decoded: &str) -> Option<&'a str> {
    if !decoded.contains('#') {
        return Some("");
    }
    let bytes = raw.as_bytes();
    let mut start = 0;
    while start < bytes.len() {
        match bytes[start] {
            b'\\' if bytes.get(start + 1).is_some_and(u8::is_ascii_punctuation) => {
                if bytes[start + 1] == b'#' {
                    return Some(&raw[start..]);
                }
                start += 2;
                continue;
            }
            b'#' => return Some(&raw[start..]),
            b'&' if raw[start..].starts_with("&num;") => return Some(&raw[start..]),
            b'&' if raw[start..].starts_with("&#") => {
                let token = &raw[start + 2..];
                let (digits, radix, max) = if let Some(s) = token.strip_prefix(['x', 'X']) {
                    (s, 16, 6)
                } else {
                    (token, 10, 7)
                };
                if let Some((number, _)) = digits.split_once(';')
                    && number.len() <= max
                    && !number.is_empty()
                    && number.bytes().all(|c| {
                        if radix == 16 {
                            c.is_ascii_hexdigit()
                        } else {
                            c.is_ascii_digit()
                        }
                    })
                {
                    if u32::from_str_radix(number, radix).ok() == Some(35) {
                        return Some(&raw[start..]);
                    }
                    start += 2 + usize::from(radix == 16) + number.len() + 1;
                    continue;
                }
            }
            _ => {}
        }
        start += 1;
    }
    None
}

pub(crate) fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.bytes().enumerate().filter_map(|(i, ch)| {
            (ch == b'\n' || ch == b'\r' && text.as_bytes().get(i + 1) != Some(&b'\n'))
                .then_some(i + 1)
        }))
        .collect()
}
