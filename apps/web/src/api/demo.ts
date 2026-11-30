import { parseMarkdownDocument } from "../lib/document-metadata";
import { createMarkdownParser } from "../lib/markdown-parser";
import { demoResourceStatus, updateDemoResources } from "./demo-resources";
import { createDemoSession, endDemoSession, getDemoSession, rotateDemoToken } from "./demo-session";
import { resolveReference } from "../components/markdown/references";
import {
  ApiError,
  isTextMedia,
  type Entry,
  type FilePage,
  type HistoryPage,
  type LinkItem,
  type MutationResult,
  type Precondition,
  type RevisionDto,
  type SearchPage,
  type SessionInfo,
  type TransferResult,
} from "./client";

/** Page-local demo storage. Raw bytes are authoritative; refresh resets the files. */
interface DemoContent {
  bytes: Uint8Array<ArrayBuffer>;
  sha256: string;
  media_type: string;
  executable: boolean;
}

interface DemoRevision {
  revision: string;
  generation: number;
  parent: string | null;
  action: "put" | "trash" | "restore" | "copy";
  created_at: string;
  operation_id: string;
  copied_from?: RevisionDto["copied_from"];
  restores_revision?: string;
  content?: DemoContent;
}

interface DemoFile {
  revisions: DemoRevision[];
}

const SEEDS: { path: string; mediaType: string; text: string }[] = [
  {
    path: "notes/rust-ci-cache.md",
    mediaType: "text/markdown",
    text: `---\ntitle: "Rust CI 缓存策略"\ntags: [ci, cache]\n---\n\n# Rust CI 缓存策略\n\n用 **sccache** 复用增量编译产物，链接器换 mold。\n\n- 共享缓存卷指向固定目录\n- 命中率看 job summary\n\n详见 [[benchmark-notes]] 的分片对比。\n`,
  },
  {
    path: "notes/benchmark-notes.md",
    mediaType: "text/markdown",
    text: `---\ntitle: "Benchmark 记录"\ntags: [benchmark]\n---\n\n# Benchmark 记录\n\n对比 [[rust-ci-cache]] 两种链接器：\n\n| 链接器 | 冷构建 | 热构建 |\n|---|---|---|\n| ld | 212s | 41s |\n| mold | 198s | 12s |\n`,
  },
  {
    path: "notes/weekly/2026-W41.md",
    mediaType: "text/markdown",
    text: `---\ntitle: "周报 W41"\n---\n\n# 周报 W41\n\n调了 CI 的缓存策略，热构建 41s → 12s。\n`,
  },
  {
    path: "inbox/idea.md",
    mediaType: "text/markdown",
    text: `# 收件箱\n\n- 给 benchmark 脚本加火焰图\n- 试试 [[rust-ci-cache]] 里的方案在本机的表现\n`,
  },
];


const store = new Map<string, DemoFile>();
let revisionCounter = 0;

function nextRevision(): string {
  return (++revisionCounter).toString(16).padStart(32, "0");
}

function head(file: DemoFile): DemoRevision {
  return file.revisions[0];
}

function textOf(content?: DemoContent): string {
  return content && isTextMedia(content.media_type) ? new TextDecoder().decode(content.bytes) : "";
}

async function contentOf(body: string | ArrayBuffer, mediaType: string, executable = false): Promise<DemoContent> {
  const bytes = typeof body === "string" ? new TextEncoder().encode(body) : new Uint8Array(body).slice();
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return {
    bytes,
    sha256: Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, "0")).join(""),
    media_type: mediaType,
    executable,
  };
}

function headEntry(path: string, file: DemoFile): Entry {
  const top = head(file);
  return {
    path,
    revision: top.revision,
    generation: top.generation,
    state: top.action === "trash" ? "trashed" : "live",
    updated_at: top.created_at,
    size: top.content?.bytes.byteLength,
    sha256: top.content?.sha256,
    media_type: top.content?.media_type,
    kind: top.content && isTextMedia(top.content.media_type) ? "note" : "binary",
    title: parseMarkdownDocument(textOf(top.content)).metadata?.title,
  };
}

