//! GitHub-style anchors for rendered ATX and Setext Markdown headings.
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct HeadingCollector {
    text: Option<String>,
    slugs: HeadingSlugs,
}
impl HeadingCollector {
    pub(super) fn observe(&mut self, event: &Event<'_>) -> Option<String> {
        match event {
            Event::Start(Tag::Heading { .. }) => self.text = Some(String::new()),
            Event::Text(t) | Event::Code(t) => {
                if let Some(s) = &mut self.text {
                    s.push_str(t)
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some(s) = &mut self.text {
                    s.push(' ')
                }
            }
            Event::End(TagEnd::Heading(_)) => {
                let text = self.text.take().unwrap_or_default();
                return Some(self.slugs.add(&text));
            }
            _ => {}
        }
        None
    }
    pub(super) fn finish(self) -> BTreeSet<String> {
        self.slugs.next_suffix.into_keys().collect()
    }
}

/// Reader and checker consume the same CommonMark heading events, including HTML and math text.
pub fn heading_ids(source: &str) -> Vec<String> {
    let mut collector = HeadingCollector::default();
    Parser::new_ext(source, super::options())
        .filter_map(|event| collector.observe(&event))
        .collect()
}

#[derive(Default)]
struct HeadingSlugs {
    next_suffix: BTreeMap<String, usize>,
}
impl HeadingSlugs {
    fn add(&mut self, text: &str) -> String {
        let base: String = text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("-")
            .to_lowercase()
            .chars()
            .filter(|&c| {
                matches!(c, '-' | '_')
                    || c.is_alphanumeric()
                    || unicode_normalization::char::is_combining_mark(c)
            })
            .collect();
        if let Some(&start) = self.next_suffix.get(&base) {
            for n in start.. {
                let id = format!("{base}-{n}");
                if !self.next_suffix.contains_key(&id) {
                    self.next_suffix.insert(base, n + 1);
                    self.next_suffix.insert(id.clone(), 1);
                    return id;
                }
            }
        }
        self.next_suffix.insert(base.clone(), 1);
        base
    }
}
