import { api, type RevisionDto } from "./client";

export type HistoryCursor =
  | { kind: "current"; cursor: string }
  | { kind: "origin"; path: string; revision: string; visited: Set<string> };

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
  let origin: RevisionDto["copied_from"];
  let visited: Set<string>;
  if (cursor?.kind === "origin") {
    origin = cursor;
    visited = new Set(cursor.visited);
  } else {
    const page = await api.history(path, cursor?.cursor, signal);
    items.push(...page.items);
    if (page.next_cursor) return { items, cursor: { kind: "current", cursor: page.next_cursor } };
    const oldest = items.at(-1);
    origin = oldest?.parent ? undefined : oldest?.copied_from;
    visited = new Set();
  }
  while (origin) {
    const { path: oldPath, revision } = origin;
    const next: HistoryCursor = { kind: "origin", path: oldPath, revision, visited };
    if (items.length === 20) return { items, cursor: next };
    const key = JSON.stringify([oldPath, revision]);
    if (visited.has(key)) throw new Error("Cyclic copy provenance");
    let item: RevisionDto;
    try {
      item = await api.readRevisionMeta(oldPath, revision, signal);
    } catch (error) {
      signal.throwIfAborted();
      return { items, cursor: next, error: String(error) };
    }
    visited.add(key);
    items.push(item);
    origin = item.parent ? { path: item.path, revision: item.parent } : item.copied_from;
  }
  return { items, cursor: null };
}
