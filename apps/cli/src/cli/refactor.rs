use std::path::PathBuf;

#[derive(clap::Args)]
pub(crate) struct MoveArgs {
    /// One or more source files/folders, followed by their destination.
    #[arg(value_names=["PATH"], num_args=2.., required_unless_present="plan",conflicts_with="plan")]
    pub paths: Vec<String>,
    /// Require this revision for a single file source.
    #[arg(long, conflicts_with = "plan")]
    pub if_revision: Option<String>,
    /// Leave Markdown destinations unchanged.
    #[arg(long, conflicts_with = "plan")]
    pub no_update_links: bool,
    /// Read a previously reviewed move plan from a file or "-" for stdin.
    #[arg(long)]
    pub plan: Option<PathBuf>,
    /// Show the exact revision-pinned plan without writing.
    #[arg(long)]
    pub dry_run: bool,
    #[arg(long)]
    pub json: bool,
}

#[derive(clap::Args)]
pub(crate) struct RemoveArgs {
    #[arg(required_unless_present = "plan", conflicts_with = "plan")]
    pub path: Option<String>,
    #[arg(long, conflicts_with = "plan")]
    pub if_revision: Option<String>,
    /// Trash even when live notes still link here.
    #[arg(long,conflicts_with_all=["redirect","plan"])]
    pub force: bool,
    /// Rewrite backlinks to this live replacement before trashing the old path.
    #[arg(long, conflicts_with = "plan")]
    pub redirect: Option<String>,
    /// Apply a reviewed redirect plan from a file or "-" for stdin.
    #[arg(long)]
    pub plan: Option<PathBuf>,
    #[arg(long)]
    pub dry_run: bool,
    #[arg(long)]
    pub json: bool,
}

pub(crate) enum MoveMode {
    Saved(PathBuf),
    Plan {
        sources: Vec<String>,
        destination: String,
        if_revision: Option<String>,
        update_links: bool,
    },
}
impl MoveArgs {
    pub(crate) fn mode(self) -> Result<MoveMode, String> {
        if let Some(path) = self.plan {
            return Ok(MoveMode::Saved(path));
        }
        let mut sources = self.paths;
        let destination = sources
            .pop()
            .filter(|_| !sources.is_empty())
            .ok_or("provide a source and destination")?;
        if self.if_revision.is_some() && (sources.len() != 1 || sources[0].ends_with('/')) {
            return Err("--if-revision requires exactly one file source".into());
        }
        Ok(MoveMode::Plan {
            sources,
            destination,
            if_revision: self.if_revision,
            update_links: !self.no_update_links,
        })
    }
}
pub(crate) enum RemoveMode {
    Saved(PathBuf),
    Redirect {
        path: String,
        replacement: String,
        if_revision: Option<String>,
    },
    Checked {
        path: String,
        if_revision: Option<String>,
    },
    Forced {
        path: String,
        if_revision: String,
    },
}
impl RemoveArgs {
    pub(crate) fn mode(self) -> Result<RemoveMode, String> {
        if let Some(file) = self.plan {
            return Ok(RemoveMode::Saved(file));
        }
        let path = self.path.ok_or("a path or --plan is required")?;
        match (self.redirect, self.force) {
            (Some(replacement), false) => Ok(RemoveMode::Redirect {
                path,
                replacement,
                if_revision: self.if_revision,
            }),
            (None, true) => Ok(RemoveMode::Forced {
                path,
                if_revision: self
                    .if_revision
                    .ok_or("--force requires a reviewed --if-revision")?,
            }),
            (None, false) => Ok(RemoveMode::Checked {
                path,
                if_revision: self.if_revision,
            }),
            _ => Err("--redirect and --force are mutually exclusive".into()),
        }
    }
}
