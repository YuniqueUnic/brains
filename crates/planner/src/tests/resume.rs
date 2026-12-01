use super::*;
use brains_domain::{CopyProvenance, RevisionAction};

fn receipt(
    path: &str,
    action: RevisionAction,
    operation: &HexId,
    parent: Option<HexId>,
) -> Receipt {
    Receipt {
        path: path.into(),
        revision: HexId::generate(),
        action,
        operation_id: Some(operation.clone()),
        parent,
        copied_from: None,
        sha256: None,
    }
}

#[test]
fn a_saved_folder_rename_resumes_the_exact_layout_and_uses_the_copy_revision_for_its_rewrite() {
    let Fixture {
        mut request,
        snapshots,
    } = fixture();
    request.action = moving(&["alpha/"], "projects/new/");
    let saved = serde_json::to_vec(&plan(&request, &snapshots).unwrap()).unwrap();
    let loaded: Plan = serde_json::from_slice(&saved).unwrap();
    assert!(matches!(
        loaded,
        Plan::Move {
            placement: ResolvedPlacement::Exact,
            ..
        }
    ));
    let op = &loaded.review().operation_id;
    let moved = &loaded.moves()[0];
    assert_eq!(loaded.moves()[1].target, "projects/new/logo.png");
    let mut original = receipt(&moved.source, RevisionAction::Put, op, None);
    original.revision = moved.base_revision.clone();
    assert_eq!(
        moved.next(op, Some(&original), &[]).unwrap(),
        NextStep::Transfer
    );
    let mut copied = receipt(&moved.target, RevisionAction::Copy, op, None);
    copied.copied_from = Some(CopyProvenance {
        path: moved.source.clone(),
        revision: moved.base_revision.clone(),
    });
    assert_eq!(
        moved
            .next(op, Some(&original), std::slice::from_ref(&copied))
            .unwrap(),
        NextStep::TrashSource {
            if_revision: original.revision.clone()
        }
    );
    let original_tombstone = receipt(
        &moved.source,
        RevisionAction::Trash,
        op,
        Some(original.revision.clone()),
    );
    let edit = loaded
        .review()
        .rewrites
        .iter()
        .find(|r| r.path == moved.target)
        .unwrap();
    assert_eq!(
        edit.next(op, Some(moved), std::slice::from_ref(&copied))
            .unwrap(),
        NextStep::Write {
            if_revision: copied.revision.clone()
        }
    );
    let mut updated = receipt(
        &moved.target,
        RevisionAction::Put,
        op,
        Some(copied.revision.clone()),
    );
    updated.sha256 = Some(edit.result_sha256.clone());
    assert_eq!(
        edit.next(op, Some(moved), std::slice::from_ref(&updated))
            .unwrap(),
        NextStep::ReadParent {
            revision: copied.revision.clone()
        }
    );
    let history = [updated, copied];
    assert_eq!(
        moved.next(op, Some(&original_tombstone), &history).unwrap(),
        NextStep::Complete
    );
    assert_eq!(
        edit.next(op, Some(moved), &history).unwrap(),
        NextStep::Complete
    );
    let deleted = receipt(
        &moved.target,
        RevisionAction::Trash,
        op,
        Some(history[0].revision.clone()),
    );
    assert!(matches!(
        moved
            .next(op, Some(&original_tombstone), &[deleted])
            .unwrap(),
        NextStep::Conflict { .. }
    ));
}

#[test]
fn opt_out_reports_broken_destinations_and_frontmatter_while_ignoring_unrelated_encoded_links() {
    let Fixture {
        mut request,
        mut snapshots,
    } = fixture();
    snapshots.push(Snapshot{path:"guide.md".into(),revision:request.operation_id.clone(),content:Content::Markdown{text:
        "---\nsummary: \"[old](alpha/README.md)\"\n---\n[old](alpha/README.md)\n[other](unrelated%20name.md)\n[maybe](alpha/%52EADME.md)\n".into()}});
    request.action = Action::Move {
        sources: vec!["alpha/".into()],
        destination: "projects/old/".into(),
        placement: Placement::Auto,
        update_links: false,
    };
    let result = plan(&request, &snapshots).unwrap();
    assert!(result.review().rewrites.is_empty());
    let warnings = &result.review().warnings;
    for (line, kind) in [
        (2, WarningKind::FrontmatterLink),
        (4, WarningKind::LinkWouldBreak),
        (6, WarningKind::EncodedDestination),
    ] {
        assert!(
            warnings
                .iter()
                .any(|w| w.path == "guide.md" && w.line == line && w.kind == kind)
        );
    }
    assert!(!warnings.iter().any(|w| w.text.contains("unrelated")));
    assert!(
        warnings
            .iter()
            .any(|w| w.path == "alpha/README.md" && w.kind == WarningKind::LinkWouldBreak)
    );
}

#[test]
fn root_placement_is_explicit_and_logical_directory_names_remain_distinct() {
    let Fixture {
        mut request,
        snapshots,
    } = fixture();
    request.action = moving(&["work/topic.md"], "/");
    let result = plan(&request, &snapshots).unwrap();
    assert!(matches!(
        result,
        Plan::Move {
            placement: ResolvedPlacement::Into,
            ..
        }
    ));
    assert_eq!(result.moves()[0].target, "topic.md");
    request.action = Action::Move {
        sources: vec!["alpha/".into()],
        destination: "work/".into(),
        placement: Placement::Exact,
        update_links: true,
    };
    assert!(plan(&request, &snapshots).is_err());
    request.action = moving(&["misc.md"], "WORK/Topic.md");
    assert_eq!(
        plan(&request, &snapshots).unwrap().moves()[0].target,
        "WORK/Topic.md"
    );
}
