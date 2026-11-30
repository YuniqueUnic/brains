//! Use the index to select candidate Markdown bodies. Missing, oversized or
//! changing projections fall back to the exact revision from the store listing.
use super::{Snapshot, scopes};
use crate::{
    ClientError, ClientResult, Library,
    endpoint::FileEndpoint,
    retry::{RetryPolicy, RetryingEndpoint},
};
use brains_api_types::Entry;
use brains_application::{
    listing::{ListQuery, ListSource},
    search::SearchQuery,
};
use brains_domain::{FileKind, HexId, Scope, path::prefix_has};
use brains_sdk::planner::Content;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn require_full_read(grants: &[Scope]) -> ClientResult<()> {
    if grants.iter().any(|s| s.prefix.is_none()) {
        return Ok(());
    }
    Err(ClientError {
        status: 403,
        code: Some("BACKLINK_SCAN_INCOMPLETE".into()),
        message: "backlink scan incomplete: the credential cannot read the entire vault".into(),
        current_revision: None,
        retry_after: None,
    })
}

pub(super) fn read_prefixes(grants: Vec<Scope>) -> Vec<Option<String>> {
    if grants.iter().any(|s| s.prefix.is_none()) {
        vec![None]
    } else {
        let mut allowed: BTreeSet<_> = grants.into_iter().filter_map(|s| s.prefix).collect();
        let all = allowed.clone();
        allowed.retain(|p| !all.iter().any(|a| a != p && prefix_has(a, p)));
        allowed.into_iter().map(Some).collect()
    }
}

pub(super) struct Catalog {
    pub(super) entries: Vec<Entry>,
    prefixes: Vec<Option<String>>,
}
impl Catalog {
    pub(super) fn load(client: &dyn Library, visible_only: bool) -> ClientResult<Self> {
        let grants = scopes(client)?;
        if !visible_only {
            require_full_read(&grants)?;
        }
        let prefixes = read_prefixes(grants);
        let endpoint = RetryingEndpoint::new(client, RetryPolicy::default());
        let mut entries = Vec::new();
        for prefix in &prefixes {
            entries.extend(endpoint.files_under(prefix.as_deref())?);
        }
        Ok(Self { entries, prefixes })
    }

    pub(super) fn can_read(&self, path: &str, subtree: bool) -> bool {
        self.prefixes.iter().any(|scope| {
            scope
                .as_deref()
                .is_none_or(|p| prefix_has(p, path) || (subtree && prefix_has(path, p)))
        })
    }

    pub(super) fn skeleton(&self) -> ClientResult<Vec<Snapshot>> {
        self.entries
            .iter()
            .map(|e| {
                Ok(Snapshot {
                    path: e.path.clone(),
                    revision: HexId::from_hex(&e.revision)?,
                    content: if e.state == "trashed" {
                        Content::Trashed
                    } else {
                        Content::File
                    },
                })
            })
            .collect()
    }

    fn indexed(&self, client: &dyn Library) -> ClientResult<BTreeMap<String, Entry>> {
        let retry = RetryPolicy::default();
        let mut found = BTreeMap::new();
        for prefix in &self.prefixes {
            let mut q = ListQuery {
                source: ListSource::Index,
                include_deleted: false,
                prefix: prefix.clone(),
                limit: 100,
                ..Default::default()
            };
            loop {
                let page = retry.run(|| client.list_files(&q))?;
                if page.source != "index" {
                    return Err(ClientError::invalid(
                        "INVALID_LIST",
                        "unexpected index listing source",
                    ));
                }
                for e in page.items {
                    found.insert(e.path.clone(), e);
                }
                q.cursor = page.next_cursor;
                if q.cursor.is_none() {
                    break;
                }
            }
        }
        Ok(found)
    }

