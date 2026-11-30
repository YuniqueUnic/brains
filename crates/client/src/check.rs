//! Read-only vault quality report (issue #14): stale notes, unconfirmed
//! agent claims, unsupported inferences, broken links and frontmatter
//! warnings. Works identically in local and remote mode over the existing
//! Library API — no server endpoint, no writes, one body at a time so large
//! vaults never load every file at once.

use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

use brains_format::markdown::{DocumentLink, LinkKind, Markdown, SpanKind};
use brains_format::{CheckRule, Frontmatter, NoteStatus, split_frontmatter};

use crate::ClientResult;
use crate::endpoint::FileEndpoint;

/// One finding: the rule that fired, where, and a short fix hint.
#[derive(Clone, Debug, Serialize)]
pub struct CheckFinding {
    pub rule: CheckRule,
    pub path: String,
    pub hint: String,
}

#[derive(Default, Serialize)]
pub struct CheckReport {
    pub findings: Vec<CheckFinding>,
    pub checked: usize,
    pub skipped: usize,
}

impl CheckReport {
    pub fn clean(&self) -> bool {
        self.findings.is_empty()
    }
}

/// One scanned note's locally-derived facts. Deprecated backlinks need the
/// per-note status map, so notes are collected before those rules run.
struct ScannedNote {
    path: brains_domain::VaultPath,
    fm: Frontmatter,
    claims: Claims,
    links: Vec<DocumentLink>,
}

#[derive(Default)]
struct Claims {
    marked: bool,
    confidence: bool,
    footnotes: BTreeSet<String>,
}

impl Claims {
    fn from_document(document: &Markdown) -> Self {
        let mut claims = Self::default();
        for span in &document.spans {
            match &span.kind {
                SpanKind::Footnote(id) => {
                    claims.footnotes.insert(id.to_string());
                }
                SpanKind::Text { value, starts_line } => {
                    let text = value.trim_start().to_ascii_lowercase();
                    claims.marked |= *starts_line
                        && (text.starts_with("inference:")
                            || text.starts_with("推断：")
                            || text.starts_with("推断:"));
                    claims.confidence |= text.contains("confidence")
                        || text.contains("置信")
                        || text.contains("概率");
                }
                _ => {}
            }
        }
        claims
    }
}

/// Scan every live note under `prefix` (None = whole vault). Read failures
/// are findings, never silent skips.
pub fn run_check(
    endpoint: &dyn FileEndpoint,
    prefix: Option<&str>,
    today: &str,
) -> ClientResult<CheckReport> {
    let mut report = CheckReport::default();
    let files = endpoint.current_files()?;
    let live: BTreeSet<String> = files
        .iter()
        .filter(|entry| entry.state == "live")
        .map(|entry| entry.path.clone())
        .collect();
    let paths = live.iter().map(String::as_str).collect();
    let mut anchors = BTreeMap::<String, BTreeSet<String>>::new();
    let mut scanned: Vec<ScannedNote> = Vec::new();
    for entry in &files {
        if entry.state != "live" {
            continue;
        }
        if let Some(prefix) = prefix
            && !brains_domain::path::prefix_has(prefix, &entry.path)
        {
            continue;
        }
        report.checked += 1;
        let bytes = match endpoint.revision_bytes(&entry.path, &entry.revision) {
            Ok(bytes) => bytes,
            Err(error) => {
                report.findings.push(CheckFinding {
                    rule: CheckRule::Unreadable,
                    path: entry.path.clone(),
                    hint: format!("body could not be read: {error}"),
                });
                continue;
            }
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            // Binary attachments: no frontmatter, no links to check.
            report.skipped += 1;
            continue;
        };
        let path = brains_domain::VaultPath::trusted(entry.path.clone());
        let (yaml, body) = split_frontmatter(text);
        let fm = yaml
            .map(brains_format::frontmatter::parse)
            .unwrap_or_default();
        let document = Markdown::parse(body);
        let links = document.document_links(&path, &paths, &fm.links);
        if brains_domain::kind::detect_kind(&entry.path, &bytes) == brains_domain::FileKind::Note {
            anchors.insert(path.to_string(), document.headings.clone());
        }
        scanned.push(ScannedNote {
            path,
            fm,
            claims: Claims::from_document(&document),
            links,
        });
    }

    let needed: BTreeSet<_> = scanned
        .iter()
        .flat_map(|n| &n.links)
        .filter(|l| {
            l.kind == LinkKind::Internal && l.fragment.is_some() && !anchors.contains_key(&l.target)
        })
        .map(|l| l.target.as_str())
        .collect();
    for f in files
        .iter()
        .filter(|f| f.state == "live" && needed.contains(f.path.as_str()))
    {
        match endpoint.revision_bytes(&f.path, &f.revision) {
            Ok(bytes) => {
                if brains_domain::kind::detect_kind(&f.path, &bytes)
                    == brains_domain::FileKind::Note
                    && let Ok(text) = std::str::from_utf8(&bytes)
                {
                    let (_, body) = split_frontmatter(text);
                    anchors.insert(f.path.clone(), Markdown::parse(body).headings);
                }
            }
            Err(error) => report.findings.push(CheckFinding {
                rule: CheckRule::Unreadable,
                path: f.path.clone(),
                hint: format!("anchor target could not be read: {error}"),
            }),
        }
    }
    // Link existence runs per note; broken internal targets stay links (they
    // may describe knowledge not yet written) but are reported.
    for note in &scanned {
        for link in &note.links {
            match link.kind {
                LinkKind::Internal => {
                    if !live.contains(&link.target) {
                        report.findings.push(CheckFinding {
                            rule: CheckRule::LinkUnresolved,
                            path: note.path.as_str().to_owned(),
                            hint: format!("internal target `{}` does not exist (yet)", link.target),
                        });
                    } else if anchors
                        .get(&link.target)
                        .and_then(|set| link.anchor_valid(set))
                        == Some(false)
                    {
                        report.findings.push(CheckFinding {
                            rule: CheckRule::LinkFragmentUnresolved,
                            path: note.path.to_string(),
                            hint: format!(
                                "heading `{}#{}` does not exist",
                                link.target,
                                link.fragment.as_deref().unwrap_or_default()
                            ),
                        });
                    }
                }
                LinkKind::OutsideVault => report.findings.push(CheckFinding {
                    rule: CheckRule::LinkOutsideVault,
                    path: note.path.as_str().to_owned(),
                    hint: format!("target `{}` escapes the vault", link.target),
                }),
                LinkKind::External => {}
            }
        }
    }

    // Deprecated notes still linked from live, non-deprecated notes
    // (issue #14): orphaned deprecated notes are fine, live references to a
    // deprecated note are what needs repairing.
    for note in &scanned {
        if note.fm.status != NoteStatus::Deprecated {
            continue;
        }
        let referrers: Vec<&str> = scanned
            .iter()
            .filter(|other| {
                other.path.as_str() != note.path.as_str()
                    && other.fm.status != NoteStatus::Deprecated
                    && other.links.iter().any(|link| {
                        link.kind == LinkKind::Internal && link.target == note.path.as_str()
                    })
            })
            .map(|other| other.path.as_str())
            .collect();
        if !referrers.is_empty() {
            report.findings.push(CheckFinding {
                rule: CheckRule::DeprecatedLinked,
                path: note.path.as_str().to_owned(),
                hint: format!(
                    "deprecated but still linked from: {}; update them to a current source",
                    referrers.join(", ")
                ),
            });
        }
    }

    for note in &scanned {
        analyze_note(&mut report, note, today);
    }
    let ignored: BTreeMap<_, _> = scanned
        .iter()
        .filter(|note| !note.fm.ignored_checks.is_empty())
        .map(|note| (note.path.as_str(), &note.fm.ignored_checks))
        .collect();
    report.findings.retain(|finding| {
        !ignored
            .get(finding.path.as_str())
            .is_some_and(|rules| rules.contains(&finding.rule))
    });
    report
        .findings
        .sort_by(|a, b| a.path.cmp(&b.path).then(a.rule.cmp(&b.rule)));
    Ok(report)
}

