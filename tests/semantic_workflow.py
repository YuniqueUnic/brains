"""Native retrieval lifecycle with an offline, deterministic OpenAI-compatible test double."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import secrets
import threading
import time
from unittest.mock import patch
import urllib.error
import urllib.request

from cli_support import native_server


@contextmanager
def embedding_fixture():
    class Endpoint:
        def __init__(self):
            self.calls = []
            self.failure = None
            self.online = True
            self.hold = {}

    endpoint = Endpoint()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            assert self.path == "/v1/embeddings"
            payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            text, model = payload["input"], payload["model"]
            endpoint.calls.append((model, text))
            if gate := endpoint.hold.get((model, text)):
                entered, release = gate
                entered.set()
                if not release.wait(15):
                    self.send_error(503)
                    return
            if not endpoint.online or endpoint.failure == (model, text):
                self.send_error(503)
                return
            assert payload["encoding_format"] == "float"
            terms = (("wheel", "punctur", "轮", "胎"), ("烘焙", "蛋糕", "甜点"), ("pay",))
            axis = next((i for i, group in enumerate(terms) if any(term in text.lower() for term in group)), 3)
            vector = [int(i == axis) for i in range(4)]
            if model == "second":
                vector.reverse()
            body = json.dumps({"model": model, "data": [{"index": 0, "embedding": vector}]}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/v1/embeddings", endpoint
        finally:
            server.shutdown()
            thread.join()


def api(base, token, method, route, body=None, headers=None):
    raw = json.dumps(body).encode() if isinstance(body, dict) else body
    request = urllib.request.Request(base + "/api/v1/" + route, data=raw, method=method,
        headers={"Authorization": "Bearer " + token, "Content-Type": "application/json", **(headers or {})})
    with urllib.request.urlopen(request, timeout=15) as response:
        return json.load(response)


def exercise_native_semantic(cli, root, data):
    with embedding_fixture() as (url, model):
        vault = data / "vaults/default"
        file = vault / "semantic.json"
        ledger = vault / "semantic-usage.json"
        projection = vault / "semantic.turso.db"
        settings = {"endpoints": {"test": {"url": url}}, "endpoint": "test", "model": "first",
                    "dimensions": 4, "chunk_chars": 32, "max_requests_per_day": 200}

        def configure(**changes):
            settings.update(changes)
            file.write_text(json.dumps(settings), encoding="utf-8")

        def cap(profile="local"):
            return json.loads(cli(profile, "capabilities", "--json"))

        def semantic_first(profile, query, path):
            rows = [json.loads(line) for line in cli(profile, "search", query, "--mode", "hybrid", "--json").splitlines()]
            hit, = [row for row in rows if {"retriever": "semantic", "rank": 1} in row["retrieved_by"]]
            assert (hit["path"], hit["indexed_revision"]) == (path, cli.stat(profile, path)["revision"])

        sections = ("轮" * 32, "胎" * 32)
        wheel = "shared/wheel.md"
        recipe = "shared/recipe.md"
        for path, text in [(wheel, "".join(sections)), (recipe, "烘焙蛋糕"), ("private/pay.md", "Payroll records")]:
            cli("local", "put", path, "--create", data=text.encode())
        assert not cap()["features"]["semantic_search"] and not projection.exists()
        assert model.calls == []
        configure()
        seeded = root / "seeded-semantic"
        cli("seed-check", "init", seeded)
        (seeded / "vaults/default/semantic.json").write_bytes(file.read_bytes())
        with native_server(root, seeded, "default", seed_templates=True) as (base, token):
            state = api(base, token, "POST", "maintenance/semantic/reconcile", {"limit": 0})
            assert state["states"]["target_pending"] > 0 and model.calls == []
        with patch.dict(os.environ, {"BRAINS_DISABLE": "semantic"}):
            with native_server(root, data, "default") as (base, root_token):
                disabled = api(base, root_token, "GET", "capabilities")
                assert not disabled["features"]["semantic_search"] and not projection.exists()
        assert not cap()["features"]["semantic_search"] and model.calls == []
        assert b"semantic target active" in cli("local", "reindex", "--all-pages", "--limit", "1")
        assert cap()["semantic"]["model_id"] == "first"
        semantic_first("local", "punctured wheel", wheel)
        semantic_first("local", "生日甜点", recipe)

        configure(model="second", dimensions=3)
        failure = cli("local", "reindex", "--all-pages", expected=7)
        assert b"semantic target failed" in failure and b"semantic retrieval ready: first" in failure
        semantic_first("local", "生日甜点", recipe)
        configure(dimensions=4)
        model.failure = ("second", sections[1])
        before = model.calls.count(("second", sections[0]))
        cli("local", "reindex", "--all-pages", expected=7)
        assert model.calls.count(("second", sections[0])) == before + 1
        assert cap()["semantic"]["model_id"] == "first"
        model.failure = None
        cli("local", "reindex", "--all-pages", "--limit", "1")
        assert model.calls.count(("second", sections[0])) == before + 1
        assert cap()["semantic"]["model_id"] == "second"
        semantic_first("local", "puncture", wheel)

        file.unlink()
        cli.put("local", wheel, b"Repair the wheel, new edition.")
        configure()
        scoped = secrets.token_urlsafe(24)
        auth_file = data / "auth.json"
        auth = json.loads(auth_file.read_text())
        auth["tokens"].append({"id": "reader", "name": "shared reader", "enabled": True,
                               "token_sha256": hashlib.sha256(scoped.encode()).hexdigest(), "scopes": ["read:shared/"]})
        auth_file.write_text(json.dumps(auth), encoding="utf-8")
        with native_server(root, data, "default", token=root_token) as (base, token):
            cli.remote("semantic-http", base, token)

            def find(text, reader=token, **filters):
                return api(base, reader, "POST", "search", {"q": text, "mode": "hybrid", **filters})

            def reconcile(size):
                return api(base, token, "POST", "maintenance/semantic/reconcile", {"limit": size})

            state = reconcile(0)["states"]
            assert state["target_active"] == 1 and state["target_pending"] == 1
            partial = find("puncture")
            assert not partial["complete"]
            assert all(row["path"] != wheel for row in partial["items"])
            assert reconcile(1)["states"]["target_pending"] == 0
            semantic_first("semantic-http", "puncture", wheel)
            scoped_hits = find("Payroll", scoped, prefix="shared")
            assert scoped_hits["items"] and all(row["path"].startswith("shared/") for row in scoped_hits["items"])
            assert "private/pay.md" not in str(scoped_hits)

            model.online = False
            original = cli.stat("semantic-http", recipe)["revision"]
            changed = api(base, token, "PUT", "file?path=shared/recipe.md", "生日蛋糕独有词".encode(),
                          {"If-Match": f'"{original}"', "Content-Type": "text/markdown"})
            assert changed["semantic_state"] == "blocked" and cli.stat("semantic-http", recipe)["revision"] == changed["revision"]
            fallback = find("独有词")
            assert not fallback["complete"] and fallback["unavailable"] and fallback["items"][0]["path"] == recipe
            assert all(c["retriever"] != "semantic" for row in fallback["items"] for c in row["retrieved_by"])
            model.online = True
            assert not find("甜点")["complete"]
            assert reconcile(2)["states"]["target_pending"] == 0
            assert find("甜点")["complete"]
            cli("semantic-http", "rm", recipe, "--force", "--if-revision", changed["revision"])
            assert all(row["path"] != recipe for row in find("甜点")["items"])
            tomb = json.loads(cli("semantic-http", "history", recipe, "--json").splitlines()[0])["revision"]
            cli("semantic-http", "restore", recipe, "--revision", original, "--if-revision", tomb)
            semantic_first("semantic-http", "甜点", recipe)
            live = cli.stat("semantic-http", recipe)["revision"]
            cli("semantic-http", "rm", recipe, "--force", "--if-revision", live)
            tomb = json.loads(cli("semantic-http", "history", recipe, "--json").splitlines()[0])["revision"]
            api(base, token, "DELETE", "trash?path=shared%2Frecipe.md", headers={"If-Match": f'"{tomb}"'})
            assert all(row["path"] != recipe for row in find("甜点")["items"])

        calls_before = len(model.calls)
        missing_secret = "BRAINS_TEST_UNSET_EMBEDDING_CREDENTIAL"
        cli.env.pop(missing_secret, None)
        configure(endpoints={"test": {"url": url, "api_key_env": missing_secret}})
        assert "credential" in cap()["semantic"]["unavailable_reason"]
        cli("local", "search", "wheel", "--mode", "hybrid", expected=7)
        assert len(model.calls) == calls_before
        configure(endpoints={"test": {"url": url}})
        attempts = json.loads(ledger.read_text())["requests"]
        assert attempts == len(model.calls)
        configure(max_requests_per_day=attempts)
        assert not cap()["features"]["semantic_search"]
        cli("local", "search", "wheel", "--mode", "hybrid", expected=7)
        for mode in ("literal", "fts"):
            assert wheel.encode() in cli("local", "search", "wheel", "--mode", mode)
        for suffix in ("", "-wal", "-shm"):
            (vault / (projection.name + suffix)).unlink(missing_ok=True)
        cli("local", "reindex", "--all-pages", expected=7)
        assert len(model.calls) == attempts == json.loads(ledger.read_text())["requests"]
        assert cli("local", "cat", wheel) == b"Repair the wheel, new edition."

        file.write_text("{", encoding="utf-8")
        broken = cli("local", "reindex", "--all-pages", expected=7)
        assert b"semantic target failed" in broken and b"invalid semantic.json" in broken
        assert wheel.encode() in cli("local", "search", "wheel", "--mode", "fts")
        assert len(model.calls) == attempts


def exercise_semantic_promotion_during_write(cli, root, data):
    """A HEAD committed during the model probe must be indexed before the new model serves."""
    with embedding_fixture() as (url, model):
        cli("local", "put", "z.md", "--create", data=b"A punctured wheel")
        configuration = data / "vaults/default/semantic.json"
        settings = {"endpoints": {"test": {"url": url}}, "endpoint": "test", "model": "first",
                    "dimensions": 4, "max_requests_per_day": 100}
        configuration.write_text(json.dumps(settings))
        cli("local", "reindex", "--all-pages")
        settings["model"] = "second"
        configuration.write_text(json.dumps(settings))
        probe, late = "Semantic retrieval readiness", "Written after the first inventory"
        at_probe, release_probe = threading.Event(), threading.Event()
        at_late, release_late = threading.Event(), threading.Event()
        model.hold = {("second", probe): (at_probe, release_probe), ("second", late): (at_late, release_late)}
        with native_server(root, data, "default") as (base, token), ThreadPoolExecutor() as pool:
            rebuilding = pool.submit(api, base, token, "POST", "maintenance/reindex", {"limit": 2})
            try:
                assert at_probe.wait(10)
                saving = pool.submit(api, base, token, "PUT", "file?path=a.md", late.encode(),
                                     {"If-None-Match": "*", "Content-Type": "text/markdown"})
                deadline = time.monotonic() + 10
                while True:
                    try:
                        head = api(base, token, "GET", "file?path=a.md&format=meta")
                        break
                    except urllib.error.HTTPError as error:
                        error.close()
                        if error.code != 404 or time.monotonic() >= deadline:
                            raise
                        time.sleep(.02)
                release_probe.set()
                assert at_late.wait(10)
                assert api(base, token, "GET", "capabilities")["semantic"]["model_id"] == "first"
            finally:
                release_probe.set()
                release_late.set()
            assert not rebuilding.result()["failed"] and saving.result()["revision"] == head["revision"]
            available = api(base, token, "GET", "capabilities")
            assert available["features"]["semantic_search"] and available["semantic"]["model_id"] == "second"
            assert model.calls.count(("second", probe)) == 2
