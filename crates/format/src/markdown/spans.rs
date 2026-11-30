//! Parser events with byte offsets into the original Markdown body.

use std::{borrow::Cow, ops::Range};

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};

#[derive(Debug)]
pub struct MarkdownSpan<'a> {
    pub range: Range<usize>,
    pub kind: SpanKind<'a>,
}

#[derive(Debug)]
pub enum SpanKind<'a> {
    Text {
        value: Cow<'a, str>,
        starts_line: bool,
    },
    Heading(u8),
    Code,
    CodeBlock,
    Footnote(Cow<'a, str>),
    /// The decoded destination retains its fragment. A reference-style link
    /// points to its definition's destination, shared by all its uses.
    Link {
        destination: Cow<'a, str>,
        destination_range: Option<Range<usize>>,
    },
    /// Image destinations use the same byte ranges, including reference definitions.
    Image {
        destination: Cow<'a, str>,
        destination_range: Option<Range<usize>>,
    },
}

struct OpenLink<'a> {
    kind: LinkType,
    destination: Cow<'a, str>,
    definition: Option<Range<usize>>,
    label_end: usize,
}

/// A single CommonMark parse shared by the index, checker and link editors.
pub struct Markdown<'a> {
    pub source: &'a str,
    pub spans: Vec<MarkdownSpan<'a>>,
    pub headings: std::collections::BTreeSet<String>,
}

impl<'a> Markdown<'a> {
    pub fn parse(source: &'a str) -> Self {
        // Brains footnotes can be backed by frontmatter sources instead of
        // Markdown definitions. This option also emits those references.
        let options =
            Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_OLD_FOOTNOTES;
        let mut events = Parser::new_ext(source, options).into_offset_iter();
        let mut spans = Vec::new();
        let mut headings = super::headings::HeadingCollector::default();
        let mut links: Vec<OpenLink> = Vec::new();
        let mut in_code_block = false;
        let mut line_start = true;
        let mut quote_depth = 0;
        while let Some((event, range)) = events.next() {
            headings.observe(&event);
            if let Some(link) = links.last_mut()
                && !matches!(event, Event::End(TagEnd::Link | TagEnd::Image))
            {
                link.label_end = range.end;
            }
            let kind = match event {
                Event::Start(Tag::CodeBlock(_)) => {
                    in_code_block = true;
                    SpanKind::CodeBlock
                }
                Event::End(TagEnd::CodeBlock) => {
                    in_code_block = false;
                    continue;
                }
                Event::Start(Tag::BlockQuote(_)) => {
                    quote_depth += 1;
                    continue;
                }
                Event::End(TagEnd::BlockQuote(_)) => {
                    quote_depth -= 1;
                    continue;
                }
                Event::Start(Tag::Paragraph | Tag::Item | Tag::TableCell)
                | Event::SoftBreak
                | Event::HardBreak => {
                    line_start = true;
                    continue;
                }
                Event::Text(text) if !in_code_block => {
                    let starts_line = line_start;
                    if !text.trim().is_empty() {
                        line_start = false;
                    }
                    SpanKind::Text {
                        value: text.into(),
                        starts_line,
                    }
                }
                Event::Code(_) => {
                    line_start = false;
                    SpanKind::Code
                }
                Event::Start(Tag::Heading { level, .. }) => {
                    line_start = true;
                    SpanKind::Heading(level as u8)
                }
                Event::FootnoteReference(id) => {
                    line_start = false;
                    SpanKind::Footnote(id.into())
                }
                Event::Start(
                    Tag::Link {
                        link_type,
                        dest_url,
                        id,
                        ..
                    }
                    | Tag::Image {
                        link_type,
                        dest_url,
                        id,
                        ..
                    },
                ) => {
                    links.push(OpenLink {
                        kind: link_type,
                        destination: dest_url.into(),
                        definition: events
                            .reference_definitions()
                            .get(&id)
                            .map(|d| d.span.clone()),
                        label_end: range.start + 1,
                    });
                    continue;
                }
                Event::End(end @ (TagEnd::Link | TagEnd::Image)) => {
                    let link = links.pop().expect("balanced Markdown link events");
                    let destination_range =
                        match link.kind {
                            LinkType::Inline => source[link.label_end..range.end]
                                .find("](")
                                .and_then(|offset| {
                                    destination_bytes(
                                        source,
                                        link.label_end + offset + 2..range.end,
                                        quote_depth,
                                    )
                                }),
                            LinkType::Autolink | LinkType::Email => {
                                Some(range.start + 1..range.end - 1)
                            }
                            _ => link.definition.and_then(|definition| {
                                let label = &source[definition.clone()];
                                let end = label
                                    .match_indices("]:")
                                    .find(|(at, _)| {
                                        label[..*at]
                                            .bytes()
                                            .rev()
                                            .take_while(|&b| b == b'\\')
                                            .count()
                                            % 2
                                            == 0
                                    })?
                                    .0;
                                let before = &source[..definition.start];
                                let prefix = before.rsplit(['\r', '\n']).next().unwrap_or_default();
                                let depth = prefix.bytes().filter(|b| *b == b'>').count();
                                destination_bytes(
                                    source,
                                    definition.start + end + 2..definition.end,
                                    depth,
                                )
                            }),
                        };
                    if let Some(parent) = links.last_mut() {
                        parent.label_end = range.end;
                    }
                    if end == TagEnd::Image {
                        SpanKind::Image {
                            destination: link.destination,
                            destination_range,
                        }
                    } else {
                        SpanKind::Link {
                            destination: link.destination,
                            destination_range,
                        }
                    }
                }
                _ => continue,
            };
            spans.push(MarkdownSpan { range, kind });
        }
        Self {
            source,
            spans,
            headings: headings.finish(),
        }
    }
}

/// pulldown-cmark supplies the enclosing syntax range and decoded target.
/// Locate only its original destination token, retaining escapes for edits.
fn destination_bytes(
    source: &str,
    range: Range<usize>,
    quote_depth: usize,
) -> Option<Range<usize>> {
    let bytes = source.as_bytes();
    let mut pos = range.start;
    // A continued destination can start on a new line inside nested
    // blockquotes. The container prefixes are outside the destination.
    let mut remaining_quotes = 0;
    while pos < range.end {
        match bytes[pos] {
            b'\r' | b'\n' => remaining_quotes = quote_depth,
            b'>' if remaining_quotes > 0 => remaining_quotes -= 1,
            b' ' | b'\t' => {}
            _ => break,
        }
        pos += 1;
    }
    let angled = bytes.get(pos) == Some(&b'<');
    let start = pos + usize::from(angled);
    pos = start;
    let mut depth = 0;
    while pos < range.end {
        match bytes[pos] {
            b'\\' if bytes.get(pos + 1).is_some_and(u8::is_ascii_punctuation) => pos += 2,
            b'>' if angled => return Some(start..pos),
            b'(' if !angled => {
                depth += 1;
                pos += 1;
            }
            b')' if !angled && depth > 0 => {
                depth -= 1;
                pos += 1;
            }
            b if !angled && (b == b')' || b.is_ascii_whitespace() || b == 0x0b) => break,
            _ => pos += 1,
        }
    }
    (!angled).then_some(start..pos)
}
