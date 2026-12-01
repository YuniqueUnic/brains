#!/usr/bin/env python3
"""Check product versions without changing files or touching dependency versions."""

import json
from pathlib import Path
import subprocess
import tomllib


def main():
    root = Path(__file__).resolve().parent.parent
    workspace = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]
    version = workspace["package"]["version"]
    versions = {
        "VERSION.txt": (root / "VERSION.txt").read_text().strip(),
        ".release-please-manifest.json": json.loads(
            (root / ".release-please-manifest.json").read_text()
        )["."],
    }
    lock = tomllib.loads((root / "Cargo.lock").read_text())["package"]
    config = json.loads((root / "release-please-config.json").read_text())
    lock_selectors = {
        entry.get("jsonpath")
        for entry in config["packages"]["."].get("extra-files", [])
        if isinstance(entry, dict)
        and entry.get("type") == "toml"
        and entry.get("path") == "Cargo.lock"
    }
    errors = []
    metadata = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--no-deps", "--offline", "--locked", "--format-version", "1"],
            cwd=root,
        )
    )
    for member in metadata["packages"]:
        name = member["name"]
        package = tomllib.loads(Path(member["manifest_path"]).read_text())["package"]
        if package.get("version") != {"workspace": True}:
            raise SystemExit(f"{name} must inherit workspace.package.version")
        entries = [p for p in lock if p["name"] == name and "source" not in p]
        if len(entries) != 1:
            raise SystemExit(f"Cargo.lock must contain one local {name}")
        versions[f"Cargo.lock:{name}"] = entries[0]["version"]
        selector = f"$.package[?(@.name.value=='{name}')].version"
        if selector not in lock_selectors:
            errors.append(
                f"release-please-config.json: missing Cargo.lock extra-files entry for {name} ({selector})"
            )
    packages = subprocess.check_output(
        ["git", "ls-files", "*package.json", "package.json"], cwd=root, text=True
    ).splitlines()
    for path in packages:
        versions[path] = json.loads((root / path).read_text()).get("version")
    npm_lock = json.loads((root / "tests/http-sdk/package-lock.json").read_text())
    versions["http-sdk lock"] = npm_lock["version"]
    versions["http-sdk lock root"] = npm_lock["packages"][""]["version"]
    errors.extend(f"{path}: {actual!r}" for path, actual in versions.items() if actual != version)
    if errors:
        raise SystemExit(f"Expected Brains {version}:\n" + "\n".join(errors))
    print(f"Brains {version}: {len(versions)} version entries agree")


if __name__ == "__main__":
    main()
