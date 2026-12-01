//! Preview, save, apply and resume reviewed vault refactors.
use crate::{
    cli::refactor::{MoveArgs, MoveMode, RemoveArgs, RemoveMode},
    config::{Config, Profile},
};
use brains_client::{
    ClientError, ClientResult, Library,
    refactor::{self, Action, Outcome, Placement, Plan, StepKind},
};
use std::{
    fs::File,
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
};

fn usage(message: impl Into<String>) -> ClientError {
    brains_domain::DomainError::InvalidArgument(message.into()).into()
}
fn read_plan(path: &Path, redirect: bool) -> ClientResult<Plan> {
    let reader: Box<dyn Read> = if path == Path::new("-") {
        Box::new(io::stdin())
    } else {
        Box::new(File::open(path).map_err(|e| usage(format!("{}: {e}", path.display())))?)
    };
    let mut input: serde_json::Value = serde_json::from_reader(BufReader::new(reader))
        .map_err(|e| usage(format!("invalid JSON in {}: {e}", path.display())))?;
    #[derive(serde::Deserialize)]
    #[serde(tag = "format")]
    enum Envelope {
        #[serde(rename = "brains-refactor-preview-v1")]
        Preview { plan: Plan },
    }
    let parsed = if input.get("kind").is_some() {
        serde_json::from_value::<Plan>(input)
    } else if input.get("plan").is_some() {
        if input.get("format").is_none() {
            input["format"] = "brains-refactor-preview-v1".into();
        }
        serde_json::from_value::<Envelope>(input).map(|Envelope::Preview { plan }| plan)
    } else {
        return Err(usage(
            "expected a move/redirect plan with a kind, or a preview envelope with a plan",
        ));
    };
    let plan =
        parsed.map_err(|e| usage(format!("invalid refactor plan in {}: {e}", path.display())))?;
    if matches!(plan, Plan::Redirect { .. }) != redirect {
        return Err(usage("plan action does not match the command"));
    }
    Ok(plan)
}

