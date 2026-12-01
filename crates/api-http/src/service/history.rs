//! Scope-filtered history and copy/move provenance for the generated HTTP service.
use super::conditional::clamp_limit;
use super::dto::revision_dto;
use super::error::{file_provenance_error, list_revisions_error};
use super::files::FilesService;
use crate::context::current;
use crate::contract::brains as contract;
use crate::state::{Blob, Head, Idx, Rev};
use brains_domain::VaultPath;

impl<H: Head, R: Rev, B: Blob, I: Idx> FilesService<H, R, B, I> {
    pub(super) async fn lookup_provenance(
        &self,
        path: String,
    ) -> Result<contract::FileProvenance, contract::FilesFileProvenanceError> {
        let ctx = current();
        let map = |e| file_provenance_error(e, ctx.request_id.as_str());
        let path = VaultPath::new(&path).map_err(map)?;
        let view = self
            .state
            .vault
            .file_provenance(ctx.auth.principal(), &path)
            .await
            .map_err(map)?;
        Ok(contract::FileProvenance {
            head_revision: view.head_revision,
            reindex_required: view.reindex_required,
            root_revision: view.root_revision,
            copied_from: view.copied_from.map(|source| contract::CopiedFrom {
                path: source.path,
                revision: source.revision.to_string(),
            }),
            moved_from: view.moved_from,
            moved_to: view.moved_to,
        })
    }

    pub(super) async fn history_page(
        &self,
        path: String,
        limit: Option<i64>,
        cursor: Option<String>,
    ) -> Result<contract::HistoryPage, contract::FilesListRevisionsError> {
        let ctx = current();
        let rid = ctx.request_id.as_str();
        let path = VaultPath::new(&path).map_err(|e| list_revisions_error(e, rid))?;
        let limit = clamp_limit(
            limit,
            self.state.limits.history_page_max,
            self.state.limits.history_page_max,
        )
        .map_err(|e| list_revisions_error(e, rid))?;
        let page = self
            .state
            .vault
            .history_page(ctx.auth.principal(), &path, cursor.as_deref(), limit)
            .await
            .map_err(|e| list_revisions_error(e, rid))?;
        Ok(contract::HistoryPage {
            items: page
                .items
                .iter()
                .map(|rev| revision_dto(rev, "reachable", ctx.auth.principal()))
                .collect(),
            anchor_revision: page.anchor_revision,
            next_cursor: page.next_cursor,
        })
    }
}
