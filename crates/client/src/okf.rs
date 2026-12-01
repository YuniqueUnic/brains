//! Open Knowledge Format v0.2 interop (issue #20): export a conformant
//! bundle, import one (reserved `index.md`/`log.md` are ordinary files, never
//! concepts), regenerate scope indexes on demand, and a conformance mode for
//! `check`. Spec: OKF §6.1 root-relative links, §8 index files, §4.1/§5/§7
//! frontmatter families.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::check::{CheckFinding, CheckReport};
use brains_format::{CheckRule, split_frontmatter};
use serde::Serialize;

use crate::endpoint::FileEndpoint;
use crate::materialize::Materialization;
use crate::{ClientError, ClientResult};

/// Reserved OKF file names: generated as directory indexes/logs, imported as
/// ordinary files, never treated as concepts.
pub const INDEX_FILE: &str = "index.md";
pub const LOG_FILE: &str = "log.md";
pub const OKF_VERSION: &str = "0.2";

const DEFAULT_TYPE: &str = "Note";

fn invalid(message: &str) -> ClientError {
    ClientError::invalid("OKF_INVALID", message)
}

/// One concept entry of a directory index (OKF §8).
#[derive(Clone, Serialize)]
struct IndexEntry {
    path: String,
    title: String,
    description: String,
}

/// Generate one directory's `index.md` body: a bulleted list of child notes
/// (excluding reserved files) with titles and descriptions, root-relative
/// links (OKF §6.1, §8).
fn render_index(dir: &str, entries: &[IndexEntry], version: Option<&str>) -> String {
    let heading = if dir.is_empty() {
        "# Index".to_owned()
    } else {
        format!("# Index — {dir}")
    };
    let mut frontmatter = "---\ntype: Index\n".to_owned();
    if let Some(version) = version {
        frontmatter.push_str(&format!("okf_version: \"{version}\"\n"));
    }
    if !dir.is_empty() {
        frontmatter.push_str(&format!("title: Index — {dir}\n"));
    }
    frontmatter.push_str("---\n\n");
    let mut text = format!("{frontmatter}{heading}\n\n");
    let root = dir.trim_end_matches('/');
    for entry in entries {
        let root_relative = format!("/{root}/{}", entry.path);
        if entry.description.is_empty() {
            text.push_str(&format!("- [{}]({})\n", entry.title, root_relative));
        } else {
            text.push_str(&format!(
                "- [{}]({}) — {}\n",
                entry.title, root_relative, entry.description
            ));
        }
    }
    text.push('\n');
    text
}

