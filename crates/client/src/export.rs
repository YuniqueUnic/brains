//! Working-tree export over HTTP primitives (design §11.1, §14.4): paginate
//! authoritative heads, download each live file, verify digests, apply the
//! portability checks, publish atomically with a manifest. Per-file
//! consistency — never a whole-vault snapshot claim.

use crate::materialize::Materialization;
use serde::{Deserialize, Serialize};

use crate::endpoint::FileEndpoint;
use crate::{ClientError, ClientResult};

mod publish;
pub(crate) use publish::publish_dir_no_replace;

#[derive(Serialize, Deserialize)]
pub(crate) struct ManifestEntry {
    pub path: String,
    pub revision: String,
    pub generation: i64,
    pub sha256: String,
    pub size: i64,
    pub executable_restored: bool,
    pub executable: bool,
    pub media_type: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ManifestTombstone {
    pub path: String,
    pub revision: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Manifest {
    pub format: String,
    pub format_version: u32,
    pub vault: String,
    pub consistency: String,
    pub started_at: String,
    pub finished_at: String,
    pub history_verified: bool,
    pub entries: Vec<ManifestEntry>,
    pub tombstones: Vec<ManifestTombstone>,
}

/// Export the current working tree to a NEW directory `output`.
/// Two phases (design §14.4): enumerate the authoritative listing to the
/// end FIRST, then download each entry's bytes from its recorded immutable
/// revision — a concurrent writer mid-export can neither corrupt a file nor
/// desynchronize the manifest. Fails loudly on collision or portability
/// problems instead of dropping a file (design §6.2, U16).
pub fn export_working_tree(
    client: &dyn FileEndpoint,
    output: &std::path::Path,
    vault: &str,
) -> ClientResult<String> {
    let adapter = crate::retry::RetryingEndpoint::new(client, Default::default());
    let client: &dyn FileEndpoint = &adapter;
    publish_directory(output, |staging| {
        let manifest = export_into_staging(client, staging, vault, now_rfc3339())?;
        Ok(serde_json::json!({"output": output, "files": manifest.entries.len(), "tombstones": manifest.tombstones.len()}).to_string())
    })
}

/// Publish a complete new directory in one rename after all entries and its manifest are written.
pub(crate) fn publish_directory<T>(
    output: &std::path::Path,
    write: impl FnOnce(&std::path::Path) -> ClientResult<T>,
) -> ClientResult<T> {
    if output.symlink_metadata().is_ok() {
        return Err(crate::endpoint::invalid("output already exists"));
    }
    let parent = output
        .parent()
        .ok_or_else(|| crate::endpoint::invalid("output needs a parent directory"))?;
    let staging = parent.join(format!(
        ".brains-export-{}",
        brains_domain::HexId::generate()
    ));
    std::fs::create_dir_all(parent).map_err(io_err)?;
    std::fs::create_dir(&staging).map_err(io_err)?;
    let result = (|| {
        let report = write(&staging)?;
        publish_dir_no_replace(&staging, output).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                crate::endpoint::invalid(&format!("output already exists: {}", output.display()))
            } else {
                ClientError::transport(format!("could not publish {}: {error}", output.display()))
            }
        })?;
        Ok(report)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

fn export_into_staging(
    client: &dyn FileEndpoint,
    staging: &std::path::Path,
    vault: &str,
    started_at: String,
) -> ClientResult<Manifest> {
    // Phase 1: enumerate the authoritative listing to the end.
    let listed = client.current_files()?;
    let mut tree = Materialization::prepare(
        listed
            .iter()
            .filter(|entry| entry.state == "live")
            .map(|entry| entry.path.as_str()),
        None,
        [],
    )?;

    // Phase 2: download each entry's recorded immutable revision.
    let mut entries: Vec<ManifestEntry> = Vec::new();
    let mut tombstones: Vec<ManifestTombstone> = Vec::new();
    for entry in &listed {
        if entry.state == "trashed" {
            tombstones.push(ManifestTombstone {
                path: entry.path.clone(),
                revision: entry.revision.clone(),
            });
            continue;
        }
        // The authoritative digest lives on the revision record (store
        // listing entries carry none): fetch it, download the immutable
        // bytes, and refuse any mismatch — the §14.5 recovery premise.
        let content = tree.create(staging, client, entry)?;
        restore_executable(&staging.join(&entry.path), content.executable)?;
        entries.push(ManifestEntry {
            path: entry.path.clone(),
            revision: entry.revision.clone(),
            generation: entry.generation,
            sha256: content.sha256,
            size: content.size,
            executable_restored: cfg!(unix),
            executable: content.executable,
            media_type: content.media_type,
        });
    }

    let manifest = Manifest {
        format: "brains-working-tree".into(),
        format_version: 2,
        vault: vault.to_owned(),
        consistency: "per_file".into(),
        started_at,
        finished_at: now_rfc3339(),
        history_verified: false,
        entries,
        tombstones,
    };
    let brain_dir = staging.join(".brain");
    std::fs::create_dir(&brain_dir).map_err(io_err)?;
    std::fs::write(
        brain_dir.join("export-manifest.json"),
        serde_json::to_vec_pretty(&manifest).map_err(|e| ClientError::transport(e.to_string()))?,
    )
    .map_err(io_err)?;
    Ok(manifest)
}

fn io_err(e: std::io::Error) -> ClientError {
    ClientError::transport(format!("working tree I/O: {e}"))
}

fn now_rfc3339() -> String {
    // The client keeps timestamps minimal: the server owns authoritative time.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    time::OffsetDateTime::from_unix_timestamp(secs as i64)
        .ok()
        .and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_default()
}

fn restore_executable(path: &std::path::Path, executable: bool) -> ClientResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path).map_err(io_err)?.permissions();
        let mode = permissions.mode();
        permissions.set_mode(if executable {
            mode | 0o111
        } else {
            mode & !0o111
        });
        std::fs::set_permissions(path, permissions).map_err(io_err)?;
    }
    #[cfg(not(unix))]
    let _ = (path, executable);
    Ok(())
}
