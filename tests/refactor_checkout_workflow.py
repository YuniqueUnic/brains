"""Refactor a tracked checkout while preserving links, provenance, and concurrent edits."""

from concurrent.futures import ThreadPoolExecutor
import json
import os
import subprocess
import threading


def exercise_directory_publication(cli, profile, root, server, token):
    from sync_retry_workflow import fault_endpoint

    marker = "publish/note.md"
    content = b"ready to publish"

    def run(profile, command, dest, *flags):
        args = ["checkout", dest, "--prefix", "publish"] if command == "checkout" else [
            "export", dest, "--format", command]
        return subprocess.run([str(cli.binary), "--profile", profile, *map(str, args), *flags],
                              env=cli.env, capture_output=True, timeout=60)

    empty = root / "empty-okf"
    result = run(profile, "okf", empty, "--with-log")
    assert result.returncode == 0 and b"2 files written" in result.stdout, (result.stdout, result.stderr)
    assert {path.name for path in empty.iterdir()} == {"index.md", "log.md"}
    cli(profile, "put", marker, "--create", data=content)

    def claim_empty_directory(path):
        if path == marker and not owner:
            dest.mkdir()
            owner.append(dest.stat())

    # Another process claims an empty directory after staging starts. Its identity must survive.
    with fault_endpoint(server, on_download=claim_empty_directory) as (url, _):
        cli.remote("late-owner", url, token)
        for command in ("checkout", "working-tree", "archive", "okf"):
            dest = root / ("claimed-" + command)
            owner = []
            result = run("late-owner", command, dest)
            assert result.returncode and dest.name.encode() in result.stderr, result.stderr
            assert len(owner) == 1 and os.path.samestat(owner[0], dest.stat())
            assert list(dest.iterdir()) == [] and not list(root.glob(".brains-export-*"))

    # Both commands have begun downloading into separate staging directories for the same destination.
    barrier = threading.Barrier(2, timeout=30)

    def both_downloading(path):
        if path == marker:
            barrier.wait()

    dest = root / "simultaneous-publish"
    with fault_endpoint(server, on_download=both_downloading) as (url, _), ThreadPoolExecutor(2) as pool:
        cli.remote("both-publishers", url, token)
        jobs = [pool.submit(run, "both-publishers", command, dest) for command in ("checkout", "working-tree")]
        checkout, export = [job.result() for job in jobs]
    assert (checkout.returncode == 0) != (export.returncode == 0), (checkout.stderr, export.stderr)
    loser = export if checkout.returncode == 0 else checkout
    assert dest.name.encode() in loser.stderr, loser.stderr
    assert (dest / marker).read_bytes() == content
    assert (dest / ".brain/working-copy.json").exists() == (checkout.returncode == 0)
    assert (dest / ".brain/export-manifest.json").exists() == (export.returncode == 0)
    assert not list(root.glob(".brains-export-*"))

    generated = root / "generated-okf"
    assert run(profile, "okf", generated, "--with-log").returncode == 0
    assert 'okf_version: "0.2"' in (generated / "index.md").read_text()
    assert "](/publish/note.md)" in (generated / "publish/index.md").read_text()
    assert marker in (generated / "log.md").read_text()
    for path in ("index.md", "publish/index.md", "log.md"):
        cli(profile, "put", path, "--create", data=("Authored " + path).encode())
    authored = root / "authored-okf"
    result = run(profile, "okf", authored, "--with-log")
    assert result.returncode == 0 and b"4 files written" in result.stdout, (result.stdout, result.stderr)
    for path in ("index.md", "publish/index.md", "log.md"):
        assert (authored / path).read_text() == "Authored " + path

    alias = "generated/Index.md"
    cli(profile, "put", alias, "--create", data=content)
    downloads = []
    with fault_endpoint(server, on_download=downloads.append) as (url, _):
        cli.remote("okf-preflight", url, token)
        dest = root / "alias-okf"
        result = run("okf-preflight", "okf", dest)
        assert result.returncode and b"generated/Index.md" in result.stderr and b"generated/index.md" in result.stderr
        assert not downloads and not dest.exists() and not list(root.glob(".brains-export-*"))
    cli(profile, "rm", alias, "--force", "--if-revision", cli.stat(profile, alias)["revision"])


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
    headings = "Café & API\n==========\n\n# Intro\n## **Intro**\n## Intro-1\n## API  Guide\n\nFoo\nbar\n===\n"
    cli.put(profile, "guide/topic.md", headings.encode())
    create("notes/index.md", "---\nlinks:\n  Guide: '../guide/topic.md#caf%C3%A9--api'\n---\n"
           "# Contents\n[self](#contents) [duplicate](../guide/topic.md#intro-1-1) "
           "[spaces](../guide/topic.md#api-guide) [setext](../guide/topic.md#foo-bar) [missing](../guide/topic.md#absent)\n")
    relation, = rows("links", "--backlinks", "--prefix", "guide/")
    assert relation["source"] == "notes/index.md"
    assert {f["fragment"]: f["valid"] for f in relation["fragments"]} == {
        "intro-1-1": True, "api-guide": True, "foo-bar": True, "caf%C3%A9--api": True, "absent": False,
    }
    finding, = document("check", "--prefix", "notes/", expected=10)["findings"]
    assert (finding["path"], finding["rule"]) == ("notes/index.md", "link-fragment-unresolved")
    cli.put(profile, "notes/index.md", b"[topic](../guide/topic.md#foo-bar)\n")
    call("check", "--prefix", "notes/")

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
    # Existing destinations belong to their caller, even when they have no checkout manifest.
    occupied = root / f"{profile}-occupied"
    occupied.mkdir()
    marker = occupied / "keep.md"
    marker.write_bytes(b"existing bytes")
    refused = subprocess.run([str(cli.binary), "--profile", profile, "checkout", str(occupied), "--prefix", "work"],
                             env=cli.env, capture_output=True, timeout=30)
    assert refused.returncode and list(occupied.iterdir()) == [marker] and marker.read_bytes() == b"existing bytes"
    files = checkout / "work"
    (files / "new").mkdir()
    (files / "a.md").rename(files / "new/one.md")
    (files / "b.md").rename(files / "two.md")
    # An editor can prepend a CRLF line to a tracked LF note, or create a wholly CRLF note.
    index = files / "index.md"
    index.write_bytes(b"Unpublished paragraph.\r\n" + index.read_bytes())
    (files / "fresh.md").write_bytes(b"[A](a.md#alpha)\r\n")
    moves = [{"source": "work/a.md", "target": "work/new/one.md", "reason": "identical content"},
             {"source": "work/b.md", "target": "work/two.md", "reason": "identical content"}]
    assert document("status", checkout)["moves"] == moves
    preview = document("push", checkout, "--dry-run")
    assert preview["moves"] == moves and preview["written"] == 2
    assert set(preview["rewrites"]) == {"work/new/one.md", "work/index.md", "work/fresh.md", "external.md"}
    assert not (checkout / ".brain/refactor-plan.json").exists()
    assert call("cat", "work/index.md").startswith(b"[A]")
    result = document("push", checkout)
    assert result["moves"] == moves and not result["conflicts"]
    assert (files / "new/one.md").read_bytes() == b"# Alpha\n[B](../two.md#beta)\n"
    assert call("cat", "work/index.md") == index.read_bytes() == (
        b"Unpublished paragraph.\r\n[A](new/one.md#alpha) [B](/work/two.md#beta)\n"
    )
    assert call("cat", "work/fresh.md") == (files / "fresh.md").read_bytes() == b"[A](new/one.md#alpha)\r\n"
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
    repaired.write_bytes(repaired.read_bytes().replace(b"(old.md)", b"(new.md)"))
    assert document("push", tracked)["reconciled"] == ["recover/ref.md"]
    assert call("cat", "recover/ref.md") == b"Another author's paragraph.\n[old](new.md)\n"
    assert call("cat", "recover/new.md") == (tracked / "recover/new.md").read_bytes() == destination_edit
    assert not checkpoint.exists() and not document("status", tracked)["rows"]

    create("dupes/left.md", "Equal bytes")
    create("dupes/right.md", "Equal bytes")
    create("dupes/empty.md", "")
    create("dupes/space.md", " \u2003\n")
    duplicates = root / f"{profile}-duplicates"
    call("checkout", duplicates, "--prefix", "dupes")
    for old_name, new_name in [("left.md", "one.md"), ("right.md", "two.md")]:
        (duplicates / "dupes" / old_name).rename(duplicates / "dupes" / new_name)
    assert not document("status", duplicates)["moves"]
    result = document("push", duplicates)
    assert (result["written"], result["trashed"], result["moves"]) == (2, 2, [])
    (duplicates / "dupes/one.md").rename(duplicates / "out-of-scope.md")
    for old, new in [("empty.md", "other-empty.md"), ("space.md", "other-space.md")]:
        (duplicates / "dupes" / old).rename(duplicates / "dupes" / new)
    (duplicates / "dupes/independent.md").write_text("An independent change")
    pairs = document("status", duplicates)["moves"]
    pair, = pairs
    assert (pair["source"], pair["target"]) == ("dupes/one.md", "out-of-scope.md")
    assert "outside checkout prefix dupes" in pair["reason"] and "--no-detect-moves" in pair["reason"]
    human = call("push", duplicates, "--dry-run", expected=11)
    assert all(value.encode() in human for value in pair.values())
    assert document("push", duplicates, "--dry-run", expected=11)["moves"] == pairs
    call("cat", "dupes/independent.md", expected=3)
    report = document("push", duplicates, expected=11)
    assert report["conflicts"] == ["out-of-scope.md"] and report["moves"] == pairs
    assert call("cat", "dupes/one.md") == b"Equal bytes"
    assert call("cat", "dupes/independent.md") == b"An independent change"
    assert call("cat", "dupes/other-empty.md") == b""
    assert call("cat", "dupes/other-space.md") == " \u2003\n".encode()
    (duplicates / "dupes/two.md").rename(duplicates / "dupes/manual.md")
    ordinary = document("push", duplicates, "--no-detect-moves")
    assert (ordinary["written"], ordinary["trashed"], ordinary["moves"]) == (1, 2, [])
    assert call("cat", "dupes/manual.md") == b"Equal bytes"
    assert (duplicates / "out-of-scope.md").read_bytes() == b"Equal bytes"
    call("cat", "out-of-scope.md", expected=3)

    # One folder child is receipted before a collaborator blocks the second destination.
    for name, body in [("old/a.md", b"First"), ("old/b.md", b"Second"), ("ordinary.md", b"Initial")]:
        call("put", f"partial/{name}", "--create", data=body)
    checkout = root / f"{profile}-partial"
    call("checkout", checkout, "--prefix", "partial")
    (checkout / "partial/old").rename(checkout / "partial/new")
    checkpoint = checkout / ".brain/refactor-plan.json"
    plan = document("mv", "partial/old", "partial/new", "--dry-run")["plan"]
    checkpoint.write_text(json.dumps(plan))
    call("put", "partial/new/b.md", "--create", data=b"A collaborator's destination")
    result = document("push", checkout, expected=7)
    assert "partial/new/b.md" in str(result["refactor"]) and checkpoint.exists()
    assert call("cat", "partial/new/a.md") == b"First"
    assert document("stat", "partial/new/a.md")["moved_from"] == "partial/old/a.md"
    assert call("cat", "partial/old/b.md") == b"Second"
    (checkout / "partial/old").mkdir(exist_ok=True)
    (checkout / "partial/new/b.md").rename(checkout / "partial/old/b.md")
    (checkout / "partial/ordinary.md").write_bytes(b"Unpublished edit")
    for flags in (["--dry-run"], []):
        refusal = subprocess.run([str(cli.binary), "--profile", profile, "push", str(checkout), *flags],
                                 capture_output=True, env=cli.env, timeout=30)
        assert refusal.returncode == 2, (refusal.stdout, refusal.stderr)
        assert b"partial/old/b.md -> partial/new/b.md" in refusal.stderr
        assert b"--discard-plan" in refusal.stderr
    assert call("cat", "partial/ordinary.md") == b"Initial"
    assert document("push", checkout, "--discard-plan", "--dry-run") == {"saved_plan": True, "discarded": False}
    assert checkpoint.exists()
    assert document("push", checkout, "--discard-plan") == {"saved_plan": True, "discarded": True}
    assert not checkpoint.exists()
    assert call("cat", "partial/old/b.md") == b"Second"
    assert call("cat", "partial/new/b.md") == b"A collaborator's destination"
    assert call("cat", "partial/new/a.md") == b"First"
    assert call("cat", "partial/ordinary.md") == b"Initial"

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


