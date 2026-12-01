"""Process fixtures for native semantic retrieval. All provider requests terminate on loopback."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import threading
import time
import urllib.request


class Gate:
    def __init__(self):
        self.entered = threading.Event()
        self.release = threading.Event()


class Endpoint:
    def __init__(self):
        self.calls = []
        self.online = True
        self.errors = {}
        self.holds = {}
        self.echo = None

    def hold(self, model, text):
        gate = Gate()
        self.holds[model, text] = gate
        return gate


@contextmanager
def embedding_fixture():
    endpoint = Endpoint()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            assert self.path == "/v1/embeddings"
            payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            text, model = payload["input"], payload["model"]
            assert payload["encoding_format"] == "float"
            endpoint.calls.append((model, text))
            code, headers = endpoint.errors.get((model, text), (200, {}))
            if gate := endpoint.holds.get((model, text)):
                gate.entered.set()
                if not gate.release.wait(20):
                    code = 503
            if not endpoint.online:
                code = 503
            groups = (("wheel", "punctur", "轮", "胎"), ("烘焙", "蛋糕", "甜点"), ("pay",))
            axis = next((i for i, terms in enumerate(groups) if any(t in text.lower() for t in terms)), 3)
            vector = [int(i == axis) for i in range(4)]
            if model == "second":
                vector.reverse()
            body = json.dumps({"model": endpoint.echo or model, "data": [{"index": 0, "embedding": vector}]}
                              if code == 200 else {"error": {"code": "fixture_rejection"}}).encode()
            self.send_response(code)
            for name, value in headers.items():
                self.send_header(name, value)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            try:
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                pass  # A query client may already have reached its deadline.

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/v1/embeddings", endpoint
        finally:
            for gate in endpoint.holds.values():
                gate.release.set()
            server.shutdown()
            thread.join()


def api(base, token, method, route, body=None, headers=None):
    raw = json.dumps(body).encode() if isinstance(body, dict) else body
    request = urllib.request.Request(base + "/api/v1/" + route, data=raw, method=method,
        headers={"Authorization": "Bearer " + token, "Content-Type": "application/json", **(headers or {})})
    with urllib.request.urlopen(request, timeout=25) as response:
        return json.load(response)


class Server:
    def __init__(self, base, token):
        self.base = base
        self.token = token

    def cap(self):
        return api(self.base, self.token, "GET", "capabilities")

    def status(self, limit=0):
        return api(self.base, self.token, "POST", "maintenance/semantic/reconcile", {"limit": limit})["projection"]["target"]

    def until(self, condition):
        deadline = time.monotonic() + 15
        while True:
            state = self.status()
            if condition(state):
                return state
            if time.monotonic() >= deadline:
                raise AssertionError(f"target never reached expected state: {state}")

    def search(self, text, reader=None, **filters):
        return api(self.base, reader or self.token, "POST", "search", {"q": text, "mode": "hybrid", **filters})

    def put(self, path, text, revision=None):
        condition = {"If-Match": f'"{revision}"'} if revision else {"If-None-Match": "*"}
        return api(self.base, self.token, "PUT", "file?path=" + path, text.encode(),
                   {"Content-Type": "text/markdown", **condition})
