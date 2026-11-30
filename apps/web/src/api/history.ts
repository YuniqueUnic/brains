import { CopyHistory } from "../../../../sdk/planner";
import { api, type RevisionDto } from "./client";

export type HistoryCursor =
  | { kind: "current"; cursor: string }
  | { kind: "origin"; walk: CopyHistory };

interface HistoryResult {
  items: RevisionDto[];
  cursor: HistoryCursor | null;
  error?: string;
}

/** Follow only the parents of the pinned copy source. Its later edits belong to another branch. */
export async function followedHistory(
  path: string, cursor: HistoryCursor | null, signal: AbortSignal,
): Promise<HistoryResult> {
  const items: RevisionDto[] = [];
  let walk: CopyHistory;
  if (cursor?.kind === "origin") {
    // An aborted page can be retried from the last cursor the reader actually saw.
    walk = cursor.walk.fork();
  } else {
    const page = await api.history(path, cursor?.cursor, signal);
    items.push(...page.items);
    if (page.next_cursor) return { items, cursor: { kind: "current", cursor: page.next_cursor } };
    const root = items.at(-1);
    if (!root) return { items, cursor: null };
    walk = new CopyHistory(JSON.stringify(root));
  }
  for (;;) {
    const point: { path: string; revision: string } | null = JSON.parse(walk.next());
    if (!point) {
      walk.free();
      return { items, cursor: null };
    }
    const next: HistoryCursor = { kind: "origin", walk };
    if (items.length >= 20) return { items, cursor: next };
    let item: RevisionDto;
    try {
      item = await api.readRevisionMeta(point.path, point.revision, signal);
    } catch (error) {
      signal.throwIfAborted();
      return { items, cursor: next, error: String(error) };
    }
    signal.throwIfAborted();
    walk.accept(JSON.stringify(item));
    items.push(item);
  }
}
