use super::*;

#[derive(Deserialize)]
struct Fixture {
    request: Request,
    snapshots: Vec<Snapshot>,
}

fn fixture() -> Fixture {
    serde_json::from_str(include_str!("fixtures/folder.json")).unwrap()
}
fn moving(sources: &[&str], destination: &str) -> Action {
    Action::Move {
        sources: sources.iter().map(|s| s.to_string()).collect(),
        destination: destination.into(),
        placement: Placement::Auto,
        update_links: true,
    }
}

#[test]
fn moving_two_folders_produces_a_reviewable_plan_and_byte_identical_markdown_outside_destinations()
{
    let Fixture {
        request,
        mut snapshots,
    } = fixture();
    let result = plan(&request, &snapshots).unwrap();
    let stored: Plan = serde_json::from_str(include_str!("fixtures/folder-plan.json")).unwrap();
    assert_eq!(result, stored);
    snapshots.reverse();
    assert_eq!(plan(&request, &snapshots).unwrap(), result);
    let root = result
        .rewrites
        .iter()
        .find(|r| r.path == "README.md")
        .unwrap();
    let original = snapshots.iter().find(|f| f.path == root.path).unwrap();
    let Content::Markdown { text } = &original.content else {
        panic!("fixture needs Markdown")
    };
    let bytes = root.apply(text).unwrap();
    assert_eq!(
        bytes,
        text.replace(
            "](/alpha/README.md#first",
            "](/projects/alpha/README.md#first"
        )
        .replace("[shared]: beta/Note.md", "[shared]: projects/beta/Note.md")
        .replace(
            "](alpha/logo.png)](beta/Note.md",
            "](projects/alpha/logo.png)](projects/beta/Note.md"
        )
    );
    assert!(root.apply(&format!("{text}new edit")).is_err());
    let mut corrupted = root.clone();
    corrupted.edits[0].after.push_str("different");
    assert!(corrupted.apply(text).is_err());
    assert!(result.validate("different-vault").is_err());
    let mut unsupported = result.clone();
    unsupported.version += 1;
    assert!(unsupported.validate(&request.vault).is_err());
}

#[test]
fn folder_rename_redirect_and_collision_checks_respect_complete_paths_and_tombstones() {
    let Fixture {
        mut request,
        mut snapshots,
    } = fixture();
    request.action = moving(&["gamma-project/"], "projects/gamma/");
    let renamed = plan(&request, &snapshots).unwrap();
    assert_eq!(renamed.moves[0].target, "projects/gamma/one.md");
    snapshots.push(Snapshot {
        path: "gone.md".into(),
        revision: request.operation_id.clone(),
        content: Content::Trashed,
    });
    for (sources, destination) in [
        (vec!["alpha/"], "alpha/nested/"),
        (vec!["alpha/", "alpha/README.md"], "new/"),
        (vec!["absent/"], "projects/"),
        (vec!["misc.md"], "gone.md"),
        (vec!["beta/Note.md"], "misc.md"),
        (vec!["misc.md"], "missing//"),
    ] {
        request.action = moving(&sources, destination);
        assert!(
            plan(&request, &snapshots).is_err(),
            "{sources:?} → {destination}"
        );
    }
    request.action = Action::Redirect {
        source: "alpha/README.md".into(),
        replacement: "work/topic.md".into(),
    };
    let redirected = plan(&request, &snapshots).unwrap();
    assert!(redirected.moves.is_empty());
    assert!(
        redirected
            .rewrites
            .iter()
            .all(|r| r.path != "alpha/README.md")
    );
    assert_eq!(redirected.redirect.unwrap().replacement, "work/topic.md");
}

#[test]
fn moving_to_a_unicode_name_with_spaces_preserves_style_fragments_and_literal_mentions() {
    let Fixture {
        mut request,
        mut snapshots,
    } = fixture();
    request.action = moving(&["misc.md"], "资料/Read more.md");
    snapshots.push(Snapshot{path:"index.md".into(),revision:request.operation_id.clone(),content:Content::Markdown{
        text:"看 [old](./misc.md#Raw%20fragment 'caption')\n\n[other]: </misc.md#part>\n\n[ref][other]\n`misc.md`\n".into()
    }});
    let result = plan(&request, &snapshots).unwrap();
    let rewrite = result
        .rewrites
        .iter()
        .find(|r| r.path == "index.md")
        .unwrap();
    let Content::Markdown { text } = &snapshots.last().unwrap().content else {
        panic!()
    };
    assert_eq!(
        rewrite.apply(text).unwrap(),
        "看 [old](<./资料/Read more.md#Raw%20fragment> 'caption')\n\n[other]: </资料/Read more.md#part>\n\n[ref][other]\n`misc.md`\n"
    );
    assert!(
        result
            .warnings
            .iter()
            .any(|w| w.path == "index.md" && w.kind == WarningKind::Mention && w.line == 6)
    );
}

#[test]
fn successive_moves_keep_table_destinations_and_raw_fragments_and_refuse_conflicting_plans() {
    let mut request = fixture().request;
    let markdown = [
        "Index",
        "| Items |",
        "| --- |",
        r"| [item](old.md\#anchor) |",
        "",
        "[encoded](old&#46;md&#35;literal)",
        "[ordinary](old.md#un>usual)",
        "[network](//old.md)",
    ]
    .join("\r");
    let snapshot = |path: &str, content| Snapshot {
        path: path.into(),
        revision: request.operation_id.clone(),
        content,
    };
    let mut files = vec![
        snapshot("old.md", Content::File),
        snapshot(
            "index.md",
            Content::Markdown {
                text: markdown.clone(),
            },
        ),
    ];
    request.action = moving(&["old.md"], "new | page.md");
    let first = plan(&request, &files).unwrap();
    let rewrite = &first.rewrites[0];
    assert_eq!(
        rewrite.edits.iter().map(|e| e.line).collect::<Vec<_>>(),
        [4, 6, 7]
    );
    let updated = rewrite.apply(&markdown).unwrap();
    assert!(updated.contains(r"new &#124; page.md\#anchor"));
    assert!(updated.contains("new &#124; page.md&#35;literal"));
    assert!(updated.contains("new&#32;&#124;&#32;page.md#un>usual"));
    assert!(
        first
            .warnings
            .iter()
            .any(|w| w.kind == WarningKind::UnsupportedDestination && w.text == "//old.md")
    );
    files[0].path = "new | page.md".into();
    files[1].content = Content::Markdown {
        text: updated.clone(),
    };
    request.action = moving(&["new | page.md"], "a:b.md");
    let second = plan(&request, &files).unwrap();
    assert_eq!(second.rewrites[0].edits.len(), 3);
    assert!(
        second.rewrites[0]
            .apply(&updated)
            .unwrap()
            .contains("./a:b.md&#35;literal")
    );

    files.extend([
        snapshot("src/deep/a.md", Content::File),
        snapshot("other/src", Content::File),
    ]);
    request.action = moving(&["src/", "other/src"], "projects/");
    assert!(plan(&request, &files).is_err());
    let mut imported = first;
    imported.moves[0].target = "old.md/sub.md".into();
    assert!(imported.validate(&request.vault).is_err());

    let edited = Rewrite {
        path: "index.md".into(),
        base_revision: request.operation_id,
        base_sha256: digest(b"word"),
        result_sha256: digest(b"gone"),
        edits: vec![Edit {
            start: 0,
            end: 4,
            line: 1,
            before: "word".into(),
            after: "gone".into(),
        }],
    };
    assert!(edited.apply("word").is_err());
}
