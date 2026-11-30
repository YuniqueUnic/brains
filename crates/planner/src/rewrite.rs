use crate::syntax;
use crate::{Content, Inventory, Move, Redirect, digest, invalid};
use brains_domain::{DomainResult, HexId, VaultPath};
use brains_format::markdown::{LinkKind, resolve_target};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    /// UTF-8 byte offsets into the complete immutable revision.
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub before: String,
    pub after: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rewrite {
    pub path: String,
    pub base_revision: HexId,
    pub base_sha256: String,
    pub result_sha256: String,
    pub edits: Vec<Edit>,
}

impl Rewrite {
    pub(super) fn validate(&self) -> DomainResult<()> {
        for hash in [&self.base_sha256, &self.result_sha256] {
            if hash.len() != 64 || !hash.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f')) {
                return Err(invalid("invalid rewrite digest"));
            }
        }
        if self.edits.is_empty() || self.base_sha256 == self.result_sha256 {
            return Err(invalid("empty rewrite"));
        }
        let mut end = 0;
        for e in &self.edits {
            if e.line == 0
                || e.start < end
                || e.end <= e.start
                || e.end - e.start != e.before.len()
                || e.before == e.after
            {
                return Err(invalid("invalid or overlapping rewrite ranges"));
            }
            end = e.end;
        }
        Ok(())
    }

    /// Apply exactly the byte ranges the reviewer saw, to the pinned input only.
    pub fn apply(&self, source: &str) -> DomainResult<String> {
        self.validate()?;
        if digest(source.as_bytes()) != self.base_sha256 {
            return Err(invalid(format!("base content changed for {}", self.path)));
        }
        let starts = syntax::line_starts(source);
        let spans = |text: &str| {
            let mut found = BTreeSet::new();
            syntax::destinations(text, |_, range, _| {
                if let Some(range) = range {
                    found.insert((range.start, range.end));
                }
            });
            found
        };
        let original_spans = spans(source);
        if self.edits.iter().any(|e| {
            !original_spans.contains(&(e.start, e.end))
                || starts.partition_point(|s| *s <= e.start) != e.line
        }) {
            return Err(invalid(
                "edit does not identify a Markdown destination at the reviewed line",
            ));
        }
        let result = apply_edits(source, &self.edits)?;
        let result_spans = spans(&result);
        let (mut old_end, mut new_end) = (0, 0);
        for edit in &self.edits {
            let start = new_end + (edit.start - old_end);
            let end = start + edit.after.len();
            let bare = result_spans.contains(&(start, end));
            let angled = edit.after.starts_with('<')
                && edit.after.ends_with('>')
                && result_spans.contains(&(start + 1, end - 1));
            if !bare && !angled {
                return Err(invalid(
                    "reviewed change does not produce a Markdown destination",
                ));
            }
            (old_end, new_end) = (edit.end, end);
        }
        if digest(result.as_bytes()) != self.result_sha256 {
            return Err(invalid(format!(
                "result checksum mismatch for {}",
                self.path
            )));
        }
        Ok(result)
    }
}

fn apply_edits<'a>(
    original: &str,
    edits: impl IntoIterator<Item = &'a Edit>,
) -> DomainResult<String> {
    let mut result = String::with_capacity(original.len());
    let mut cursor = 0;
    for edit in edits {
        if original.get(edit.start..edit.end) != Some(edit.before.as_str()) {
            return Err(invalid("reviewed destination differs from source text"));
        }
        result.push_str(
            original
                .get(cursor..edit.start)
                .ok_or_else(|| invalid("invalid edit boundary"))?,
        );
        result.push_str(&edit.after);
        cursor = edit.end;
    }
    result.push_str(&original[cursor..]);
    Ok(result)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum WarningKind {
    Mention,
    EncodedDestination,
    UnresolvedDestination,
    UnsupportedDestination,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Warning {
    pub path: String,
    pub line: usize,
    pub kind: WarningKind,
    pub text: String,
}

fn relative(from: &VaultPath, to: &str) -> String {
    let parent = from.parent().unwrap_or("").trim_end_matches('/');
    let parents: Vec<_> = parent.split('/').filter(|p| !p.is_empty()).collect();
    let targets: Vec<_> = to.split('/').collect();
    let common = parents
        .iter()
        .zip(&targets)
        .take_while(|(a, b)| a == b)
        .count();
    let mut parts = vec![".."; parents.len() - common];
    parts.extend_from_slice(&targets[common..]);
    // A vault can contain both a file and descendants of the same logical path.
    if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    }
}

struct Destinations<'a> {
    files: &'a Inventory<'a>,
    moved: BTreeMap<&'a str, &'a str>,
    redirect: Option<&'a Redirect>,
    literals: Vec<String>,
}
impl Destinations<'_> {
    fn target<'a>(&'a self, old: &'a str) -> &'a str {
        if let Some(redir) = self.redirect
            && redir.source == old
        {
            return &redir.replacement;
        }
        self.moved.get(old).copied().unwrap_or(old)
    }
    fn relevant(&self, path: &str) -> bool {
        let stem = |s: &str| {
            s.rsplit('/')
                .next()
                .unwrap_or(s)
                .trim_end_matches(".md")
                .to_lowercase()
        };
        let name = stem(path);
        self.literals.iter().any(|p| stem(p) == name)
    }
}

