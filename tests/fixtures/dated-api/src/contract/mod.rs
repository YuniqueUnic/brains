// Generated from api/versions.json by scripts/gen-api.sh. DO NOT EDIT.
#[allow(clippy::redundant_static_lifetimes)]
mod wire;
pub use wire::v2099_01_01::brains;
pub use wire::*;
#[allow(clippy::useless_conversion)]
mod adapters;
pub use adapters::version_adapters;
pub mod catalog;
