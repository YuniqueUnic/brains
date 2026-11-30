"""Review, apply and recover non-atomic vault refactors over real storage and HTTP."""

import contextlib
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import threading
import urllib.request
from urllib.parse import urlsplit
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from cli_support import Cli, native_server


def exercise_reviewed_move(cli, profile, root, endpoint=None):
    def call(*a, **kw):
        return cli(profile, *a, **kw)

    def create(path, body):
        call("put", path, "--create", data=body)

    def stat(path):
        return cli.stat(profile, path)

    def reviewed(*args):
        envelope = json.loads(call(*args, "--dry-run", "--json"))
        p = envelope["plan"]
        name = root / (p["review"]["operation_id"] + ".json")
        name.write_text(json.dumps(envelope))
        return p, name

    def applied(cmd, name, expected=0):
        return json.loads(call(cmd, "--plan", name, "--json", expected=expected))

    def check():
        return json.loads(call("check", "--json"))["findings"]

    def clean():
        assert not check()

    index = b'# Start\r\n[One](/alpha/one.md "title")\r\n[Two](beta/two.md)\r\n\n`alpha/`\r\n'
    note = b"# One\n[Outer](../guide.md#top)\n[Peer](../beta/two.md)\n"
    create("README.md", index)
    create("alpha/one.md", note)
    create("beta/two.md", b"# Two\n")
    create("alpha/icon.png", b"\x89PNG\r\n\x1a\n")
    create("guide.md", b"# Top\n")
    clean()
    plan, filename = reviewed("mv", "alpha/", "beta/", "projects/")
    assert len(plan["moves"]) == 3 and len(plan["review"]["rewrites"]) == 2
    assert call("cat", "alpha/one.md") == note
    result = applied("mv", filename)
    assert all(s["status"] == "applied" for s in result["steps"])
    assert call("cat", "README.md") == index.replace(
        b"](/alpha/", b"](/projects/alpha/"
    ).replace(b"](beta/", b"](projects/beta/")
    assert call("cat", "projects/alpha/one.md") == note.replace(
        b"../guide.md", b"../../guide.md"
    )
    assert call("cat", "projects/alpha/icon.png") == b"\x89PNG\r\n\x1a\n"
    clean()
    heads = {
        p: stat(p)["revision"]
        for p in ["README.md", "projects/alpha/one.md", "projects/beta/two.md"]
    }
    again = applied("mv", filename)
    assert all(s["status"] == "already_applied" for s in again["steps"])
    assert heads == {p: stat(p)["revision"] for p in heads}
    # Conflict in one backlink must preserve the independently edited note, and an existing move is never repeated.
    create("delta.md", b"# Delta\n")
    create("delta-links.md", b"[d](delta.md)\n")
    create("second-link.md", b"[d](/delta.md)\n")
    p, fn = reviewed("mv", "delta.md", "renamed.md")
    cli.put(profile, "delta-links.md", b"# User edit\n")
    report = applied("mv", fn, 7)["steps"]
    assert {s["path"]: s["status"] for s in report} == {
        "delta.md": "applied",
        "delta-links.md": "failed",
        "second-link.md": "applied",
    }, report
    report = applied("mv", fn, 7)["steps"]
    assert {s["path"]: s["status"] for s in report} == {
        "delta.md": "already_applied",
        "delta-links.md": "failed",
        "second-link.md": "already_applied",
    }
    assert call("cat", "delta-links.md") == b"# User edit\n"
    # Redirect refuses new backlinks created after review until a fresh plan includes them.
    refused = json.loads(call("rm", "renamed.md", "--json", expected=5))
    assert set(refused["backlinks"]) == {"second-link.md"}
    p, fn = reviewed("rm", "renamed.md", "--redirect", "guide.md")
    create("late.md", b"[new](renamed.md)\n")
    partial = applied("rm", fn, 7)
    assert (
        partial["steps"][-1]["status"] == "failed"
        and call("cat", "renamed.md") == b"# Delta\n"
    )
    call("rm", "renamed.md", "--redirect", "guide.md")
    assert call("cat", "late.md") == b"[new](guide.md)\n"
    assert call("cat", "second-link.md") == b"[d](/guide.md)\n"
    call("cat", "renamed.md", expected=3)
    # Prove restart after only a target copy using the real HTTP primitives.
    if endpoint:
        url, token = endpoint
        create("half.md", b"# Half\n")
        p, fn = reviewed("mv", "half.md", "whole.md")
        op = p["review"]["operation_id"]
        step = p["moves"][0]
        body = json.dumps(
            {
                "source": "half.md",
                "target": "whole.md",
                "expected_source_revision": step["base_revision"],
                "operation_id": op,
            }
        ).encode()
        req = urllib.request.Request(
            url + "/api/v1/copy",
            data=body,
            headers={
                "Authorization": "Bearer " + token,
                "Content-Type": "application/json",
            },
        )
        with urllib.request.urlopen(req) as reply:
            assert json.load(reply)["copied"]
        copied = stat("whole.md")["revision"]
        assert applied("mv", fn)["steps"][0]["status"] == "applied"
        assert applied("mv", fn)["steps"][0]["status"] == "already_applied"
        assert stat("whole.md")["revision"] == copied
    clean()
    print(
        profile,
        "preview and applied bytes match; three moves and two note rewrites; zero unresolved links; stable replay, scoped conflict, stale redirect and refusal verified",
        flush=True,
    )


