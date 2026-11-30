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
pub struct CopyHistory(crate::HistoryWalk);
#[wasm_bindgen]
impl CopyHistory {
    #[wasm_bindgen(constructor)]
    pub fn new(root: &str) -> Result<CopyHistory, JsError> {
        Ok(Self(crate::HistoryWalk::after_page(serde_json::from_str(
            root,
        )?)))
    }
    pub fn fork(&self) -> CopyHistory {
        Self(self.0.clone())
    }
    pub fn next(&self) -> Result<String, JsError> {
        Ok(serde_json::to_string(&self.0.next())?)
    }
    pub fn accept(&mut self, revision: &str) -> Result<(), JsError> {
        Ok(self.0.accept(serde_json::from_str(revision)?)?)
    }
}

#[wasm_bindgen]
pub fn heading_ids(markdown: &str) -> Vec<String> {
    brains_format::markdown::heading_ids(markdown)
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

#[wasm_bindgen]
pub fn candidate_queries(targets: &str, mentions: &str) -> Result<String, JsError> {
    let targets: Vec<String> = serde_json::from_str(targets)?;
    let mentions: Vec<String> = serde_json::from_str(mentions)?;
    Ok(serde_json::to_string(&crate::candidate_queries(
        &targets.iter().map(String::as_str).collect::<Vec<_>>(),
        &mentions.iter().map(String::as_str).collect::<Vec<_>>(),
    ))?)
}

#[wasm_bindgen]
pub fn next_inverse_write(op: &str, write: &str, head: &str) -> Result<String, JsError> {
    let step: crate::InverseWrite = serde_json::from_str(write)?;
    let receipt: Option<crate::InverseReceipt> = serde_json::from_str(head)?;
    Ok(serde_json::to_string(&step.next(
        &brains_domain::HexId::from_hex(op)?,
        receipt.as_ref(),
    ))?)
}

#[wasm_bindgen]
pub fn next_inverse_transfer(source: &str, target: &str) -> Result<String, JsError> {
    Ok(serde_json::to_string(&crate::inverse_transfer(
        serde_json::from_str(source)?,
        serde_json::from_str(target)?,
    ))?)
}
