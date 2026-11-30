//! Preview, save, apply and resume reviewed vault refactors.
use crate::cli::refactor::{MoveArgs, RemoveArgs};
use brains_client::{
    ClientError, ClientResult, Library,
    refactor::{self, Action, Outcome, Placement, Plan, StepKind},
};
use std::{
    fs::File,
    io::{self, BufReader, Read, Write},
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
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Native(Plan),
        Preview { plan: Plan },
    }
    let saved: Saved = serde_json::from_reader(BufReader::new(reader))
        .map_err(|e| usage(format!("invalid plan: {e}")))?;
    let plan = match saved {
        Saved::Native(plan) | Saved::Preview { plan } => plan,
    };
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
fn preview<'a>(client: &dyn Library, plan: &'a Plan) -> ClientResult<Vec<Preview<'a>>> {
    use brains_client::{endpoint::FileEndpoint, retry::RetryingEndpoint};
    let reader = RetryingEndpoint::new(client, Default::default());
    let mut rows = Vec::new();
    for r in &plan.review().rewrites {
        let (path, id) = plan.input(r)?;
        let bytes = reader.revision_bytes(path, id.as_str())?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| usage("reviewed note is not UTF-8 Markdown"))?;
        for (edit, line) in r.edits.iter().zip(r.lines(text)) {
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
fn recovery_file(plan: &Plan) -> io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "brains-refactor-{}-{}.json",
        plan.review().operation_id,
        brains_domain::HexId::generate()
    ));
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path)?;
    serde_json::to_writer_pretty(&mut file, plan)?;
    writeln!(file)?;
    file.sync_all()?;
    Ok(path)
}

fn execute(
    client: &dyn Library,
    plan: Plan,
    saved: Option<&Path>,
    dry: bool,
    json: bool,
) -> ClientResult<i32> {
    if dry {
        plan.validate(&refactor::vault_name(client)?)?;
        let rows = preview(client, &plan)?;
        if json {
            super::print_pretty(&serde_json::json!({"plan":plan,"preview":rows}))?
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
    let owned = if saved.is_none_or(|p| p == Path::new("-")) {
        Some(recovery_file(&plan).map_err(|e| {
            ClientError::transport(format!(
                "could not persist the recovery plan before applying: {e}"
            ))
        })?)
    } else {
        None
    };
    let recovery = owned.as_deref().or(saved).expect("recoverable plan");
    eprintln!("Recovery plan: bsx {cmd} --plan {}", recovery.display());
    let report = refactor::apply(client, &plan)?;
    let code = report.exit_code();
    if json {
        super::print_pretty(
            &serde_json::json!({"plan":plan,"steps":report.steps,"operation_id":plan.review().operation_id}),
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

pub(crate) fn move_files(client: &dyn Library, mut args: MoveArgs) -> ClientResult<i32> {
    let plan = if let Some(path) = &args.plan {
        read_plan(path, false)?
    } else {
        let target = args
            .paths
            .pop()
            .ok_or_else(|| usage("provide at least one source and a destination"))?;
        if args.if_revision.is_some() && (args.paths.len() != 1 || args.paths[0].ends_with('/')) {
            return Err(usage("--if-revision requires exactly one file source"));
        }
        let expected = args
            .if_revision
            .as_deref()
            .map(|id| (args.paths[0].clone(), id));
        refactor::prepare(
            client,
            Action::Move {
                sources: args.paths,
                destination: target,
                placement: Placement::Auto,
                update_links: !args.no_update_links,
            },
            expected.as_ref().map(|(p, id)| (p.as_str(), *id)),
        )?
    };
    execute(client, plan, args.plan.as_deref(), args.dry_run, args.json)
}

pub(crate) fn remove(client: &dyn Library, args: RemoveArgs) -> ClientResult<i32> {
    if let Some(input) = &args.plan {
        return execute(
            client,
            read_plan(input, true)?,
            Some(input),
            args.dry_run,
            args.json,
        );
    }
    let path = args
        .path
        .as_deref()
        .ok_or_else(|| usage("provide a file to trash"))?;
    if let Some(replacement) = args.redirect {
        let plan = refactor::prepare(
            client,
            Action::Redirect {
                source: path.into(),
                replacement,
            },
            args.if_revision.as_deref().map(|id| (path, id)),
        )?;
        return execute(client, plan, None, args.dry_run, args.json);
    }
    let current = client
        .current_entry(path, brains_application::listing::ListSource::Store)?
        .filter(|e| e.state == "live")
        .ok_or_else(|| brains_domain::DomainError::NotFound { path: path.into() })?;
    if args
        .if_revision
        .as_ref()
        .is_some_and(|rev| rev != &current.revision)
    {
        return Err(brains_domain::DomainError::RevisionConflict {
            path: path.into(),
            current_revision: Some(current.revision),
        }
        .into());
    }
    let backlinks = if args.force {
        Default::default()
    } else {
        refactor::live_referrers(client, path)?
    };
    let blocked = !args.force && !backlinks.is_empty();
    if args.json && (blocked || args.dry_run) {
        super::print_pretty(
            &serde_json::json!({"path":path,"base_revision":current.revision,"backlinks":backlinks,"blocked":blocked}),
        )?
    } else if !args.json {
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
    if args.dry_run {
        if !args.json {
            println!("trash\t{path}\t{}", current.revision)
        }
        return Ok(0);
    }
    if args.json {
        return super::print_pretty(&client.delete(path, &current.revision, None)?).map(|()| 0);
    }
    super::files::rm(client, path, &current.revision)
}
