"""Offline format migration, including historical objects with no current HEAD."""

import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import time
import urllib.error
import urllib.request

from cli_support import native_server
from semantic_fixture import Server, embedding_fixture


def legacy_vault(base, name, archive, *, purged=()):
    """Materialize the released v1 object layout from real immutable revisions."""
    root = base / "vaults" / name
    for part in ("heads", "revisions", "blobs", "locks"):
        (root / part).mkdir(parents=True)
    (root / "format.json").write_text(json.dumps({"format": "brains", "format_version": 1, "vault": name}))
    manifest = json.loads((archive / "manifest.json").read_bytes())
    for item in manifest["files"]:
        head = item["head"]
        if head["path"] not in purged:
            physical = "Team/CASE.md" if head["path"] == "Team/Case.md" else head["path"]
            file = root / "heads" / (physical + ".json")
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_text(json.dumps(head))
        for rev in item["revisions"]:
            record = root / "revisions" / (rev["revision"] + ".json")
            record.write_text(json.dumps(rev))
            if content := rev.get("content"):
                key = content["key"]
                relative = key.removeprefix(f"vaults/{name}/")
                assert relative != key
                blob = root / relative
                blob.parent.mkdir(parents=True, exist_ok=True)
                blob.write_bytes((archive / "blobs" / hashlib.sha256(key.encode()).hexdigest()).read_bytes())
    return root


def exercise_migration(cli, root):
    with embedding_fixture() as (provider, model):
        _migrate_vaults(cli, root, provider, model)


