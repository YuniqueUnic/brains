"""Review, apply and recover non-atomic vault refactors over real storage and HTTP."""

import contextlib
import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import threading
import urllib.request
from urllib.parse import urlsplit
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from cli_support import Cli, native_server


def save_review(cli, profile, root, *args):
    envelope = json.loads(cli(profile, *args, "--dry-run", "--json"))
    assert envelope["format"] == "brains-refactor-preview-v1"
    plan = envelope["plan"]
    path = root / (plan["review"]["operation_id"] + ".json")
    path.write_text(json.dumps(envelope))
    return plan, path


def transfer_step(endpoint, plan, action):
    url, token = endpoint
    step = plan["moves"][0]
    operation = plan["review"]["operation_id"]
    request = urllib.request.Request(
        url + "/api/v1/" + action,
        data=json.dumps(
            {
                "source": step["source"],
                "target": step["target"],
                "expected_source_revision": step["base_revision"],
                "operation_id": operation,
            }
        ).encode(),
        headers={
            "Authorization": "Bearer " + token,
            "Content-Type": "application/json",
        },
    )
    with urllib.request.urlopen(request) as response:
        return json.load(response)


def exercise_folder_moves_redirects_and_copy_recovery(
    cli, profile, root, endpoint=None
):
    def call(*a, **kw):
        return cli(profile, *a, **kw)

    def create(path, body):
        call("put", path, "--create", data=body)

    def stat(path):
        return cli.stat(profile, path)

    def reviewed(*args):
        return save_review(cli, profile, root, *args)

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
    call(
        "rm",
        "renamed.md",
        "--redirect",
        "guide.md",
        "--if-revision",
        stat("renamed.md")["revision"],
    )
    assert call("cat", "late.md") == b"[new](guide.md)\n"
    assert call("cat", "second-link.md") == b"[d](/guide.md)\n"
    call("cat", "renamed.md", expected=3)
    # Prove restart after only a target copy using the real HTTP primitives.
    if endpoint:
        create("half.md", b"# Half\n")
        p, fn = reviewed("mv", "half.md", "whole.md")
        assert transfer_step(endpoint, p, "copy")["copied"]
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
    with native_server(root, data, "advanced") as (url, token):
        cli.remote("root", url, token)
        cli.remote("scoped", url, scoped)
        cli("scoped", "put", "team/note.md", "--create", data=b"# Note\n")
        cli("scoped", "mv", "team/note.md", "team/renamed.md", "--no-update-links")
        pin = cli.stat("scoped", "team/renamed.md")["revision"]
        denied = subprocess.run(
            [
                str(cli.binary),
                "--profile",
                "scoped",
                "rm",
                "team/renamed.md",
                "--if-revision",
                pin,
            ],
            env=cli.env,
            capture_output=True,
        )
        assert denied.returncode == 4 and b"BACKLINK_SCAN_INCOMPLETE" in denied.stderr
        cli("scoped", "rm", "team/renamed.md", "--force", expected=2)
        cli("scoped", "rm", "team/renamed.md", "--force", "--if-revision", pin)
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
                    [
                        str(cli.binary),
                        "--profile",
                        alias,
                        "mv",
                        source,
                        target,
                        "--json",
                    ],
                    env=cli.env,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                assert cut.wait(10)
                if pause:
                    proc.kill()
                output, diagnostic = proc.communicate(timeout=15)
                if pause:
                    # The process died before it could emit its final report.
                    [saved] = (cli.config.parent / "refactors").glob(
                        "*/" + ids[0] + "-*.json"
                    )
                else:
                    assert proc.returncode == 7, diagnostic
                    saved = Path(json.loads(output)["recovery_file"])
                if os.name != "nt":
                    assert saved.stat().st_mode & 0o777 == 0o600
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
        assert transfer_step((url, token), preview["plan"], "move")["source_trashed"]
        cli(
            "root",
            "rm",
            "moved-target.md",
            "--force",
            "--if-revision",
            cli.stat("root", "moved-target.md")["revision"],
        )
        result = json.loads(cli("root", "mv", "--plan", saved, "--json", expected=5))
        assert [x["status"] for x in result["steps"]] == ["failed", "pending"] and cli(
            "root", "cat", "later.md"
        ) == b"[x](deleted-target.md)\n"
    print(
        "Scoped no-update move and forced trash; encoded, root-fallback and short-name live backlink protection; 409 and killed-process recovery from the actual copy; and a trashed move target blocking dependent rewrites all passed."
    )


