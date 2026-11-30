import init, { apply_rewrite, plan_refactor } from "./generated/planner.js";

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
export type Move = { source: string; target: string; base_revision: string };
export type Edit = { start: number; end: number; line: number; before: string; after: string };
export type Rewrite = { path: string; base_revision: string; base_sha256: string; result_sha256: string; edits: Edit[] };
export type Warning = { path: string; line: number; kind: "mention" | "encoded_destination" | "unresolved_destination" | "unsupported_destination"; text: string };
export type Plan = {
  version: number;
  vault: string;
  operation_id: string;
  moves: Move[];
  redirect: { source: string; base_revision: string; replacement: string; replacement_revision: string } | null;
  rewrites: Rewrite[];
  warnings: Warning[];
};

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
