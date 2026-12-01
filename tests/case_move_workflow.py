"""A case-only move across two working copies, interrupted transfers and archive restore."""

import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import unicodedata

from cli_support import native_server
from refactor_workflow import cut_move


def exercise_native_case_moves(cli, root):
    data = root / "case-service"
    data.mkdir()
    reader = secrets.token_urlsafe(32)
    (data / "auth.json").write_text(json.dumps({"tokens": [{"id": "case-reader", "name": "case reader", "scopes": ["read:visible"],
                                                            "enabled": True, "token_sha256": hashlib.sha256(reader.encode()).hexdigest()}]}))
    (data / "auth.json").chmod(0o600)
    with native_server(root, data, "moves") as (url, owner):
        exercise_case_moves(cli, root, url, owner, reader)


def exercise_case_moves(cli, root, url, owner, reader):
    profile = "case-owner"
    cli.remote(profile, url, owner)
    cli.remote("case-reader", url, reader)
    def call(*args, **kw): return cli(profile, *args, **kw)
    def doc(*args): return json.loads(call(*args, "--json"))
    def put(path, data): call("put", path, "--create", data=data)
    def listing(prefix): return {v["path"]: v for v in map(json.loads, call("ls", prefix, "--deleted", "--json").splitlines())}
    def checkout(name, prefix):
        dest = root / name
        call("checkout", dest, "--prefix", prefix)
        return dest
    def fails(*args):
        result = subprocess.run([str(cli.binary), "--profile", profile, *map(str, args)], env=cli.env, capture_output=True, timeout=60)
        assert result.returncode, args
        return result.stderr
    def files(directory):
        return {p.relative_to(directory).as_posix(): p.read_bytes() for p in directory.rglob("*") if p.is_file() and ".brain" not in p.parts}

    prefix = "case-journey"
    for name, body in (("Case.md", b"first"), ("Team/a.md", b"same"), ("Team/nested/b.md", b"same"), ("Team/empty.md", b""),
                       ("Σ.md", b"sigma"), ("ſ.md", b"long-s"), ("ﬃ.md", b"ligature"), ("Café.md", b"accent")):
        put(f"{prefix}/{name}", body)
    clean, dirty, untracked = (checkout(name, prefix) for name in ("clean-case", "dirty-case", "untracked-case"))
    converged = checkout("already-renamed", prefix)
    def spell(directory, old, new):
        temp = directory / ".change-spelling"
        (directory / old).rename(temp)
        temp.rename(directory / new)
    spell(converged / prefix, "Team", "team")
    # Finder may create decomposed physical names for NFC store paths.
    spell(clean / prefix, "Café.md", unicodedata.normalize("NFD", "Café.md"))
    dirty_path = Path(prefix, "Team", "a.md")
    (dirty / dirty_path).write_bytes(b"work in progress")
    untracked_path = Path(prefix, "Team", unicodedata.normalize("NFD", "Café"))
    (untracked / untracked_path).mkdir()
    for old, new in (("Case.md", "case.md"), ("Team/", "team/"), ("Σ.md", "ς.md"), ("ſ.md", "s.md"), ("ﬃ.md", "ffi.md"), ("Café.md", "café.md")):
        planned = doc("mv", f"{prefix}/{old}", f"{prefix}/{new}", "--no-update-links", "--dry-run")
        saved = root / "case-plan.json"
        saved.write_text(json.dumps(planned))
        call("mv", "--plan", saved)
        before = listing(prefix)
        call("mv", "--plan", saved)
        assert before == listing(prefix)
    for directory, local_path, cause in (
        (dirty, dirty_path, b"local edits"),
        (untracked, untracked_path, b"untracked"),
    ):
        previous = files(directory)
        original_manifest = (directory / ".brain/working-copy.json").read_bytes()
        error = fails("pull", directory)
        assert os.fsencode(f"`{local_path}`") in error, error
        assert cause in error and b"stash" in error, error
        assert (directory / local_path).exists()
        assert files(directory) == previous and "Team" in os.listdir(directory / prefix)
        assert (directory / ".brain/working-copy.json").read_bytes() == original_manifest
        assert not (directory / ".brain/pull-case-moves.json").exists()
    assert not doc("pull", converged)["conflicts"] and not doc("status", converged)["rows"]
    initial = files(clean)
    preview = doc("pull", clean, "--dry-run")
    assert files(clean) == initial
    assert doc("pull", clean) == preview and preview["updated"] == 8
    assert "Team" not in os.listdir(clean / prefix) and "team" in os.listdir(clean / prefix)
    assert not doc("status", clean)["rows"]
    spell(clean / prefix, "café.md", unicodedata.normalize("NFD", "CAFÉ.md"))
    assert doc("status", clean)["moves"][0]["target"] == f"{prefix}/CAFÉ.md"
    assert not doc("push", clean, "--no-update-links")["conflicts"]
    assert call("cat", f"{prefix}/CAFÉ.md") == b"accent"
    # A local directory rename preserves provenance even for repeated and empty content.
    (clean / prefix / "team").rename(clean / prefix / "TEAM")
    status = doc("status", clean)
    assert len(status["moves"]) == 3, status
    assert not doc("push", clean, "--no-update-links")["conflicts"]
    assert not doc("status", clean)["rows"]

    # Stop a real transfer after its immutable destination copy. Replaying the saved plan finishes it once.
    old, new = "visible/case-journey.md", "Visible/case-journey.md"
    put(old, b"scoped")
    assert cli("case-reader", "cat", old) == b"scoped"
    with cut_move(url) as (proxy, interrupted, _):
        cli.remote("case-cut", proxy, owner)
        result = cli("case-cut", "mv", old, new, "--no-update-links", "--json", expected=7)
        assert interrupted.is_set()
        saved = Path(json.loads(result)["recovery_file"])
        copy = cli.stat(profile, new)["revision"]
    call("mv", "--plan", saved)
    assert cli.stat(profile, new)["revision"] == copy
    cli("case-reader", "cat", new, expected=4)
    assert listing(old)[old]["state"] == "trashed"

    # Construct the durable state at each interruption point. The revision in
    # target_base is the original copy, even when the destination has newer edits.
    def saved(directory, pairs, phase=()):
        manifest = json.loads((directory / ".brain/working-copy.json").read_bytes())
        nonce, rows = secrets.token_hex(16), []
        for old, new, trash, copy in pairs:
            base = manifest["files"][old]
            rows.append({"source": old, "target": new, "base": base, "source_trash": trash,
                         "target_base": {**base, "revision": copy}, "previous_target": manifest["files"].get(new)})
        journal = directory / ".brain/pull-case-moves.json"
        journal.write_text(json.dumps({"nonce": nonce, "rows": rows, "transferred": list(phase)}))
        return journal, nonce

    src, dst = "case-recovery/File.md", "case-recovery/file.md"
    put(src, b"A")
    staged, checkpoint, edited, occupied = (checkout(n, "case-recovery") for n in ("at-temp", "at-checkpoint", "after-edit", "occupied"))
    call("mv", src, dst, "--no-update-links")
    receipts = listing("case-recovery")
    pair = (src, dst, receipts[src]["revision"], receipts[dst]["revision"])
    for directory, middle in ((staged, True), (checkpoint, False)):
        journal, nonce = saved(directory, [pair], phase=[] if middle else [dst])
        temporary = directory / "case-recovery" / f".brains-pull-{nonce}-0"
        (directory / src).rename(temporary)
        if not middle:
            temporary.rename(directory / dst)
        message = doc("status", directory)["pending_case_move"]
        assert "bsx pull " in message and "--abandon-case-move" in message
        if middle:
            assert str(temporary) in message
        original_journal = journal.read_bytes()
        refusal = fails("push", directory)
        assert b"incomplete" in refusal and b"--abandon-case-move" in refusal and journal.read_bytes() == original_journal

    # After the journal, keep a writer's changes and push them against the copied revision.
    saved(edited, [pair])
    (edited / src).write_bytes(b"local work after interruption")
    assert doc("pull", edited)["updated"] == 1
    assert (edited / dst).read_bytes() == b"local work after interruption"
    assert [r["path"] for r in doc("status", edited)["rows"]] == [dst]
    assert doc("push", edited)["written"] == 1 and call("cat", dst) == b"local work after interruption"

    # If another entry appears at the destination, keep it and the tracked temp.
    journal, nonce = saved(occupied, [pair], phase=[dst])
    tmp = occupied / "case-recovery" / f".brains-pull-{nonce}-0"
    (occupied / src).rename(tmp)
    (occupied / dst).write_bytes(b"unrelated occupant")
    failure = fails("pull", occupied)
    assert os.fsencode(tmp) in failure and os.fsencode(occupied / dst) in failure
    if (occupied / src).exists():  # Case-insensitive: the occupant aliases the spelling to restore.
        failure = fails("pull", "--abandon-case-move", occupied)
        assert os.fsencode(tmp) in failure and os.fsencode(occupied / dst) in failure
        assert journal.is_file() and tmp.read_bytes() == b"A" and (occupied / dst).read_bytes() == b"unrelated occupant"
        assert str(tmp) in doc("status", occupied)["pending_case_move"]
        (occupied / dst).rename(occupied / "saved-occupant.md")
    assert doc("pull", "--abandon-case-move", occupied)["abandoned"]
    assert (occupied / src).read_bytes() == b"A" and not journal.exists()
    kept = occupied / ("saved-occupant.md" if (occupied / "saved-occupant.md").exists() else dst)
    assert kept.read_bytes() == b"unrelated occupant"

    cli.put(profile, dst, b"C")
    for directory in (staged, checkpoint):
        assert doc("pull", directory)["updated"] == 1
        assert (directory / dst).read_bytes() == b"C"
        assert not (directory / ".brain/pull-case-moves.json").exists() and not doc("status", directory)["rows"]

    # A folder at the intermediate name can acquire edits and new untracked children.
    before, after = "case-folder/Team", "case-folder/team"
    note, moved = f"{before}/note.md", f"{after}/note.md"
    put(note, b"tracked")
    reverse, forward = (checkout(n, "case-folder") for n in ("restore-folder", "finish-folder"))
    call("mv", before + "/", after + "/", "--no-update-links")
    receipts = listing("case-folder")
    for directory in (reverse, forward):
        original_manifest = (directory / ".brain/working-copy.json").read_bytes()
        journal, nonce = saved(directory, [(note, moved, receipts[note]["revision"], receipts[moved]["revision"])], phase=[after])
        tmp = directory / "case-folder" / f".brains-pull-{nonce}-0"
        (directory / before).rename(tmp)
        (tmp / "note.md").write_bytes(b"unedited by recovery")
        (tmp / "local.md").write_bytes(b"new content")
        if directory == reverse:
            tmp.rename(directory / after)
            # Abandon is purely local, even without a configured profile.
            isolated_env = {**cli.env, "BRAIN_CONFIG": str(root / "no-such-config.json")}
            abandoned = subprocess.run([str(cli.binary), "pull", "--abandon-case-move", str(directory), "--json"],
                                       env=isolated_env, capture_output=True, check=True)
            assert json.loads(abandoned.stdout)["abandoned"]
            assert (directory / ".brain/working-copy.json").read_bytes() == original_manifest
            final = directory / before
        else:
            assert not doc("pull", directory)["conflicts"]
            final = directory / after
            assert {r["path"] for r in doc("status", directory)["rows"]} == {moved, f"{after}/local.md"}
        assert not journal.exists() and (final / "note.md").read_bytes() == b"unedited by recovery"
        assert (final / "local.md").read_bytes() == b"new content"

    # A source updated after checkout and before the move uses the source revision as its merge base.
    source, target = "case-parent/Parent.md", "case-parent/parent.md"
    put(source, b"first line\nsecond line\n")
    advanced = checkout("source-advanced", "case-parent")
    cli.put(profile, source, b"first line\nchanged remotely\n")
    call("mv", source, target, "--no-update-links")
    report = doc("pull", advanced)
    assert report["updated"] == 1 and not report["conflicts"]
    assert (advanced / target).read_bytes() == b"first line\nchanged remotely\n" and not doc("status", advanced)["rows"]

    archive = root / "case-round-trip"
    call("export", archive, "--format", "archive")
    cli("case-restored", "init", root / "case-restored")
    cli("case-restored", "import", archive, "--format", "archive")
    for path in (new, dst, f"{prefix}/TEAM/nested/b.md"):
        assert cli("case-restored", "history", path, "--follow", "--json") == call("history", path, "--follow", "--json")
    put(f"{prefix}/CASE.md", b"two live spellings")
    rejected = root / "case-export-refusal"
    rejection = fails("export", rejected)
    assert b"collision" in rejection and b"live paths" in rejection and b"archive" in rejection and not rejected.exists()
    call("rm", f"{prefix}/CASE.md", "--force", "--if-revision", cli.stat(profile, f"{prefix}/CASE.md")["revision"])
