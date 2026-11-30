import init, { apply_rewrite, candidate_queries, check_move_spellings, next_inverse_transfer, next_inverse_write, next_move, next_rewrite, plan_refactor, VaultReferences, CopyHistory, heading_ids, rewrite_dependencies, verify_move_links } from "./generated/planner.js";

export type Snapshot = {
  path: string;
  revision: string;
  content: { kind: "markdown"; text: string } | { kind: "file" | "trashed" };
};
export type Request = {
  vault: string;
  operation_id: string;
  action:
    | { kind: "move"; sources: string[]; destination: string; placement?: "auto" | "into" | "exact"; update_links?: boolean }
    | { kind: "redirect"; source: string; replacement: string };
};
export type FileMove = { source: string; target: string; base_revision: string };
export type Edit = { start: number; end: number; before: string; after: string };
export type Rewrite = {
  path: string;
  base: { kind: "original"; revision: string } | { kind: "after_move"; source: string };
  result_sha256: string;
  edits: Edit[];
};
export type Warning = {
  path: string; line: number;
  kind: "mention" | "link_would_break" | "frontmatter_link" | "encoded_destination" | "unresolved_destination" | "unsupported_destination";
  text: string;
};
export type Review = { version: number; vault: string; operation_id: string; rewrites: Rewrite[]; warnings: Warning[] };
export type Plan =
  | { kind: "move"; review: Review; placement: "exact" | "into"; update_links?: boolean; moves: FileMove[] }
  | { kind: "redirect"; review: Review; redirect: { source: string; base_revision: string; replacement: string; replacement_revision: string } };
export type Receipt = {
  path: string; revision: string; parent?: string | null; action: "copy" | "put" | "trash" | "restore";
  operation_id?: string | null; copied_from?: {path: string; revision: string} | null; sha256?: string | null;
};
export type NextStep =
  | {kind: "transfer" | "complete"}
  | {kind: "trash_source" | "write"; if_revision: string}
  | {kind: "restore"; revision: string; if_revision: string}
  | {kind: "read_parent"; revision: string}
  | {kind: "conflict" | "copied_with_conflict"; reason: string};

let ready: ReturnType<typeof init> | undefined;

export function initializePlanner(module?: BufferSource | WebAssembly.Module) {
  ready ??= init(module ? { module_or_path: module } : undefined).catch((error: unknown) => {
    ready = undefined;
    throw error;
  });
  return ready;
}

export async function planRefactor(request: Request, snapshots: Snapshot[]): Promise<Plan> {
  await initializePlanner();
  return JSON.parse(plan_refactor(JSON.stringify(request), JSON.stringify(snapshots))) as Plan;
}

export async function applyRewrite(rewrite: Rewrite, source: string): Promise<string> {
  await initializePlanner();
  return apply_rewrite(JSON.stringify(rewrite), source);
}

export async function nextMove(operation: string, step: FileMove, source: Receipt | null, history: Receipt[]): Promise<NextStep> {
  await initializePlanner();
  return JSON.parse(next_move(operation, JSON.stringify(step), JSON.stringify(source), JSON.stringify(history))) as NextStep;
}

export async function nextRewrite(operation: string, rewrite: Rewrite, moved: FileMove | null, history: Receipt[]): Promise<NextStep> {
  await initializePlanner();
  return JSON.parse(next_rewrite(operation, JSON.stringify(rewrite), JSON.stringify(moved), JSON.stringify(history))) as NextStep;
}


/** Initialize once at application startup before rendering synchronous Markdown links. */
export function vaultReferenceIndex(paths: readonly string[]) {
  return new VaultReferences(JSON.stringify(paths));
}

export { CopyHistory, heading_ids as headingIds };
export async function checkMoveSpellings(paths: string[], moves: FileMove[]): Promise<void> {
  await initializePlanner();
  check_move_spellings(JSON.stringify(paths), JSON.stringify(moves));
}
export async function rewriteDependencies(plan: Plan, rewrite: Rewrite, original: string): Promise<string[]> {
  await initializePlanner();
  return JSON.parse(rewrite_dependencies(JSON.stringify(plan), JSON.stringify(rewrite), original));
}
export type ReviewedDocument = { path: string; before: string; after: string };
export async function remainingMoveLinks(files: Snapshot[], moves: FileMove[], documents: ReviewedDocument[]): Promise<Record<string, Record<string, number[]>>> {
  await initializePlanner();
  return JSON.parse(verify_move_links(JSON.stringify(files), JSON.stringify(moves), JSON.stringify(documents)));
}

export function candidateQueries(targets: string[], mentions: string[]): {backlinks: string[]; literals: string[]} {
  return JSON.parse(candidate_queries(JSON.stringify(targets), JSON.stringify(mentions)));
}

export type InverseWrite =
  | { kind: "restore"; path: string; expected: string; revision: string }
  | { kind: "retire"; path: string; expected: string };

export function nextInverseWrite(op: string, step: InverseWrite, head: (Receipt & {restores_revision?: string | null}) | null): NextStep {
  return JSON.parse(next_inverse_write(op, JSON.stringify(step), JSON.stringify(head)));
}
export function nextInverseTransfer(source: NextStep, target: NextStep): NextStep {
  return JSON.parse(next_inverse_transfer(JSON.stringify(source), JSON.stringify(target)));
}
