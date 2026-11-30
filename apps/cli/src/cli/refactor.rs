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
