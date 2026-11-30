"""Refactor a tracked checkout while preserving links, provenance, and concurrent edits."""

import json
import subprocess


def exercise_checkout_refactor(cli, profile, root):
    def call(*args, **options):
        return cli(profile, *args, **options)

    def document(*args, **options):
        return json.loads(call(*args, "--json", **options))

    def rows(*args):
        return [json.loads(line) for line in call(*args, "--json").splitlines()]

    def create(path, text):
        call("put", path, "--create", data=text.encode())

    create("guide/topic.md", "# First edition\n")
    headings = "Café & API\n==========\n\n# Intro\n## **Intro**\n## Intro-1\n## API  Guide\n"
    cli.put(profile, "guide/topic.md", headings.encode())
    create("notes/index.md", "---\nlinks:\n  Guide: '../guide/topic.md#caf%C3%A9--api'\n---\n"
           "# Contents\n[self](#contents) [duplicate](../guide/topic.md#intro-1-1) "
           "[spaces](../guide/topic.md#api--guide) [missing](../guide/topic.md#absent)\n")
    relation, = rows("links", "--backlinks", "--prefix", "guide/")
    assert relation["source"] == "notes/index.md"
    assert {f["fragment"]: f["valid"] for f in relation["fragments"]} == {
        "intro-1-1": True, "api--guide": True, "caf%C3%A9--api": True, "absent": False,
    }
    finding, = document("check", "--prefix", "notes/", expected=10)["findings"]
    assert (finding["path"], finding["rule"]) == ("notes/index.md", "link-fragment-unresolved")
    cli.put(profile, "notes/index.md", b"[topic](../guide/topic.md#intro-1-1)\n")

    call("mv", "guide/topic.md", "guide/intermediate.md")
    call("mv", "guide/intermediate.md", "guide/current.md")
    assert [r["path"] for r in rows("history", "guide/current.md", "--follow")] == [
        "guide/current.md", "guide/intermediate.md", "guide/topic.md", "guide/topic.md",
    ]
    assert document("stat", "guide/current.md")["moved_from"] == "guide/intermediate.md"
    assert document("stat", "guide/topic.md")["moved_to"] == "guide/intermediate.md"
    old = subprocess.run([str(cli.binary), "--profile", profile, "cat", "guide/topic.md"],
                         capture_output=True, env=cli.env, timeout=30)
    assert old.returncode == 3 and b"moved to guide/intermediate.md" in old.stderr

    create("original.md", "An ordinary copy")
    pinned = document("stat", "original.md")["revision"]
    call("cp", "original.md", "duplicate.md", "--if-revision", pinned)
    cli.put(profile, "original.md", b"A later independent edition")
    call("rm", "original.md", "--force", "--if-revision", document("stat", "original.md")["revision"])
    assert "moved_from" not in document("stat", "duplicate.md")
    assert rows("history", "duplicate.md", "--follow")[-1]["revision"] == pinned
    call("stat", "original.md", expected=3)

    create("work/a.md", "# Alpha\n[B](b.md#beta)\n")
    create("work/b.md", "# Beta\n")
    create("work/index.md", "[A](a.md#alpha) [B](/work/b.md#beta)\n")
    create("external.md", "[A](/work/a.md#alpha)\n")
    checkout = root / f"{profile}-checkout"
    call("checkout", checkout, "--prefix", "work")
    files = checkout / "work"
    (files / "new").mkdir()
    (files / "a.md").rename(files / "new/one.md")
    (files / "b.md").rename(files / "two.md")
    (files / "index.md").write_text("Unpublished paragraph.\n" + (files / "index.md").read_text())
    (files / "fresh.md").write_text("[A](a.md#alpha)\n")
    moves = [{"source": "work/a.md", "target": "work/new/one.md"},
             {"source": "work/b.md", "target": "work/two.md"}]
    assert document("status", checkout)["moves"] == moves
    preview = document("push", checkout, "--dry-run")
    assert preview["moves"] == moves and preview["written"] == 2
    assert set(preview["rewrites"]) == {"work/new/one.md", "work/index.md", "work/fresh.md", "external.md"}
    assert not (checkout / ".brain/refactor-plan.json").exists()
    assert call("cat", "work/index.md").startswith(b"[A]")
    result = document("push", checkout)
    assert result["moves"] == moves and not result["conflicts"]
    assert (files / "new/one.md").read_text() == "# Alpha\n[B](../two.md#beta)\n"
    assert call("cat", "work/index.md") == b"Unpublished paragraph.\n[A](new/one.md#alpha) [B](/work/two.md#beta)\n"
    assert call("cat", "work/fresh.md") == (files / "fresh.md").read_bytes() == b"[A](new/one.md#alpha)\n"
    assert call("cat", "external.md") == b"[A](/work/new/one.md#alpha)\n"
    assert not document("status", checkout)["rows"]
    assert not document("push", checkout)["moves"]
    call("check", "--prefix", "work")

    # Hold the documented durable checkpoint just before the first write.
    create("recover/old.md", "# Recover\n")
    create("recover/ref.md", "[old](old.md)\n")
    tracked = root / f"{profile}-recovery"
    call("checkout", tracked, "--prefix", "recover")
    (tracked / "recover/old.md").rename(tracked / "recover/new.md")
    checkpoint = tracked / ".brain/refactor-plan.json"
    review = document("mv", "recover/old.md", "recover/new.md", "--dry-run")["plan"]
    checkpoint.write_text(json.dumps(review))
    cli.put(profile, "recover/ref.md", b"Another author's paragraph.\n[old](old.md)\n")
    assert document("push", tracked, expected=7)["conflicts"] == ["recover/ref.md"]
    assert checkpoint.is_file() and document("stat", "recover/new.md")["moved_from"] == "recover/old.md"
    destination_edit = b"# Revised after the move\n"
    cli.put(profile, "recover/new.md", destination_edit)
    assert not document("pull", tracked)["conflicts"]
    repaired = tracked / "recover/ref.md"
    repaired.write_text(repaired.read_text().replace("(old.md)", "(new.md)"))
    assert document("push", tracked)["reconciled"] == ["recover/ref.md"]
    assert call("cat", "recover/ref.md") == b"Another author's paragraph.\n[old](new.md)\n"
    assert call("cat", "recover/new.md") == (tracked / "recover/new.md").read_bytes() == destination_edit
    assert not checkpoint.exists() and not document("status", tracked)["rows"]

    create("dupes/left.md", "Equal bytes")
    create("dupes/right.md", "Equal bytes")
    duplicates = root / f"{profile}-duplicates"
    call("checkout", duplicates, "--prefix", "dupes")
    for old_name, new_name in [("left.md", "one.md"), ("right.md", "two.md")]:
        (duplicates / "dupes" / old_name).rename(duplicates / "dupes" / new_name)
    assert not document("status", duplicates)["moves"]
    result = document("push", duplicates)
    assert (result["written"], result["trashed"], result["moves"]) == (2, 2, [])
    (duplicates / "dupes/one.md").rename(duplicates / "out-of-scope.md")
    assert document("push", duplicates, expected=11)["conflicts"] == ["out-of-scope.md"]
    assert call("cat", "dupes/one.md") == b"Equal bytes"

    # A stored tombstone keeps its original directory spelling after a reviewed move was prepared.
    create("spelling/source.md", "Keep my history")
    saved = root / f"{profile}-portable-plan.json"
    saved.write_bytes(call("mv", "spelling/source.md", "archives/new.md", "--dry-run", "--json"))
    create("Archives/old.md", "Retired")
    call("rm", "Archives/old.md", "--force", "--if-revision", document("stat", "Archives/old.md")["revision"])
    for args in [("mv", "spelling/source.md", "spelling/Source.md", "--dry-run"),
                 ("mv", "--plan", str(saved))]:
        rejected = subprocess.run([str(cli.binary), "--profile", profile, *args],
                                  capture_output=True, env=cli.env, timeout=30)
        assert rejected.returncode == 2 and b"old path keeps its history" in rejected.stderr
    assert call("cat", "spelling/source.md") == b"Keep my history"
