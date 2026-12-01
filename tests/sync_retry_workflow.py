"""Drive real CLI and native HTTP service through a fault at one file operation."""

from contextlib import closing, contextmanager
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import re
import subprocess
import threading
import time
from email.utils import formatdate
from urllib.parse import parse_qs, urlencode, urlsplit

from cli_support import native_server


@contextmanager
def fault_endpoint(server, *, on_download=None):
    upstream = urlsplit(server)
    fault = {
        "mode": "pass",
        "path": "",
        "count": 0,
        "ids": [],
        "repair": 0,
        "stale": False,
    }

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def reply(self, status, body, headers=()):
            self.send_response(status)
            for k, v in headers:
                if k.lower() not in {
                    "connection",
                    "transfer-encoding",
                    "content-length",
                    "server",
                    "date",
                }:
                    self.send_header(k, v)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def forward(self):
            url = urlsplit(self.path)
            query = parse_qs(url.query)
            path = query.get("path", [""])[0]
            if (on_download and self.command == "GET" and url.path == "/api/v1/revision"
                    and query.get("format") != ["meta"]):
                on_download(path)
            size = int(self.headers.get("Content-Length", 0))
            body = self.rfile.read(size)
            listing = (
                json.loads(body)
                if self.command == "POST" and url.path.endswith("/files/query")
                else {}
            )
            targeted = (
                path == fault["path"]
                and url.path.endswith("/file")
                and self.command in ("PUT", "DELETE")
            )
            mode = fault["mode"]
            if (
                listing.get("prefix") == fault["path"]
                and listing.get("source") == "store"
                and fault["count"] > 0
            ):
                fault["proofs"] += 1
            if targeted:
                fault["times"].append(time.monotonic())
                fault["count"] += 1
                fault["ids"].append(self.headers.get("X-Operation-ID"))
            if targeted and (
                mode == "persistent" or (mode == "before" and fault["count"] == 1)
            ):
                self.reply(500, b"error code: 1102")
                return
            if targeted and mode == "late" and fault["count"] == 1:
                fault["pending"] = (
                    self.command,
                    self.path,
                    body,
                    {
                        k: v
                        for k, v in self.headers.items()
                        if k.lower()
                        not in {"host", "connection", "content-length", "authorization"}
                    },
                )
                self.reply(500, b"error code: 1102")
                return
            if (
                targeted
                and mode in {"rate-limit", "gateway", "long-hint"}
                and fault["count"] == 1
            ):
                hint = (
                    "2"
                    if mode == "rate-limit"
                    else formatdate(time.time() + 3, usegmt=True)
                    if mode == "gateway"
                    else "3600"
                )
                self.reply(
                    429 if mode == "rate-limit" else 503,
                    b"try again later",
                    [("Retry-After", hint)],
                )
                return
            if targeted and mode in {"quota", "policy"}:
                code, status = (
                    ("QUOTA_EXCEEDED", 429)
                    if mode == "quota"
                    else ("RESOURCE_POLICY_UNAVAILABLE", 503)
                )
                detail = json.dumps(
                    {"error": {"code": code, "message": "operator action required"}}
                ).encode()
                self.reply(status, detail, [("Content-Type", "application/json")])
                return
            if (
                mode == "lose-proof"
                and fault["count"] > 0
                and listing.get("prefix") == fault["path"]
                and listing.get("source") == "store"
            ):
                self.reply(503, b"temporarily unavailable")
                return
            if (
                mode == "purged"
                and listing.get("source") == "index"
                and fault.get("receipt")
            ):
                old_revision = fault.pop("receipt")
                auth = {"Authorization": self.headers["Authorization"]}
                with closing(
                    HTTPConnection(upstream.hostname, upstream.port, timeout=20)
                ) as other:
                    query = urlencode({"path": fault["path"]})
                    other.request(
                        "DELETE",
                        "/api/v1/file?" + query,
                        headers={**auth, "If-Match": '"' + old_revision + '"'},
                    )
                    deleted = other.getresponse()
                    assert deleted.status == 200, deleted.status
                    tombstone = json.loads(deleted.read())["revision"]
                    other.request(
                        "DELETE",
                        "/api/v1/trash?" + query,
                        headers={**auth, "If-Match": '"' + tombstone + '"'},
                    )
                    gone = other.getresponse()
                    assert gone.status == 200, gone.status
                    gone.read()
                self.reply(503, b"temporarily unavailable")
                return
            if (
                fault["stale"]
                and listing.get("prefix") == fault["path"]
                and listing.get("source") == "index"
            ):
                self.reply(
                    200,
                    b'{"source":"index","consistency":"per_file","items":[],"next_cursor":null}',
                    [("Content-Type", "application/json")],
                )
                return
            if self.command == "POST" and url.path.endswith("/maintenance/reindex"):
                fault["repair"] += 1
                cursor = json.loads(body).get("cursor")
                fault.setdefault("cursors", []).append(cursor)
                if fault["mode"] == "page-proof" and fault["repair"] == 2:
                    self.reply(503, b"temporarily unavailable")
                    return
                fault["stale"] = fault["mode"] == "page-proof" and fault["repair"] < 4
            headers = {
                k: v
                for k, v in self.headers.items()
                if k.lower()
                not in {"host", "connection", "transfer-encoding", "content-length"}
            }
            if targeted and mode == "competing" and fault["count"] == 1:
                body = b"# Independent edit\n"
                headers.pop("X-Operation-ID", None)
                headers = {
                    k: v
                    for k, v in headers.items()
                    if k.lower() not in ("x-operation-id", "x-content-sha256")
                }
            with closing(
                HTTPConnection(upstream.hostname, upstream.port, timeout=20)
            ) as c:
                c.request(self.command, self.path, body=body, headers=headers)
                response = c.getresponse()
                data = response.read()
                if mode == "purged" and targeted and fault["count"] == 1:
                    receipt = json.loads(data)
                    assert response.status == 200, receipt
                    fault["receipt"] = receipt["revision"]
                    receipt["index_state"] = "pending"
                    self.reply(
                        200,
                        json.dumps(receipt).encode(),
                        [("Content-Type", "application/json")],
                    )
                    return
                if (
                    mode == "late"
                    and listing.get("source") == "store"
                    and listing.get("prefix") == fault["path"]
                    and fault.get("pending")
                ):
                    method, target, payload, original = fault.pop("pending")
                    with closing(
                        HTTPConnection(upstream.hostname, upstream.port, timeout=20)
                    ) as pending:
                        pending.request(
                            method,
                            target,
                            body=payload,
                            headers={
                                **original,
                                "Authorization": self.headers["Authorization"],
                            },
                        )
                        landed = pending.getresponse()
                        assert landed.status == 200, landed.status
                        landed.read()
                if targeted and mode == "late" and fault["count"] > 1:
                    fault["late_status"] = response.status
                if (
                    targeted
                    and mode in {"after", "lose-proof", "competing"}
                    and fault["count"] == 1
                ):
                    assert response.status == 200, response.status
                    self.reply(500, b"error code: 1102")
                    return
                self.reply(response.status, data, response.getheaders())

        do_GET = do_POST = do_PUT = do_DELETE = do_PATCH = forward

    proxy = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=proxy.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{proxy.server_port}", fault
    finally:
        proxy.shutdown()
        proxy.server_close()
        thread.join()


