#!/usr/bin/env python3
"""Build the browser planner with the wasm-bindgen CLI version in Cargo.lock."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parent.parent
OUTPUT = ROOT / "sdk/planner/generated"


def run(args, **kwargs):
    return subprocess.run(args, cwd=ROOT, check=True, **kwargs)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check",
        action="store_true",
        help="verify the checked-in JS and TypeScript glue",
    )
    args = parser.parse_args()
    cargo = os.environ.get("CARGO", "cargo")
    metadata = json.loads(
        run(
            [cargo, "metadata", "--format-version", "1", "--no-deps"],
            capture_output=True,
        ).stdout
    )
    target = Path(metadata["target_directory"])
    with (ROOT / "Cargo.lock").open("rb") as lock:
        (version,) = {
            p["version"]
            for p in tomllib.load(lock)["package"]
            if p["name"] == "wasm-bindgen"
        }
    install = target / "planner-tools" / version
    exe = "wasm-bindgen.exe" if os.name == "nt" else "wasm-bindgen"
    explicit = os.environ.get("WASM_BINDGEN")
    candidates = [explicit] if explicit else [shutil.which(exe), install / "bin" / exe]
    for candidate in filter(None, candidates):
        if (
            Path(candidate).is_file()
            and run(
                [candidate, "--version"], capture_output=True, text=True
            ).stdout.strip()
            == f"wasm-bindgen {version}"
        ):
            bindgen = candidate
            break
    else:
        if explicit:
            raise SystemExit(f"WASM_BINDGEN must point to wasm-bindgen {version}")
        run(
            [
                cargo,
                "install",
                "--locked",
                "--version",
                f"={version}",
                "--root",
                str(install),
                "wasm-bindgen-cli",
            ]
        )
        bindgen = install / "bin" / exe
    env = {
        **os.environ,
        "RUSTFLAGS": " ".join(
            filter(
                None, [os.environ.get("RUSTFLAGS"), '--cfg getrandom_backend="wasm_js"']
            )
        ),
    }
    run(
        [
            cargo,
            "build",
            "--locked",
            "--release",
            "--target",
            "wasm32-unknown-unknown",
            "-p",
            "brains-planner",
        ],
        env=env,
    )
    module = target / "wasm32-unknown-unknown/release/brains_planner.wasm"
    OUTPUT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=OUTPUT.parent) as tmp:
        generated = Path(tmp)
        run(
            [
                bindgen,
                "--target",
                "web",
                "--out-name",
                "planner",
                "--out-dir",
                generated,
                module,
            ]
        )
        glue = ["planner.js", "planner.d.ts", "planner_bg.wasm.d.ts"]
        if args.check:
            drift = [
                name
                for name in glue
                if not (OUTPUT / name).is_file()
                or (OUTPUT / name).read_bytes() != (generated / name).read_bytes()
            ]
            if drift:
                raise SystemExit(
                    f"Planner SDK glue differs: {', '.join(drift)}. Run python3 scripts/build-planner-wasm.py."
                )
        for name in ["planner_bg.wasm"] if args.check else [*glue, "planner_bg.wasm"]:
            os.replace(generated / name, OUTPUT / name)


if __name__ == "__main__":
    main()
