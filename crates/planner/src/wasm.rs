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

#[wasm_bindgen]
pub fn next_move(
    operation: &str,
    step: &str,
    source: &str,
    target: &str,
) -> Result<String, JsError> {
    let step: crate::FileMove = serde_json::from_str(step)?;
    let source: Option<crate::Receipt> = serde_json::from_str(source)?;
    let target: Vec<crate::Receipt> = serde_json::from_str(target)?;
    Ok(serde_json::to_string(&step.next(
        &brains_domain::HexId::from_hex(operation)?,
        source.as_ref(),
        &target,
    )?)?)
}
#[wasm_bindgen]
pub fn next_rewrite(
    operation: &str,
    rewrite: &str,
    moved: &str,
    target: &str,
) -> Result<String, JsError> {
    let rewrite: crate::Rewrite = serde_json::from_str(rewrite)?;
    let moved: Option<crate::FileMove> = serde_json::from_str(moved)?;
    let target: Vec<crate::Receipt> = serde_json::from_str(target)?;
    Ok(serde_json::to_string(&rewrite.next(
        &brains_domain::HexId::from_hex(operation)?,
        moved.as_ref(),
        &target,
    )?)?)
}

/// A file-list snapshot shared by every link rendered in a Markdown surface.
#[wasm_bindgen]
pub struct VaultReferences {
    files: std::collections::BTreeSet<String>,
}

#[wasm_bindgen]
impl VaultReferences {
    #[wasm_bindgen(constructor)]
    pub fn new(paths: &str) -> Result<VaultReferences, JsError> {
        Ok(Self {
            files: serde_json::from_str(paths)?,
        })
    }
    pub fn resolve(&self, source: &str, target: &str) -> Option<String> {
        let source = brains_domain::VaultPath::new(if source.is_empty() {
            "index.md"
        } else {
            source
        })
        .ok()?;
        brains_format::markdown::reader_target(&self.files, &source, target).map(str::to_owned)
    }
}
