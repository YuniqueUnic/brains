#!/usr/bin/env python3
"""Real isolated D1/R2 resource settings, quota recovery and policy invariants."""

from datetime import datetime, timezone
import concurrent.futures
import copy
import json
import os
from pathlib import Path
import time
import urllib.error
import urllib.request

BASE = os.environ["BRAINS_BASE_URL"]
OWNER = os.environ["BRAINS_E2E_TOKEN"]
READER = os.environ["BRAINS_E2E_READER_TOKEN"]
CATALOG = json.loads((Path(__file__).resolve().parents[1] / "api/versions.json").read_text())
VERSION_HEADER = CATALOG["header"]
API_DATE = CATALOG["versions"][-1]["date"]


def request(method, path, body=None, token=OWNER, headers=None):
    prepared = {"Authorization": "Bearer " + token, VERSION_HEADER: API_DATE, **(headers or {})}
    if isinstance(body, dict):
        body = json.dumps(body).encode()
        prepared["Content-Type"] = "application/json"
    req = urllib.request.Request(
        BASE + path, data=body, headers=prepared, method=method
    )
    try:
        response = urllib.request.urlopen(req, timeout=30)
    except urllib.error.HTTPError as error:
        response = error
    with response:
        data = response.read()
        if path.startswith("/api/"):
            selected = API_DATE if prepared[VERSION_HEADER] == API_DATE else None
            assert response.headers.get(VERSION_HEADER) == selected, (path, response.status)
            vary = {item.strip().lower() for field in response.headers.get_all("Vary", [])
                    for item in field.split(",")}
            assert VERSION_HEADER.lower() in vary
        if method == "HEAD" and response.status == 429:
            assert not data and response.headers["X-Brain-Error-Code"] == "QUOTA_EXHAUSTED"
        value = (
            json.loads(data)
            if data and "application/json" in response.headers.get("Content-Type", "")
            else data
        )
        return response.status, value


def current():
    status, value = request("GET", "/api/v1/resources")
    assert status == 200, (status, value)
    return value


def body(report, **patch):
    return {
        "expected_revision": report["settings"]["revision"],
        "enforced": report["settings"]["enforced"],
        "policy": report["settings"]["policy"],
        "billing_cycles": report["settings"]["billing_cycles"],
        "rules": [],
        **patch,
    }


def save(update, expected=200):
    status, value = request("PUT", "/api/v1/resources/settings", update)
    assert status == expected, (status, value)
    return value


initial = current()
assert not initial["settings"]["enforced"] and len(initial["rules"]) == 50
assert any(
    item["rule"] == "worker-requests" and item["consumed"] > 0
    for item in initial["usage"]
)
assert not any(
    item["rule"] in ("r2-class-a", "r2-class-b") for item in initial["usage"]
)
assert request("GET", "/api/v1/resources", token=READER)[0] == 403
assert (
    request("PUT", "/api/v1/resources/settings", body(initial), token=READER)[0] == 403
)
first = save(body(initial, policy={"fraction": 0.5}))
assert first["settings"]["source"] == "saved"
assert current()["settings"]["revision"] == first["settings"]["revision"]
save(body(initial), expected=412)
save(body(first, policy={"when_exhausted": "not-an-action"}), expected=400)
assert current()["settings"]["revision"] == first["settings"]["revision"]
print(
    "Admin-only writes, durable saved policy, stale revisions and invalid-policy 400: PASS",
    flush=True,
)

snapshot = current()
with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
    futures = [
        pool.submit(
            request,
            "PUT",
            "/api/v1/resources/settings",
            body(snapshot, policy={"fraction": f}),
        )
        for f in (0.6, 0.7)
    ]
    results = [f.result() for f in futures]
assert sorted(status for status, _ in results) == [200, 412], results
print(
    "Concurrent editors: exactly one update wins and the other receives 412: PASS",
    flush=True,
)

now = int(time.time())
report = current()
today = datetime.fromtimestamp(now, timezone.utc)
anchor = 20 if today.day in (9, 10) else 10
this_month = datetime(today.year, today.month, anchor, tzinfo=timezone.utc)


def boundary(offset):
    year, month = divmod(today.year * 12 + today.month - 1 + offset, 12)
    return int(datetime(year, month + 1, anchor, tzinfo=timezone.utc).timestamp())


offset = -1 if today < this_month else 0
cycles = copy.deepcopy(report["settings"]["billing_cycles"])
for cycle in cycles:
    if cycle["id"] == "r2":
        fixed_end = now + 20
        cycle.update(start=boundary(offset), end=fixed_end)
report = save(
    body(report, enforced=True, billing_cycles=cycles, policy={"fraction": 0.8})
)
status, source = request(
    "PUT",
    "/api/v1/file?path=resource-proof.md",
    b"# Resource proof\n",
    headers={"If-None-Match": "*", "Content-Type": "text/markdown"},
)
assert status == 200, (status, source)
report = current()
assert any(
    item["rule"] == "r2-class-a" and item["consumed"] > 0 for item in report["usage"]
)
changed = copy.deepcopy(report["settings"]["billing_cycles"])
for cycle in changed:
    if cycle["id"] == "r2":
        cycle["end"] += 1
