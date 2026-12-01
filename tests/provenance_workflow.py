"""Real CLI and HTTP journeys for move provenance and archive index recovery."""
from contextlib import closing
from http.client import HTTPConnection, HTTPSConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hashlib
import json
import secrets
import subprocess
import threading
import urllib.parse
import urllib.request
import uuid

from cli_support import Cli, native_server


def exercise_native_provenance(root):
    data = root / "provenance-server"
    data.mkdir()
    scoped = secrets.token_urlsafe(32)
    registry = data / "auth.json"
    registry.write_text(json.dumps({"tokens": [{
        "id": "scoped-reader", "name": "subtree reader", "enabled": True,
        "token_sha256": hashlib.sha256(scoped.encode()).hexdigest(), "scopes": ["read:visible"],
    }]}))
    registry.chmod(0o600)
    with native_server(root, data, "indexed") as (base, owner):
        exercise_provenance(root, base, owner, scoped)


def exercise_reader_selection(cli, base, token, source, target):
    upstream = urllib.parse.urlsplit(base)
    connection = HTTPSConnection if upstream.scheme == "https" else HTTPConnection
    calls = []
    mode = "legacy"

    class ReaderFixture(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def forward(self):
            url = urllib.parse.urlsplit(self.path)
            route = url.path.rsplit("/", 1)[-1]
            calls.append(route)
            with closing(connection(upstream.hostname, upstream.port, timeout=30)) as conn:
                data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                conn.request(self.command, self.path, data, dict(self.headers))
                res = conn.getresponse()
                reply, status, media = res.read(), res.status, res.getheader("Content-Type")
            if route == "capabilities":
                caps = json.loads(reply)
                if mode == "legacy":
                    caps["features"].pop("copy_provenance_index")
                reply = json.dumps(caps).encode()
            if route == "provenance" and mode == "failure":
                status = 503
                reply = b'{"error":{"code":"INDEX_UNAVAILABLE","message":"fixture index offline"}}'
            self.send_response(status)
            self.send_header("Content-Type", media)
            self.send_header("Content-Length", str(len(reply)))
            self.end_headers()
            self.wfile.write(reply)

        do_GET = do_POST = forward

    with ThreadingHTTPServer(("127.0.0.1", 0), ReaderFixture) as proxy:
        thread = threading.Thread(target=proxy.serve_forever, daemon=True)
        thread.start()
        try:
            cli.remote("legacy-reader", f"http://127.0.0.1:{proxy.server_port}", token)
            assert cli.stat("legacy-reader", source)["moved_to"] == target
            assert "revisions" in calls and "provenance" not in calls, calls
            calls.clear()
            mode = "indexed"
            assert cli.stat("legacy-reader", source)["moved_to"] == target
            assert calls.count("provenance") == 1 and "revisions" not in calls, calls
            calls.clear()
            mode = "failure"
            res = subprocess.run([str(cli.binary), "--profile", "legacy-reader", "stat", source, "--json"],
                                 env=cli.env, capture_output=True, timeout=30)
            assert res.returncode and b"fixture index offline" in res.stderr, res.stderr
            assert "provenance" in calls and "revisions" not in calls, calls
        finally:
            proxy.shutdown()
            thread.join()


def exercise_provenance(root, base, owner, scoped):
    cli = Cli(root)
    cli.remote("provenance-owner", base, owner)
    cli.remote("provenance-reader", base, scoped)

    def request(method, route, *, token=owner, query=None, document=None, data=None, headers=None):
        url = base + "/api/v1/" + route
        if query:
            url += "?" + urllib.parse.urlencode(query)
        fields = {"Authorization": "Bearer " + token, **(headers or {})}
        if document is not None:
            fields["Content-Type"] = "application/json"
            data = json.dumps(document).encode()
        req = urllib.request.Request(url, data=data, method=method, headers=fields)
        with urllib.request.urlopen(req, timeout=60) as response:
            return json.load(response)

    def view(path, token=owner):
        return request("GET", "files/provenance", token=token, query={"path": path})

    def run(*args):
        return cli("provenance-owner", *args)

    def create(path):
        return request("PUT", "file", query={"path": path}, data=b"# Origin\n",
                       headers={"Content-Type": "text/markdown", "If-None-Match": "*"})["revision"]

    def move(source, target):
        run("mv", source, target, "--no-update-links")

    def trash(path, revision, op=None):
        fields = {"If-Match": '"' + revision + '"'}
        if op:
            fields["X-Operation-ID"] = op
        return request("DELETE", "file", query={"path": path}, headers=fields)["revision"]

    def purge(path):
        request("DELETE", "trash", query={"path": path}, headers={"If-Match": '"' + view(path)["head_revision"] + '"'})

    def pages(*args, profile="provenance-owner"):
        return [json.loads(line) for line in cli(profile, *args, "--json").splitlines()]

    source, target = "000-provenance/source.md", "000-provenance/edited.md"
    cli("archive-fixture", "init", root / "provenance-origin")
    cli("archive-fixture", "put", source, "--create", data=b"# Original\n")
    cli("archive-fixture", "mv", source, target, "--no-update-links")
    for i in range(34):
        cli.put("archive-fixture", target, f"# Edition {i}\n".encode())
    archive = root / "provenance-archive"
    cli("archive-fixture", "export", archive, "--format", "archive")
    files = {item["head"]["path"]: item["revisions"] for item in json.loads((archive / "manifest.json").read_text())["files"]}

    def replay(revisions):
        for record in revisions:
            request("POST", "maintenance/archive/revision", document={k: v for k, v in record.items() if v is not None})
            point = {"path": record["path"], "revision": record["revision"]}
            if content := record.get("content"):
                blob = archive / "blobs" / hashlib.sha256(content["key"].encode()).hexdigest()
                request("PUT", "maintenance/archive/blob", query=point, data=blob.read_bytes(),
                        headers={"Content-Type": "application/octet-stream"})
            request("POST", "maintenance/archive/head", query=point)

    replay(files[target])
    replay(files[source])
    assert not view(source).get("root_revision") and not view(target).get("root_revision")
    assert pages("history", target, "--follow")[-1]["revision"] == files[source][0]["revision"]
    first = request("POST", "maintenance/reindex", document={"limit": 1})
    assert first["processed"] == 0 and first["next_cursor"] and not first["failed"], first
    assert not view(target).get("root_revision")
    new_head = request("PUT", "file", query={"path": target}, data=b"# Changed during repair\n",
                       headers={"Content-Type": "text/markdown", "If-Match": '"' + files[target][-1]["revision"] + '"'})
    assert new_head["index_state"] == "pending", new_head
    edit = subprocess.run([str(cli.binary), "--profile", "provenance-owner", "put", target,
                           "--if-revision", new_head["revision"]], input=b"# Second edit during repair\n",
                          env=cli.env, capture_output=True, timeout=30)
    assert edit.returncode == 0 and b"reindex may be required" in edit.stderr, edit.stderr
    pending = cli.stat("provenance-owner", target)
    assert "reindex may be required" in pending["provenance_notice"] and view(target)["reindex_required"]
    page = first
    while cursor := page.get("next_cursor"):
        page = request("POST", "maintenance/reindex", document={"cursor": cursor})
        assert not page["failed"], page
    repaired = view(target)
    assert repaired["head_revision"] == pending["revision"] and not repaired["reindex_required"]
    # The uncovered 35-revision path needed a continuation. Its covered rerun completes in one request.
    rerun = request("POST", "maintenance/reindex", document={"limit": 1})
    assert rerun["processed"] == 1 and not rerun["failed"], rerun
    assert cli.stat("provenance-owner", source)["moved_to"] == target
    assert cli.stat("provenance-owner", target)["moved_from"] == source

    exercise_reader_selection(cli, base, owner, source, target)

    trash(target, repaired["head_revision"])
    purge(target)
    fresh = create(target)
    assert not view(source).get("moved_to") and not view(target).get("moved_from")
    trash(target, fresh)
    purge(target)
    # Purge a partially indexed incarnation between pages, then resume past the missing path.
    replay(files[target])
    half = request("POST", "maintenance/reindex", document={"limit": 1})
    assert half["processed"] == 0 and half["next_cursor"], half
    trash(target, files[target][-1]["revision"])
    purge(target)
    after_purge = request("POST", "maintenance/reindex", document={"cursor": half["next_cursor"]})
    assert not after_purge["failed"] and not view(source).get("moved_to"), after_purge
    replay(files[target][:2])
    run("reindex", "--all-pages")
    assert view(target)["root_revision"] == files[target][0]["revision"] and view(source)["moved_to"] == target
    # Grow from a covered archive prefix across the per-request ancestry budget.
    replay(files[target][2:])
    gap = request("POST", "maintenance/reindex", document={"limit": 1})
    assert gap["processed"] == 0 and gap["next_cursor"] and not gap["failed"], gap
    while cursor := gap.get("next_cursor"):
        gap = request("POST", "maintenance/reindex", document={"cursor": cursor})
        assert not gap["failed"], gap
    assert view(target)["head_revision"] == files[target][-1]["revision"]
    assert view(target)["moved_from"] == source and not view(target)["reindex_required"]
    run("restore", source, "--revision", files[source][0]["revision"], "--if-revision", files[source][-1]["revision"])
    assert view(target)["moved_from"] == source and not view(source).get("moved_to")

    a, b, c = ("lineage/" + name + ".md" for name in "abc")
    pin = create(a)
    move(a, b)
    move(b, c)
    purge(b)
    assert [(r["path"], r["revision"]) for r in pages("history", c, "--follow")][-1] == (a, pin)

    old, public, hidden = "visible/dupes.md", "visible/one.md", "visible-extra/second.md"
    revision, operation = create(old), uuid.uuid4().hex
    for dest in (public, hidden):
        request("POST", "copy", document={"source": old, "target": dest, "expected_source_revision": revision,
                                          "operation_id": operation})
        assert view(dest)["copied_from"]["revision"] == revision and not view(dest).get("moved_from")
    trash(old, revision, operation)
    assert not view(old).get("moved_to") and all(not view(dest).get("moved_from") for dest in (public, hidden))
    assert view(old, scoped)["moved_to"] == public and view(public, scoped)["moved_from"] == old

    # Three earlier copy roots must not consume the candidate limit after their paths are recreated.
    old, dest = "retained/source.md", "retained/z-valid.md"
    revision, operation = create(old), uuid.uuid4().hex
    for candidate in ["retained/a.md", "retained/b.md", "retained/c.md", dest]:
        copied = request("POST", "copy", document={"source": old, "target": candidate,
                         "expected_source_revision": revision, "operation_id": operation})
        if candidate != dest:
            trash(candidate, copied["target_revision"])
            purge(candidate)
            create(candidate)
    trash(old, revision, operation)
    assert view(old)["moved_to"] == dest and view(dest)["moved_from"] == old

    old, hidden = "visible/out.md", "visible-extra/out.md"
    create(old)
    move(old, hidden)
    assert view(old)["moved_to"] == hidden and not view(old, scoped).get("moved_to")
    read = subprocess.run([str(cli.binary), "--profile", "provenance-reader", "cat", old],
                          env=cli.env, capture_output=True, timeout=30)
    assert read.returncode == 3 and hidden.encode() not in read.stderr
    hidden, public = "visible-extra/in.md", "visible/in.md"
    hidden_revision = create(hidden)
    move(hidden, public)
    assert view(public)["moved_from"] == hidden
    current = view(public, scoped)
    assert not current.get("copied_from") and not current.get("moved_from")
    individual = request("GET", "revision", token=scoped, query={"path": public, "revision": current["head_revision"], "format": "meta"})
    history = pages("history", public, "--follow", profile="provenance-reader")
    for response in (individual, history):
        serialized = json.dumps(response)
        assert hidden not in serialized and hidden_revision not in serialized
    assert len(history) == 1
    print("Move provenance: bounded archive repair, replayed prefix, copy ancestry, scoped and ambiguous moves passed")
