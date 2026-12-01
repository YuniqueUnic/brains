//! Separate clap argument builders keep their debug stack frames small on Windows.

#[derive(clap::Args)]
pub(super) struct PutArgs {
    pub(super) path: String,
    #[arg(long)]
    pub(super) from: Option<String>,
    #[arg(long)]
    pub(super) create: bool,
    #[arg(long)]
    pub(super) if_revision: Option<String>,
    #[arg(long)]
    pub(super) content_type: Option<String>,
    #[arg(long)]
    pub(super) operation_id: Option<String>,
}

#[derive(clap::Args)]
pub(super) struct SearchArgs {
    pub(super) query: String,
    #[arg(long, default_value = "literal")]
    pub(super) mode: String,
    #[arg(long)]
    pub(super) prefix: Option<String>,
    #[arg(long)]
    pub(super) tag: Vec<String>,
    /// draft | stable | deprecated
    #[arg(long)]
    pub(super) status: Option<String>,
    /// Note frontmatter type, exact match
    #[arg(long)]
    pub(super) type_: Option<String>,
    /// unverified | machine-confirmed | human-reviewed
    #[arg(long)]
    pub(super) trust: Option<String>,
    /// Only notes past their stale_after date
    #[arg(long, conflicts_with = "fresh")]
    pub(super) stale: bool,
    /// Only notes not past their stale_after date
    #[arg(long)]
    pub(super) fresh: bool,
    #[arg(long)]
    pub(super) json: bool,
    /// Stop after this many pages even if incomplete (exit code 7).
    #[arg(long)]
    pub(super) max_pages: Option<usize>,
}

#[derive(clap::Args)]
pub(super) struct ImportUrlArgs {
    pub(super) url: String,
    pub(super) path: String,
    /// Prefer the rendered step even when static HTML yields text.
    #[arg(long)]
    pub(super) render: bool,
    /// Also allow http:// (intranet / local development).
    #[arg(long)]
    pub(super) allow_http: bool,
    /// Exempt this host or IP from the private-target refusal (repeatable).
    #[arg(long = "allow-host")]
    pub(super) allow_host: Vec<String>,
    /// Ignore robots.txt for this fetch.
    #[arg(long)]
    pub(super) ignore_robots: bool,
    #[arg(long, default_value_t = 30)]
    pub(super) timeout_secs: u64,
    /// Maximum response size in bytes.
    #[arg(long, default_value_t = 10 * 1024 * 1024)]
    pub(super) max_bytes: usize,
}
