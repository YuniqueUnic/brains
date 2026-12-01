// Generated from api/versions.json by scripts/gen-api.sh. DO NOT EDIT.
pub use super::version_adapters::Version as ApiVersion;
use crate::versioning::{Catalog, Rejection};
impl Catalog for ApiVersion {
    const HEADER: &'static str = super::brains::API_VERSION_HEADER;
    const INVALID_CODE: &'static str = super::brains::INVALID_API_VERSION;
    const RETIRED_CODE: &'static str = super::brains::RETIRED_API_VERSION;
    const BASELINE: Self = Self::V20261201;
    fn lookup(value: &[u8]) -> Result<Self, Rejection> {
        match value {
            b"2026-12-01" => Ok(Self::V20261201),
            _ => Err(Rejection::Invalid),
        }
    }
    fn date(self) -> &'static str {
        self.value()
    }
}

pub(crate) struct DatedRouters {
    pub v2026_12_01: axum::Router,
}
impl DatedRouters {
    pub(crate) fn service(self) -> axum::routing::MethodRouter {
        crate::versioning::dispatch(move |version| match version {
            ApiVersion::V20261201 => Some(self.v2026_12_01.clone()),
        })
    }
}
