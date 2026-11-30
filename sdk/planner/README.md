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

for (const rewrite of plan.review.rewrites) {
  const originalPath = rewrite.base.kind === "after_move" ? rewrite.base.source : rewrite.path;
  const source = snapshots.find((file) => file.path === originalPath);
  if (source?.content.kind === "markdown") {
    const reviewedText = await applyRewrite(rewrite, source.content.text);
    console.log(rewrite.path, reviewedText);
  }
}
```

A move records its resolved placement (`into` or `exact`) and each final target path. Save the plan before the first mutation. On resume, reload those bytes and use `nextMove(operationId, fileMove, sourceReceipt, targetHistory)` to select the next operation. Receipts start at the current HEAD and follow its immutable parents. If the target copy exists, the next step can trash the original source with its reviewed revision. If the source tombstone and reachable target copy match the same operation, the move is complete.

A rewrite records the final path, the old and new spelling of each Markdown destination, and its UTF-8 byte range. An `original` rewrite uses the reviewed revision. An `after_move` rewrite uses the copy revision returned by its own move. `nextRewrite(operationId, rewrite, fileMoveOrNull, history)` returns this write precondition, a completed step, a requested parent receipt, or a conflict. `applyRewrite` verifies the destination ranges and complete output checksum before returning the text. Rust's `Rewrite::lines` derives line numbers from the original bytes for display.

Setting `update_links: false` reports the resolved destinations that the move would break. YAML frontmatter stays byte-identical. Recognized Markdown links inside it are reported when affected, and literal old paths appear as mentions. A move rejects a destination alias that collides on a case-insensitive filesystem and requires a new directory for an explicit exact folder rename. Vault paths must already be in Unicode NFC form.

From the repository root, run `python3 scripts/build-planner-wasm.py` with Python 3.11 or newer and the repository Rust toolchain. The script uses the wasm-bindgen CLI version pinned in Cargo.lock and creates the WebAssembly module alongside its JavaScript loader. Run `python3 scripts/build-planner-wasm.py --check` to check the generated bindings. The Web build reuses current output when the build inputs and generated files have the same fingerprint. Native consumers link an ordinary Rust library. The following native example reads the same request and snapshots from standard input.

```sh
cargo run --locked -p brains-sdk --example review-move < crates/planner/src/tests/fixtures/folder.json
```
