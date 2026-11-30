//! Read real Markdown destinations in a pinned note, including images and reference definitions.
use crate::{Content, Plan, Rewrite, Snapshot, syntax};
use brains_domain::{DomainResult, VaultPath};
use brains_format::markdown::{LinkKind, reader_target, resolve_target};
use std::collections::{BTreeMap, BTreeSet};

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
        syntax::readable_links(text, |url, at| {
            if reader_target(&present, &path, url) == Some(target) {
                let line = starts.partition_point(|s| *s <= at);
                found.entry(file.path.clone()).or_default().insert(line);
            }
        });
    }
    Ok(found)
}

pub type Backlinks = BTreeMap<String, BTreeSet<usize>>;

/// Connect each reviewed Markdown destination at the new location to its source spelling.
/// Offsets disambiguate repeated destinations; a unique spelling survives later prose edits.
#[derive(Default)]
pub struct ReviewedLinks {
    at: BTreeMap<usize, (String, String)>,
    spellings: BTreeMap<String, BTreeSet<String>>,
    originals: BTreeSet<String>,
    metadata: BTreeSet<String>,
}

impl ReviewedLinks {
    pub fn between(before: &str, after: &str) -> DomainResult<Self> {
        let destinations = |text: &str| {
            let mut urls = Vec::new();
            syntax::destinations(text, |url, range, at| {
                urls.push((range.map_or(at, |r| r.start), url.to_owned()));
            });
            urls
        };
        let old = destinations(before);
        let new = destinations(after);
        if old.len() != new.len() {
            return Err(crate::invalid(
                "reviewed rewrite changed the number of Markdown destinations",
            ));
        }
        let mut links = Self::default();
        syntax::metadata_links(before, |url, _| {
            links.metadata.insert(url.into());
        });
        for ((_, previous), (at, current)) in old.into_iter().zip(new) {
            links.originals.insert(previous.clone());
            links
                .spellings
                .entry(current.clone())
                .or_default()
                .insert(previous.clone());
            links.at.insert(at, (current, previous));
        }
        Ok(links)
    }

    fn previous<'a>(&'a self, current: &'a str, at: usize) -> Option<&'a str> {
        if let Some((known, original)) = self.at.get(&at)
            && known == current
        {
            return Some(original);
        }
        if let Some(originals) = self.spellings.get(current)
            && originals.len() == 1
        {
            return originals.first().map(String::as_str);
        }
        self.originals.contains(current).then_some(current)
    }
}

/// Check live documents against the retired namespace without guessing at ambiguous short names.
pub fn remaining_backlinks(
    files: &[Snapshot],
    moves: &[&crate::FileMove],
    reviewed: &BTreeMap<String, ReviewedLinks>,
) -> DomainResult<BTreeMap<String, Backlinks>> {
    let live: BTreeSet<_> = files
        .iter()
        .filter(|f| f.content != Content::Trashed)
        .map(|f| f.path.as_str())
        .collect();
    let mut before = live.clone();
    let mut moved = BTreeMap::new();
    let mut origins = BTreeMap::new();
    for m in moves {
        before.remove(m.target.as_str());
        before.insert(m.source.as_str());
        moved.insert(m.source.as_str(), m.target.as_str());
        origins.insert(m.target.as_str(), m.source.as_str());
    }
    let mut refs = BTreeMap::<String, Backlinks>::new();
    for file in files {
        let Content::Markdown { text } = &file.content else {
            continue;
        };
        let path = VaultPath::new(&file.path)?;
        let prior_path = VaultPath::new(
            origins
                .get(file.path.as_str())
                .copied()
                .unwrap_or(&file.path),
        )?;
        let starts = syntax::line_starts(text);
        let mut check = |url: &str, at: usize, origin: Option<&str>| {
            // A new destination introduced by a later edit belongs to the current directory.
            let (base, previous) = origin.map_or((&path, url), |old_url| (&prior_path, old_url));
            let Some(old) = reader_target(&before, base, previous) else {
                return;
            };
            let expected = moved.get(old).copied().unwrap_or(old);
            let directly_retired = moved.contains_key(old)
                && resolve_target(&path, url)
                    .is_some_and(|r| r.kind == LinkKind::Internal && r.target == old);
            if directly_retired || reader_target(&live, &path, url) != Some(expected) {
                let line = starts.partition_point(|s| *s <= at);
                refs.entry(old.into())
                    .or_default()
                    .entry(file.path.clone())
                    .or_default()
                    .insert(line);
            }
        };
        syntax::destinations(text, |url, range, at| {
            let at = range.map_or(at, |r| r.start);
            let original = reviewed
                .get(&file.path)
                .map_or(Some(url), |links| links.previous(url, at));
            check(url, at, original);
        });
        // Frontmatter links are report-only in both directions, regardless of body edits.
        syntax::metadata_links(text, |url, at| {
            let original = reviewed
                .get(&file.path)
                .is_none_or(|links| links.metadata.contains(url));
            check(url, at, original.then_some(url));
        });
    }
    Ok(refs)
}

