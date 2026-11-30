//! Standard Markdown link extraction via a real parser (design §6.1, §10.1):
//! relations are expressed by ordinary `[text](target)` links; code spans and
//! code blocks never contribute links. Wikilinks are intentionally not
//! indexed in P0 (design §6.1: ambiguous `[[x]]` must not be auto-resolved).

mod headings;
pub use headings::heading_ids;
mod references;
mod spans;
pub use references::{DocumentLink, has_anchor, reader_target, reference_stem};
pub use spans::{Markdown, MarkdownSpan, SpanKind};

use brains_domain::VaultPath;

fn options() -> pulldown_cmark::Options {
    use pulldown_cmark::Options;
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_OLD_FOOTNOTES
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    /// A resolved vault-internal target.
    Internal,
    /// An absolute URL with a scheme (http:, https:, mailto:, …).
    External,
    /// A relative target escaping the vault — recorded, never silently dropped.
    OutsideVault,
}

impl LinkKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Internal => "link",
            Self::External => "external",
            Self::OutsideVault => "outside",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedLink {
    /// Canonical vault path (internal) or the raw URL (external/outside).
    pub target: String,
    pub kind: LinkKind,
}

#[derive(Clone, Debug, Default)]
pub struct ParsedDocument {
    pub frontmatter: crate::frontmatter::Frontmatter,
    pub title: Option<String>,
    pub links: Vec<ResolvedLink>,
}

/// Extract and resolve standard links relative to `source_path`.
/// Relative targets may contain `../` but must resolve inside the vault.
pub fn extract_links(source_path: &VaultPath, body: &str) -> Vec<ResolvedLink> {
    Markdown::parse(body).links(source_path)
}

impl Markdown<'_> {
    pub fn links(&self, source_path: &VaultPath) -> Vec<ResolvedLink> {
        self.spans
            .iter()
            .filter_map(|span| match &span.kind {
                SpanKind::Link { destination, .. } => resolve_target(source_path, destination),
                _ => None,
            })
            .collect()
    }

    pub fn title(&self, frontmatter_title: Option<&str>) -> Option<String> {
        if let Some(title) = frontmatter_title {
            return Some(title.to_owned());
        }
        let limit = self
            .source
            .split_inclusive('\n')
            .take(200)
            .map(str::len)
            .sum::<usize>();
        self.spans.iter().find_map(|span| {
            if span.range.start >= limit || !matches!(span.kind, SpanKind::Heading(1)) {
                return None;
            }
            let prefix = self.source[..span.range.start].trim_end_matches([' ', '\t']);
            if !prefix.is_empty() && !prefix.ends_with(['\n', '\r']) {
                return None;
            }
            self.source[span.range.clone()]
                .lines()
                .next()?
                .trim()
                .strip_prefix("# ")
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_owned)
        })
    }
}

pub fn resolve_target(source_path: &VaultPath, dest: &str) -> Option<ResolvedLink> {
    let dest = dest.trim();
    if dest.is_empty() || dest.starts_with('#') {
        return None;
    }
    if has_uri_scheme(dest) || dest.starts_with("//") {
        return Some(ResolvedLink {
            target: dest.to_owned(),
            kind: LinkKind::External,
        });
    }
    // Split off a fragment; queries are meaningless on vault paths.
    let (target, _fragment) = match dest.split_once('#') {
        Some((t, f)) => (t, Some(f)),
        None => (dest, None),
    };
    // Resolve relative to the source file's directory: seed the stack with
    // the source directory segments. A target starting with `/` is
    // root-relative (OKF §6.1): it resolves from the vault root and survives
    // the note moving between directories. `../` climbs toward the root;
    // climbing past it escapes the vault and is reported.
    let mut segments: Vec<&str> = if target.starts_with('/') {
        Vec::new()
    } else {
        source_path
            .parent()
            .unwrap_or("")
            .split('/')
            .filter(|s| !s.is_empty())
            .collect()
    };
    let mut escaped = false;
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if segments.pop().is_none() {
                    escaped = true;
                }
            }
            other => segments.push(other),
        }
    }
    if escaped {
        return Some(ResolvedLink {
            target: dest.to_owned(),
            kind: LinkKind::OutsideVault,
        });
    }
    let resolved = segments.join("/");
    if resolved.is_empty() {
        return None;
    }
    match VaultPath::new(&resolved) {
        // NFC-check the resolved target: non-NFC targets stay visible as
        // outside-vault rather than corrupting the index with dup variants.
        Ok(_) => Some(ResolvedLink {
            target: resolved,
            kind: LinkKind::Internal,
        }),
        Err(_) => Some(ResolvedLink {
            target: dest.to_owned(),
            kind: LinkKind::OutsideVault,
        }),
    }
}

/// URI schemes start with an ASCII letter, followed by letters, digits, plus, minus or dot.
pub fn has_uri_scheme(dest: &str) -> bool {
    dest.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
    })
}

/// Title precedence: frontmatter `title`, else the first ATX heading in the
/// body (scanning a bounded number of lines, ignoring fenced code).
pub fn extract_title(frontmatter_title: Option<&str>, body: &str) -> Option<String> {
    Markdown::parse(body).title(frontmatter_title)
}
