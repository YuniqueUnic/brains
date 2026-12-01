//! A test-only evolving operation served by the real negotiation layer and xidl routers.
pub mod contract;
pub use brains_api_http::versioning;

use axum::{Json, Router, http::StatusCode, routing::get};
use contract::version_adapters as adapters;
use contract::{
    catalog::{ApiVersion, DatedRouters},
    v2026_12_01::brains as first,
    v2099_01_01::brains as latest,
};
use std::sync::atomic::{AtomicU32, Ordering};

static INVOCATIONS: AtomicU32 = AtomicU32::new(0);

struct Notes;
impl adapters::VersionAdapters for Notes {}

#[async_trait::async_trait]
impl latest::Notes for Notes {
    async fn save(&self, note: latest::Note) -> Result<latest::Receipt, latest::NotesSaveError> {
        let writes = INVOCATIONS.fetch_add(1, Ordering::SeqCst) + 1;
        let label = note.label.or_else(|| Some("from head".to_owned()));
        if note.text.is_empty() {
            return Err(latest::NotesSaveError::EditRejected(latest::EditRejected {
                reason: "empty note".to_owned(),
                label,
            }));
        }
        Ok(latest::Receipt {
            text: note.text,
            writes,
            label,
        })
    }
}

#[async_trait::async_trait]
impl first::Notes for Notes {
    async fn save(&self, note: first::Note) -> Result<first::Receipt, first::NotesSaveError> {
        let request = adapters::BrainsNotesSaveRequestV20261201 { note };
        let convert_error =
            |error: adapters::UnsupportedProjection| xidl_rust_axum::Error::new(500, error.reason);
        let request = adapters::brains_notes_save_request_upcast_from_v_2026_12_01(&request, self)
            .map_err(convert_error)?;
        let request = adapters::brains_notes_save_request_upcast_from_v_2098_01_01(&request, self)
            .map_err(convert_error)?;
        let result = latest::Notes::save(self, request.note).await;
        match adapters::downcast_brains_notes_save_from_v_2026_12_01_outcome(result, self) {
            adapters::ProjectionOutcome::Projected(projected) => projected,
            adapters::ProjectionOutcome::Unsupported { error, .. } => {
                Err(convert_error(error).into())
            }
        }
    }
}

pub fn router() -> Router {
    let dated = DatedRouters {
        v2026_12_01: first::NotesServer::new(Notes).router(),
        v2099_01_01: latest::NotesServer::new(Notes).router(),
    };
    Router::new()
        .nest_service("/api/v1", dated.service())
        .route(
            "/api/v1/date/calls",
            get(async || Json(INVOCATIONS.load(Ordering::SeqCst))),
        )
        .route(
            "/api/v1/date/quota",
            get(async || {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(axum::http::header::VARY, "Origin")],
                )
            }),
        )
        .layer(versioning::VersionLayer::<ApiVersion>::new())
}

#[cfg(target_arch = "wasm32")]
#[worker::event(fetch)]
async fn fetch(
    request: worker::HttpRequest,
    _env: worker::Env,
    _ctx: worker::Context,
) -> worker::Result<axum::response::Response> {
    Ok(tower::Service::call(&mut router(), request).await.unwrap())
}
