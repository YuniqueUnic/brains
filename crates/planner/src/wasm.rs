//! The JS boundary accepts portable JSON and returns the native planner's result.
use crate::{Request, Rewrite, Snapshot};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn plan_refactor(request: &str, snapshots: &str) -> Result<String, JsError> {
    let request: Request = serde_json::from_str(request)?;
    let snapshots: Vec<Snapshot> = serde_json::from_str(snapshots)?;
    Ok(serde_json::to_string(&crate::plan(&request, &snapshots)?)?)
}

#[wasm_bindgen]
pub fn apply_rewrite(rewrite: &str, text: &str) -> Result<String, JsError> {
    let rewrite: Rewrite = serde_json::from_str(rewrite)?;
    Ok(rewrite.apply(text)?)
}
