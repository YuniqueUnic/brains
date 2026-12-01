"""A case-only move across two working copies, interrupted transfers and archive restore."""

import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess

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
                       ("Σ.md", b"sigma"), ("ſ.md", b"long-s"), ("ﬃ.md", b"ligature")):
        put(f"{prefix}/{name}", body)
    clean, dirty, untracked = (checkout(name, prefix) for name in ("clean-case", "dirty-case", "untracked-case"))
    (dirty / prefix / "Team/a.md").write_bytes(b"work in progress")
    (untracked / prefix / "Team/local").mkdir()
    for old, new in (("Case.md", "case.md"), ("Team/", "team/"), ("Σ.md", "ς.md"), ("ſ.md", "s.md"), ("ﬃ.md", "ffi.md")):
        planned = doc("mv", f"{prefix}/{old}", f"{prefix}/{new}", "--no-update-links", "--dry-run")
        saved = root / "case-plan.json"
        saved.write_text(json.dumps(planned))
        call("mv", "--plan", saved)
        before = listing(prefix)
        call("mv", "--plan", saved)
        assert before == listing(prefix)
    for directory in (dirty, untracked):
        previous = files(directory)
        assert b"stash" in fails("pull", directory)
        assert files(directory) == previous and "Team" in os.listdir(directory / prefix)
    initial = files(clean)
    preview = doc("pull", clean, "--dry-run")
    assert files(clean) == initial
    assert doc("pull", clean) == preview and preview["updated"] == 7
    assert "Team" not in os.listdir(clean / prefix) and "team" in os.listdir(clean / prefix)
    assert not doc("status", clean)["rows"]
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

    # Two durable cut points in the two-step filesystem rename. B is pinned; a later remote C must still pull.
    src, dst = "case-recovery/File.md", "case-recovery/file.md"
    put(src, b"A")
    staged, checkpoint = (checkout(name, "case-recovery") for name in ("at-temp", "at-checkpoint"))
    call("mv", src, dst, "--no-update-links")
    cli.put(profile, dst, b"B")
    pinned = listing("case-recovery")
    for directory, middle in ((staged, True), (checkpoint, False)):
        manifest = json.loads((directory / ".brain/working-copy.json").read_bytes())
        nonce = secrets.token_hex(16)
        row = {"source": src, "target": dst, "base": manifest["files"][src],
               "source_trash": pinned[src]["revision"], "target_revision": pinned[dst]["revision"]}
        journal = directory / ".brain/pull-case-moves.json"
        journal.write_text(json.dumps({"nonce": nonce, "rows": [row]}))
        if middle:
            (directory / src).rename(directory / "case-recovery" / f".brains-pull-{nonce}-0")
        else:
            intermediate = directory / "case-recovery" / "between"
            (directory / src).rename(intermediate)
            intermediate.rename(directory / dst)
            (directory / dst).write_bytes(b"B")
        assert b"incomplete" in fails("push", directory)
    cli.put(profile, dst, b"C")
    for directory in (staged, checkpoint):
        doc("pull", directory)
        assert (directory / dst).read_bytes() == b"C"
        assert not (directory / ".brain/pull-case-moves.json").exists()
        assert not doc("status", directory)["rows"]

    archive = root / "case-round-trip"
    call("export", archive, "--format", "archive")
    cli("case-restored", "init", root / "case-restored")
    cli("case-restored", "import", archive, "--format", "archive")
    for path in (new, dst, f"{prefix}/TEAM/nested/b.md"):
        assert cli("case-restored", "history", path, "--follow", "--json") == call("history", path, "--follow", "--json")
    put(f"{prefix}/CASE.md", b"two live spellings")
    rejected = root / "case-export-refusal"
    assert b"collision" in fails("export", rejected) and not rejected.exists()
    call("rm", f"{prefix}/CASE.md", "--force", "--if-revision", cli.stat(profile, f"{prefix}/CASE.md")["revision"])