/// Per-note content rules; every rule names itself and carries a fix hint.
fn analyze_note(report: &mut CheckReport, note: &ScannedNote, today: &str) {
    let path = &note.path;
    let fm = &note.fm;

    // Frontmatter parse problems (#13) pass through verbatim. Unrecognized
    // keys are legal in OKF (custom fields) and never findings.
    for warning in &fm.warnings {
        if warning.starts_with("ignored unknown key") {
            continue;
        }
        report.findings.push(CheckFinding {
            rule: CheckRule::Frontmatter,
            path: path.as_str().to_owned(),
            hint: warning.clone(),
        });
    }

    if !path.as_str().ends_with(".md") && !path.as_str().ends_with(".markdown") {
        return;
    }

    // Stale: `stale_after` reached, computed against the caller's date.
    if let Some(stale_after) = &fm.stale_after
        && stale_after.as_str() <= today
    {
        report.findings.push(CheckFinding {
            rule: CheckRule::Stale,
            path: path.as_str().to_owned(),
            hint: format!("stale_after {stale_after} reached; re-verify, update or deprecate"),
        });
    }

    // Checkpoint notes are continuity state (issue #15), not knowledge
    // claims: the unconfirmed/inferred rules do not apply to them.
    if fm.type_.as_deref() == Some("Checkpoint") {
        return;
    }

    // Agent-written and never confirmed.
    let machine_generated = fm
        .generated_by
        .as_deref()
        .is_some_and(|by| !by.starts_with("human:"));
    if machine_generated && fm.verified.is_empty() {
        report.findings.push(CheckFinding {
            rule: CheckRule::Unconfirmed,
            path: path.as_str().to_owned(),
            hint: format!(
                "generated by `{}` without any verified entry; add verified.by or rewrite",
                fm.generated_by.as_deref().unwrap_or("?")
            ),
        });
    }

    // Inferred claims without support (issue #14): content MARKED as
    // agent-inferred — an explicit inference marker in the body, or a
    // machine-generated draft — must carry sources, a confidence statement
    // and stale_after; missing pieces are reported individually.
    let inferred = note.claims.marked || (machine_generated && fm.status == NoteStatus::Draft);
    if inferred {
        for (present, label, fix) in [
            (
                !fm.sources.is_empty(),
                "sources",
                "add sources: [{id, resource}]",
            ),
            (
                note.claims.confidence,
                "a confidence statement",
                "state how confident the inference is",
            ),
            (
                fm.stale_after.is_some(),
                "stale_after",
                "add stale_after so the inference expires",
            ),
        ] {
            if !present {
                report.findings.push(CheckFinding {
                    rule: CheckRule::InferredUnsupported,
                    path: path.as_str().to_owned(),
                    hint: format!("agent-inferred content lacks {label}: {fix}"),
                });
            }
        }
    }

    // Footnote references without a matching sources[].id.
    let ids: Vec<&str> = fm.sources.iter().map(|s| s.id.as_str()).collect();
    for footnote in &note.claims.footnotes {
        if !ids.contains(&footnote.as_str()) {
            report.findings.push(CheckFinding {
                rule: CheckRule::FootnoteWithoutSource,
                path: path.as_str().to_owned(),
                hint: format!("footnote `[^{footnote}]` has no sources entry with id `{footnote}`"),
            });
        }
    }
}
