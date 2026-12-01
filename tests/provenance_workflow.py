"""Real CLI and HTTP journeys for move provenance and archive index recovery."""
import hashlib
import json
import secrets
import subprocess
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
    assert new_head["index_state"] == "ready"
    page = first
    while cursor := page.get("next_cursor"):
        page = request("POST", "maintenance/reindex", document={"cursor": cursor})
        assert not page["failed"], page
    assert view(target)["head_revision"] == new_head["revision"]
    assert cli.stat("provenance-owner", source)["moved_to"] == target
    assert cli.stat("provenance-owner", target)["moved_from"] == source

    trash(target, new_head["revision"])
    purge(target)
    fresh = create(target)
    assert not view(source).get("moved_to") and not view(target).get("moved_from")
    trash(target, fresh)
    purge(target)
    replay(files[target][:2])
    run("reindex", "--all-pages")
    assert view(target)["root_revision"] == files[target][0]["revision"] and view(source)["moved_to"] == target
    run("restore", source, "--revision", files[source][0]["revision"], "--if-revision", files[source][-1]["revision"])
    assert view(target)["moved_from"] == source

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
