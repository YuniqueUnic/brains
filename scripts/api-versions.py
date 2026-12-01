#!/usr/bin/env python3
"""Render the dated HTTP catalog and guard previously shipped wire contracts."""

import argparse
from datetime import date
import json
from pathlib import Path
import re
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parent.parent
CATALOG = "api/versions.json"
LOCK = "api/brains.versions.lock.json"
BANNER = "// Generated from api/versions.json by scripts/gen-api.sh. DO NOT EDIT.\n"


def catalog(raw):
    data = json.loads(raw)
    if not re.fullmatch(r"[A-Za-z][A-Za-z0-9-]*", data["header"]):
        raise ValueError("version header must be an HTTP field name")
    errors = data["errors"]
    if set(errors) != {"invalid", "retired"} or len(set(errors.values())) != 2:
        raise ValueError("expected distinct invalid and retired error codes")
    for code in errors.values():
        if not re.fullmatch(r"[A-Z][A-Z0-9_]*", code):
            raise ValueError(f"invalid error code {code!r}")
    versions = data["versions"]
    dates = [v["date"] for v in versions]
    if not dates or sorted(set(dates)) != dates:
        raise ValueError("version dates must be unique and chronological")
    for version in versions:
        value = version["date"]
        if date.fromisoformat(value).isoformat() != value:
            raise ValueError(f"expected ISO YYYY-MM-DD date, got {value!r}")
        if version["state"] not in ("supported", "retired"):
            raise ValueError(f"unknown lifecycle state for {value}")
    if versions[0]["state"] != "supported" or versions[-1]["state"] != "supported":
        raise ValueError("the headerless baseline and Head must remain supported")
    return data


def member(value):
    return "v" + value.replace("-", "_")


def variant(value):
    return "V" + value.replace("-", "")


def dates(data):
    return [entry["date"] for entry in data["versions"]]


def render(data, out):
    header = data["header"]
    errors = data["errors"]
    versions = data["versions"]
    first, head = dates(data)[0], dates(data)[-1]
    for name in ("idl", "contract", "typescript", "rust"):
        (out / name).mkdir(parents=True, exist_ok=True)

    members = [f'    @rename("{value}") {member(value)},' for value in dates(data)]
    codes = [f'    const string {code} = "{code}";' for code in errors.values()]
    (out / "idl/versions.idl").write_text(BANNER + "\n".join([
        f'@version(in = "header", name = "{header}")', "enum Versions {", *members, "};",
        "", "module brains {", f'    const string API_VERSION_HEADER = "{header}";', *codes, "};", "",
    ]))

    arms = []
    for entry in versions:
        value = entry["date"]
        outcome = f"Ok(Self::{variant(value)})" if entry["state"] == "supported" else "Err(Rejection::Retired)"
        arms.append(f'            b"{value}" => {outcome},')
    fields = [f"    pub {member(v['date'])}: axum::Router," for v in versions if v["state"] == "supported"]
    routers = []
    for version in versions:
        value = version["date"]
        found = f"Some(self.{member(value)}.clone())" if version["state"] == "supported" else "None"
        routers.append(f"            ApiVersion::{variant(value)} => {found},")
    (out / "contract/catalog.rs").write_text(BANNER + "\n".join([
        "use crate::versioning::{Catalog, Rejection};",
        "pub use super::version_adapters::Version as ApiVersion;",
        "impl Catalog for ApiVersion {",
        "    const HEADER: &'static str = super::brains::API_VERSION_HEADER;",
        f"    const INVALID_CODE: &'static str = super::brains::{errors['invalid']};",
        f"    const RETIRED_CODE: &'static str = super::brains::{errors['retired']};",
        f"    const BASELINE: Self = Self::{variant(first)};",
        "    fn lookup(value: &[u8]) -> Result<Self, Rejection> {", "        match value {", *arms,
        "            _ => Err(Rejection::Invalid),", "        }", "    }",
        "    fn date(self) -> &'static str { self.value() }", "}", "",
        "pub(crate) struct DatedRouters {", *fields, "}", "impl DatedRouters {",
        "    pub(crate) fn service(self) -> axum::routing::MethodRouter {",
        "        crate::versioning::dispatch(move |version| match version {", *routers,
        "        })", "    }", "}", "",
    ]))
    (out / "contract/mod.rs").write_text(BANNER + "\n".join([
        "#[allow(clippy::redundant_static_lifetimes)]", "mod wire;",
        "pub use wire::*;", f"pub use wire::{member(head)}::brains;",
        "#[allow(clippy::useless_conversion)]", "mod adapters;",
        "pub use adapters::version_adapters;", "pub mod catalog;", "",
    ]))
    (out / "rust/head.rs").write_text(f"\npub use {member(head)}::brains;\n")
    ts = out / "typescript"
    (ts / "api-version.ts").write_text(BANNER + "\n".join([
        f'export const API_VERSION_HEADER = "{header}";', f'export const API_VERSION = "{head}";',
        *(f'export const {code} = "{code}";' for code in errors.values()), "",
    ]))
    for suffix in ("", ".iface", ".client", ".zod", ".iface.zod"):
        extension = ".d.ts" if suffix in ("", ".iface") else ".ts"
        name = "brains" + suffix
        (ts / (name + extension)).write_text(
            BANNER + f'import {{ {member(head)} }} from "./generated/{name}";\n'
            + f"export import brains = {member(head)}.brains;\n"
            + ('export * as models from "./brains.zod";\n' if suffix == ".iface.zod" else "")
        )
    (ts / "brains.errors.ts").write_text(
        BANNER + 'export * from "./generated/brains.errors";\n'
        + f'export {{ {errors["invalid"]}, {errors["retired"]} }} from "./api-version";\n'
    )


