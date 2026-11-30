import {
  applyRewrite, checkMoveSpellings, nextInverseTransfer, nextInverseWrite, nextMove, nextRewrite, planRefactor, remainingMoveLinks, rewriteDependencies,
  type Request, type FileMove, type InverseWrite, type NextStep, type Plan, type Receipt, type ReviewedDocument, type Snapshot,
} from "../../../../sdk/planner";
import { api, ApiError, randomOperationId, type RevisionDto } from "./client";

import { entries, inventory, skeleton } from "./refactor-catalog";

type MovePlan = Extract<Plan, { kind: "move" }>;
type Restore = Extract<InverseWrite, {kind: "restore"}>;
type InverseTransfer = { retire: Extract<InverseWrite, {kind: "retire"}>; restore: Restore };
export type ReviewedMove = {
  plan: MovePlan;
  originals: Map<string, Snapshot>;
  documents: ReviewedDocument[];
  undoId: string;
  maxTextBytes: number;
};
export type MoveResult = {
  moved: FileMove[];
  notes: number;
  links: number;
  errors: string[];
  undo: InverseWrite[];
};

export async function reviewMove(
  sources: string[], destination: string, placement: "exact" | "into",
  expected: (path: string) => string | undefined,
): Promise<ReviewedMove> {
  const [capabilities, session] = await Promise.all([api.getCapabilities(), api.getSession()]);
  if (!capabilities.vault) throw new Error("The instance did not identify its vault");
  if (!session.scopes.some(scope => /^(read|write|admin)(?::\/?|)$/.test(scope))) {
    throw new Error("A link-safe move needs read access to the whole vault");
  }
  const store = await entries("store");
  const request: Request = {
    vault: capabilities.vault, operation_id: randomOperationId(),
    action: { kind: "move", sources, destination: destination || "/", placement, update_links: true },
  };
  const placementPlan = await planRefactor(request, store.map(skeleton));
  if (placementPlan.kind !== "move") throw new Error("Unexpected refactor action");
  const maxTextBytes = capabilities.limits.max_text_bytes;
  const originals = await inventory(store, placementPlan.moves, sources, maxTextBytes);
  const plan = await planRefactor(request, [...originals.values()]);
  if (plan.kind !== "move") throw new Error("Unexpected refactor action");
  for (const move of plan.moves) {
    const base = expected(move.source);
    if (base && base !== move.base_revision) throw new Error(`${move.source}: the displayed revision has changed`);
  }
  const writable = session.scopes.filter(s => /^(write|admin)(:|$)/.test(s))
    .map(s => (s.split(":").slice(1).join(":")).replace(/^\/+|\/+$/g, ""));
  const touched = [...plan.moves.flatMap(m => [m.source, m.target]), ...plan.review.rewrites.map(r => r.path)];
  for (const path of touched) {
    if (!writable.some(prefix => !prefix || path === prefix || path.startsWith(prefix + "/"))) {
      throw new Error(`Missing write access for ${path}`);
    }
  }
  const documents = new Map<string, ReviewedDocument>();
  for (const move of plan.moves) {
    const original = originals.get(move.source)?.content;
    if (original?.kind === "markdown") documents.set(move.target, { path: move.target, before: original.text, after: original.text });
  }
  for (const rewrite of plan.review.rewrites) {
    const input = rewrite.base.kind === "original" ? rewrite.path : rewrite.base.source;
    const content = originals.get(input)?.content;
    if (content?.kind !== "markdown") throw new Error(`${input}: missing reviewed Markdown`);
    documents.set(rewrite.path, { path: rewrite.path, before: content.text, after: await applyRewrite(rewrite, content.text) });
  }
  return { plan, originals, documents: [...documents.values()], undoId: randomOperationId(), maxTextBytes };
}

async function head(path: string): Promise<RevisionDto | null> {
  try {
    return (await api.history(path, null, undefined, 1)).items[0] ?? null;
  } catch (error) {
    if (error instanceof ApiError && error.status === 404) return null;
    throw error;
  }
}

function receipt(rev: RevisionDto): Receipt {
  return { ...rev, sha256: rev.content?.sha256 };
}

async function decision(
  path: string, top: RevisionDto | null, next: (history: Receipt[]) => Promise<NextStep>,
): Promise<NextStep> {
  const history = top ? [receipt(top)] : [];
  for (;;) {
    const step = await next(history);
    if (step.kind !== "read_parent") return step;
    history.push(receipt(await api.readRevisionMeta(path, step.revision)));
  }
}

