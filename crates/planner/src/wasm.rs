//! The JS boundary accepts portable JSON and returns the native planner's result.
use crate::{Request, Rewrite, Snapshot};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn check_move_spellings(paths: &str, moves: &str) -> Result<(), JsError> {
    let paths: Vec<String> = serde_json::from_str(paths)?;
    let moves: Vec<crate::FileMove> = serde_json::from_str(moves)?;
    Ok(crate::check_move_spellings(
        paths.iter().map(String::as_str),
        &moves,
    )?)
}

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

#[wasm_bindgen]
#[derive(Default)]
pub struct HeadingAnchors {
    slugs: brains_format::markdown::HeadingSlugs,
}
#[wasm_bindgen]
impl HeadingAnchors {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }
    pub fn add(&mut self, text: &str) -> String {
        self.slugs.add(text)
    }
}

#[wasm_bindgen]
pub fn rewrite_dependencies(plan: &str, rewrite: &str, source: &str) -> Result<String, JsError> {
    let plan: crate::Plan = serde_json::from_str(plan)?;
    let rewrite: crate::Rewrite = serde_json::from_str(rewrite)?;
    Ok(serde_json::to_string(
        &plan.dependencies(&rewrite, source)?,
    )?)
}

#[derive(serde::Deserialize)]
struct ReviewedDocument {
    path: String,
    before: String,
    after: String,
}

#[wasm_bindgen]
pub fn verify_move_links(files: &str, moves: &str, documents: &str) -> Result<String, JsError> {
    let files: Vec<Snapshot> = serde_json::from_str(files)?;
    let moves: Vec<crate::FileMove> = serde_json::from_str(moves)?;
    let documents: Vec<ReviewedDocument> = serde_json::from_str(documents)?;
    let mut reviewed = std::collections::BTreeMap::new();
    for d in documents {
        reviewed.insert(d.path, crate::ReviewedLinks::between(&d.before, &d.after)?);
    }
    Ok(serde_json::to_string(&crate::remaining_backlinks(
        &files,
        &moves.iter().collect::<Vec<_>>(),
        &reviewed,
    )?)?)
}
