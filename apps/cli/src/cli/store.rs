use std::path::PathBuf;

#[derive(clap::Subcommand)]
pub(super) enum StoreCommand {
    /// Migrate all v1 vaults, including detached revisions and unreferenced blobs.
    Migrate {
        /// Existing offline v1 data directory containing vaults/.
        #[arg(long)]
        from: PathBuf,
        /// New destination. It must not exist and its parent must already exist.
        #[arg(long)]
        to: PathBuf,
        /// Accept listed missing historical provenance objects in the v1 source.
        #[arg(long)]
        accept_missing_provenance: bool,
        /// Emit a JSON inventory, including original keys and checksums of unreferenced blobs.
        #[arg(long)]
        json: bool,
    },
}

pub(super) fn run(command: StoreCommand) -> i32 {
    let StoreCommand::Migrate {
        from,
        to,
        accept_missing_provenance,
        json,
    } = command;
    let report =
        match brains_client::archive::migrate_native_store(&from, &to, accept_missing_provenance) {
            Ok(report) => report,
            Err(error) => {
                eprintln!("bsx: {error}");
                return error.exit_code();
            }
        };
    if json {
        println!(
            "{}",
            serde_json::to_string(&report).expect("migration report serializes")
        );
        return 0;
    }
    for detail in report.inventory {
        println!(
            "Vault {}: {} HEAD-reachable revisions, {} detached provenance revisions, {} orphan revisions, {} blobs, {} vacant HEADs, {} unknown files.",
            detail.vault,
            detail.reachable,
            detail.detached,
            detail.orphan,
            detail.blobs,
            detail.vacant_heads.len(),
            detail.unknown_files.len()
        );
        for file in detail.vacant_heads {
            println!("  vacant HEAD: {file:?}");
        }
        for file in detail.unknown_files {
            println!("  unknown, not copied: {file:?}");
        }
        for file in detail.derived_files {
            println!("  derived, not copied: {file:?}");
        }
        for blob in detail.unreferenced_blobs {
            println!(
                "  unreferenced blob: {:?}, {} bytes, SHA-256 {}",
                blob.key, blob.size, blob.sha256
            );
        }
        if detail.semantic_reindex_required {
            println!(
                "  Semantic indexing waits for an explicit bsx reindex --all-pages. Reindexing may incur provider charges."
            );
        }
    }
    for path in report.unknown_files {
        println!("unknown, not copied: {path:?}");
    }
    for path in report.derived_files {
        println!("derived, not copied: {path:?}");
    }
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
