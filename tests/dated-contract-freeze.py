#!/usr/bin/env python3
"""Prove that replacing a proposed lock cannot rewrite an already shipped contract."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

REPO = Path(__file__).resolve().parents[1]
FIXTURE = REPO / "tests/fixtures/dated-api/api"
COMPILER = str(Path(sys.argv[1]).resolve())


def check_public_operations():
    document = json.loads((REPO / "sdk/openapi/brains-openapi.json").read_text())
    catalog = json.loads((REPO / "api/versions.json").read_text())
    header = catalog["header"]
    head = catalog["versions"][-1]["date"]
    count = 0
    for path, item in document["paths"].items():
        for method, operation in item.items():
            if method not in {"get", "head", "post", "put", "delete", "patch", "options", "trace"}:
                continue
            count += 1
            selector = [p for p in operation["parameters"] if p.get("in") == "header" and p["name"] == header]
            assert len(selector) == 1 and selector[0]["schema"]["enum"] == [head] and not selector[0].get("required"), (method, path)
            for status in ("400", "410"):
                error = operation["responses"][status]
                if method == "head":
                    assert not error.get("content") and "X-Brain-Error-Code" in error["headers"], (path, status)
                else:
                    assert "application/json" in error["content"], (method, path, status)
    assert count
    print(f"PASS {count} public operations declare the optional date and typed 400/410 responses")


def run_test(root):
    api = root / "api"
    api.mkdir()
    (root / "scripts").mkdir()
    script = root / "scripts/api-versions.py"
    shutil.copy(REPO / "scripts/api-versions.py", script)
    env = dict(os.environ, GIT_DIR=str(root / "objects.git"))

    def run(*cmd, stdin=None, succeeds=True):
        result = subprocess.run(cmd, cwd=root, env=env, text=True, input=stdin,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, check=False)
        assert (result.returncode == 0) == succeeds, (cmd, result.returncode, result.stdout[-1600:])
        return result.stdout.strip()

    catalog_file = api / "versions.json"
    lock_file = api / "brains.versions.lock.json"
    source = (FIXTURE / "brains.idl").read_text()
    full = json.loads((FIXTURE / "versions.json").read_text())

    def install(catalog, idl):
        catalog_file.write_text(json.dumps(catalog))
        (api / "brains.idl").write_text(idl)
        run(sys.executable, script, "render", root / "generated")
        shutil.copy(root / "generated/idl/versions.idl", api / "versions.idl")

    def lock():
        # Each candidate is intentionally built from scratch in this fixture.
        lock_file.unlink(missing_ok=True)
        run(COMPILER, "version", "lock", "api/brains.idl", "--lock-file", lock_file,
            "--artifact", "openapi", "--versions", run(sys.executable, script, "frozen"))

    def snapshot():
        entries = []
        for file in (lock_file, catalog_file):
            oid = run("git", "hash-object", "-w", file)
            entries.append(f"100644 blob {oid}\t{file.name}\n")
        tree = run("git", "mktree", stdin="".join(entries))
        return run("git", "mktree", stdin=f"040000 tree {tree}\tapi\n")

    def check(*args, succeeds=True):
        return run(sys.executable, script, "check", "--compiler", COMPILER, *args, succeeds=succeeds)

    run("git", "init", "--quiet", "--bare", env["GIT_DIR"])
    first = {**full, "versions": full["versions"][:1]}
    original = "\n".join(line for line in source.splitlines() if "@added(" not in line) + "\n"
    install(first, original)
    lock()
    base = snapshot()
    install(full, source)
    lock()
    check("--base", base)
    with_retirement = snapshot()
    print("PASS appended optional request, response and business-error fields preserved the first date")

    changed = source.replace("string text;", "string content;")
    assert changed != source
    install(full, changed)
    lock()
    check()
    failure = check("--base", base, succeeds=False)
    assert "OpenAPI artifact changed" in failure and full["versions"][0]["date"] in failure, failure
    print("PASS regenerated candidate lock accepted alone and rejected against the base tree")

    restored = json.loads(json.dumps(full))
    restored["versions"][1]["state"] = "supported"
    install(restored, source)
    lock()
    assert "reactivated" in check("--base", with_retirement, succeeds=False)
    print("PASS an intermediate retired date cannot be reactivated")


check_public_operations()
with tempfile.TemporaryDirectory(prefix="brains-frozen-") as temp:
    run_test(Path(temp))