@contextlib.contextmanager
def cut_move(url, pause=False):
    """Publish a genuine native copy and interrupt only the source-trash response."""
    parsed = urlsplit(url)
    copied = threading.Event()
    release = threading.Event()
    ids = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def forward(self):
            data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
            intercept = self.command == "POST" and self.path == "/api/v1/move"
            with contextlib.closing(
                HTTPConnection(parsed.hostname, parsed.port, timeout=12)
            ) as upstream:
                upstream.request(
                    self.command,
                    "/api/v1/copy" if intercept else self.path,
                    data,
                    dict(self.headers),
                )
                res = upstream.getresponse()
                reply = res.read()
                code = res.status
                headers = res.getheaders()
            if intercept:
                assert code == 200, (code, reply)
                result = json.loads(reply)
                ids.append(result["operation_id"])
                copied.set()
                if pause:
                    release.wait(12)
                result.update(
                    partial=True,
                    source_trashed=False,
                    source_revision=None,
                    error={
                        "code": "REVISION_CONFLICT",
                        "message": "source trash interrupted",
                        "request_id": "fixture",
                    },
                )
                reply = json.dumps(result).encode()
                code = 409
            self.send_response(code)
            for key, value in headers:
                if key.lower() not in (
                    "connection",
                    "transfer-encoding",
                    "content-length",
                    "server",
                    "date",
                ):
                    self.send_header(key, value)
            self.send_header("Content-Length", str(len(reply)))
            self.end_headers()
            try:
                self.wfile.write(reply)
            except (BrokenPipeError, ConnectionResetError):
                pass

        do_GET = do_POST = do_PUT = do_DELETE = forward

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as proxy:
        th = threading.Thread(target=proxy.serve_forever, daemon=True)
        th.start()
        try:
            yield f"http://127.0.0.1:{proxy.server_port}", copied, ids
        finally:
            release.set()
            proxy.shutdown()
            th.join()