def _migrate_vaults(cli, root, provider, model):
    for path, payload in (("origin.md", b"first"), ("Team/Case.md", b"allowed"), ("private.md", b"private"), ("trash.md", b"retired")):
        cli("local", "put", path, "--create", data=payload)
    cli("local", "put", "Team/case.md", "--create", data=b"lost original spelling")
    orphan_id = cli.stat("local", "Team/case.md")["revision"]
    cli.put("local", "Team/case.md", b"lost follow-up")
    original = cli.stat("local", "origin.md")["revision"]
    cli.put("local", "origin.md", b"second")
    cli("local", "cp", "origin.md", "intermediate.md", "--if-revision", cli.stat("local", "origin.md")["revision"])
    cli("local", "cp", "intermediate.md", "retained.md", "--if-revision", cli.stat("local", "intermediate.md")["revision"])
    cli("local", "rm", "trash.md", "--force", "--if-revision", cli.stat("local", "trash.md")["revision"])
    follow = cli("local", "history", "retained.md", "--follow", "--json")
    archive = root / "original-archive"
    cli("local", "export", archive, "--format", "archive")
    cli("other", "init", root / "second-input", "--vault", "other")
    cli("other", "put", "second.md", "--create", data=b"another vault")
    other_archive = root / "second-archive"
    cli("other", "export", other_archive, "--format", "archive")
    source = root / "v1"
    default = legacy_vault(source, "default", archive, purged={"origin.md", "intermediate.md", "Team/case.md"})
    other = legacy_vault(source, "other", other_archive)
    scoped = secrets.token_hex(20)
    (source / "auth.json").write_text(json.dumps({"tokens": [{"id": "reader", "name": "reader", "scopes": ["read:Team/"], "enabled": True, "token_sha256": hashlib.sha256(scoped.encode()).hexdigest()}]}))
    (source / "secret.key").write_bytes(secrets.token_bytes(32))
    (default / "heads/Vacant.md.json").touch()
    (default / "operator-notes.txt").write_bytes(b"separate operator file")
    raw_key = "vaults/default/blobs/" + secrets.token_hex(16) + "/no-revision.bin"
    raw = source / raw_key
    raw.parent.mkdir()
    raw.write_bytes(b"interrupted before immutable revision")
    (other / "semantic.json").write_text(json.dumps({"endpoints": {"test": {"url": provider}}, "endpoint": "test", "model": "first",
                       "dimensions": 4, "chunk_chars": 32, "max_requests_per_day": 200}))
    (other / "semantic-usage.json").write_text(json.dumps({"day": 0, "requests": 0}))
    (other / "semantic.turso.db").write_bytes(b"unusable old projection")
    (source / ".brains.lock").touch()
    invalid_config = root / "invalid-config"
    invalid_config.write_bytes(b"{")
    def migrate(target, *flags):
        return subprocess.run([str(cli.binary), "store", "migrate", "--from", str(source), "--to", str(target), *flags],
                              env={**cli.env, "BRAIN_CONFIG": str(invalid_config)}, capture_output=True, timeout=90)
    # Runtime refusal uses the same actionable migration command for read and initialization.
    config = json.loads(cli.config.read_bytes())
    config["profiles"]["legacy"] = {"mode": "local", "data_dir": str(source), "vault": "default"}
    cli.config.write_text(json.dumps(config))
    for args in (("--profile", "legacy", "ls"), ("--profile", "sibling", "init", str(source), "--vault", "fresh")):
        blocked = subprocess.run([str(cli.binary), *args], env=cli.env, capture_output=True)
        assert blocked.returncode and b"bsx store migrate --from" in blocked.stderr and os.fsencode(source.resolve()) in blocked.stderr
    assert not (source / "vaults/fresh").exists()
    markerless = root / "markerless/vaults/default"
    (markerless / "heads").mkdir(parents=True)
    sentinel = markerless / "heads/retained.json"
    sentinel.write_bytes(b"raw object")
    blocked = subprocess.run([str(cli.binary), "--profile", "raw", "init", str(root / "markerless")], env=cli.env, capture_output=True)
    assert blocked.returncode and sentinel.read_bytes() == b"raw object" and not (markerless / "format.json").exists()
    # A missing historical object stops the entire publication, including the intact other vault.
    dest = root / "new"
    dest.mkdir()
    assert b"must not exist" in migrate(dest).stderr and not list(dest.iterdir())
    dest.rmdir()
    assert migrate(root / "no-parent/new").returncode and not (root / "no-parent").exists()
    duplicate = default / "heads/extra.json"
    real_head = default / "heads/Team/CASE.md.json"
    duplicate.write_bytes(real_head.read_bytes())
    reason = migrate(dest).stderr
    assert b"extra" in reason and b"Team/CASE.md" in reason and not dest.exists()
    duplicate.unlink()
    leftover = source / "vaults/unfinished"
    leftover.mkdir()
    assert b"unfinished" in migrate(dest).stderr and not dest.exists()
    leftover.rmdir()
    (source / ".brains.lock").unlink()

    def source_bytes():
        return {p: p.read_bytes() for p in source.rglob("*") if p.is_file()}

    expected_source = source_bytes()
    saved_head = expected_source[real_head]
    stat = real_head.stat()
    offset = saved_head.index(b'"path": ') + len(b'"path":')
    expected_source[real_head] = saved_head[:offset] + b"\t" + saved_head[offset + 1:]
    command = [str(cli.binary), "store", "migrate", "--from", str(source), "--to", str(dest)]
    process = subprocess.Popen(command, env=cli.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        deadline = time.monotonic() + 20
        while not list(root.glob(".brains-migrate-*")):
            assert process.poll() is None and time.monotonic() < deadline
            time.sleep(0.001)
        # Change one JSON whitespace byte without exposing a truncated HEAD to the exporter.
        with real_head.open("r+b", buffering=0) as head:
            head.seek(offset)
            head.write(b"\t")
        os.utime(real_head, ns=(stat.st_atime_ns, stat.st_mtime_ns))
        _, stderr = process.communicate(timeout=90)
        assert process.returncode == 2 and stderr.startswith(b"bsx: INVALID_FORMAT:"), stderr
        assert not dest.exists() and source_bytes() == expected_source
        real_head.write_bytes(saved_head)
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
    assert not list(root.glob(".brains-migrate-*"))
    missing = default / "revisions" / (original + ".json")
    backup = missing.read_bytes()
    missing.unlink()
    failed = migrate(dest)
    assert failed.returncode and original.encode() in failed.stderr and b"origin.md" in failed.stderr
    assert not dest.exists()
    accepted = migrate(root / "accepted-loss", "--accept-missing-provenance")
    assert accepted.returncode == 0 and original.encode() in accepted.stderr
    missing.write_bytes(backup)
    sample = next((default / "blobs").glob("*/Case.md"))
    original_bytes = sample.read_bytes()
    sample.write_bytes(b"X" * len(original_bytes))
    damaged = migrate(dest, "--accept-missing-provenance")
    assert damaged.returncode and b"checksum" in damaged.stderr and not dest.exists()
    sample.write_bytes(original_bytes)
    assert migrate(source / "nested-output").returncode and not (source / "nested-output").exists()
    source_state = {str(p.relative_to(source)): (p.stat().st_size, p.stat().st_mtime_ns) for p in source.rglob("*") if p.is_file()}
    result = migrate(dest)
    assert result.returncode == 0, result.stderr
    assert b"Verified 2 vault(s)" in result.stdout and b"Team/CASE.md" in result.stderr and b"Team/Case.md" in result.stderr
    assert source_state == {str(p.relative_to(source)): (p.stat().st_size, p.stat().st_mtime_ns) for p in source.rglob("*") if p.is_file()}
    for name in ("auth.json", "secret.key", "vaults/other/semantic.json", "vaults/other/semantic-usage.json"):
        assert b"copied: " + Path(name).name.encode() in result.stdout
        if os.name != "nt":
            assert (dest / name).stat().st_mode & 0o777 == 0o600
    assert migrate(dest).returncode
    json_dest = root / "json-output"
    detailed = migrate(json_dest, "--json")
    assert detailed.returncode == 0, detailed.stderr
    inventory = json.loads(detailed.stdout)["inventory"]
    first = next(v for v in inventory if v["vault"] == "default")
    assert first["orphan"] == 2 and first["detached"] == 3
    assert first["reachable"] + first["detached"] + first["orphan"] == len(list((default / "revisions").glob("*.json")))
    assert first["vacant_heads"] == ["Vacant.md"] and first["unknown_files"] == ["operator-notes.txt"]
    assert first["unreferenced_blobs"] == [{"key": raw_key, "size": raw.stat().st_size, "sha256": hashlib.sha256(raw.read_bytes()).hexdigest()}]
    assert (dest / "vaults/default/blobs" / hashlib.sha256(raw_key.encode()).hexdigest()).read_bytes() == raw.read_bytes()
    assert not (dest / "vaults/default/operator-notes.txt").exists()
    assert not list(root.glob(".brains-migrate-*")) and not model.calls
    cli("new", "profile", "add", "new", "--data-dir", dest)
    cli("second", "profile", "add", "second", "--data-dir", dest, "--vault", "other")
    assert cli("second", "cat", "second.md") == b"another vault"
    assert cli("new", "history", "retained.md", "--follow", "--json") == follow
    assert cli("new", "show", "origin.md", "--revision", original) == b"first"
    rows = {v["path"]: v for v in map(json.loads, cli("new", "ls", "--deleted", "--json").splitlines())}
    assert "origin.md" not in rows and "intermediate.md" not in rows and rows["trash.md"]["state"] == "trashed"
    assert (dest / "vaults/default/heads" / (hashlib.sha256(b"Team/Case.md").hexdigest() + ".json")).is_file()
    assert cli("new", "show", "Team/case.md", "--revision", orphan_id) == b"lost original spelling"
    cli("new", "put", "Team/case.md", "--create", data=b"second spelling")
    assert cli("new", "cat", "Team/Case.md") == b"allowed"
    with native_server(root, dest, "default") as (url, owner):
        for path, expected in (("Team/Case.md", 200), ("private.md", 403)):
            request = urllib.request.Request(f"{url}/api/v1/file?path={path}", headers={"Authorization": "Bearer " + scoped})
            try:
                with urllib.request.urlopen(request) as response:
                    status = response.status
            except urllib.error.HTTPError as error:
                with error:
                    status = error.code
            assert status == expected


    # Migration, ordinary writes, repair requests and reconciliation cannot bill the provider.
    with native_server(root, dest, "other", token=owner, register_token=False) as (url, owner):
        service = Server(url, owner)
        cli.remote("sem", url, owner)
        assert "explicit reindex" in service.cap()["semantic"]["unavailable_reason"]
        service.put("after-migration.md", "New material")
        service.status(2)
        service.search("New material")
        request = urllib.request.Request(url + "/api/v1/maintenance/reindex", method="POST", data=b'{"limit":5}',
            headers={"Authorization": "Bearer " + owner, "Content-Type": "application/json", "X-Brains-Projection-Repair": "1"})
        with urllib.request.urlopen(request) as response:
            assert response.status == 200
        assert not model.calls
    assert not model.calls
    cli("second", "reindex", "--all-pages")
    assert model.calls and any(text == "Semantic retrieval readiness" for _, text in model.calls)
