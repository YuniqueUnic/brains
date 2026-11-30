use crate::syntax;
use crate::{Content, FileMove, Inventory, RedirectSource, digest, invalid};
use brains_domain::{DomainResult, HexId, VaultPath};
use brains_format::markdown::{LinkKind, has_uri_scheme, reader_target, resolve_target};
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
    pub before: String,
    pub after: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RewriteBase {
    Original {
        revision: HexId,
    },
    /// Write at the final path only after this plan created it, using the copy's revision as the precondition.
    AfterMove {
        source: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rewrite {
    pub path: String,
    pub base: RewriteBase,
    pub result_sha256: String,
    pub edits: Vec<Edit>,
}

impl Rewrite {
    /// Derive the one-based source lines shown in a preview from the pinned UTF-8 bytes.
    pub fn lines(&self, source: &str) -> Vec<usize> {
        let starts = syntax::line_starts(source);
        self.edits
            .iter()
            .map(|e| starts.partition_point(|&s| s <= e.start))
            .collect()
    }
    pub(super) fn validate(&self) -> DomainResult<()> {
        let hash = &self.result_sha256;
        if hash.len() != 64 || !hash.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f')) {
            return Err(invalid("invalid rewrite digest"));
        }
        if self.edits.is_empty() {
            return Err(invalid("empty rewrite"));
        }
        let mut end = 0;
        for e in &self.edits {
            if e.start < end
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
        if self
            .edits
            .iter()
            .any(|e| !original_spans.contains(&(e.start, e.end)))
        {
            return Err(invalid("edit does not identify a Markdown destination"));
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
    LinkWouldBreak,
    FrontmatterLink,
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
    before: BTreeSet<&'a str>,
    after: BTreeSet<&'a str>,
    moved: BTreeMap<&'a str, &'a str>,
    redirect: Option<&'a RedirectSource>,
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
        report_only: Option<WarningKind>,
    ) {
        if let Some(r) = &range
            && !self.links.insert((r.start, r.end))
        {
            return;
        }
        if decoded.starts_with('#') || decoded.is_empty() {
            return;
        }
        let changed_location = self.source != self.target;
        let path = decoded.split('#').next().unwrap_or(decoded);
        let affected = |path: &str| {
            reader_target(&map.before, &self.source, path).is_some_and(|old| {
                map.target(old) != old
                    || changed_location
                        && reader_target(&map.after, &self.target, path) != Some(old)
            })
        };
        if has_uri_scheme(decoded) || decoded.starts_with("//") {
            let candidate = format!("./{path}");
            let rooted = path.strip_prefix("//").map(|p| format!("/{p}"));
            if affected(rooted.as_deref().unwrap_or(&candidate)) {
                self.warn(at, WarningKind::UnsupportedDestination, decoded);
            }
            return;
        }
        if path.contains(['%', '?']) {
            let possible = path.split_once('?').map_or(path, |(p, _)| p);
            if affected(possible) {
                self.warn(at, WarningKind::EncodedDestination, decoded);
            }
            return;
        }
        let Some(old) = reader_target(&map.before, &self.source, decoded) else {
            if changed_location || map.relevant(path) {
                self.warn(at, WarningKind::UnresolvedDestination, decoded);
            }
            return;
        };
        let new_target = map.target(old);
        if reader_target(&map.after, &self.target, decoded) == Some(new_target)
            && resolve_target(&self.source, decoded)
                .is_none_or(|r| r.target != old || r.target == new_target && !changed_location)
        {
            return;
        }
        if resolve_target(&self.target, decoded)
            .is_some_and(|r| r.kind == LinkKind::Internal && r.target == new_target)
        {
            return;
        }
        if let Some(kind) = report_only {
            self.warn(range.as_ref().map_or(at, |r| r.start), kind, decoded);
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
        if has_uri_scheme(&new_path)
            || path.starts_with("./") && !new_path.starts_with("../")
            || !new_path.starts_with(['.', '/'])
                && reader_target(&map.before, &self.target, &new_path)
                    .is_some_and(|old| old != new_target)
        {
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
    moves: &'a [FileMove],
    redirect: Option<&'a RedirectSource>,
    mut patterns: Vec<String>,
    update_links: bool,
) -> DomainResult<(Vec<Rewrite>, Vec<Warning>)> {
    patterns.sort();
    patterns.dedup();
    let before: BTreeSet<_> = files
        .iter()
        .filter(|(_, f)| f.content != Content::Trashed)
        .map(|(&p, _)| p)
        .collect();
    let mut after = before.clone();
    for m in moves {
        after.remove(m.source.as_str());
        after.insert(m.target.as_str());
    }
    if let Some(r) = redirect {
        after.remove(r.source.as_str());
    }
    let map = Destinations {
        before,
        after,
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
            note.link(
                &map,
                destination,
                range,
                at,
                (!update_links).then_some(WarningKind::LinkWouldBreak),
            )
        });
        if let (Some(yaml), _) = brains_format::split_frontmatter(text) {
            let offset = yaml.as_ptr() as usize - text.as_ptr() as usize;
            syntax::destinations(yaml, |dest, range, at| {
                note.link(
                    &map,
                    dest,
                    range.map(|r| offset + r.start..offset + r.end),
                    offset + at,
                    Some(WarningKind::FrontmatterLink),
                )
            });
        }
        syntax::metadata_links(text, |dest, at| {
            note.link(&map, dest, None, at, Some(WarningKind::FrontmatterLink))
        });
        note.mentions(&map.literals);
        if let Some((edits, result)) = note.verified_edits()? {
            rewrites.push(Rewrite {
                path: note.target.to_string(),
                base: if note.source == note.target {
                    RewriteBase::Original {
                        revision: entry.revision.clone(),
                    }
                } else {
                    RewriteBase::AfterMove {
                        source: path.to_owned(),
                    }
                },
                result_sha256: digest(result.as_bytes()),
                edits,
            });
        }
        warnings.extend(note.warnings);
    }
    Ok((rewrites, warnings))
}