impl Plan {
    /// An edited note waits for each move whose old target it references.
    pub fn dependencies<'a>(
        &'a self,
        rewrite: &Rewrite,
        original: &str,
    ) -> DomainResult<BTreeSet<&'a str>> {
        let source = VaultPath::new(self.input(rewrite)?.0)?;
        let targets: BTreeMap<_, _> = self
            .moves()
            .iter()
            .map(|m| (m.target.as_str(), m.source.as_str()))
            .collect();
        let mut dependencies = BTreeSet::new();
        if let Some(m) = self.moves().iter().find(|m| m.source == source.as_str()) {
            dependencies.insert(m.source.as_str());
        }
        let result = rewrite.apply(original)?;
        let mut edited = BTreeSet::new();
        let (mut old_end, mut new_end) = (0, 0);
        for e in &rewrite.edits {
            let start = new_end + e.start - old_end;
            let end = start + e.after.len();
            edited.insert((start, end));
            if e.after.starts_with('<') && e.after.ends_with('>') {
                edited.insert((start + 1, end - 1));
            }
            (old_end, new_end) = (e.end, end);
        }
        let path = VaultPath::new(&rewrite.path)?;
        syntax::destinations(&result, |url, range, _| {
            if range.is_some_and(|r| edited.contains(&(r.start, r.end)))
                && let Some(link) = resolve_target(&path, url)
                && link.kind == LinkKind::Internal
                && let Some(&moved) = targets.get(link.target.as_str())
            {
                dependencies.insert(moved);
            }
        });
        Ok(dependencies)
    }
}

/// Backlinks select indexed relationships. Literal searches cover short names, encoded
/// destinations, folded YAML, ancestor links and report-only mentions.
#[derive(serde::Serialize)]
pub struct CandidateQueries {
    pub backlinks: Vec<String>,
    pub literals: std::collections::BTreeSet<String>,
}
pub fn candidate_queries(targets: &[&str], mentions: &[&str]) -> CandidateQueries {
    let mut literals = std::collections::BTreeSet::from(["links".to_owned()]);
    let mut backlinks = Vec::new();
    if targets.len() <= 8 {
        for &path in targets {
            backlinks.push(path.to_owned());
            let file = path.rsplit('/').next().unwrap_or(path);
            let stem = brains_format::markdown::reference_stem(file);
            literals.insert(if stem.is_empty() { file } else { stem }.to_owned());
        }
        literals.extend(["%", "&", "\\"].map(str::to_owned));
    } else {
        literals.extend(["]", "\\"].map(str::to_owned));
    }
    literals.extend(
        mentions
            .iter()
            .map(|p| p.trim_end_matches('/'))
            .filter(|p| !p.is_empty())
            .map(str::to_owned),
    );
    CandidateQueries {
        backlinks,
        literals,
    }
}