function detail(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

async function checkNamespace(target: string) {
  const page = await api.listFiles({ source: "store", prefix: target, limit: 2 });
  if (page.items.some(e => e.path !== target)) throw new Error(`${target}: a directory occupies the planned file path`);
  let slash = target.lastIndexOf("/");
  while (slash !== -1) {
    const directory = target.slice(0, slash);
    const parent = await head(directory);
    if (parent && parent.action !== "trash") throw new Error(`${directory}: a file occupies the planned directory`);
    slash = directory.lastIndexOf("/");
  }
}

/** If a write lost its response, immutable provenance decides whether it already landed. */
async function applyTransfer(op: string, move: FileMove, inverse?: { pair: InverseTransfer; phase: "restore" | "finish" }) {
  const attempted = new Map<NextStep["kind"], unknown>();
  for (;;) {
    const [source, target] = await Promise.all([head(move.source), head(move.target)]);
    const step = inverse
      ? nextInverseTransfer(nextInverseWrite(op, inverse.pair.retire, source && receipt(source)),
          nextInverseWrite(op, inverse.pair.restore, target && receipt(target)))
      : await decision(move.target, target, history => nextMove(op, move, source && receipt(source), history));
    if (inverse?.phase === "restore" && step.kind === "trash_source" && source && target) return { source, target };
    if (step.kind === "complete" && source && target) return { source, target };
    if (step.kind === "conflict" || step.kind === "copied_with_conflict") throw new Error(step.reason);
    if (attempted.has(step.kind)) throw attempted.get(step.kind);
    attempted.set(step.kind, new Error("The transfer returned without a matching committed revision"));
    await checkNamespace(move.target);
    try {
      if (step.kind === "transfer") {
        const transfer = await api.move(move.source, move.target, move.base_revision, op);
        if (transfer.error || transfer.partial || !transfer.copied || !transfer.source_trashed) {
          throw new Error(transfer.error?.message ?? "The transfer was incomplete");
        }
      } else if (step.kind === "restore") {
        await api.restore(move.target, step.revision, step.if_revision, op);
      } else if (step.kind === "trash_source") {
        await api.trash(move.source, step.if_revision, op);
      } else {
        throw new Error("Unexpected transfer decision");
      }
    } catch (error) {
      attempted.set(step.kind, error);
    }
  }
}

function auditErrors(links: Awaited<ReturnType<typeof remainingMoveLinks>>): string[] {
  return Object.entries(links).flatMap(([target, refs]) =>
    Object.entries(refs).map(([path, lines]) => `${path}:${lines.join(",")} → ${target}`));
}

export async function applyMove({ plan, originals, documents, maxTextBytes }: ReviewedMove): Promise<MoveResult> {
  if ((await api.getCapabilities()).vault !== plan.review.vault) throw new Error("The reviewed vault has changed");
  const paths = (await entries("store")).map(e => e.path);
  await checkMoveSpellings(paths, plan.moves);
  const op = plan.review.operation_id;
  const result: MoveResult = { moved: [], notes: 0, links: 0, errors: [], undo: [] };
  const completed = new Set<string>();
  const targets = new Map<string, InverseWrite>();
  for (const move of plan.moves) {
    try {
      const { source, target } = await applyTransfer(op, move);
      result.undo.push({ kind: "restore", path: move.source, expected: source.revision, revision: move.base_revision });
      if (target.operation_id === op && target.action === "copy") {
        targets.set(move.target, { kind: "retire", path: move.target, expected: target.revision });
      }
      completed.add(move.source);
      result.moved.push(move);
    } catch (error) {
      result.errors.push(`${move.source}: ${detail(error)}`);
    }
  }
  for (const rewrite of plan.review.rewrites) {
    try {
      const move = plan.moves.find(m => m.target === rewrite.path) ?? null;
      const original = originals.get(move?.source ?? rewrite.path)?.content;
      if (original?.kind !== "markdown") throw new Error("Missing reviewed Markdown");
      const dependencies = await rewriteDependencies(plan, rewrite, original.text);
      if (dependencies.some(path => !completed.has(path))) throw new Error("A required move is incomplete");
      const next = async (top: RevisionDto | null) =>
        decision(rewrite.path, top, history => nextRewrite(op, rewrite, move, history));
      let top = await head(rewrite.path);
      let step = await next(top);
      if (step.kind === "write" && top?.content) {
        let failure: unknown;
        try {
          await api.saveText(rewrite.path, await applyRewrite(rewrite, original.text),
            { mode: "update", baseRevision: step.if_revision }, op, top.content.media_type, top.content.executable);
        } catch (error) {
          failure = error;
        }
        top = await head(rewrite.path);
        step = await next(top);
        if (failure && step.kind !== "complete") throw failure;
      }
      if (step.kind !== "complete" || !top) throw new Error("reason" in step ? step.reason : "Rewrite is incomplete");
      result.notes++;
      result.links += rewrite.edits.length;
      if (top.operation_id === op && top.action === "put" && top.content?.sha256 === rewrite.result_sha256) {
        if (rewrite.base.kind === "original") {
          result.undo.push({ kind: "restore", path: rewrite.path, expected: top.revision, revision: rewrite.base.revision });
        } else {
          targets.set(rewrite.path, { kind: "retire", path: rewrite.path, expected: top.revision });
        }
      } else {
        // A collaborator edited a previously completed rewrite. Never offer to roll back that edit.
        targets.delete(rewrite.path);
      }
    } catch (error) {
      result.errors.push(`${rewrite.path}: ${detail(error)}`);
    }
  }
  result.undo.push(...targets.values());
  if (result.undo.length !== 2 * plan.moves.length + plan.review.rewrites.filter(r => r.base.kind === "original").length) {
    result.undo = [];
  }
  try {
    result.errors.push(...await audit(result.moved, documents, originals, maxTextBytes));
  } catch (error) {
    result.errors.push(detail(error));
  }
  return result;
}

/** Both directions audit the same authoritative inventory and reviewed link edits. */
async function audit(moves: FileMove[], documents: ReviewedDocument[], originals: Map<string, Snapshot>,
  maxTextBytes: number, project?: (files: Map<string, Snapshot>) => Promise<void>) {
  const files = await inventory(await entries("store"), moves, [], maxTextBytes, originals);
  if (project) await project(files);
  return auditErrors(await remainingMoveLinks([...files.values()], moves, documents));
}

async function restoreRewrite(op: string, write: Restore) {
  const decide = async () => {
    const top = await head(write.path);
    return nextInverseWrite(op, write, top && receipt(top));
  };
  let step = await decide();
  if (step.kind === "restore") {
    let failure: unknown;
    try { await api.restore(write.path, step.revision, step.if_revision, op); } catch (error) { failure = error; }
    step = await decide();
    if (failure && step.kind !== "complete") throw failure;
  }
  if (step.kind !== "complete") throw new Error("reason" in step ? step.reason : "Restore is incomplete");
}

/** A move back to a retained tombstone restores its original revision before retiring the copy. */
export async function undoMove(review: ReviewedMove, writes: InverseWrite[]): Promise<void> {
  if (!writes.length) throw new Error("Undo is unavailable after another edit");
  const { originals, plan, undoId, maxTextBytes } = review;
  if ((await api.getCapabilities()).vault !== plan.review.vault) throw new Error("The reviewed vault has changed");
  const byPath = new Map(writes.map(w => [w.path, w]));
  const pairs = plan.moves.map(m => {
    const restore = byPath.get(m.source), retire = byPath.get(m.target);
    if (restore?.kind !== "restore" || retire?.kind !== "retire") throw new Error("Incomplete inverse plan");
    const move = { source: m.target, target: m.source, base_revision: retire.expected };
    return { move, pair: { restore, retire } };
  });
  const reverse = pairs.map(p => p.move);
  const movedPaths = new Map(reverse.map(m => [m.source, m.target]));
  const documents = review.documents.map(d => ({ path: movedPaths.get(d.path) ?? d.path, before: d.after, after: d.before }));
  const preflight = async (files: Map<string, Snapshot>) => {
    await checkMoveSpellings([...files.keys()], reverse);
    for (const write of writes) {
      const top = await head(write.path);
      const step = nextInverseWrite(undoId, write, top && receipt(top));
      if (step.kind === "conflict") throw new Error(step.reason);
      if (step.kind === "complete") continue;
      if (write.kind === "restore") {
        const original = originals.get(write.path);
        if (!original || original.revision !== write.revision) throw new Error(`${write.path}: original revision unavailable`);
        files.set(write.path, original);
      } else {
        files.set(write.path, { path: write.path, revision: write.expected, content: { kind: "trashed" } });
      }
    }
  };
  const verify = async (project?: typeof preflight) => {
    const conflicts = await audit(reverse, documents, originals, maxTextBytes, project);
    if (conflicts.length) throw new Error(conflicts.join("\n"));
  };
  await verify(preflight);
  for (const { move, pair } of pairs) await applyTransfer(undoId, move, { pair, phase: "restore" });
  const originalPaths = new Set(reverse.map(m => m.target));
  for (const w of writes) if (w.kind === "restore" && !originalPaths.has(w.path)) await restoreRewrite(undoId, w);
  await verify(preflight);
  for (const { move, pair } of pairs) await applyTransfer(undoId, move, { pair, phase: "finish" });
  await verify();
}