/// `bsx export --format okf`: write the current tree as an OKF bundle.
/// Concept files export byte-identical (unknown keys survive round trips);
/// `index.md` per directory is generated from titles/descriptions; `log.md`
/// is generated only when `with_log` is set, date-grouped and newest first.
/// Notes missing a `type` are left untouched and reported by `check --okf`
/// instead of being rewritten here — history stays immutable.
pub fn export_okf(
    endpoint: &dyn FileEndpoint,
    output: &Path,
    with_log: bool,
) -> ClientResult<usize> {
    let files: Vec<_> = endpoint
        .current_files()?
        .into_iter()
        .filter(|entry| entry.state == "live")
        .collect();
    let stored: BTreeSet<_> = files.iter().map(|entry| entry.path.as_str()).collect();
    // An exact stored index or log owns that name. Every other generated name participates
    // in the same preflight as the stored files, including their directory components.
    let mut indexes = BTreeMap::<String, Vec<IndexEntry>>::new();
    indexes.insert(INDEX_FILE.to_owned(), Vec::new());
    for path in &stored {
        if let Some(index) = concept_index(path) {
            indexes.entry(index).or_default();
        }
    }
    indexes.retain(|path, _| !stored.contains(path.as_str()));
    let generate_log = with_log && !stored.contains(LOG_FILE);
    let mut tree = Materialization::prepare(
        stored
            .iter()
            .copied()
            .chain(indexes.keys().map(String::as_str))
            .chain(generate_log.then_some(LOG_FILE)),
        None,
        [],
    )?;
    let written = files.len() + indexes.len() + usize::from(generate_log);

    crate::export::publish_directory(output, |staging| {
        let mut logs = Vec::new();
        for entry in &files {
            let bytes = endpoint.revision_bytes(&entry.path, &entry.revision)?;
            let name = entry.path.rsplit('/').next().unwrap_or(&entry.path);
            if is_markdown(name) {
                let text = std::str::from_utf8(&bytes)
                    .map_err(|_| invalid(&format!("{} is not UTF-8", entry.path)))?;
                if let Some(entries) =
                    concept_index(&entry.path).and_then(|key| indexes.get_mut(&key))
                {
                    let fm = split_frontmatter(text)
                        .0
                        .map(brains_format::frontmatter::parse);
                    entries.push(IndexEntry {
                        path: name.to_owned(),
                        title: fm
                            .as_ref()
                            .and_then(|fm| fm.title.clone())
                            .unwrap_or_else(|| name.to_owned()),
                        description: fm.and_then(|fm| fm.description).unwrap_or_default(),
                    });
                }
            }
            tree.write_new(staging, &entry.path, &bytes)?;
            if generate_log {
                logs.push((
                    entry.updated_at.as_deref().unwrap_or_default(),
                    entry.path.as_str(),
                ));
            }
        }
        for (path, entries) in indexes {
            let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
            let body = render_index(dir, &entries, dir.is_empty().then_some(OKF_VERSION));
            tree.write_new(staging, &path, body.as_bytes())?;
        }
        if generate_log {
            logs.sort_by(|a, b| b.0.cmp(a.0));
            let mut body = String::from("---\ntype: Log\n---\n\n# Log\n\n");
            let mut current_date = "";
            for (updated_at, path) in logs {
                let date = updated_at.get(..10).unwrap_or("");
                if date != current_date {
                    body.push_str(&format!("\n## {date}\n\n"));
                    current_date = date;
                }
                body.push_str(&format!("- {path}\n"));
            }
            tree.write_new(staging, LOG_FILE, body.as_bytes())?;
        }
        Ok(written)
    })
}

fn is_markdown(name: &str) -> bool {
    name.ends_with(".md") || name.ends_with(".markdown")
}

fn index_path(dir: &str) -> String {
    if dir.is_empty() {
        INDEX_FILE.to_owned()
    } else {
        format!("{dir}/{INDEX_FILE}")
    }
}

fn concept_index(path: &str) -> Option<String> {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    (is_markdown(name) && name != INDEX_FILE && name != LOG_FILE).then(|| index_path(dir))
}

/// `bsx index [--prefix <dir>]`: regenerate `<dir>/index.md` inside the store
/// from the current listing. Hand-written indexes stop drifting by being
/// rewritten from the authoritative list; the note is committed with the
/// usual CAS rules (create-only when missing, `--if-revision` when present).
pub fn rebuild_scope_index(
    endpoint: &dyn FileEndpoint,
    prefix: &str,
    if_revision: Option<&str>,
) -> ClientResult<String> {
    let prefix = brains_domain::path::normalize_prefix(Some(prefix)).unwrap_or("");
    let files = endpoint.current_files()?;
    let mut entries = Vec::new();
    let dir = prefix.to_owned();
    for entry in &files {
        if entry.state != "live" {
            continue;
        }
        let (entry_dir, name) = match entry.path.rsplit_once('/') {
            Some((d, n)) => (d.to_owned(), n.to_owned()),
            None => (String::new(), entry.path.clone()),
        };
        if entry_dir != dir || name == INDEX_FILE || name == LOG_FILE {
            continue;
        }
        let bytes = endpoint.revision_bytes(&entry.path, &entry.revision)?;
        let title = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| {
                let (yaml, body) = split_frontmatter(text);
                let fm = yaml.map(brains_format::frontmatter::parse);
                brains_format::extract_title(fm.as_ref().and_then(|fm| fm.title.as_deref()), body)
            })
            .unwrap_or_else(|| name.clone());
        let description = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| split_frontmatter(text).0)
            .and_then(|yaml| brains_format::frontmatter::parse(yaml).description)
            .unwrap_or_default();
        entries.push(IndexEntry {
            path: name,
            title,
            description,
        });
    }
    let body = render_index(&dir, &entries, None);
    let path = index_path(&dir);
    let precondition = match endpoint_current_revision(endpoint, &path)? {
        None => crate::Precondition::Create,
        Some(rev) => match if_revision {
            Some(expected) if expected == rev => crate::Precondition::IfRevision(rev),
            _ => {
                return Err(ClientError {
                    status: 412,
                    code: Some("REVISION_CONFLICT".into()),
                    message: format!("{path} exists at revision {rev}; pass --if-revision"),
                    current_revision: Some(rev),
                    retry_after: None,
                });
            }
        },
    };
    endpoint.put(&path, body.as_bytes(), "text/markdown", false, precondition)?;
    Ok(path)
}