    fn candidates(
        &self,
        client: &dyn Library,
        targets: &[&str],
        mentions: &[&str],
    ) -> ClientResult<BTreeSet<String>> {
        let retry = RetryPolicy::default();
        let indexed_before = self.indexed(client)?;
        let max_bytes = retry.run(|| client.capabilities())?.limits.max_text_bytes as i64;
        let mut found = BTreeSet::new();
        // YAML can fold a destination across lines without spelling its complete name.
        let mut needles = BTreeSet::from([String::from("links")]);
        // A Markdown body needs a raw spelling of the target, an escaped spelling,
        // or a link whose relative path points back to an ancestor. The broad
        // bracket filter costs one paged scan when a folder has many targets.
        if targets.len() <= 8 {
            for &path in targets {
                let mut cursor = None;
                loop {
                    let page = retry.run(|| client.links(path, true, cursor.as_deref()))?;
                    found.extend(page.items.into_iter().map(|r| r.source));
                    cursor = page.next_cursor;
                    if cursor.is_none() {
                        break;
                    }
                }
                let filename = path.rsplit('/').next().unwrap_or(path);
                let stem = brains_format::markdown::reference_stem(filename);
                needles.insert(if stem.is_empty() { filename } else { stem }.to_string());
            }
            needles.extend(["%", "&", "\\"].map(str::to_owned));
        } else {
            needles.extend(["]", "\\"].map(str::to_owned));
        }
        for &path in mentions {
            let path = path.trim_end_matches('/');
            if !path.is_empty() {
                needles.insert(path.into());
            }
        }
        for prefix in &self.prefixes {
            for needle in &needles {
                let mut q = SearchQuery {
                    q: needle.clone(),
                    prefix: prefix.clone(),
                    ..Default::default()
                };
                loop {
                    let page = retry.run(|| client.search(&q))?;
                    if page.index_state != "available" {
                        return Ok(self.entries.iter().map(|e| e.path.clone()).collect());
                    }
                    found.extend(page.items.into_iter().map(|h| h.path));
                    q.cursor = page.next_cursor;
                    if q.cursor.is_none() {
                        if !page.complete {
                            return Err(ClientError::invalid(
                                "INCOMPLETE_INDEX_SCAN",
                                "literal scan ended before its last page",
                            ));
                        }
                        break;
                    }
                }
            }
        }
        let after = self.indexed(client)?;
        for e in &self.entries {
            let covered = |index: &BTreeMap<String, Entry>| {
                index.get(&e.path).is_some_and(|row| {
                    row.revision == e.revision
                        && row.size.is_some_and(|n| n <= max_bytes)
                        && row.kind == Some(FileKind::Note)
                })
            };
            if !covered(&indexed_before)
                || !covered(&after)
                || targets.iter().any(|p| prefix_has(p, &e.path))
            {
                found.insert(e.path.clone());
            }
        }
        Ok(found)
    }

    pub(super) fn notes(
        &self,
        client: &dyn Library,
        targets: &[&str],
        mentions: &[&str],
    ) -> ClientResult<Vec<Snapshot>> {
        let candidates = match self.candidates(client, targets, mentions) {
            Ok(paths) => Some(paths),
            Err(e) if e.is_transient() || e.is_exhausted() || matches!(e.status, 403 | 501) => None,
            Err(e) => return Err(e),
        };
        let endpoint = RetryingEndpoint::new(client, RetryPolicy::default());
        let mut files = self.skeleton()?;
        for (file, e) in files.iter_mut().zip(&self.entries) {
            let note = e.kind == Some(FileKind::Note)
                || e.kind.is_none()
                    && matches!(
                        brains_domain::kind::extension_of(&e.path)
                            .to_ascii_lowercase()
                            .as_str(),
                        "md" | "markdown"
                    );
            if e.state == "live"
                && note
                && candidates.as_ref().is_none_or(|c| c.contains(&e.path))
                && let Ok(text) = String::from_utf8(endpoint.revision_bytes(&e.path, &e.revision)?)
            {
                file.content = Content::Markdown { text };
            }
        }
        Ok(files)
    }
}
