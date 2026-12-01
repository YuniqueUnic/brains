#!/usr/bin/env python3
"""Run the released and pinned clients through the public API and a test-only dated service."""

from contextlib import contextmanager
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import threading
from urllib.parse import urlsplit

from cli_support import CLI_BIN, REPO, Cli, native_server

FIXTURE = json.loads((REPO / "tests/fixtures/dated-api/api/versions.json").read_text())
HEADER = FIXTURE["header"]
FIRST, RETIRED, NEXT = [entry["date"] for entry in FIXTURE["versions"]]
CODES = FIXTURE["errors"]


def request(base, method, path, headers=(), body=None):
    url = urlsplit(base)
    assert url.scheme == "http", "this fixture uses disposable local HTTP servers"
    connection = HTTPConnection(url.hostname, url.port, timeout=30)
    try:
        connection.putrequest(method, path)
        for key, value in headers:
            connection.putheader(key, value)
        if body is not None:
            connection.putheader("Content-Length", str(len(body)))
        connection.endheaders(body)
        response = connection.getresponse()
        return response.status, response.headers, response.read()
    finally:
        connection.close()


def vary(headers):
    return {token.strip().lower() for value in headers.get_all("Vary", [])
            for token in value.split(",")}


def accepted(result, status, date=FIRST):
    code, headers, body = result
    assert code == status, (code, body)
    assert headers.get_all(HEADER) == [date] and HEADER.lower() in vary(headers), (code, headers)
    return headers, body


def rejected(result, method, status, stable_code):
    code, headers, content = result
    assert code == status and HEADER not in headers and HEADER.lower() in vary(headers), (code, headers)
    if method == "HEAD":
        assert headers["X-Brain-Error-Code"] == stable_code and not content
    else:
        error = json.loads(content)["error"]
        assert error["code"] == stable_code and error["request_id"] and error["message"], error