def attempt(app, profile, args, expected):
    run = subprocess.run(
        [app.binary, "--profile", profile, *map(str, args)],
        env=app.env,
        capture_output=True,
        text=True,
        timeout=90,
    )
    assert run.returncode == expected, (args, run.returncode, run.stdout, run.stderr)
    return run.stdout + run.stderr


def exercise_sync_recovery(root, cli):
    notes = root / "input"
    notes.mkdir()
    for n in range(55):
        (notes / f"file-{n:02}.md").write_text(f"# Record {n}\n")
    cli("local", "import", notes)
    with (
        native_server(root, root / "remote", "default") as (server, token),
        fault_endpoint(server) as (url, f),
    ):
        cli.remote("edge", url, token)
        args = ["sync", "--remote-profile", "edge"]

        def fail(mode, path):
            f.update(mode=mode, path=path, count=0, ids=[], times=[], proofs=0)

        fail("before", "file-09.md")
        assert "local → edge: 55" in attempt(cli, "local", args, 0)
        assert f["count"] == 2 and len(set(f["ids"])) == 1 and f["ids"][0], f
        print(
            "55 writes completed across a precommit 1102; original operation ID survived the retry",
            flush=True,
        )
        file = "file-09.md"
        cli.put("local", file, b"# New bytes\n")
        fail("after", file)
        attempt(cli, "local", args, 0)
        assert (
            f["count"] == 1
            and len(cli("edge", "history", file, "--json").splitlines()) == 2
        ), f
        assert cli("edge", "cat", file) == b"# New bytes\n"
        print(
            "lost PUT response recovered using its committed revision; two total versions",
            flush=True,
        )
        cli.put("local", file, b"# Late commit\n")
        fail("late", file)
        attempt(cli, "local", args, 0)
        assert (
            f["count"] == 2
            and f["late_status"] in (409, 412)
            and len(set(f["ids"])) == 1
        ), f
        assert len(cli("edge", "history", file, "--json").splitlines()) == 3
        print(
            "First PUT published after old HEAD was observed; conditional resend returned",
            f["late_status"],
            "and sync accepted the original revision exactly once",
            flush=True,
        )
        for mode, name, lower, upper in [
            ("rate-limit", "file-10.md", 1.95, 12),
            ("gateway", "file-11.md", 1.90, 12),
        ]:
            cli.put("local", name, b"# Transient availability\n")
            fail(mode, name)
            attempt(cli, "local", args, 0)
            elapsed = f["times"][1] - f["times"][0]
            assert (
                f["count"] == 2
                and lower <= elapsed <= upper
                and cli("edge", "cat", name) == b"# Transient availability\n"
            ), (mode, f)
            print(
                mode,
                "Retry-After resend measured",
                round(elapsed, 2),
                "seconds",
                flush=True,
            )
        name = "file-12.md"
        cli.put("local", name, b"# Larger wait\n")
        fail("long-hint", name)
        start = time.monotonic()
        waiting = attempt(cli, "local", args, 6)
        assert (
            "RETRY_EXHAUSTED" in waiting
            and f["count"] == 1
            and f["proofs"] == 0
            and time.monotonic() - start < 6
        ), (waiting, f)
        print("Retry-After beyond the budget: no early second mutation", flush=True)
        fail("pass", name)
        attempt(cli, "local", args, 0)
        three = root / "extra"
        three.mkdir()
        for path in ("new-a.md", "new-b.md", "new-c.md"):
            (three / path).write_text("# Additional\n")
        cli("local", "import", three)
        fail("lose-proof", "new-b.md")
        stopped = attempt(cli, "local", args, 6)
        assert "new-b.md" in stopped and "checkpointed" in stopped, stopped
        expected_attempts = int(
            re.search(r"of (\d+) allowed attempts", stopped).group(1)
        )
        assert f["count"] == 1 and f["proofs"] == expected_attempts, (f, stopped)
        print(
            "Unavailable proof: one write and",
            f["proofs"],
            "single-shot readbacks under one attempt budget",
            flush=True,
        )
        assert len(cli("edge", "history", "new-b.md", "--json").splitlines()) == 1
        fail("page-proof", "new-b.md")
        f["stale"] = True
        resumed = attempt(cli, "local", args, 0)
        assert f["repair"] == 4 and "local → edge: 1" in resumed, (f, resumed)
        cursors = f["cursors"]
        assert (
            cursors[0] is None
            and cursors[1]
            and cursors[1] == cursors[2]
            and cursors[3] != cursors[2]
        ), cursors
        print(
            "A transient on reindex page two repeated only its cursor; page one ran once",
            flush=True,
        )
        assert len(cli("edge", "history", "new-b.md", "--json").splitlines()) == 1
        assert '"live_files": 58' in attempt(cli, "local", args + ["verify"], 0)
        print(
            "interrupted after HEAD and before acknowledgement; rerun repaired an injected stale index view, kept history and copied only the remaining file",
            flush=True,
        )
        cli.put("local", file, b"# Local edit\n")
        for mode in ("persistent", "quota", "policy"):
            fail(mode, file)
            error = attempt(cli, "local", args, 6)
            expected = expected_attempts if mode == "persistent" else 1
            assert f["count"] == expected, (mode, f, error)
            if mode == "persistent":
                assert "RETRY_EXHAUSTED" in error and "1102" in error, error
        fail("competing", file)
        conflict = attempt(cli, "local", args, 5)
        assert cli("edge", "cat", file) == b"# Independent edit\n", (conflict, f)
        fail("pass", "")
        attempt(cli, "local", args + ["resolve", file, "--keep", "local"], 0)
        print(
            "persistent 1102 exhausted the advertised policy and exited 6; real quota and policy failed once; the competing edit survived exit 5",
            flush=True,
        )
        work = root / "checkout"
        cli("edge", "checkout", work)
        for name in ("push-a.md", "push-b.md", "push-c.md"):
            (work / name).write_text("# From working copy\n")
        fail("lose-proof", "push-b.md")
        attempt(cli, "edge", ["push", work], 6)
        fail("pass", "")
        pushed = attempt(cli, "edge", ["push", work], 0)
        status = attempt(cli, "edge", ["status", work], 0)
        assert (
            "conflict" not in status.lower()
            and len(cli("edge", "history", "push-b.md", "--json").splitlines()) == 1
        ), (pushed, status)
        (work / "push-b.md").unlink()
        fail("after", "push-b.md")
        attempt(cli, "edge", ["push", work], 0)
        history = [
            json.loads(x)
            for x in cli("edge", "history", "push-b.md", "--json").splitlines()
        ]
        assert len(history) == 2 and history[0]["action"] == "trash", history
        print(
            "working-copy push survived an unacknowledged create, preserved earlier checkpoints and recovered a lost trash response",
            flush=True,
        )

        name = "removed-after-receipt.md"
        cli("local", "put", name, "--create", data=b"# Confirmed\n")
        fail("purged", name)
        error = attempt(cli, "local", args, 5)
        assert f["count"] == 1 and "changed" in error, (f, error)
        attempt(cli, "edge", ["stat", name], 3)
        print(
            "Concurrent trash and purge after an acknowledged create stayed intact.",
            flush=True,
        )