def exercise_checkout_collisions(cli, profile, root):
    # R2 keeps each logical spelling independent of the checkout's physical volume.
    def create(path, data):
        cli(profile, "put", path, "--create", data=data)

    def trash(path):
        cli(profile, "rm", path, "--force", "--if-revision", cli.stat(profile, path)["revision"])

    def tree(directory):
        return {str(path.relative_to(directory)): path.read_bytes() if path.is_file() else None
                for path in directory.rglob("*")}

    def refused(directory, first, second, *args):
        before = tree(directory)
        result = subprocess.run([str(cli.binary), "--profile", profile, *map(str, args)],
                                env=cli.env, capture_output=True, timeout=30)
        assert result.returncode and b"collision" in result.stderr, result.stderr
        message = result.stderr.decode()
        assert first in message and second in message, (first, second, message)
        assert tree(directory) == before, (first, second)
        assert not list(root.glob(".brains-export-*"))

    for name, first, second in (
        ("case", "Case.md", "case.md"),
        ("directories", "Team/a.md", "team/b.md"),
        ("sigma", "Σ.md", "ς.md"),
        ("file-directory", "a.md", "a.md/child.md"),
    ):
        prefix = f"portable/{name}"
        one, two = f"{prefix}/{first}", f"{prefix}/{second}"
        marker = f"{prefix}/00.md"
        create(marker, b"old")
        create(one, b"one")
        tracked = root / f"tracked-{name}"
        cli(profile, "checkout", tracked, "--prefix", prefix)
        cli.put(profile, marker, b"new")
        create(two, b"two")

        output = root / f"checkout-{name}"
        refused(output, one, two, "checkout", output, "--prefix", prefix)
        assert not output.exists()
        if name == "case":
            rejected_export = root / "rejected-working-tree-export"
            refused(rejected_export, one, two, "export", rejected_export, "--format", "working-tree")
            assert not rejected_export.exists()
            rejected_okf = root / "rejected-okf-export"
            refused(rejected_okf, one, two, "export", rejected_okf, "--format", "okf")
            assert not rejected_okf.exists()
        for flags in (["--dry-run"], []):
            refused(tracked, one, two, "pull", tracked, *flags)

        # Only the original manifest now knows the old spelling.
        trash(one)
        (tracked / one).unlink()
        refused(tracked, one, two, "pull", tracked)
        cli(profile, "checkout", output, "--prefix", prefix)
        assert (output / two).read_bytes() == b"two" and (output / marker).read_bytes() == b"new"
        manifest = json.loads((output / ".brain" / "working-copy.json").read_text())
        assert set(manifest["files"]) == {two, marker}
        assert not json.loads(cli(profile, "status", output, "--json"))["rows"]

    # Existing files and empty directories may never have appeared in the manifest.
    prefix = "portable/untracked"
    marker = f"{prefix}/00.md"
    create(marker, b"prior")
    working = root / "untracked-alias"
    cli(profile, "checkout", working, "--prefix", prefix)
    cli.put(profile, marker, b"later")
    local = working / prefix
    (local / "Loose.md").write_bytes(b"private")
    incoming = f"{prefix}/loose.md"
    create(incoming, b"remote")
    refused(working, f"{prefix}/Loose.md", incoming, "pull", working)
    (local / "Loose.md").unlink()
    (local / "Team").mkdir()
    child = f"{prefix}/team/new.md"
    create(child, b"inside")
    refused(working, f"{prefix}/Team", child, "pull", working)
    (local / "Team").rmdir()

    # A decomposed local filename can also alias an NFC vault path on the actual volume.
    decomposed, composed = "Cafe\u0301.md", "Café.md"
    (local / decomposed).write_bytes(b"local spelling")
    if (local / composed).exists():
        create(f"{prefix}/{composed}", b"remote spelling")
        refused(working, decomposed, composed, "pull", working)
    (local / decomposed).unlink()
    cli(profile, "pull", working)
    assert (local / "00.md").read_bytes() == b"later"
    assert (working / child).read_bytes() == b"inside" and (working / incoming).read_bytes() == b"remote"
    assert not json.loads(cli(profile, "status", working, "--json"))["rows"]
    # A deletion that has already been pulled no longer reserves a former file as a directory.
    released = f"{prefix}/reusable.md"
    create(released, b"old file")
    cli(profile, "pull", working)
    trash(released)
    cli(profile, "pull", working)
    assert not (working / released).exists()
    child = released + "/child.md"
    create(child, b"new child")
    cli(profile, "pull", working)
    assert (working / child).read_bytes() == b"new child"
    assert not json.loads(cli(profile, "status", working, "--json"))["rows"]
    exported = root / "portable-working-tree-export"
    cli(profile, "export", exported, "--format", "working-tree")
    assert (exported / child).read_bytes() == b"new child"
    export_manifest = json.loads((exported / ".brain" / "export-manifest.json").read_text())
    assert child in {entry["path"] for entry in export_manifest["entries"]}
    create("Log.md", b"authored note")
    okf_log = root / "okf-log-alias"
    refused(okf_log, "Log.md", "log.md", "export", okf_log, "--format", "okf", "--with-log")
    assert not okf_log.exists()
    cli(profile, "export", okf_log, "--format", "okf")
    assert (okf_log / "Log.md").read_bytes() == b"authored note"
    print("Checkout, pull and export: four alias pairs, manifest-only names, untracked files and empty directories checked")
