//! Link relations and their heading fragments from immutable, readable note revisions.
use super::Catalog;
use crate::{ClientResult, Library};
use brains_domain::{DomainError, FileKind, VaultPath, path::prefix_has};
use brains_format::markdown::{LinkKind, Markdown};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub enum LinkSelection<'a> {
    Outbound(&'a str),
    Backlinks(&'a str),
    BacklinksUnder(&'a str),
}

#[derive(Debug, Serialize)]
pub struct LinkRelation {
    pub source: String,
    pub target: String,
    pub kind: String,
    pub source_revision: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fragments: Vec<Anchor>,
}

#[derive(Debug, Serialize)]
pub struct Anchor {
    pub fragment: String,
    /// Absent when the target is external, missing, or has no Markdown headings to check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
}

fn is_note(entry: &brains_api_types::Entry) -> bool {
    entry.kind == Some(FileKind::Note)
        || entry.kind.is_none()
            && matches!(
                brains_domain::kind::extension_of(&entry.path)
                    .to_ascii_lowercase()
                    .as_str(),
                "md" | "markdown"
            )
}

pub fn links(
    client: &dyn Library,
    selection: LinkSelection<'_>,
) -> ClientResult<Vec<LinkRelation>> {
    let (scope, subtree) = match selection {
        LinkSelection::Outbound(p) | LinkSelection::Backlinks(p) => {
            VaultPath::new(p)?;
            (p, false)
        }
        LinkSelection::BacklinksUnder(p) => {
            let prefix = brains_domain::path::normalize_prefix(Some(p)).unwrap_or("");
            if !prefix.is_empty() {
                VaultPath::new(prefix)?;
            }
            (prefix, true)
        }
    };
    let catalog = Catalog::load(client, true)?;
    if !catalog.can_read(scope, subtree) {
        return Err(DomainError::Forbidden(format!("missing read access for {scope}")).into());
    }
    let entries = catalog.entries;
    let live: BTreeMap<_, _> = entries
        .iter()
        .filter(|e| e.state == "live")
        .map(|e| (e.path.as_str(), e))
        .collect();
    let paths = live.keys().copied().collect();
    let mut headings = BTreeMap::new();
    let mut relations = BTreeMap::new();
    for (&source, &entry) in &live {
        if !is_note(entry) || matches!(selection, LinkSelection::Outbound(p) if p != source) {
            continue;
        }
        let bytes = client.revision_raw(source, &entry.revision)?;
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let (yaml, body) = brains_format::split_frontmatter(text);
        let fm = yaml
            .map(brains_format::frontmatter::parse)
            .unwrap_or_default();
        let doc = Markdown::parse(body);
        for link in doc.document_links(&VaultPath::new(source)?, &paths, &fm.links) {
            let relevant = match selection {
                LinkSelection::Outbound(_) => true,
                LinkSelection::Backlinks(p) => link.kind == LinkKind::Internal && p == link.target,
                LinkSelection::BacklinksUnder(p) => {
                    link.kind == LinkKind::Internal && prefix_has(p, &link.target)
                }
            };
            if !relevant {
                continue;
            }
            let row = relations
                .entry((source, link.target, link.kind.as_str()))
                .or_insert_with(BTreeSet::new);
            if let Some(fragment) = link.fragment {
                row.insert(fragment);
            }
        }
        headings.insert(source, doc.headings);
    }
    let mut result = Vec::with_capacity(relations.len());
    for ((source, target, kind), fragments) in relations {
        let mut anchors = Vec::with_capacity(fragments.len());
        if !fragments.is_empty()
            && kind == LinkKind::Internal.as_str()
            && let Some((&path, &entry)) = live.get_key_value(target.as_str())
            && is_note(entry)
            && !headings.contains_key(path)
        {
            let bytes = client.revision_raw(path, &entry.revision)?;
            if let Ok(text) = std::str::from_utf8(&bytes) {
                headings.insert(
                    path,
                    Markdown::parse(brains_format::split_frontmatter(text).1).headings,
                );
            }
        }
        for fragment in fragments {
            let valid = headings
                .get(target.as_str())
                .map(|ids| brains_format::markdown::has_anchor(ids, &fragment));
            anchors.push(Anchor { fragment, valid });
        }
        result.push(LinkRelation {
            source: source.into(),
            target,
            kind: kind.into(),
            source_revision: live[source].revision.clone(),
            fragments: anchors,
        });
    }
    Ok(result)
}
