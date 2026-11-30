//! Resolve the reader's exact paths, root fallbacks, percent escapes and unique short names.
use super::{LinkKind, Markdown, SpanKind, has_uri_scheme, resolve_target};
use brains_domain::VaultPath;
use std::collections::BTreeSet;

pub fn reference_stem(path: &str) -> &str {
    path.rsplit_once('.')
        .filter(|(_, ext)| !ext.is_empty() && ext.bytes().all(|c| c.is_ascii_alphanumeric()))
        .map_or(path, |(s, _)| s)
}

// The Web reader also resolves percent-encoded paths, vault-root fallbacks and unique short names.
// A link that the reader can open must be considered before allowing its target to be deleted.
pub fn reader_target<'a, P: Ord + std::borrow::Borrow<str> + AsRef<str>>(
    files: &'a BTreeSet<P>,
    source: &VaultPath,
    url: &str,
) -> Option<&'a str> {
    let raw = url.split('#').next()?.trim();
    if raw.is_empty() || has_uri_scheme(raw) || raw.starts_with("//") {
        return None;
    }
    let bytes = raw.as_bytes();
    if bytes.iter().enumerate().any(|(i, b)| {
        *b == b'%'
            && !bytes
                .get(i + 1..i + 3)
                .is_some_and(|s| s.iter().all(u8::is_ascii_hexdigit))
    }) {
        return None;
    }
    let decoded = percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .ok()?;
    let explicit = decoded.starts_with("./") || decoded.starts_with("../");
    let local = resolve_target(source, &decoded).filter(|r| r.kind == LinkKind::Internal);
    if let Some(target) = local.as_ref().and_then(|r| files.get(r.target.as_str())) {
        return Some(target.as_ref());
    }
    let root = resolve_target(source, &format!("/{}", decoded.trim_start_matches('/')))
        .filter(|r| r.kind == LinkKind::Internal);
    if !explicit && let Some(target) = root.as_ref().and_then(|r| files.get(r.target.as_str())) {
        return Some(target.as_ref());
    }
    if reference_stem(&decoded) == decoded
        && let Some(local) = local
    {
        let mut matches = files
            .iter()
            .map(AsRef::as_ref)
            .filter(|path| reference_stem(path) == local.target);
        if let Some(first) = matches.next() {
            return matches.next().is_none().then_some(first);
        }
    }
    if explicit {
        return None;
    }
    let name = reference_stem(&decoded);
    let suffix = format!("/{name}");
    let mut matches = files
        .iter()
        .map(AsRef::as_ref)
        .filter(|p| reference_stem(p) == name || reference_stem(p).ends_with(&suffix));
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

#[derive(Clone, Debug)]
pub struct DocumentLink {
    pub target: String,
    pub kind: LinkKind,
    pub fragment: Option<String>,
}
impl Markdown<'_> {
    /// Include same-note anchors and the reference styles the Web reader can open.
    pub fn document_links(
        &self,
        source: &VaultPath,
        files: &BTreeSet<&str>,
        metadata: &[String],
    ) -> Vec<DocumentLink> {
        self.spans
            .iter()
            .filter_map(|span| match &span.kind {
                SpanKind::Link { destination, .. } | SpanKind::Image { destination, .. } => {
                    Some(destination.as_ref())
                }
                _ => None,
            })
            .chain(metadata.iter().map(String::as_str))
            .filter_map(|url| DocumentLink::resolve(source, files, url.trim()))
            .collect()
    }
}
impl DocumentLink {
    fn resolve(source: &VaultPath, files: &BTreeSet<&str>, url: &str) -> Option<Self> {
        let fragment = url
            .split_once('#')
            .map(|(_, f)| f.to_owned())
            .filter(|f| !f.is_empty());
        if url.starts_with('#') {
            return Some(Self {
                target: source.to_string(),
                kind: LinkKind::Internal,
                fragment,
            });
        }
        let resolved = resolve_target(source, url)?;
        let target = if resolved.kind == LinkKind::Internal {
            reader_target(files, source, url)
                .map(str::to_owned)
                .unwrap_or(resolved.target)
        } else {
            resolved.target
        };
        Some(Self {
            target,
            fragment: (resolved.kind == LinkKind::Internal)
                .then_some(fragment)
                .flatten(),
            kind: resolved.kind,
        })
    }

    pub fn anchor_valid(&self, headings: &BTreeSet<String>) -> Option<bool> {
        let raw = self.fragment.as_deref()?;
        Some(has_anchor(headings, raw))
    }
}

pub fn has_anchor(headings: &BTreeSet<String>, raw: &str) -> bool {
    percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .is_ok_and(|decoded| headings.contains(decoded.as_ref()))
}