def exercise_late_links_and_concurrent_replay(cli, profile, root):
    def call(*args, **kwargs):
        return cli(profile, *args, **kwargs)

    def create(path, text):
        call("put", path, "--create", data=text.encode())

    create("deadline.md", "original")
    create("known.md", "[old](deadline.md)")
    _, saved = save_review(cli, profile, root, "mv", "deadline.md", "rescheduled.md")
    create("late.md", "[late](deadline.md)")
    result = json.loads(call("mv", "--plan", saved, "--json", expected=7))
    assert result["remaining_backlinks"] == {
        "deadline.md": {"late.md": [1]}
    } and result["recovery_file"] == str(saved)
    cli.put(profile, "late.md", b"[late](rescheduled.md)")
    cli.put(profile, "rescheduled.md", b"independent change")
    head = cli.stat(profile, "rescheduled.md")["revision"]
    assert not json.loads(call("mv", "--plan", saved, "--json"))["remaining_backlinks"]
    assert cli.stat(profile, "rescheduled.md")["revision"] == head

    create("pinned.md", "first")
    old = cli.stat(profile, "pinned.md")["revision"]
    cli.put(profile, "pinned.md", b"second")
    call("rm", "pinned.md", expected=2)
    call("rm", "pinned.md", "--force", expected=2)
    call("rm", "pinned.md", "--force", "--if-revision", old, expected=5)
    assert call("cat", "pinned.md") == b"second"

    create("draft.md", "moving")
    create("dest.md", "root destination")
    create("projects/ref.md", "[original](dest.md)")
    plan, shadow = save_review(cli, profile, root, "mv", "draft.md", "projects/dest.md")
    assert plan["review"]["rewrites"][0]["edits"][0]["after"] == "../dest.md"
    create("projects/late.md", "[original](dest.md)")
    assert json.loads(call("mv", "--plan", shadow, "--json", expected=7))[
        "remaining_backlinks"
    ] == {"dest.md": {"projects/late.md": [1]}}
    assert call("cat", "projects/ref.md") == b"[original](../dest.md)"

    # A rewritten spelling can resolve to an unrelated note in the previous directory.
    for path in ("src/x/b.md", "src/src/x/b.md", "dest/b.md"):
        create(path, "# Fragment")
    create("src/x/a.md", "# A\n[B](b.md#fragment)\n")
    _, moved = save_review(cli, profile, root, "mv", "src/x/a.md", "dest/a.md")
    assert not json.loads(call("mv", "--plan", moved, "--json"))["remaining_backlinks"]
    reviewed = b"# A\n[B](../src/x/b.md#fragment)\n"
    assert call("cat", "dest/a.md") == reviewed
    cli.put(profile, "dest/a.md", b"Later paragraph.\n" + reviewed + b"[stale](/src/x/a.md)\n")
    assert json.loads(call("mv", "--plan", moved, "--json", expected=7))["remaining_backlinks"] == {
        "src/x/a.md": {"dest/a.md": [4]}
    }

    # Exercise the inverse relocation with both same-named files present again.
    create("inverse/dest/a.md", "[B](../src/x/b.md#fragment)\n")
    create("inverse/dest/b.md", "# Unrelated")
    create("inverse/src/x/b.md", "# Fragment")
    assert not json.loads(call(
        "mv", "inverse/dest/a.md", "inverse/src/x/a.md", "--json"
    ))["remaining_backlinks"]
    assert call("cat", "inverse/src/x/a.md") == b"[B](b.md#fragment)\n"

    create("team-topic.md", "topic")
    create("metadata.md", "---\nlinks:\n  Related: ./team-topic.md\n---\nBody")
    blocked = json.loads(call("rm", "team-topic.md", "--json", expected=5))
    assert blocked["backlinks"] == {"metadata.md": [3]}
    plan, metadata = save_review(
        cli, profile, root, "mv", "team-topic.md", "topic-new.md"
    )
    assert any(
        w["kind"] == "frontmatter_link" and w["line"] == 3
        for w in plan["review"]["warnings"]
    )
    assert json.loads(call("mv", "--plan", metadata, "--json", expected=7))[
        "remaining_backlinks"
    ] == {"team-topic.md": {"metadata.md": [3]}}

    create("single.md", "unique")
    create("alias.md", "[alias](single#top)")
    plan, duplicate = save_review(cli, profile, root, "mv", "single.md", "parallel.md")
    corrupt = json.loads(json.dumps(plan))
    corrupt["review"]["rewrites"][0]["result_sha256"] = "0" * 64
    call("mv", "--plan", "-", "--json", data=json.dumps(corrupt).encode(), expected=2)
    recovery = cli.config.parent / "refactors"
    assert not list(recovery.glob("*/" + corrupt["review"]["operation_id"] + "-*.json"))
    assert call("cat", "single.md") == b"unique"
    processes = [
        subprocess.Popen(
            [
                str(cli.binary),
                "--profile",
                profile,
                "mv",
                "--plan",
                str(duplicate),
                "--json",
            ],
            env=cli.env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        for _ in range(2)
    ]
    results = [(p, p.communicate(timeout=90)) for p in processes]
    assert any(p.returncode == 0 for p, _ in results)
    for p, (output, error) in results:
        assert (
            p.returncode in (0, 5, 7)
            or profile == "local"
            and p.returncode == 6
            and b"in use" in error
        ), (output, error)
    assert call("cat", "alias.md") == b"[alias](parallel.md#top)"
    assert len(call("history", "parallel.md", "--json").splitlines()) == 1
    assert (
        json.loads(call("mv", "--plan", duplicate, "--json"))["steps"][0]["status"]
        == "already_applied"
    )