def check_lock(compiler, data, lock):
    frozen = dates(data)
    if set(json.loads(lock.read_text())["versions"]) != set(frozen):
        raise ValueError("the lock must contain exactly the catalog's shipped dates")
    subprocess.run([compiler, "version", "check", "api/brains.idl", "--lock-file", str(lock),
                    "--artifact", "openapi", "--versions", json.dumps(frozen)], cwd=ROOT, check=True)


def check_base(compiler, current, base):
    paths = subprocess.check_output(["git", "ls-tree", "-r", "--name-only", base, "--", CATALOG, LOCK],
                                    cwd=ROOT, text=True).splitlines()
    if not paths:  # The base predates the first dated contract.
        return
    if set(paths) != {CATALOG, LOCK}:
        raise ValueError("base has an incomplete version catalog or lock")
    def read(path):
        return subprocess.check_output(["git", "show", f"{base}:{path}"], cwd=ROOT)
    old = catalog(read(CATALOG))
    if (old["header"], old["errors"]) != (current["header"], current["errors"]):
        raise ValueError("a published header name or negotiation error code changed")
    if dates(current)[:len(old["versions"])] != dates(old):
        raise ValueError("a published date was removed or reordered")
    for was, now in zip(old["versions"], current["versions"]):
        if was["state"] == "retired" and now["state"] != "retired":
            raise ValueError(f"retired date {was['date']} was reactivated")
    with tempfile.TemporaryDirectory() as tmp:
        lock = Path(tmp) / "base.lock.json"
        lock.write_bytes(read(LOCK))
        check_lock(compiler, old, lock)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--catalog", type=Path, default=ROOT / CATALOG)
    commands = cli.add_subparsers(dest="action", required=True)
    commands.add_parser("head")
    commands.add_parser("frozen")
    commands.add_parser("render").add_argument("output", type=Path)
    check = commands.add_parser("check")
    check.add_argument("--compiler", required=True)
    check.add_argument("--base")
    args = cli.parse_args()
    data = catalog(args.catalog.read_text())
    if args.action == "head":
        print(dates(data)[-1])
    elif args.action == "frozen":
        print(json.dumps(dates(data)))
    elif args.action == "render":
        render(data, args.output)
    else:
        check_lock(args.compiler, data, ROOT / LOCK)
        if args.base:
            check_base(args.compiler, data, args.base)


if __name__ == "__main__":
    main()
