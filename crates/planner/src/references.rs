//! Read real Markdown destinations in a pinned note, including images and reference definitions.
use crate::{Content, Plan, Rewrite, Snapshot, syntax};
use brains_domain::{DomainResult, VaultPath};
use brains_format::markdown::{LinkKind, has_uri_scheme, resolve_target};
use std::collections::{BTreeMap, BTreeSet};

fn stem(path: &str) -> &str {
    path.rsplit_once('.')
        .filter(|(_, ext)| !ext.is_empty() && ext.bytes().all(|c| c.is_ascii_alphanumeric()))
        .map_or(path, |(s, _)| s)
}

// The Web reader also resolves percent-encoded paths, vault-root fallbacks and unique short names.
// A link that the reader can open must be considered before allowing its target to be deleted.
fn reader_target<'a>(files: &BTreeSet<&'a str>, source: &VaultPath, url: &str) -> Option<&'a str> {
    let raw = url.split('#').next()?.trim();
    if raw.is_empty() || has_uri_scheme(raw) || raw.starts_with("//") {
        return None;
    }
    let decoded = percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .ok()?;
    let explicit = decoded.starts_with("./") || decoded.starts_with("../");
    let local = resolve_target(source, &decoded).filter(|r| r.kind == LinkKind::Internal);
    if let Some(target) = local.as_ref().and_then(|r| files.get(r.target.as_str())) {
        return Some(*target);
    }
    let root = resolve_target(source, &format!("/{}", decoded.trim_start_matches('/')))
        .filter(|r| r.kind == LinkKind::Internal);
    if !explicit && let Some(target) = root.as_ref().and_then(|r| files.get(r.target.as_str())) {
        return Some(*target);
    }
    if stem(&decoded) == decoded
        && let Some(local) = local
    {
        let mut matches = files
            .iter()
            .copied()
            .filter(|path| stem(path) == local.target);
        if let Some(first) = matches.next() {
            return matches.next().is_none().then_some(first);
        }
    }
    if explicit {
        return None;
    }
    let name = stem(&decoded);
    let suffix = format!("/{name}");
    let mut matches = files
        .iter()
        .copied()
        .filter(|p| stem(p) == name || stem(p).ends_with(&suffix));
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

pub fn referrers(
    files: &[Snapshot],
    target: &str,
) -> DomainResult<BTreeMap<String, BTreeSet<usize>>> {
    let present: BTreeSet<_> = files
        .iter()
        .filter(|f| f.content != Content::Trashed)
        .map(|f| f.path.as_str())
        .collect();
    let mut found = BTreeMap::<String, BTreeSet<usize>>::new();
    for file in files {
        let Content::Markdown { text } = &file.content else {
            continue;
        };
        if file.path == target {
            continue;
        }
        let path = VaultPath::new(&file.path)?;
        let starts = syntax::line_starts(text);
        syntax::destinations(text, |url, range, at| {
            if reader_target(&present, &path, url) == Some(target) {
                let line = starts.partition_point(|s| *s <= range.as_ref().map_or(at, |r| r.start));
                found.entry(file.path.clone()).or_default().insert(line);
            }
        });
    }
    Ok(found)
}

impl Plan {
    /// An edited note waits for each move whose old target it references.
    pub fn dependencies<'a>(
        &'a self,
        rewrite: &Rewrite,
        original: &str,
    ) -> DomainResult<BTreeSet<&'a str>> {
        let source = VaultPath::new(self.input(rewrite)?.0)?;
        let sources: BTreeSet<_> = self.moves().iter().map(|m| m.source.as_str()).collect();
        let ranges: BTreeSet<_> = rewrite.edits.iter().map(|e| (e.start, e.end)).collect();
        let mut dependencies = BTreeSet::new();
        if let Some(&moved_note) = sources.get(source.as_str()) {
            dependencies.insert(moved_note);
        }
        syntax::destinations(original, |url, range, _| {
            if range.is_some_and(|r| ranges.contains(&(r.start, r.end)))
                && let Some(link) = resolve_target(&source, url)
                && link.kind == LinkKind::Internal
                && let Some(&moved_target) = sources.get(link.target.as_str())
            {
                dependencies.insert(moved_target);
            }
        });
        Ok(dependencies)
    }
}