def exercise_refactor_recovery(root):
    data = root / "native"
    data.mkdir()
    scoped = secrets.token_hex(24)
    (data / "auth.json").write_text(
        json.dumps(
            {
                "tokens": [
                    {
                        "id": "scoped-write",
                        "name": "scoped write",
                        "token_sha256": hashlib.sha256(scoped.encode()).hexdigest(),
                        "scopes": ["write:team/"],
                        "enabled": True,
                    }
                ]
            }
        )
    )
    os.chmod(data / "auth.json", 0o600)
    cli = Cli(root)
    cli.env["TMPDIR"] = str(root)
    cli.env["TMP"] = str(root)
    cli.env["TEMP"] = str(root)
    with native_server(root, data, "advanced") as (url, token):
        cli.remote("root", url, token)
        cli.remote("scoped", url, scoped)
        cli("scoped", "put", "team/note.md", "--create", data=b"# Note\n")
        cli("scoped", "mv", "team/note.md", "team/renamed.md", "--no-update-links")
        cli("scoped", "rm", "team/renamed.md", "--force")
        for number, (source, target) in enumerate(
            [
                ("old note.md", "old%20note.md"),
                ("single.md", "single"),
                ("root-note.md", "root-note.md"),
            ]
        ):
            cli("root", "put", source, "--create", data=b"# Real note\n")
            cli(
                "root",
                "put",
                f"refs/ref-{number}.md",
                "--create",
                data=("[open](" + target + ")\n").encode(),
            )
            result = json.loads(cli("root", "rm", source, "--json", expected=5))
            assert result["backlinks"]
        for pause in [False, True]:
            name = "crash" if pause else "partial"
            source = name + "/source.md"
            target = name + "/target.md"
            cli("root", "put", source, "--create", data=b"# Source\n")
            with cut_move(url, pause) as (proxy, cut, ids):
                alias = "proxy-" + name
                cli.remote(alias, proxy, token)
                proc = subprocess.Popen(
                    [str(cli.binary), "--profile", alias, "mv", source, target],
                    env=cli.env,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                assert cut.wait(10)
                if pause:
                    proc.kill()
                _, diagnostic = proc.communicate(timeout=15)
                if not pause:
                    assert proc.returncode == 7, diagnostic
                match = re.search(r"Recovery plan: bsx mv --plan (.+)", diagnostic)
                assert match, diagnostic
                saved = Path(match[1])
                assert (
                    saved.is_file()
                    and json.loads(saved.read_text())["review"]["operation_id"]
                    == ids[0]
                )
                target_id = cli.stat("root", target)["revision"]
            cli("root", "mv", "--plan", saved)
            assert (
                cli.stat("root", target)["revision"] == target_id
                and cli("root", "cat", source, expected=3) == b""
            )
        cli("root", "put", "deleted-target.md", "--create", data=b"# Before\n")
        cli("root", "put", "later.md", "--create", data=b"[x](deleted-target.md)\n")
        preview = json.loads(
            cli(
                "root",
                "mv",
                "deleted-target.md",
                "moved-target.md",
                "--dry-run",
                "--json",
            )
        )
        saved = root / "tombstone.json"
        saved.write_text(json.dumps(preview))
        step = preview["plan"]["moves"][0]
        op = preview["plan"]["review"]["operation_id"]
        from urllib.request import urlopen, Request

        req = Request(
            url + "/api/v1/move",
            data=json.dumps(
                {
                    "source": step["source"],
                    "target": step["target"],
                    "expected_source_revision": step["base_revision"],
                    "operation_id": op,
                }
            ).encode(),
            headers={
                "Authorization": "Bearer " + token,
                "Content-Type": "application/json",
            },
        )
        with urlopen(req) as res:
            assert json.load(res)["source_trashed"]
        cli("root", "rm", "moved-target.md", "--force")
        result = json.loads(cli("root", "mv", "--plan", saved, "--json", expected=5))
        assert [x["status"] for x in result["steps"]] == ["failed", "pending"] and cli(
            "root", "cat", "later.md"
        ) == b"[x](deleted-target.md)\n"
    print(
        "Scoped no-update move and forced trash; encoded, root-fallback and short-name live backlink protection; 409 and killed-process recovery from the actual copy; and a trashed move target blocking dependent rewrites all passed."
    )
