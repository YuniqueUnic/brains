"""Offline format migration, including historical objects with no current HEAD."""

import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import urllib.error
import urllib.request

from cli_support import native_server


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
    for path, payload in (("origin.md", b"first"), ("Team/Case.md", b"allowed"), ("private.md", b"private"), ("trash.md", b"retired")):
        cli("local", "put", path, "--create", data=payload)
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
    default = legacy_vault(source, "default", archive, purged={"origin.md", "intermediate.md"})
    other = legacy_vault(source, "other", other_archive)
    scoped = secrets.token_hex(20)
    (source / "auth.json").write_text(json.dumps({"tokens": [{"id": "reader", "name": "reader", "scopes": ["read:Team/"], "enabled": True, "token_sha256": hashlib.sha256(scoped.encode()).hexdigest()}]}))
    (source / "secret.key").write_bytes(secrets.token_bytes(32))
    for name in ("semantic.json", "semantic-usage.json"):
        (other / name).write_bytes(b"{}")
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
    missing = default / "revisions" / (original + ".json")
    backup = missing.read_bytes()
    missing.unlink()
    failed = migrate(dest)
    assert failed.returncode and original.encode() in failed.stderr and b"origin.md" in failed.stderr
    assert not list(dest.iterdir())
    accepted = migrate(root / "accepted-loss", "--accept-missing-provenance")
    assert accepted.returncode == 0 and original.encode() in accepted.stderr
    missing.write_bytes(backup)
    sample = next((default / "blobs").glob("*/Case.md"))
    original_bytes = sample.read_bytes()
    sample.write_bytes(b"X" * len(original_bytes))
    damaged = migrate(dest, "--accept-missing-provenance")
    assert damaged.returncode and b"checksum" in damaged.stderr and not list(dest.iterdir())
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
    cli("new", "profile", "add", "new", "--data-dir", dest)
    cli("second", "profile", "add", "second", "--data-dir", dest, "--vault", "other")
    assert cli("second", "cat", "second.md") == b"another vault"
    assert cli("new", "history", "retained.md", "--follow", "--json") == follow
    assert cli("new", "show", "origin.md", "--revision", original) == b"first"
    rows = {v["path"]: v for v in map(json.loads, cli("new", "ls", "--deleted", "--json").splitlines())}
    assert "origin.md" not in rows and "intermediate.md" not in rows and rows["trash.md"]["state"] == "trashed"
    assert (dest / "vaults/default/heads" / (hashlib.sha256(b"Team/Case.md").hexdigest() + ".json")).is_file()
    cli("new", "put", "Team/case.md", "--create", data=b"second spelling")
    assert cli("new", "cat", "Team/Case.md") == b"allowed"
    with native_server(root, dest, "default") as (url, _):
        for path, expected in (("Team/Case.md", 200), ("private.md", 403)):
            request = urllib.request.Request(f"{url}/api/v1/file?path={path}", headers={"Authorization": "Bearer " + scoped})
            try:
                with urllib.request.urlopen(request) as response:
                    status = response.status
            except urllib.error.HTTPError as error:
                with error:
                    status = error.code
            assert status == expected
