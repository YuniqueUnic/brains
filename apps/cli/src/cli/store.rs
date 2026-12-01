use std::path::PathBuf;

#[derive(clap::Subcommand)]
pub(super) enum StoreCommand {
    /// Migrate all reachable histories from an offline native v1 store into a new v2 store.
    Migrate {
        /// Existing v1 data directory containing vaults/.
        #[arg(long)]
        from: PathBuf,
        /// New or empty destination data directory.
        #[arg(long)]
        to: PathBuf,
        /// Accept listed missing historical provenance objects in the v1 source.
        #[arg(long)]
        accept_missing_provenance: bool,
    },
}

pub(super) fn run(command: StoreCommand) -> i32 {
    let StoreCommand::Migrate {
        from,
        to,
        accept_missing_provenance,
    } = command;
    let report =
        match brains_client::archive::migrate_native_store(&from, &to, accept_missing_provenance) {
            Ok(report) => report,
            Err(error) => {
                eprintln!("bsx: {error}");
                return error.exit_code();
            }
        };
    for warning in report.warnings {
        eprintln!("warning: {warning}");
    }
    for file in report.copied {
        println!("copied: {file}");
    }
    println!(
        "Verified {} vault(s), {} paths, {} revisions, {} blobs and {} tombstones; indexes rebuilt.",
        report.vaults, report.paths, report.revisions, report.blobs, report.tombstones
    );
    println!(
        "To switch, set the data directory (local profile data_dir or server --data-dir) to {}.",
        report.destination.display()
    );
    0
}
