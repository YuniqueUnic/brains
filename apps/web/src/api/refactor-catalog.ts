import { candidateQueries, type FileMove, type Snapshot } from "../../../../sdk/planner";
import { api, ApiError, type Entry } from "./client";

const utf8 = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

export async function entries(source: "store" | "index"): Promise<Entry[]> {
  const result: Entry[] = [];
  let cursor: string | null = null;
  do {
    const page = await api.listFiles({ source, include_deleted: source === "store", limit: 100, cursor });
    if (page.source !== source) throw new Error(`Expected a ${source} file listing`);
    result.push(...page.items);
    cursor = page.next_cursor;
  } while (cursor);
  return result;
}

export function skeleton(e: Entry): Snapshot {
  return { path: e.path, revision: e.revision, content: { kind: e.state === "trashed" ? "trashed" : "file" } };
}

async function indexedCandidates(store: Entry[], targets: string[], mentions: string[], maxBytes: number): Promise<Set<string> | null> {
  const indexed = async () => new Map((await entries("index")).map(e => [e.path, e]));
  const before = await indexed();
  const result = new Set(targets);
  const queries = candidateQueries(targets, mentions);
  for (const path of queries.backlinks) {
    let cursor: string | null = null;
    do {
      const page = await api.links(path, "backlinks", cursor);
      for (const link of page.items) result.add(link.source);
      cursor = page.next_cursor ?? null;
    } while (cursor);
  }
  for (const q of queries.literals) {
    let cursor: string | null = null;
    do {
      const page = await api.search({ q, mode: "literal", cursor });
      if (page.index_state !== "available" || (!page.next_cursor && !page.complete)) return null;
      for (const hit of page.items) result.add(hit.path);
      cursor = page.next_cursor;
    } while (cursor);
  }
  const after = await indexed();
  for (const e of store) {
    const covered = (row?: Entry) => row?.revision === e.revision && row.kind === "note" && row.size !== undefined && row.size <= maxBytes;
    if (!covered(before.get(e.path)) || !covered(after.get(e.path))) result.add(e.path);
  }
  return result;
}

/** Keep every path for resolution, but fetch only immutable candidate note bodies. */
export async function inventory(
  store: Entry[], moves: FileMove[], mentions: string[], maxBytes: number, existing?: Map<string, Snapshot>,
): Promise<Map<string, Snapshot>> {
  const targets = moves.flatMap(m => [m.source, m.target]);
  const result = new Map(store.map(e => [e.path, skeleton(e)]));
  // Review selected candidates for these move endpoints in both directions. Reuse immutable
  // revisions and read every changed note directly when only a few revisions have changed.
  const pending = store.filter(e => {
    if (e.state !== "live" || !/\.(?:md|markdown)$/i.test(e.path)) return false;
    const prior = existing?.get(e.path);
    if (prior?.revision !== e.revision) return true;
    result.set(e.path, prior);
    return false;
  });
  let candidates: Set<string> | null = null;
  if (pending.length > 8) {
    try {
      candidates = await indexedCandidates(pending, targets, mentions, maxBytes);
    } catch (error) {
      if (!(error instanceof TypeError || (error instanceof ApiError && (error.status === 403 || error.status >= 500)))) throw error;
    }
  }
  const notes = candidates ? pending.filter(e => candidates.has(e.path)) : pending;
  for (let i = 0; i < notes.length; i += 6) {
    await Promise.all(notes.slice(i, i + 6).map(async e => {
      const raw = await api.readRevisionRaw(e.path, e.revision);
      try {
        result.set(e.path, { path: e.path, revision: e.revision, content: { kind: "markdown", text: utf8.decode(raw) } });
      } catch (error) {
        if (!(error instanceof TypeError)) throw error; // A binary attachment may have a Markdown suffix.
      }
    }));
  }
  return result;
}
