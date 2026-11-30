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

/// Metadata links are rendered as links but their YAML source is never rewritten.
/// An escaped scalar or alias without a literal spelling points to the links field.
pub(crate) fn metadata_links(text: &str, mut visit: impl FnMut(&str, usize)) {
    let (Some(yaml), _) = split_frontmatter(text) else {
        return;
    };
    let offset = yaml.as_ptr() as usize - text.as_ptr() as usize;
    let links = brains_format::frontmatter::parse(yaml).links;
    let field = yaml
        .split_inclusive('\n')
        .scan(0usize, |at, line| {
            let start = *at;
            *at += line.len();
            Some((start, line))
        })
        .find(|(_, line)| {
            line.split_once(':')
                .is_some_and(|(key, _)| key.trim().trim_matches(['\'', '"']) == "links")
        })
        .map_or(0, |(at, _)| at);
    for target in links {
        let start = yaml[field..].find(&target).map_or(field, |at| field + at);
        visit(&target, offset + start);
    }
}

pub(crate) fn readable_links(text: &str, mut visit: impl FnMut(&str, usize)) {
    destinations(text, |url, range, at| {
        visit(url, range.map_or(at, |r| r.start))
    });
    metadata_links(text, visit);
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
