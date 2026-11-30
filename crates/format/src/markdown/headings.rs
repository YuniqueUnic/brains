//! GitHub-style anchors for rendered ATX and Setext Markdown headings.
use pulldown_cmark::{Event, Tag, TagEnd};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct HeadingCollector {
    text: Option<String>,
    slugs: HeadingSlugs,
}
impl HeadingCollector {
    pub(super) fn observe(&mut self, event: &Event<'_>) {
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
                self.slugs.add(&text);
            }
            _ => {}
        }
    }
    pub(super) fn finish(self) -> BTreeSet<String> {
        self.slugs.used
    }
}

#[derive(Default)]
pub struct HeadingSlugs {
    used: BTreeSet<String>,
}
impl HeadingSlugs {
    pub fn add(&mut self, text: &str) -> String {
        let base: String = text
            .trim()
            .to_lowercase()
            .chars()
            .filter_map(|c| match c {
                ' ' => Some('-'),
                '-' | '_' => Some(c),
                c if c.is_alphanumeric() || unicode_normalization::char::is_combining_mark(c) => {
                    Some(c)
                }
                _ => None,
            })
            .collect();
        let mut id = base.clone();
        let mut n = 1;
        while !self.used.insert(id.clone()) {
            id = format!("{base}-{n}");
            n += 1;
        }
        id
    }
}