@contextmanager
def recording_proxy(base, rejected_date=None):
    """Observe only dates and methods. For SDK error cases, submit another date to the fixture."""
    seen = []

    class Handler(BaseHTTPRequestHandler):
        def forward(self):
            length = int(self.headers.get("Content-Length", 0))
            payload = self.rfile.read(length) if length else None
            drop = {"host", "content-length", "connection", "transfer-encoding", "accept-encoding"}
            path = self.path
            headers = [(k, v) for k, v in self.headers.items() if k.lower() not in drop]
            if rejected_date:
                path = "/api/v1/date/notes"
                headers = [(k, v) for k, v in headers if k.lower() != HEADER.lower()]
                headers.append((HEADER, rejected_date))
            status, fields, content = request(base, self.command, path, headers, payload)
            seen.append((self.command, self.headers.get_all(HEADER, []), fields.get(HEADER)))
            self.send_response(status)
            for key, value in fields.items():
                if key.lower() not in {"content-length", "server", "date", "transfer-encoding", "connection"}:
                    self.send_header(key, value)
            self.send_header("Content-Length", str(len(content)))
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(content)

        do_GET = do_PUT = do_POST = do_HEAD = forward

        def log_message(self, *args):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as proxy:
        thread = threading.Thread(target=proxy.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{proxy.server_port}", seen
        finally:
            proxy.shutdown()
            thread.join()


def public_wire(base, token):
    owner = [("Authorization", f"Bearer {token}")]
    capability = "/api/v1/capabilities"
    accepted(request(base, "GET", capability, owner + [(HEADER.lower(), FIRST)]), 200)
    # HTTP parsers remove field-line whitespace before the application receives the value.
    accepted(request(base, "GET", capability, owner + [(HEADER, "  " + FIRST + "  ")]), 200)
    for date in ([], [(HEADER, FIRST)]):
        _, data = accepted(request(base, "GET", capability, owner + date), 200)
        assert json.loads(data)["api_version"] == "1"
        for path in ("/api", "/api/", "/api/v1", "/api/v1/", "/api/v1/unknown", "/api/unknown"):
            _, data = accepted(request(base, "GET", path, owner + date), 404)
            assert json.loads(data)["error"]["code"] == "NOT_FOUND", path
        for method in ("GET", "HEAD"):
            fields, data = accepted(request(base, method, "/api/v1/file?path=example.md", date), 401)
            if method == "HEAD":
                assert fields["X-Brain-Error-Code"] == "UNAUTHENTICATED" and not data
            else:
                assert json.loads(data)["error"]["code"] == "UNAUTHENTICATED"

    for value in ([""], ["2026-12-1"], [NEXT], [RETIRED], [FIRST + "," + FIRST], [FIRST, FIRST]):
        for method in ("GET", "HEAD"):
            rejected(request(base, method, capability, [(HEADER, item) for item in value]),
                     method, 400, CODES["invalid"])
    rejected(request(base, "GET", "/api/", [(HEADER, NEXT)]), "GET", 400, CODES["invalid"])

    for path in ("/healthz", "/favicon.svg"):
        status, headers, content = request(base, "GET", path, [(HEADER, NEXT)])
        assert status == 200 and content and HEADER not in headers and HEADER.lower() not in vary(headers), path
    status, fields, content = request(base, "HEAD", "/healthz", [(HEADER, NEXT)])
    assert status == 200 and not content and HEADER not in fields and HEADER.lower() not in vary(fields)

    fields, _ = accepted(request(base, "POST", "/api/v1/session", owner + [("Origin", base)]), 200)
    cookie = fields["Set-Cookie"].split(";", 1)[0]
    _, data = accepted(request(base, "PUT", "/api/v1/file?path=forbidden.md", [
        (HEADER, FIRST), ("Cookie", cookie), ("Origin", base), ("If-None-Match", "*"),
    ], b"cookie request without CSRF token"), 403)
    assert json.loads(data)["error"]["code"] == "FORBIDDEN"


def projected_writes(base):
    def calls():
        _, data = accepted(request(base, "GET", "/api/v1/date/calls"), 200)
        return json.loads(data)

    def write(headers, value):
        return request(base, "POST", "/api/v1/date/notes",
                       [("Content-Type", "application/json"), *headers], json.dumps(value).encode())

    start = calls()
    for method in ("GET", "HEAD", "POST"):
        rejected(request(base, method, "/api/v1/date/notes", [(HEADER, RETIRED)]),
                 method, 410, CODES["retired"])
    assert calls() == start
    _, data = accepted(write([], {"text": "headerless edit"}), 200)
    assert json.loads(data) == {"text": "headerless edit", "writes": start + 1}
    _, data = accepted(write([(HEADER, FIRST)], {"text": "old edit"}), 200)
    assert json.loads(data) == {"text": "old edit", "writes": start + 2}
    _, data = accepted(write([(HEADER, NEXT)], {"text": "new edit", "label": "reviewed"}), 200, NEXT)
    assert json.loads(data) == {"text": "new edit", "label": "reviewed", "writes": start + 3}
    _, data = accepted(write([(HEADER, FIRST)], {"text": ""}), 422)
    assert json.loads(data) == {"reason": "empty note"}
    _, data = accepted(write([(HEADER, NEXT)], {"text": "", "label": "draft"}), 422, NEXT)
    assert json.loads(data) == {"reason": "empty note", "label": "draft"}
    assert calls() == start + 5
    fields, _ = accepted(request(base, "GET", "/api/v1/date/quota", [(HEADER, NEXT)]), 429, NEXT)
    assert "origin" in vary(fields)
    print("Historical and Head writes, typed errors, retired HEAD and existing Vary passed. Five calls to Head.", flush=True)


def clients(base, fixture, token, root):
    standalone = Cli(root)
    standalone("local", "init", root / "standalone")
    assert json.loads(standalone("local", "capabilities", "--json"))["api_version"] == "1"
    note = f"dated/{secrets.token_hex(5)}.md"
    for name, binary, sent in (("0.13.0", os.environ["BRAINS_LEGACY_CLI_BIN"], []),
                               ("current", CLI_BIN, [FIRST])):
        with recording_proxy(base) as (origin, seen):
            work = root / name
            work.mkdir()
            cli = Cli(work, Path(binary))
            cli.remote("dated", origin, token)
            seen.clear()
            assert json.loads(cli("dated", "capabilities", "--json"))["api_version"] == "1"
            if name == "0.13.0":
                cli("dated", "put", note, "--create", data=b"legacy")
                assert cli("dated", "cat", note) == b"legacy"
            else:
                assert cli("dated", "cat", note) == b"legacy"
                cli.put("dated", note, b"pinned")
                assert cli("dated", "cat", note) == b"pinned"
            assert len(seen) >= 3 and all((selected, echo) == (sent, FIRST) for _, selected, echo in seen), seen
            print(f"bsx {name}: {len(seen)} requests, sent {sent}, echoed {FIRST}", flush=True)
    owner = [("Authorization", f"Bearer {token}"), (HEADER, FIRST)]
    url = "/api/v1/file?path=" + note
    fields, data = accepted(request(base, "GET", url, owner), 200)
    assert data == b"pinned"
    fields, data = accepted(request(base, "GET", url, owner + [("If-None-Match", fields["ETag"])]), 304)
    assert not data

    sdk = os.environ.get("BRAINS_RUST_SDK_BIN", REPO / "target/debug/dated-api-sdk")
    for mode, destination, date in (("write", base, None), ("invalid", fixture, "unknown"), ("retired", fixture, RETIRED)):
        with recording_proxy(destination, date) as (origin, seen):
            subprocess.run([sdk, mode], env=dict(os.environ, BRAINS_TEST_ORIGIN=origin,
                           BRAINS_TEST_TOKEN=token, BRAINS_TEST_NOTE=note + ".rust.md"), check=True)
            assert len(seen) >= 3 and all(sent == [FIRST] and echo == (None if date else FIRST)
                                         for _, sent, echo in seen), seen
            print(f"Rust SDK {mode}: {len(seen)} pinned requests", flush=True)
    subprocess.run(["bash", "tests/http-sdk/run.sh"], cwd=REPO, env=dict(os.environ, BRAINS_BASE_URL=base,
                   BRAINS_E2E_TOKEN=token, BRAINS_DATED_FIXTURE=fixture, BRAINS_TEST_RETIRED_DATE=RETIRED), check=True)


def journey(base, fixture, token, root):
    public_wire(base, token)
    projected_writes(fixture)
    clients(base, fixture, token, root)
    print("PASS public negotiation, CLI interoperability, dated projection and external SDKs", flush=True)


def main():
    with tempfile.TemporaryDirectory(prefix="brains-dated-") as temp:
        root = Path(temp)
        if "BRAINS_BASE_URL" in os.environ:
            base = os.environ["BRAINS_BASE_URL"]
            journey(base, base, os.environ["BRAINS_E2E_TOKEN"], root)
            return
        binary = os.environ.get("BRAINS_DATE_FIXTURE_BIN", REPO / "target/debug/dated-api-server")
        with subprocess.Popen([binary], stdout=subprocess.PIPE, text=True) as fixture:
            try:
                origin = fixture.stdout.readline().strip()
                assert origin.startswith("http://127.0.0.1:"), "fixture failed to bind"
                os.environ["BRAINS_WEB_DIST"] = str(REPO / "apps/web/dist")
                with native_server(root, root / "store", "dated") as (base, token):
                    journey(base, origin, token, root)
                os.environ.pop("BRAINS_WEB_DIST")
                with native_server(root, root / "no-assets", "dated") as (base, token):
                    headers = [("Authorization", f"Bearer {token}")]
                    accepted(request(base, "GET", "/api/v1/capabilities", headers), 200)
                    accepted(request(base, "GET", "/api/", headers), 404)
                    rejected(request(base, "GET", "/api/", [(HEADER, NEXT)]), "GET", 400, CODES["invalid"])
            finally:
                fixture.terminate()


if __name__ == "__main__":
    main()