save(body(report, billing_cycles=changed), expected=400)
assert current()["settings"]["revision"] == report["settings"]["revision"]
print(
    "Real source I/O is metered; editing an accounted billing boundary cannot reset allowance: PASS",
    flush=True,
)

before = {
    item["key"]: item["consumed"]
    for item in report["usage"]
    if item["rule"].startswith("r2-")
}
recurring = [
    {"id": "r2", "anchor_day": anchor} if cycle["id"] == "r2" else cycle
    for cycle in cycles
]
report = save(body(report, billing_cycles=recurring))
assert next(c for c in report["settings"]["billing_cycles"] if c["id"] == "r2") == {
    "id": "r2",
    "anchor_day": anchor,
}
time.sleep(max(0, fixed_end + 1 - time.time()))
fresh = current()
assert all(
    item["reset_at"] == boundary(offset + 1)
    for item in fresh["usage"]
    if item["rule"].startswith("r2-")
), fresh["usage"]
print(
    "Charged fixed window expired in real time. Monthly administration still displayed its existing D1 counters with the extended reset.",
    flush=True,
)
retained = request("GET", "/api/v1/file?path=resource-proof.md")
assert retained[0] == 200, retained
after = {
    item["key"]: item["consumed"]
    for item in current()["usage"]
    if item["rule"].startswith("r2-")
}
assert before.keys() == after.keys() and all(
    after[key] >= used for key, used in before.items()
)
for invalid in (
    {"id": "r2", "anchor_day": 0},
    {"id": "r2", "anchor_day": anchor, "start": 0},
    {"id": "r2", "anchor_day": anchor + 1},
):
    save(body(report, billing_cycles=[invalid]), expected=400)
assert current()["settings"]["revision"] == report["settings"]["revision"]
print(
    "Original R2 ledger keys remained after the old expiry; subsequent real R2 reads were charged there; changing the monthly day was rejected: PASS",
    flush=True,
)

for shortcut in (
    {"id": "r2", "start": boundary(offset), "end": boundary(offset + 1)},
    {"id": "r2", "start": fixed_end, "end": boundary(offset + 1)},
):
    denied = save(body(report, billing_cycles=[shortcut]), expected=400)
    assert "recorded usage" in denied["error"]["message"]
print(
    "A fixed date edit matching the displayed monthly bounds cannot open a new allowance.",
    flush=True,
)
worker = next(rule for rule in report["rules"] if rule["id"] == "worker-requests")
report = save(
    body(
        report,
        rules=[
            {"id": worker["id"], "limit": worker["limit"], "policy": {"maximum": 0}}
        ],
    )
)
assert request("GET", "/api/v1/file?path=resource-proof.md")[0] == 429
assert request("HEAD", "/api/v1/file?path=resource-proof.md")[0] == 429
status, error = request("GET", "/api/v1/file?path=resource-proof.md", headers={VERSION_HEADER: "unknown"})
assert status == 400 and error["error"]["code"] == CATALOG["errors"]["invalid"]
assert request("GET", "/api/v1/session")[0] == 200
assert request("GET", "/api/v1/capabilities")[0] == 200
assert request("GET", "/healthz")[0] == 200
assert request("GET", "/api/v1/session", token=READER)[0] == 200
for path in ("/api/v1/capabilities", "/api/v1/resources"):
    assert request("GET", path, token=READER)[0] == 429, path
status, session = request(
    "POST", "/api/v1/session", {"token": OWNER}, headers={"Origin": BASE}
)
assert status == 200, (status, session)
report = current()
report = save(
    body(report, rules=[{"id": worker["id"], "limit": worker["limit"], "policy": {}}])
)
assert request("GET", "/api/v1/file?path=resource-proof.md")[0] == 200
print(
    "Zero budget blocks business reads while session access and owner repair remain available: PASS",
    flush=True,
)

report = save(
    body(
        current(),
        enforced=False,
        rules=[
            {"id": worker["id"], "limit": worker["limit"], "policy": {"maximum": 0}}
        ],
    )
)
assert not current()["settings"]["enforced"]
usage_before = {item["rule"]: item["consumed"] for item in current()["usage"]}
assert request("GET", "/api/v1/file?path=resource-proof.md")[0] == 200
usage_after = {item["rule"]: item["consumed"] for item in current()["usage"]}
for rule in ("worker-requests", "r2-class-b"):
    assert usage_after[rule] > usage_before[rule], (rule, usage_before, usage_after)
print(
    "Enforcement off still measures usage and admits source I/O above a zero budget: PASS",
    flush=True,
)
print("RESOURCE SETTINGS BUSINESS PASS")