struct ProposedEdit {
    edit: Edit,
    decoded: String,
    added_angles: bool,
}

struct Note<'a> {
    source: VaultPath,
    target: VaultPath,
    text: &'a str,
    starts: Vec<usize>,
    links: BTreeSet<(usize, usize)>,
    warnings: BTreeSet<Warning>,
    edits: BTreeMap<usize, ProposedEdit>,
}

impl<'a> Note<'a> {
    fn new(source: &str, target: &str, text: &'a str) -> DomainResult<Self> {
        Ok(Self {
            source: VaultPath::new(source)?,
            target: VaultPath::new(target)?,
            text,
            starts: syntax::line_starts(text),
            links: BTreeSet::new(),
            warnings: BTreeSet::new(),
            edits: BTreeMap::new(),
        })
    }
    fn line(&self, offset: usize) -> usize {
        self.starts.partition_point(|&s| s <= offset)
    }
    fn warn(&mut self, at: usize, kind: WarningKind, text: &str) {
        self.warnings.insert(Warning {
            path: self.source.to_string(),
            line: self.line(at),
            kind,
            text: text.to_owned(),
        });
    }

    fn link(
        &mut self,
        map: &Destinations<'_>,
        decoded: &str,
        range: Option<Range<usize>>,
        at: usize,
        rewrite: bool,
    ) {
        if let Some(r) = &range
            && !self.links.insert((r.start, r.end))
        {
            return;
        }
        if !rewrite || decoded.starts_with('#') || decoded.is_empty() {
            return;
        }
        let Some(old) = resolve_target(&self.source, decoded) else {
            return;
        };
        if old.kind != LinkKind::Internal {
            return;
        }
        let changed_location = self.source != self.target;
        let new_target = map.target(&old.target);
        if syntax::uri_scheme(decoded) || decoded.starts_with("//") {
            if map.files.contains_key(old.target.as_str())
                && (changed_location || new_target != old.target)
            {
                self.warn(at, WarningKind::UnsupportedDestination, decoded);
            }
            return;
        }
        let path = decoded.split('#').next().unwrap_or(decoded);
        if path.contains('%') || path.contains('?') {
            if changed_location || map.relevant(path) || !map.moved.is_empty() {
                self.warn(at, WarningKind::EncodedDestination, decoded);
            }
            return;
        }
        if !map
            .files
            .get(old.target.as_str())
            .is_some_and(|f| f.content != Content::Trashed)
        {
            if changed_location || map.relevant(path) {
                self.warn(at, WarningKind::UnresolvedDestination, decoded);
            }
            return;
        }
        if resolve_target(&self.target, decoded).is_some_and(|current| {
            current.kind == LinkKind::Internal && current.target == new_target
        }) {
            return;
        }
        let Some(range) = range else {
            self.warn(at, WarningKind::UnsupportedDestination, decoded);
            return;
        };
        let raw = &self.text[range.clone()];
        let Some(fragment) = syntax::fragment(raw, decoded) else {
            self.warn(range.start, WarningKind::UnsupportedDestination, raw);
            return;
        };
        if new_target.contains(['#', '?', '%', '\n', '\r']) {
            self.warn(range.start, WarningKind::UnsupportedDestination, raw);
            return;
        }
        let mut new_path = if path.starts_with('/') {
            format!("/{new_target}")
        } else {
            relative(&self.target, new_target)
        };
        if syntax::uri_scheme(&new_path) || path.starts_with("./") && !new_path.starts_with("../") {
            new_path = format!("./{new_path}");
        }
        // Check canonical resolution before choosing Markdown syntax for this path.
        if !resolve_target(&self.target, &new_path)
            .is_some_and(|p| p.kind == LinkKind::Internal && p.target == new_target)
        {
            self.warn(range.start, WarningKind::UnsupportedDestination, raw);
            return;
        }
        let already_angled = range
            .start
            .checked_sub(1)
            .is_some_and(|i| self.text.as_bytes()[i] == b'<')
            && self.text.as_bytes().get(range.end) == Some(&b'>');
        let angle = already_angled
            || new_path.chars().any(char::is_whitespace) && !fragment.contains(['<', '>']);
        let mut after = String::new();
        if angle && !already_angled {
            after.push('<');
        }
        for ch in new_path.chars() {
            match ch {
                c if !angle && c.is_whitespace() => {
                    use std::fmt::Write;
                    write!(&mut after, "&#{};", u32::from(c)).expect("String write");
                }
                '&' => after.push_str("&amp;"),
                '|' => after.push_str("&#124;"),
                '\\' | '<' | '>' => {
                    after.push('\\');
                    after.push(ch);
                }
                '(' | ')' if !angle => {
                    after.push('\\');
                    after.push(ch);
                }
                _ => after.push(ch),
            }
        }
        after.push_str(fragment);
        if angle && !already_angled {
            after.push('>');
        }
        if raw != after {
            let expected = format!(
                "{}{}",
                new_path,
                decoded.find('#').map_or("", |i| &decoded[i..])
            );
            self.edits.insert(
                range.start,
                ProposedEdit {
                    edit: Edit {
                        start: range.start,
                        end: range.end,
                        line: self.line(range.start),
                        before: raw.into(),
                        after,
                    },
                    decoded: expected,
                    added_angles: angle && !already_angled,
                },
            );
        }
    }

