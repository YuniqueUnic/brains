import {
  applyRewrite, checkMoveSpellings, nextMove, nextRewrite, planRefactor, remainingMoveLinks, rewriteDependencies,
  type FileMove, type NextStep, type Plan, type Receipt, type ReviewedDocument, type Snapshot,
} from "../../../../sdk/planner";
import { api, ApiError, randomOperationId, type Entry, type RevisionDto } from "./client";

type MovePlan = Extract<Plan, { kind: "move" }>;
type UndoStep = { path: string; expected: string; restore?: string };
export type ReviewedMove = {
  plan: MovePlan;
  originals: Map<string, Snapshot>;
  documents: ReviewedDocument[];
  undoId: string;
};
export type MoveResult = {
  moved: FileMove[];
  notes: number;
  links: number;
  errors: string[];
  undo: UndoStep[];
};

const utf8 = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

async function snapshot(entry: Entry, previous?: Snapshot): Promise<Snapshot> {
  if (previous?.revision === entry.revision) return previous;
  const { path, revision } = entry;
  let content: Snapshot["content"] = { kind: entry.state === "trashed" ? "trashed" : "file" };
  if (entry.state === "live" && /(?:^|\/)[^/]+\.(?:md|markdown)$/i.test(path)) {
    const bytes = await api.readRevisionRaw(path, revision);
    try {
      content = { kind: "markdown", text: utf8.decode(bytes) };
    } catch {
      // Binary attachments with Markdown suffixes have no destinations to edit.
    }
  }
  return { path, revision, content };
}

async function* storedPages(): AsyncGenerator<Entry[]> {
  let cursor: string | null = null;
  do {
    const page = await api.listFiles({ source: "store", include_deleted: true, limit: 100, cursor });
    yield page.items;
    cursor = page.next_cursor;
  } while (cursor);
}

/** List authoritative HEADs by page. Reuse only immutable bodies at the same path and revision. */
async function inventory(existing = new Map<string, Snapshot>()): Promise<Map<string, Snapshot>> {
  const result = new Map<string, Snapshot>();
  for await (const entries of storedPages()) {
    for (let start = 0; start < entries.length; start += 6) {
      const batch = entries.slice(start, start + 6);
      for (const file of await Promise.all(batch.map(entry => snapshot(entry, existing.get(entry.path))))) {
        result.set(file.path, file);
      }
    }
  }
  return result;
}

export async function reviewMove(
  sources: string[], destination: string, placement: "exact" | "into",
  expected: (path: string) => string | undefined,
): Promise<ReviewedMove> {
  const [capabilities, session] = await Promise.all([api.getCapabilities(), api.getSession()]);
  if (!capabilities.vault) throw new Error("The instance did not identify its vault");
  if (!session.scopes.some(scope => /^(read|write|admin)(?::\/?|)$/.test(scope))) {
    throw new Error("A link-safe move needs read access to the whole vault");
  }
  const originals = await inventory();
  const plan = await planRefactor({
    vault: capabilities.vault, operation_id: randomOperationId(),
    action: { kind: "move", sources, destination: destination || "/", placement, update_links: true },
  }, [...originals.values()]);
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
  return { plan, originals, documents: [...documents.values()], undoId: randomOperationId() };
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
async function applyTransfer(op: string, move: FileMove) {
  const attempted = new Map<NextStep["kind"], unknown>();
  for (;;) {
    const [source, target] = await Promise.all([head(move.source), head(move.target)]);
    const step = await decision(move.target, target, history => nextMove(op, move, source && receipt(source), history));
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

export async function applyMove({ plan, originals, documents }: ReviewedMove): Promise<MoveResult> {
  if ((await api.getCapabilities()).vault !== plan.review.vault) throw new Error("The reviewed vault has changed");
  const paths: string[] = [];
  for await (const entries of storedPages()) paths.push(...entries.map(e => e.path));
  await checkMoveSpellings(paths, plan.moves);
  const op = plan.review.operation_id;
  const result: MoveResult = { moved: [], notes: 0, links: 0, errors: [], undo: [] };
  const completed = new Set<string>();
  const targets = new Map<string, UndoStep>();
  for (const move of plan.moves) {
    try {
      const { source, target } = await applyTransfer(op, move);
      result.undo.push({ path: move.source, expected: source.revision, restore: move.base_revision });
      if (target.operation_id === op && target.action === "copy") {
        targets.set(move.target, { path: move.target, expected: target.revision });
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
          result.undo.push({ path: rewrite.path, expected: top.revision, restore: rewrite.base.revision });
        } else {
          targets.set(rewrite.path, { path: rewrite.path, expected: top.revision });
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
    const latest = await inventory(originals);
    const dangling = await remainingMoveLinks([...latest.values()], result.moved, documents);
    result.errors.push(...auditErrors(dangling));
  } catch (error) {
    result.errors.push(detail(error));
  }
  return result;
}

function undone(head: RevisionDto, step: UndoStep, op: string) {
  return head.operation_id === op && head.parent === step.expected && (
    step.restore ? head.action === "restore" && head.restores_revision === step.restore : head.action === "trash"
  );
}

/** Restore the original revisions, then retire the copies. Every undo mutation also uses CAS. */
export async function undoMove(review: ReviewedMove, steps: UndoStep[]): Promise<void> {
  if (!steps.length) throw new Error("Undo is unavailable after another edit");
  const { originals, plan, undoId } = review;
  if ((await api.getCapabilities()).vault !== plan.review.vault) throw new Error("The reviewed vault has changed");
  const simulated = await inventory(originals);
  const pending: UndoStep[] = [];
  for (const step of steps) {
    const current = await head(step.path);
    if (!current) throw new Error(`${step.path}: the path was removed`);
    if (!undone(current, step, undoId)) {
      if (current.revision !== step.expected) throw new Error(`${step.path}: changed since the move`);
      pending.push(step);
    }
    if (step.restore) {
      const original = originals.get(step.path);
      if (!original || original.revision !== step.restore) throw new Error(`${step.path}: original revision unavailable`);
      simulated.set(step.path, original);
    } else {
      simulated.set(step.path, { path: step.path, revision: step.expected, content: { kind: "trashed" } });
    }
  }
  const reverse = plan.moves.map(m => ({ source: m.target, target: m.source, base_revision: m.base_revision }));
  await checkMoveSpellings([...simulated.keys()], reverse);
  const restoredPaths = new Map(plan.moves.map(m => [m.target, m.source]));
  const restoredLinks = review.documents.map(d => ({ path: restoredPaths.get(d.path) ?? d.path, before: d.after, after: d.before }));
  const conflicts = auditErrors(await remainingMoveLinks([...simulated.values()], reverse, restoredLinks));
  if (conflicts.length) throw new Error(conflicts.join("\n"));
  for (const step of pending) {
    if (step.restore) await api.restore(step.path, step.restore, step.expected, undoId);
    else await api.trash(step.path, step.expected, undoId);
  }
  const latest = await inventory(originals);
  const late = auditErrors(await remainingMoveLinks([...latest.values()], reverse, restoredLinks));
  if (late.length) throw new Error(late.join("\n"));
}
