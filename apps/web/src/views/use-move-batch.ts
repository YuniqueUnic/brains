import type { TFunction } from "i18next";
import { useRef, type RefObject, type Dispatch, type SetStateAction } from "react";
import { toast } from "sonner";
import { applyMove, reviewMove, undoMove, type MoveResult, type ReviewedMove } from "../api/refactor";
import { flushDrafts, relocateDraft } from "../components/editor/editor-settings";

import type { EditorState } from "../components/editor/editor-core";

type PathMove = { source: string; target: string };

interface MoveContext {
  entryRevision: (path: string) => string | undefined;
  refreshFiles: () => Promise<void>;
  fail: (error: unknown) => void;
  requestOpen: (path: string) => void;
  setBatchRunning: (running: boolean) => void;
  setSelected: Dispatch<SetStateAction<Set<string>>>;
  editor: RefObject<EditorState>;
  reloadClean: (path: string) => void;
  t: TFunction<"workspace">;
}

export function useMoveBatch({ entryRevision, refreshFiles, fail, requestOpen, setBatchRunning, setSelected, editor, reloadClean, t }: MoveContext) {
  const busy = useRef(false);
  function dirtyPath() {
    const current = editor.current;
    return current.kind === "dirty" || current.kind === "saving" || current.kind === "conflict" || current.kind === "error"
      ? current.path : undefined;
  }

  async function refresh(moves: PathMove[], rewritten: string[]) {
    flushDrafts();
    const moved = new Map(moves.map(m => [m.source, m.target]));
    for (const [from, to] of moved) relocateDraft(from, to);
    setSelected(prev => new Set([...prev].map(p => moved.get(p) ?? p)));
    try { await refreshFiles(); } catch (error) { fail(error); }
    const current = editor.current;
    const path = current.kind === "empty" || current.kind === "loading" ? undefined : current.path;
    if (!path) return;
    const target = moved.get(path);
    if (target) requestOpen(target);
    else if (rewritten.includes(path) && dirtyPath() !== path) reloadClean(path);
  }

  function guard(review: ReviewedMove) {
    const path = dirtyPath();
    if (path && (review.plan.moves.some(m => m.source === path || m.target === path)
      || review.plan.review.rewrites.some(r => r.path === path))) {
      throw new Error(t("moveUnsaved", { path }));
    }
  }

  async function run(work: () => Promise<void>) {
    if (busy.current) return;
    busy.current = true;
    setBatchRunning(true);
    try { await work(); } catch (error) { fail(error); }
    finally { busy.current = false; setBatchRunning(false); }
  }

  function undo(review: ReviewedMove, result: MoveResult) {
    void run(async () => {
      try {
        guard(review);
        await undoMove(review, result.undo);
        await refresh(result.moved.map(m => ({ source: m.target, target: m.source })), review.plan.review.rewrites.map(r => r.path));
        toast.success(t("moveUndone"));
      } catch (error) {
        try { await refreshFiles(); } catch (refreshError) { fail(refreshError); }
        toast.error(t("moveUndoFailed"), { description: String(error), duration: 15000,
          action: { label: t("moveRetry"), onClick: () => undo(review, result) } });
      }
    });
  }

  async function apply(review: ReviewedMove, previous = new Set<string>()) {
    guard(review);
    const result = await applyMove(review);
    const changes = result.moved.filter(m => !previous.has(m.source));
    for (const { source } of changes) previous.add(source);
    await refresh(changes, review.plan.review.rewrites.map(r => r.path));
    if (result.errors.length) {
      toast.warning(t("batchPartial", { done: result.moved.length + result.notes, failed: result.errors.length, detail: result.errors.join("\n") }), {
        duration: 15000, action: { label: t("moveRetry"), onClick: () => { void run(() => apply(review, previous)); } },
      });
    } else {
      toast.success(t("moveSummary", { files: t("moveFiles", { count: result.moved.length }), links: t("moveLinks", { count: result.links }), notes: t("moveNotes", { count: result.notes }) }), {
        duration: 12000, action: result.undo.length ? { label: t("moveUndo"), onClick: () => undo(review, result) } : undefined,
      });
    }
  }

  return {
    rename: (source: string, target: string) =>
      void run(async () => apply(await reviewMove([source], target, "exact", entryRevision))),
    moveBatch: (entries: { path: string; isFolder: boolean }[], into: string) => {
      const destination = into.replace(/\/+$/, "");
      const sources: string[] = [];
      for (const entry of entries) {
        const path = entry.path.replace(/\/+$/, "");
        const slash = path.lastIndexOf("/");
        if ((slash < 0 ? "" : path.slice(0, slash)) === destination) continue;
        if (entry.isFolder && (path === destination || destination.startsWith(path + "/"))) {
          toast.warning(t("moveIntoSelf"));
          continue;
        }
        sources.push(entry.isFolder ? path + "/" : path);
      }
      if (!sources.length) return;
      void run(async () => apply(await reviewMove(sources, into, "into", entryRevision)));
    },
  };
}
