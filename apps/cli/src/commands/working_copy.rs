//! `bsx checkout|status|pull|push` (issue #21): a tracked working copy for
//! editing notes from an editor or an agent's working directory, using only
//! existing APIs. `--dry-run` everywhere; conflicts are printed, never forced.

use std::path::Path;

use brains_client::working_copy;
use brains_client::{ClientError, ClientResult, Library};

fn describe(change: Option<working_copy::SideChange>) -> &'static str {
    match change {
        None => "",
        Some(working_copy::SideChange::Modified) => "modified",
        Some(working_copy::SideChange::Added) => "added",
        Some(working_copy::SideChange::Deleted) => "deleted",
    }
}

pub(crate) fn checkout(
    client: &dyn Library,
    directory: &Path,
    prefix: Option<&str>,
) -> ClientResult<i32> {
    let written = working_copy::checkout(client, directory, prefix)?;
    println!("checked out {written} files into {}", directory.display());
    Ok(0)
}

pub(crate) fn status(client: &dyn Library, directory: &Path, json: bool) -> ClientResult<i32> {
    let report = working_copy::status(client, directory)?;
    if json {
        serde_json::to_string_pretty(&report)
            .map_err(|e| ClientError::transport(e.to_string()))?
            .lines()
            .for_each(|line| println!("{line}"));
        return Ok(0);
    }
    if let Some(message) = &report.pending_case_move {
        eprintln!("{message}");
    }
    let mut moved = std::collections::BTreeSet::new();
    for m in &report.moves {
        println!("move\t{}\t{}\t{}", m.source, m.target, m.reason);
        moved.extend([m.source.as_str(), m.target.as_str()]);
    }
    for row in &report.rows {
        if moved.contains(row.path.as_str()) && row.store.is_none() {
            continue;
        }
        let marker = if row.local.is_some() && row.store.is_some() {
            "conflict"
        } else if row.local.is_some() {
            "local"
        } else {
            "store"
        };
        println!(
            "{}\t{}\t{}\t{}",
            marker,
            describe(row.local),
            describe(row.store),
            row.path
        );
    }
    eprintln!(
        "{} tracked, {} changed, {} clean",
        report.rows.len(),
        report
            .rows
            .iter()
            .filter(|row| row.local.is_some() && row.store.is_none())
            .count(),
        report.clean
    );
    Ok(0)
}

pub(crate) fn abandon(directory: &Path, json: bool) -> ClientResult<i32> {
    let abandoned = working_copy::abandon_case_move(directory)?;
    if json {
        println!("{}", serde_json::json!({"abandoned":abandoned}));
    } else if abandoned {
        println!("Restored the checkout spelling before the case-only pull.");
    } else {
        println!("No case-only pull is pending.");
    }
    Ok(0)
}

pub(crate) fn pull(
    client: &dyn Library,
    directory: &Path,
    dry_run: bool,
    json: bool,
) -> ClientResult<i32> {
    let report = working_copy::pull(client, directory, dry_run)?;
    if json {
        serde_json::to_string_pretty(&report)
            .map_err(|e| ClientError::transport(e.to_string()))?
            .lines()
            .for_each(|line| println!("{line}"));
        return Ok(if report.conflicts.is_empty() { 0 } else { 11 });
    }
    println!(
        "pull {}: {} updated, {} merged, {} removed, {} conflicts",
        if dry_run { "planned" } else { "done" },
        report.updated,
        report.merged,
        report.removed,
        report.conflicts.len()
    );
    for path in &report.conflicts {
        eprintln!("conflict\t{path}");
    }
    Ok(if report.conflicts.is_empty() { 0 } else { 11 })
}

pub(crate) fn push(
    client: &dyn Library,
    directory: &Path,
    options: working_copy::PushOptions,
    discard: bool,
    json: bool,
) -> ClientResult<i32> {
    let dry_run = options.dry_run;
    if discard {
        let exists = working_copy::discard_plan(directory, dry_run)?;
        if json {
            super::print_pretty(
                &serde_json::json!({"saved_plan": exists, "discarded": exists && !dry_run}),
            )?;
        } else if !exists {
            println!("No saved checkout plan.");
        } else if dry_run {
            println!("Would discard the saved checkout plan.");
        } else {
            println!(
                "Discarded the saved checkout plan. Run bsx status to review the working copy."
            );
        }
        return Ok(0);
    }
    let report = working_copy::push_with_options(client, directory, options)?;
    let code = report.refactor.as_ref().map_or_else(
        || if report.conflicts.is_empty() { 0 } else { 11 },
        |r| {
            let code = r.exit_code();
            if code == 0 && !report.conflicts.is_empty() {
                11
            } else {
                code
            }
        },
    );
    if json {
        serde_json::to_string_pretty(&report)
            .map_err(|e| ClientError::transport(e.to_string()))?
            .lines()
            .for_each(|line| println!("{line}"));
        return Ok(code);
    }
    for m in &report.moves {
        println!("move\t{}\t{}\t{}", m.source, m.target, m.reason);
    }
    for path in &report.rewrites {
        println!("rewrite\t{path}");
    }
    println!(
        "push {}: {} written, {} trashed, {} conflicts",
        if dry_run { "planned" } else { "done" },
        report.written,
        report.trashed,
        report.conflicts.len()
    );
    for path in &report.conflicts {
        eprintln!("conflict\t{path}");
    }
    for path in &report.reconciled {
        println!("reconciled\t{path}");
    }
    if report.refactor.is_some() {
        eprintln!(
            "The reviewed working-copy move is pending in .brain/refactor-plan.json. Resolve the reported paths and rerun push."
        );
    }
    Ok(code)
}
