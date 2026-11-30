//! Read reachable move provenance using the existing paged history and immutable revision APIs.
use super::{catalog::read_prefixes, scopes};
use crate::{ClientError, ClientResult, Library};
use brains_api_types::{Entry, RevisionDto};
use brains_application::listing::{ListQuery, ListSource};
use std::collections::BTreeSet;

/// Stream the current path's history in pages. On its original copy revision,
/// following continues at the exact revision copied, even if the source changed later.
pub fn follow_history(
    client: &dyn Library,
    path: &str,
    follow: bool,
    mut visit: impl FnMut(&RevisionDto) -> ClientResult<()>,
) -> ClientResult<()> {
    let mut cursor = None;
    let mut origin = None;
    loop {
        let page = client.history(path, cursor.as_deref(), 20)?;
        for item in &page.items {
            visit(item)?;
            if follow && item.parent.is_none() {
                origin = item.copied_from.clone();
            }
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    let mut seen = BTreeSet::new();
    while let Some(point) = origin {
        if !seen.insert((point.path.clone(), point.revision.clone())) {
            return Err(ClientError::invalid(
                "INVALID_HISTORY",
                "cyclic copy provenance",
            ));
        }
        let item = Library::revision_meta(client, &point.path, &point.revision)?;
        visit(&item)?;
        origin = item
            .parent
            .map(|revision| brains_api_types::CopiedFromDto {
                path: item.path,
                revision,
            })
            .or(item.copied_from);
    }
    Ok(())
}

/// A copy and a source trash describe a move only if both share an operation ID
/// and the trash descends directly from the exact revision that was copied.
fn is_move(copy: &RevisionDto, trash: &RevisionDto) -> bool {
    copy.action == "copy"
        && trash.action == "trash"
        && copy.operation_id.is_some()
        && copy.operation_id == trash.operation_id
        && copy
            .copied_from
            .as_ref()
            .is_some_and(|p| p.path == trash.path && Some(&p.revision) == trash.parent.as_ref())
}

// One normal page contains 20 reachable revisions or 100 authoritative file entries.
const MAX_PROVENANCE_PAGES: usize = 256;

struct SearchBudget {
    remaining: usize,
    limited: bool,
}
impl SearchBudget {
    fn page(&mut self) -> bool {
        if self.remaining == 0 {
            self.limited = true;
            return false;
        }
        self.remaining -= 1;
        true
    }
}

fn find_revision(
    client: &dyn Library,
    entry: &Entry,
    budget: &mut SearchBudget,
    mut matches: impl FnMut(&RevisionDto) -> bool,
) -> ClientResult<Option<RevisionDto>> {
    let mut cursor = None;
    while budget.page() {
        let page = client.history(&entry.path, cursor.as_deref(), 20)?;
        if let Some(found) = page.items.into_iter().find(&mut matches) {
            return Ok(Some(found));
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    Ok(None)
}

fn find_destination(
    client: &dyn Library,
    trash: &RevisionDto,
    budget: &mut SearchBudget,
) -> ClientResult<Option<String>> {
    for prefix in read_prefixes(scopes(client)?) {
        let mut query = ListQuery {
            source: ListSource::Store,
            prefix,
            limit: 100,
            include_deleted: true,
            ..Default::default()
        };
        while budget.page() {
            let page = client.list_files(&query)?;
            for candidate in page.items {
                if candidate.path != trash.path
                    && find_revision(client, &candidate, budget, |r| is_move(r, trash))?.is_some()
                {
                    return Ok(Some(candidate.path));
                }
                if budget.limited {
                    return Ok(None);
                }
            }
            query.cursor = page.next_cursor;
            if query.cursor.is_none() {
                break;
            }
        }
    }
    Ok(None)
}

#[derive(Default, serde::Serialize)]
pub struct MoveProvenance {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance_notice: Option<String>,
}

pub fn move_provenance(client: &dyn Library, entry: &Entry) -> ClientResult<MoveProvenance> {
    let mut result = MoveProvenance::default();
    let mut budget = SearchBudget {
        remaining: MAX_PROVENANCE_PAGES,
        limited: false,
    };
    if entry.state == "trashed" {
        let trash = Library::revision_meta(client, &entry.path, &entry.revision)?;
        result.moved_to = find_destination(client, &trash, &mut budget)?;
    } else if let Some(copy) = find_revision(client, entry, &mut budget, |r| {
        r.action == "copy" && r.parent.is_none()
    })? && let Some(origin) = &copy.copied_from
    {
        let source = match client.current_entry(&origin.path, ListSource::Store) {
            Err(e) if e.status == 403 => None,
            other => other?,
        };
        if let Some(source) = source
            && find_revision(client, &source, &mut budget, |r| is_move(&copy, r))?.is_some()
        {
            result.moved_from = Some(origin.path.clone());
        }
    }
    if budget.limited {
        result.provenance_notice = Some(format!(
            "move provenance search stopped after {MAX_PROVENANCE_PAGES} pages; the origin or destination is unknown"
        ));
    }
    Ok(result)
}