    /// Reparse the resulting document in its original Markdown context. An
    /// unrepresentable token is reported while the other edits still apply.
    fn verified_edits(&mut self) -> DomainResult<Option<(Vec<Edit>, String)>> {
        while !self.edits.is_empty() {
            let candidate = apply_edits(self.text, self.edits.values().map(|p| &p.edit))?;
            let mut parsed = BTreeMap::new();
            syntax::destinations(&candidate, |dest, range, _| {
                if let Some(range) = range {
                    parsed.insert((range.start, range.end), dest.to_owned());
                }
            });
            let (mut old_end, mut new_end) = (0, 0);
            let mut rejected = Vec::new();
            for proposal in self.edits.values() {
                let e = &proposal.edit;
                let start = new_end + (e.start - old_end);
                let end = start + e.after.len();
                let angle = usize::from(proposal.added_angles);
                if parsed.get(&(start + angle, end - angle)) != Some(&proposal.decoded) {
                    rejected.push(e.start);
                }
                (old_end, new_end) = (e.end, end);
            }
            if rejected.is_empty() {
                let edits = std::mem::take(&mut self.edits)
                    .into_values()
                    .map(|p| p.edit)
                    .collect();
                return Ok(Some((edits, candidate)));
            }
            for offset in rejected {
                let removed = self.edits.remove(&offset).expect("examined proposal");
                self.warn(
                    offset,
                    WarningKind::UnsupportedDestination,
                    &removed.edit.before,
                );
            }
        }
        Ok(None)
    }

    fn mentions(&mut self, patterns: &[String]) {
        let mut hits = Vec::new();
        for pattern in patterns {
            for (start, _) in self.text.match_indices(pattern) {
                let end = start + pattern.len();
                if self
                    .links
                    .range(..=(start, usize::MAX))
                    .next_back()
                    .is_some_and(|&(_, b)| start < b)
                    || self.text[..start]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
                {
                    continue;
                }
                hits.push((start, end, pattern.as_str()));
            }
        }
        hits.sort_by_key(|(s, e, _)| (*s, std::cmp::Reverse(*e)));
        let mut until = 0;
        for (start, end, pattern) in hits {
            if start >= until {
                self.warn(start, WarningKind::Mention, pattern);
                until = end;
            }
        }
    }
}

pub(super) fn inspect<'a>(
    files: &'a Inventory<'a>,
    moves: &'a [Move],
    redirect: Option<&'a Redirect>,
    mut patterns: Vec<String>,
    update_links: bool,
) -> DomainResult<(Vec<Rewrite>, Vec<Warning>)> {
    patterns.sort();
    patterns.dedup();
    let map = Destinations {
        files,
        moved: moves
            .iter()
            .map(|m| (m.source.as_str(), m.target.as_str()))
            .collect(),
        redirect,
        literals: patterns,
    };
    let mut rewrites = Vec::new();
    let mut warnings = Vec::new();
    for (&path, entry) in files {
        let Content::Markdown { text } = &entry.content else {
            continue;
        };
        if redirect.is_some_and(|r| r.source == path) {
            continue;
        }
        let mut note = Note::new(path, map.moved.get(path).copied().unwrap_or(path), text)?;
        syntax::destinations(text, |destination, range, at| {
            note.link(&map, destination, range, at, update_links)
        });
        note.mentions(&map.literals);
        if let Some((edits, result)) = note.verified_edits()? {
            rewrites.push(Rewrite {
                path: path.to_owned(),
                base_revision: entry.revision.clone(),
                base_sha256: digest(text.as_bytes()),
                result_sha256: digest(result.as_bytes()),
                edits,
            });
        }
        warnings.extend(note.warnings);
    }
    Ok((rewrites, warnings))
}
