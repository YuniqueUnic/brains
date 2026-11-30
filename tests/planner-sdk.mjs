import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { initializePlanner, planRefactor, applyRewrite, vaultReferenceIndex } from "../sdk/planner/index.ts";

const fixture = (file) => readFile(new URL(`../crates/planner/src/tests/fixtures/${file}`, import.meta.url), "utf8").then(JSON.parse);
const { request, snapshots } = await fixture("folder.json");
const expected = await fixture("folder-plan.json");
const wasm = await readFile(new URL("../sdk/planner/generated/planner_bg.wasm", import.meta.url));
await initializePlanner(wasm);
const reviewed = await planRefactor(request, snapshots);
assert.deepEqual(reviewed, expected);
for (const rewrite of reviewed.review.rewrites) {
  const original = snapshots.find((s) => s.path === (rewrite.base.kind === "after_move" ? rewrite.base.source : rewrite.path)).content.text;
  const edited = await applyRewrite(rewrite, original);
  const bytes = Buffer.from(original);
  const expectedBytes = Buffer.concat(rewrite.edits.reduce((parts, edit, i) => [
    ...parts, bytes.subarray(i ? rewrite.edits[i - 1].end : 0, edit.start), Buffer.from(edit.after),
  ], []).concat(bytes.subarray(rewrite.edits.at(-1).end)));
  assert.deepEqual(Buffer.from(edited), expectedBytes);
  await assert.rejects(applyRewrite(rewrite, original + "a later edit"));
}
await assert.rejects(planRefactor({ ...request, action: { kind: "move", sources: ["alpha/"], destination: "alpha/subfolder/" } }, snapshots));
console.log("The WebAssembly SDK reproduced the native folder plan and rejected stale bytes and self-moves.");


const references = vaultReferenceIndex(["notes/readme.md","archive/My note.md","help/topic.md","archive/dup.md","work/dup.md"]);
assert.equal(references.resolve("notes/readme.md","My%20note#Heading"), "archive/My note.md");
assert.equal(references.resolve("notes/readme.md","help/topic.md"), "help/topic.md");
assert.equal(references.resolve("notes/readme.md","topic"), "help/topic.md");
assert.equal(references.resolve("notes/readme.md","dup"), undefined);
assert.equal(references.resolve("notes/readme.md","bad%xx"), undefined);
references.free();