/** Call only after async work and preconditions: publishing a revision is synchronous. */
function commit(
  path: string, action: DemoRevision["action"], content?: DemoContent, operationId = nextRevision(),
  provenance?: Pick<RevisionDto, "copied_from" | "restores_revision">,
): MutationResult {
  const previous = store.get(path);
  const revision: DemoRevision = {
    revision: nextRevision(),
    generation: previous ? head(previous).generation + 1 : 1,
    parent: previous ? head(previous).revision : null,
    action,
    operation_id: operationId,
    ...provenance,
    created_at: new Date().toISOString(),
    content,
  };
  const file = { revisions: [revision, ...(previous?.revisions ?? [])] };
  store.set(path, file);
  return { ...headEntry(path, file), index_state: "ready", operation_id: operationId };
}

let ready: Promise<void[]> | undefined;

function initialize(): Promise<void[]> {
  return ready ??= Promise.all(SEEDS.map(async (item) => {
    const content = await contentOf(item.text, item.mediaType);
    commit(item.path, "put", content);
  }));
}

async function latency(): Promise<void> {
  await initialize();
  await new Promise((resolve) => window.setTimeout(resolve, 80));
}

function requireFile(path: string): DemoFile {
  const file = store.get(path);
  if (!file) throw new ApiError(404, "NOT_FOUND", `${path} 不存在`);
  return file;
}

function requireLive(path: string): DemoFile {
  const file = requireFile(path);
  if (head(file).action === "trash") throw new ApiError(410, "GONE", `${path} 已在回收站`);
  return file;
}

function checkRevision(file: DemoFile, expected: string): void {
  if (head(file).revision !== expected) {
    throw new ApiError(412, "REVISION_CONFLICT", "基线已过期", head(file).revision);
  }
}

async function putContent(path: string, body: string | ArrayBuffer, precondition: Precondition, mediaType: string, operationId?: string, executable = false): Promise<MutationResult> {
  await latency();
  const content = await contentOf(body, mediaType, executable);
  // Hashing may yield: inspect the current HEAD only after it completes.
  const existing = store.get(path);
  if (precondition.mode === "create") {
    if (existing) throw new ApiError(412, "ALREADY_EXISTS", `${path} 已存在`, head(existing).revision);
  } else {
    checkRevision(requireFile(path), precondition.baseRevision);
  }
  return commit(path, "put", content, operationId);
}

async function transfer(source: string, target: string, expected: string, action: "copy" | "move", operationId = nextRevision()): Promise<TransferResult> {
  await latency();
  const file = requireLive(source);
  checkRevision(file, expected);
  const existing = store.get(target);
  if (existing) {
    throw new ApiError(412, "REVISION_CONFLICT", `${target} 已存在`, head(existing).revision);
  }
  const copied = commit(target, "copy", head(file).content, operationId, { copied_from: { path: source, revision: expected } });
  const trashed = action === "move" ? commit(source, "trash", undefined, operationId) : undefined;
  return {
    copied: true, source_trashed: !!trashed, partial: false, operation_id: operationId,
    target_revision: copied.revision, source_revision: trashed?.revision ?? expected,
  };
}

function revisionDto(path: string, rev: DemoRevision): RevisionDto {
  const { content, ...meta } = rev;
  return {
    ...meta, path, actor: "demo", commit_state: "reachable",
    content: content && {
      size: content.bytes.byteLength, sha256: content.sha256,
      media_type: content.media_type, executable: content.executable,
    },
  };
}