#[derive(serde::Serialize)]
struct Preview<'a> {
    path: &'a str,
    line: usize,
    before: &'a str,
    after: &'a str,
    base_revision: String,
}
fn preview<'a>(
    client: &dyn Library,
    plan: &'a Plan,
    known: Option<&[Vec<usize>]>,
) -> ClientResult<Vec<Preview<'a>>> {
    use brains_client::{endpoint::FileEndpoint, retry::RetryingEndpoint};
    let reader = RetryingEndpoint::new(client, Default::default());
    let mut rows = Vec::new();
    for (i, r) in plan.review().rewrites.iter().enumerate() {
        let (path, id) = plan.input(r)?;
        let fetched;
        let lines = if let Some(lines) = known {
            &lines[i]
        } else {
            let bytes = reader.revision_bytes(path, id.as_str())?;
            fetched = r.lines(
                std::str::from_utf8(&bytes)
                    .map_err(|_| usage("reviewed note is not UTF-8 Markdown"))?,
            );
            &fetched
        };
        for (edit, &line) in r.edits.iter().zip(lines) {
            rows.push(Preview {
                path: &r.path,
                line,
                before: &edit.before,
                after: &edit.after,
                base_revision: id.to_string(),
            });
        }
    }
    Ok(rows)
}
fn print_plan(plan: &Plan, rows: &[Preview<'_>]) {
    for m in plan.moves() {
        println!("move\t{} -> {}\t{}", m.source, m.target, m.base_revision)
    }
    for row in rows {
        println!(
            "rewrite\t{}:{}\t{} -> {}\t{}",
            row.path, row.line, row.before, row.after, row.base_revision
        )
    }
    if let Plan::Redirect { redirect: d, .. } = plan {
        println!(
            "redirect\t{} -> {}\t{}",
            d.source, d.replacement, d.base_revision
        )
    }
    for w in &plan.review().warnings {
        println!("{:?}\t{}:{}\t{}", w.kind, w.path, w.line, w.text)
    }
    println!(
        "{} moves, {} link edits in {} notes, {} warnings; operation {}",
        plan.moves().len(),
        rows.len(),
        plan.review().rewrites.len(),
        plan.review().warnings.len(),
        plan.review().operation_id
    );
}
fn recovery_file(plan: &Plan, profile: &Profile) -> ClientResult<PathBuf> {
    let config = Config::path();
    let parent = config
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let dir = parent
        .join("refactors")
        .join(profile.identity(&plan.review().vault)?);
    let path = dir.join(format!(
        "{}-{}.json",
        plan.review().operation_id,
        brains_domain::HexId::generate()
    ));
    brains_client::filesystem::write_json_atomic(&path, plan).map_err(ClientError::transport)?;
    Ok(path)
}
enum Input {
    Prepared(refactor::PreparedPlan),
    Saved { path: PathBuf, plan: Plan },
}
fn execute(
    client: &dyn Library,
    profile: &Profile,
    input: Input,
    dry: bool,
    json: bool,
) -> ClientResult<i32> {
    let (plan, known, saved) = match input {
        Input::Prepared(p) => (p.plan, Some(p.lines), None),
        Input::Saved { path, plan } => (plan, None, Some(path)),
    };
    plan.validate(&refactor::vault_name(client)?)?;
    if dry {
        let rows = preview(client, &plan, known.as_deref())?;
        if json {
            super::print_pretty(
                &serde_json::json!({"format":"brains-refactor-preview-v1","plan":plan,"preview":rows}),
            )?
        } else {
            print_plan(&plan, &rows)
        }
        return Ok(0);
    }
    let cmd = if matches!(plan, Plan::Redirect { .. }) {
        "rm"
    } else {
        "mv"
    };
    let owned = if saved.as_deref().is_none_or(|p| p == Path::new("-")) {
        Some(recovery_file(&plan, profile)?)
    } else {
        None
    };
    let recovery = owned
        .as_deref()
        .or(saved.as_deref())
        .expect("prepared or saved plan");
    if json {
        eprintln!(
            "{}",
            serde_json::json!({"operation_id":plan.review().operation_id,"recovery_file":recovery})
        );
    } else {
        eprintln!("Recovery plan: bsx {cmd} --plan {}", recovery.display());
    }
    let report = match refactor::apply(client, &plan) {
        Ok(report) => report,
        Err(error) => {
            // An interrupted stdin replay may be the caller's only copy of an older operation.
            if saved.as_deref() == Some(Path::new("-"))
                && (error.is_transient()
                    || error.is_exhausted()
                    || matches!(error.status, 401 | 403))
            {
                if json {
                    super::print_pretty(
                        &serde_json::json!({"recovery_file":recovery,"error":error.to_string(),"operation_id":plan.review().operation_id}),
                    )?;
                } else {
                    eprintln!("Recovery plan: bsx {cmd} --plan {}", recovery.display());
                }
            } else if let Some(path) = &owned {
                std::fs::remove_file(path).map_err(|e| {
                    ClientError::transport(format!("{error}; remove {}: {e}", path.display()))
                })?;
            }
            return Err(error);
        }
    };
    let code = report.exit_code();
    if json {
        super::print_pretty(
            &serde_json::json!({"plan":plan,"steps":report.steps,"remaining_backlinks":report.remaining_backlinks,"verification_error":report.verification_error,"recovery_file":(code!=0).then_some(recovery),"operation_id":plan.review().operation_id}),
        )?;
    } else {
        for step in &report.steps {
            let label = match step.kind {
                StepKind::Move => "move",
                StepKind::Rewrite => "rewrite",
                StepKind::Trash => "trash",
            };
            let target = step
                .target
                .as_ref()
                .map_or(String::new(), |t| format!(" -> {t}"));
            match &step.outcome {
                Outcome::Applied => println!("applied\t{label}\t{}{target}", step.path),
                Outcome::AlreadyApplied => {
                    println!("already applied\t{label}\t{}{target}", step.path)
                }
                Outcome::Pending { reason } => {
                    eprintln!("pending\t{label}\t{}{target}\t{reason}", step.path)
                }
                Outcome::Failed { message, .. } => {
                    eprintln!("failed\t{label}\t{}{target}\t{message}", step.path)
                }
            }
        }
        for (target, refs) in &report.remaining_backlinks {
            for (source, lines) in refs {
                for line in lines {
                    eprintln!("remaining backlink\t{source}:{line} -> {target}");
                }
            }
        }
        if let Some(Outcome::Failed { message, .. }) = &report.verification_error {
            eprintln!("Backlink verification failed: {message}");
        }
        if code != 0 {
            eprintln!(
                "Resume after reviewing the remaining steps: bsx {cmd} --plan {}",
                recovery.display()
            );
        }
        for w in &plan.review().warnings {
            eprintln!("{:?}\t{}:{}\t{}", w.kind, w.path, w.line, w.text)
        }
    }
    if code == 0
        && let Some(path) = owned
        && let Err(error) = std::fs::remove_file(&path)
    {
        eprintln!(
            "Refactor completed. Recovery file {} could not be removed: {error}",
            path.display()
        );
    }
    Ok(code)
}

pub(crate) fn move_files(
    client: &dyn Library,
    profile: &Profile,
    args: MoveArgs,
) -> ClientResult<i32> {
    let (dry, json) = (args.dry_run, args.json);
    let input = match args.mode().map_err(usage)? {
        MoveMode::Saved(path) => Input::Saved {
            plan: read_plan(&path, false)?,
            path,
        },
        MoveMode::Plan {
            sources,
            destination,
            if_revision,
            update_links,
        } => {
            let pin = if_revision.map(|id| (sources[0].clone(), id));
            Input::Prepared(refactor::prepare(
                client,
                Action::Move {
                    sources,
                    destination,
                    placement: Placement::Auto,
                    update_links,
                },
                pin.as_ref().map(|(p, r)| (p.as_str(), r.as_str())),
            )?)
        }
    };
    execute(client, profile, input, dry, json)
}

pub(crate) fn remove(
    client: &dyn Library,
    profile: &Profile,
    args: RemoveArgs,
) -> ClientResult<i32> {
    let (dry, json) = (args.dry_run, args.json);
    let (path, revision, force) = match args.mode().map_err(usage)? {
        RemoveMode::Saved(path) => {
            return execute(
                client,
                profile,
                Input::Saved {
                    plan: read_plan(&path, true)?,
                    path,
                },
                dry,
                json,
            );
        }
        RemoveMode::Redirect {
            path,
            replacement,
            if_revision,
        } => {
            if !dry && if_revision.is_none() {
                return Err(usage(
                    "direct redirect requires --if-revision; preview with --dry-run and apply the saved plan",
                ));
            }
            let prepared = refactor::prepare(
                client,
                Action::Redirect {
                    source: path.clone(),
                    replacement,
                },
                if_revision.as_deref().map(|id| (path.as_str(), id)),
            )?;
            return execute(client, profile, Input::Prepared(prepared), dry, json);
        }
        RemoveMode::Checked { path, if_revision } => (path, if_revision, false),
        RemoveMode::Forced { path, if_revision } => (path, Some(if_revision), true),
    };
    let path = path.as_str();
    let current = client
        .current_entry(path, brains_application::listing::ListSource::Store)?
        .filter(|e| e.state == "live")
        .ok_or_else(|| brains_domain::DomainError::NotFound { path: path.into() })?;
    if revision
        .as_ref()
        .is_some_and(|rev| rev != &current.revision)
    {
        return Err(brains_domain::DomainError::RevisionConflict {
            path: path.into(),
            current_revision: Some(current.revision),
        }
        .into());
    }
    let backlinks = if force {
        Default::default()
    } else {
        refactor::live_referrers(client, path)?
    };
    let blocked = !force && !backlinks.is_empty();
    if json && (blocked || dry) {
        super::print_pretty(
            &serde_json::json!({"path":path,"base_revision":current.revision,"backlinks":backlinks,"blocked":blocked}),
        )?
    } else if !json {
        for (source, lines) in &backlinks {
            for line in lines {
                eprintln!("backlink\t{source}:{line} -> {path}")
            }
        }
    }
    if blocked {
        eprintln!(
            "Live backlinks remain. Use --redirect REPLACEMENT to update them, or --force to leave them dangling."
        );
        return Ok(5);
    }
    if dry {
        if !json {
            println!("trash\t{path}\t{}", current.revision)
        }
        return Ok(0);
    }
    let expected = revision.ok_or_else(|| {
        usage("trash requires the reviewed --if-revision; --dry-run prints the current revision")
    })?;
    let result = client.delete(path, &expected, None)?;
    super::files::report_index_state(&result);
    if json {
        #[derive(serde::Serialize)]
        struct Deleted<'a> {
            base_revision: &'a str,
            #[serde(flatten)]
            committed: brains_api_types::MutationResult,
        }
        super::print_pretty(&Deleted {
            base_revision: &expected,
            committed: result,
        })?;
    } else {
        println!(
            "trashed {path} from {expected} gen={} rev={}",
            result.entry.generation, result.entry.revision
        );
    }
    Ok(0)
}
