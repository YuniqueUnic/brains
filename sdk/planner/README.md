# Vault refactor planner

The Rust SDK exposes `brains_sdk::planner::plan(&request, &snapshots)`. The browser wrapper exports `planRefactor(request, snapshots)` and `applyRewrite(rewrite, originalText)`. Both use the same Rust parser and return the same versioned JSON plan.

Pass a complete vault inventory with the current revision of every file. Include the full UTF-8 text of each live Markdown note, a file marker for other live files and a trashed marker for tombstones. A request identifies the vault, one operation ID and either a move or a redirect. Move requests update links by default. Warnings identify literal mentions and destinations that could not be rewritten safely.

```ts
import { applyRewrite, planRefactor } from "./index.ts";

const plan = await planRefactor({
  vault: "notes",
  operation_id: crypto.randomUUID().replaceAll("-", ""),
  action: { kind: "move", sources: ["alpha/", "beta/"], destination: "projects/" }
}, snapshots);

for (const rewrite of plan.rewrites) {
  const source = snapshots.find((file) => file.path === rewrite.path);
  if (source?.content.kind === "markdown") {
    const reviewedText = await applyRewrite(rewrite, source.content.text);
    console.log(rewrite.path, reviewedText);
  }
}
```

Each edit identifies a Markdown destination by its one-based line, UTF-8 byte range, original spelling and replacement. Applying a rewrite verifies the complete input, destination ranges and output checksum. The caller owns file listing, revision preconditions, writes and reporting.

From the repository root, run `python3 scripts/build-planner-wasm.py` with Python 3.11 or newer and the repository Rust toolchain. The script uses the wasm-bindgen CLI version pinned in Cargo.lock and creates the WebAssembly module alongside its JavaScript loader. Run `python3 scripts/build-planner-wasm.py --check` to check the generated bindings. The Web build runs this script automatically. A native example reads the same request and snapshots from standard input:

```sh
cargo run --locked -p brains-sdk --example review-move < crates/planner/src/tests/fixtures/folder.json
```
