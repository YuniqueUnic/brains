//! Use the instance's advertised provenance reader for move hints and copy ancestry.
use super::{catalog::read_prefixes, scopes};
use crate::{ClientResult, Library};
use brains_api_types::{Entry, RevisionDto};
use brains_application::listing::{ListQuery, ListSource};
use brains_sdk::planner::{HistoryPoint, HistoryRecord, HistoryWalk};

#[derive(Clone, Copy)]
enum Reader {
    Indexed,
    Paged,
    Unavailable,
}

impl Reader {
    fn advertised(client: &dyn Library) -> ClientResult<Self> {
        let features = client.capabilities()?.features;
        Ok(if features.get("copy_provenance_index") == Some(&true) {
            Self::Indexed
        } else if features.get("copy_provenance_history_scan") == Some(&true) {
            Self::Paged
        } else {
            Self::Unavailable
        })
    }
}

fn history_record(item: &RevisionDto) -> HistoryRecord {
    HistoryRecord {
        path: item.path.clone(),
        revision: item.revision.clone(),
        parent: item.parent.clone(),
        copied_from: item.copied_from.as_ref().map(|p| HistoryPoint {
            path: p.path.clone(),
            revision: p.revision.clone(),
        }),
    }
}

/// Stream the current path's history in pages. On its original copy revision,
/// following continues at the exact revision copied, even if the source changed later.
pub fn follow_history(
    client: &dyn Library,
    path: &str,
    follow: bool,
    mut visit: impl FnMut(&RevisionDto) -> ClientResult<()>,
) -> ClientResult<()> {
    let mut cursor = None;
    let mut walk = HistoryWalk::default();
    loop {
        let page = client.history(path, cursor.as_deref(), 20)?;
        for item in &page.items {
            visit(item)?;
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            if follow && let Some(root) = page.items.last() {
                walk = HistoryWalk::after_page(history_record(root));
            }
            break;
        }
    }
    while let Some(point) = walk.next() {
        let item = Library::revision_meta(client, &point.path, &point.revision)?;
        walk.accept(history_record(&item))?;
        visit(&item)?;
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
    match Reader::advertised(client)? {
        Reader::Indexed => {
            let view = client.file_provenance(&entry.path)?;
            if view.head_revision != entry.revision || view.root_revision.is_none() {
                return Ok(MoveProvenance {
                    provenance_notice: Some(
                        "move provenance is unconfirmed at this revision; reindex may be required"
                            .into(),
                    ),
                    ..Default::default()
                });
            }
            Ok(MoveProvenance {
                moved_from: view.moved_from,
                moved_to: view.moved_to,
                provenance_notice: None,
            })
        }
        Reader::Paged => paged_move_provenance(client, entry),
        Reader::Unavailable => Ok(MoveProvenance {
            provenance_notice: Some(
                "this instance does not advertise move provenance lookup".into(),
            ),
            ..Default::default()
        }),
    }
}

// Remove this reader and its scan budget when support for servers explicitly
// advertising copy_provenance_history_scan ends. A failed indexed query never invokes it.
fn paged_move_provenance(client: &dyn Library, entry: &Entry) -> ClientResult<MoveProvenance> {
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