fn endpoint_current_revision(
    endpoint: &dyn FileEndpoint,
    path: &str,
) -> ClientResult<Option<String>> {
    Ok(endpoint
        .current_files()?
        .into_iter()
        .find(|entry| entry.path == path && entry.state == "live")
        .map(|entry| entry.revision))
}

/// OKF conformance findings for `bsx check --okf` (issue #20): every
/// non-reserved `.md` has parseable frontmatter with a non-empty `type`;
/// reserved files follow the spec. Missing optional fields, unknown types and
/// broken links stay warnings per the spec.
pub fn okf_conformance(
    endpoint: &dyn FileEndpoint,
    prefix: Option<&str>,
) -> ClientResult<CheckReport> {
    let mut report = CheckReport::default();
    let files = endpoint.current_files()?;
    for entry in &files {
        if entry.state != "live" {
            continue;
        }
        if let Some(prefix) = prefix
            && !brains_domain::path::prefix_has(prefix, &entry.path)
        {
            continue;
        }
        let name = entry.path.rsplit('/').next().unwrap_or(&entry.path);
        let reserved = name == INDEX_FILE || name == LOG_FILE;
        if !is_markdown(name) {
            continue;
        }
        report.checked += 1;
        let bytes = endpoint.revision_bytes(&entry.path, &entry.revision)?;
        let Ok(text) = std::str::from_utf8(&bytes) else {
            report.skipped += 1;
            continue;
        };
        let (yaml, _) = split_frontmatter(text);
        let Some(yaml) = yaml else {
            report.findings.push(CheckFinding {
                rule: CheckRule::OkfFrontmatterMissing,
                path: entry.path.clone(),
                hint: "non-reserved markdown needs parseable frontmatter with a type".into(),
            });
            continue;
        };
        let fm = brains_format::frontmatter::parse(yaml);
        let mut findings = Vec::new();
        if reserved {
            // Reserved files follow the spec: index/log types.
            if fm
                .type_
                .as_deref()
                .is_none_or(|t| t != "Index" && t != "Log")
            {
                findings.push(CheckFinding {
                    rule: CheckRule::OkfReservedType,
                    path: entry.path.clone(),
                    hint: format!("reserved file `{name}` must declare type: Index or Log"),
                });
            }
        } else if fm.type_.as_deref().is_none_or(str::is_empty) {
            findings.push(CheckFinding {
                rule: CheckRule::OkfTypeMissing,
                path: entry.path.clone(),
                hint: format!("frontmatter needs a non-empty type (default `{DEFAULT_TYPE}`)"),
            });
        }
        for warning in &fm.warnings {
            findings.push(CheckFinding {
                rule: CheckRule::OkfFrontmatterWarning,
                path: entry.path.clone(),
                hint: warning.clone(),
            });
        }
        report.findings.extend(
            findings
                .into_iter()
                .filter(|finding| !fm.ignored_checks.contains(&finding.rule)),
        );
    }
    Ok(report)
}
