import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { initializePlanner, planRefactor, applyRewrite } from "../sdk/planner/index.ts";

const fixture = (file) => readFile(new URL(`../crates/planner/src/tests/fixtures/${file}`, import.meta.url), "utf8").then(JSON.parse);
const { request, snapshots } = await fixture("folder.json");
const expected = await fixture("folder-plan.json");
const wasm = await readFile(new URL("../sdk/planner/generated/planner_bg.wasm", import.meta.url));
await initializePlanner(wasm);
const reviewed = await planRefactor(request, snapshots);
assert.deepEqual(reviewed, expected);
for (const rewrite of reviewed.rewrites) {
  const original = snapshots.find((s) => s.path === rewrite.path).content.text;
  const edited = await applyRewrite(rewrite, original);
  assert.notEqual(edited, original);
  await assert.rejects(applyRewrite(rewrite, original + "a later edit"));
}
await assert.rejects(planRefactor({ ...request, action: { kind: "move", sources: ["alpha/"], destination: "alpha/subfolder/" } }, snapshots));
console.log("The WebAssembly SDK reproduced the native folder plan and rejected stale bytes and self-moves.");