export const demoApi = {
  async getCapabilities() {
    return { vault: "demo", limits: { max_text_bytes: Number.MAX_SAFE_INTEGER, max_attachment_bytes: Number.MAX_SAFE_INTEGER }, features: { remote_conversion: false, remote_url_import: false, resource_policy: true } };
  },
  async convertDocument(_path: string, _to?: string): Promise<never> {
    throw new ApiError(501, "CAPABILITY_UNSUPPORTED", "Cloud conversion is unavailable in the demo.");
  },
  async importUrl(_url: string, _path: string): Promise<never> {
    throw new ApiError(501, "CAPABILITY_UNSUPPORTED", "Cloud URL import is unavailable in the demo.");
  },
  resourceStatus: demoResourceStatus,
  updateResourceSettings: updateDemoResources,
  fileUrl(path: string): string {
    const url = new URL(window.location.href);
    url.search = "";
    url.hash = "";
    url.searchParams.set("file", path);
    return url.href;
  },
  async createSession(token: string): Promise<SessionInfo> {
    await latency();
    return createDemoSession(token);
  },
  async getSession(): Promise<SessionInfo> {
    await initialize();
    return getDemoSession();
  },
  async deleteSession(): Promise<void> {
    await latency();
    endDemoSession();
  },

  async rotateToken(current: string, replacement: string): Promise<void> {
    await latency();
    rotateDemoToken(current, replacement);
  },

  async revokeSessions(): Promise<void> {
    await latency();
    getDemoSession();
    endDemoSession();
  },
  async listFiles(query: {
    prefix?: string; cursor?: string | null; limit?: number; include_deleted?: boolean;
    source?: "store" | "index"; tags?: string[]; sort?: string;
  }): Promise<FilePage> {
    await latency();
    const prefix = query.prefix?.replace(/\/+$/, "") ?? "";
    const items = [...store].filter(([path, file]) => {
      if (head(file).action === "trash" && !query.include_deleted) return false;
      if (prefix && path !== prefix && !path.startsWith(prefix + "/")) return false;
      const tags = parseMarkdownDocument(textOf(head(file).content)).metadata?.tags ?? [];
      return query.tags?.every(tag => tags.includes(tag)) ?? true;
    }).map(([path, file]) => headEntry(path, file));
    items.sort((a, b) => a.path.localeCompare(b.path));
    const start = query.cursor ? items.findIndex(item => item.path === query.cursor) + 1 : 0;
    const page = items.slice(start, start + (query.limit ?? 500));
    return {
      items: page, next_cursor: start + page.length < items.length ? page.at(-1)?.path ?? null : null,
      source: query.source ?? "store", consistency: "per_file",
    };
  },
  async readRaw(path: string, signal?: AbortSignal): Promise<{ bytes: Uint8Array; etag: string; mediaType: string }> {
    signal?.throwIfAborted();
    await latency();
    signal?.throwIfAborted();
    const top = head(requireLive(path));
    return { bytes: top.content!.bytes.slice(), etag: top.revision, mediaType: top.content!.media_type };
  },
  async readText(path: string): Promise<{ text: string; etag: string }> {
    const { bytes, etag, mediaType } = await this.readRaw(path);
    if (!isTextMedia(mediaType)) throw new ApiError(415, "UNSUPPORTED_MEDIA_TYPE", "The file is not text");
    return { text: new TextDecoder("utf-8", { fatal: true }).decode(bytes), etag };
  },
  async readMeta(path: string, signal?: AbortSignal): Promise<Entry> {
    await latency();
    signal?.throwIfAborted();
    return headEntry(path, requireLive(path));
  },
  async saveText(path: string, body: string, precondition: Precondition, operationId?: string, mediaType = "text/markdown; charset=utf-8", executable = false): Promise<MutationResult> {
    return putContent(path, body, precondition, mediaType, operationId, executable);
  },
  async saveBinary(path: string, body: ArrayBuffer, precondition: Precondition, mediaType: string, operationId?: string): Promise<MutationResult> {
    return putContent(path, body, precondition, mediaType, operationId);
  },
  async trash(path: string, baseRevision: string, operationId?: string): Promise<MutationResult> {
    await latency();
    checkRevision(requireLive(path), baseRevision);
    return commit(path, "trash", undefined, operationId);
  },
  async purge(path: string, baseRevision: string): Promise<{ path: string; purged: boolean; index_state: string; operation_id: string }> {
    await latency();
    const file = requireFile(path);
    if (head(file).action !== "trash") throw new ApiError(409, "PURGE_REQUIRES_TRASHED", `${path} 仍是 live 状态,先移入回收站`);
    checkRevision(file, baseRevision);
    store.delete(path);
    return { path, purged: true, index_state: "ready", operation_id: nextRevision() };
  },
  async history(path: string, cursor?: string | null, signal?: AbortSignal, limit = 20): Promise<HistoryPage> {
    await latency();
    signal?.throwIfAborted();
    const file = requireFile(path);
    const start = cursor ? file.revisions.findIndex(rev => rev.revision === cursor) : 0;
    if (start < 0) throw new ApiError(400, "INVALID_CURSOR", "Unknown revision cursor");
    return {
      items: file.revisions.slice(start, start + limit).map(rev => revisionDto(path, rev)),
      anchor_revision: head(file).revision, next_cursor: file.revisions[start + limit]?.revision ?? null,
    };
  },
  async readRevisionMeta(path: string, revision: string, signal?: AbortSignal): Promise<RevisionDto> {
    await latency();
    signal?.throwIfAborted();
    const found = requireFile(path).revisions.find(rev => rev.revision === revision);
    if (!found) throw new ApiError(404, "NOT_FOUND", "Unknown revision");
    return revisionDto(path, found);
  },
  async readRevisionText(path: string, revision: string): Promise<string> {
    return new TextDecoder().decode(await this.readRevisionRaw(path, revision));
  },
  async readRevisionRaw(path: string, revision: string): Promise<Uint8Array> {
    await latency();
    const found = requireFile(path).revisions.find(rev => rev.revision === revision);
    if (!found) throw new ApiError(404, "NOT_FOUND", "版本不存在");
    if (!found.content) throw new ApiError(410, "GONE", "该版本没有内容");
    return found.content.bytes.slice();
  },
  async restore(path: string, revision: string, baseRevision: string, operationId?: string): Promise<MutationResult> {
    await latency();
    const file = requireFile(path);
    checkRevision(file, baseRevision);
    const source = file.revisions.find(rev => rev.revision === revision);
    if (!source?.content) throw new ApiError(400, "INVALID_ARGUMENT", "该版本没有内容");
    return commit(path, "restore", source.content, operationId, { restores_revision: revision });
  },
  async search(query: { q: string; tags?: string[]; mode: "literal" | "fts" | "hybrid"; prefix?: string; cursor?: string | null; status?: string; type?: string; trust?: string; stale?: boolean }): Promise<SearchPage> {
    await latency();
    const q = query.q.trim();
    const items: SearchPage["items"] = [];
    for (const [path, file] of store) {
      if (head(file).action === "trash" || !path.startsWith(query.prefix ?? "")) continue;
      const text = textOf(head(file).content);
      const metadata = parseMarkdownDocument(text).metadata;
      if (query.tags?.some(tag => !metadata?.tags.includes(tag))) continue;
      const haystack = `${path}\n${metadata?.title ?? ""}\n${text}`;
      const hit = query.mode === "literal" ? haystack.includes(q)
        : q.split(/\s+/).filter(Boolean).every(token => haystack.toLowerCase().includes(token.toLowerCase()));
      if (q && hit) {
        const index = Math.max(0, text.toLowerCase().indexOf(q.toLowerCase()));
        const start = Math.max(0, index - 30);
        items.push({ path, indexed_revision: head(file).revision,
          snippet: `${start > 0 ? "…" : ""}${text.slice(start, index + q.length + 60)}` });
      }
    }
    return { items, next_cursor: null, complete: true, scanned: store.size, index_state: "available" };
  },
  async links(path: string, direction: "outbound" | "backlinks"): Promise<{ items: LinkItem[] }> {
    await latency();
    const live = [...store].filter(([, file]) => head(file).action !== "trash");
    const files = live.map(([path]) => ({ path }));
    const items: LinkItem[] = [];
    for (const [source, file] of live) {
      const doc = parseMarkdownDocument(textOf(head(file).content));
      const parser = createMarkdownParser();
      const targets = new Set(doc.metadata?.links.map(link => link.target) ?? []);
      parser.walkTokens(parser.lexer(doc.body), (token) => {
        if (token.type === "link" || token.type === "image") targets.add(token.href);
      });
      const resolved = new Set<string>();
      for (const target of targets) {
        const ref = resolveReference(target, files, source);
        if (ref.kind !== "vault" || resolved.has(ref.path)) continue;
        resolved.add(ref.path);
        if ((direction === "outbound" && source === path) || (direction === "backlinks" && ref.path === path)) {
          items.push({ source, target: ref.path, kind: "wiki", source_revision: head(file).revision });
        }
      }
    }
    return { items };
  },
  async copy(source: string, target: string, expectedSourceRevision: string): Promise<TransferResult> {
    return transfer(source, target, expectedSourceRevision, "copy");
  },
  async move(source: string, target: string, expectedSourceRevision: string, operationId?: string): Promise<TransferResult> {
    return transfer(source, target, expectedSourceRevision, "move", operationId);
  },
};
