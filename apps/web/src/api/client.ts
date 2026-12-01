import { demoApi } from "./demo";
import type { brains } from "../../../../sdk/typescript/brains";
import { API_VERSION, API_VERSION_HEADER } from "../../../../sdk/typescript/api-version";

/**
 * HTTP transport for the web app (design §22.4): one module owns URLs,
 * conditional headers, CSRF and error parsing. Every mutation carries an
 * explicit revision precondition; nothing reads-and-overwrites silently.
 */

export type Precondition =
  { mode: "create" } | { mode: "update"; baseRevision: string };

export interface FileSnapshot {
  bytes: Uint8Array;
  etag: string;
  mediaType: string;
}

export interface Entry {
  path: string;
  revision: string;
  generation: number;
  state: "live" | "trashed";
  updated_at?: string;
  size?: number;
  sha256?: string;
  media_type?: string;
  kind?: "note" | "text" | "script" | "binary";
  title?: string;
  /** Lifecycle/trust projection (issue #13); present on index-source and
   *  metadata reads, absent on store listings. */
  meta?: NoteMeta;
}

/** Parsed frontmatter plus the derived trust tier; informational only. */
export interface NoteMeta {
  type?: string;
  description?: string;
  status: "draft" | "stable" | "deprecated";
  trust: "unverified" | "machine-confirmed" | "human-reviewed";
  stale_after?: string;
  generated?: { by: string; at?: string };
  verified: { by: string; at?: string }[];
  sources: {
    id: string;
    resource?: string;
    title?: string;
    last_modified?: string;
  }[];
}

export interface MutationResult extends Entry {
  index_state: "ready" | "pending" | "disabled";
  operation_id: string;
}

export interface FilePage {
  items: Entry[];
  next_cursor: string | null;
  source: "store" | "index";
  consistency: "per_file";
}

export interface RevisionDto {
  revision: string;
  path: string;
  generation: number;
  parent: string | null;
  action: "put" | "trash" | "restore" | "copy";
  actor?: string;
  created_at: string;
  content?: {
    size: number;
    sha256: string;
    media_type: string;
    executable: boolean;
  };
  operation_id?: string;
  copied_from?: { path: string; revision: string };
  restores_revision?: string;
  commit_state?: "reachable" | "unknown";
}

export interface HistoryPage {
  items: RevisionDto[];
  anchor_revision: string;
  next_cursor: string | null;
}

export interface SearchHit {
  path: string;
  indexed_revision: string;
  snippet: string;
  /** Hybrid mode only: which retrievers matched, with the rank in each. */
  retrieved_by?: { retriever: string; rank: number }[];
}

export interface SearchPage {
  items: SearchHit[];
  next_cursor: string | null;
  complete: boolean;
  scanned: number;
  index_state: "available" | "building";
  /** Hybrid mode only: retrievers that did not contribute and why. */
  unavailable?: string[];
}

export interface TransferResult {
  copied: boolean;
  source_trashed: boolean;
  partial: boolean;
  operation_id: string;
  target_revision?: string;
  source_revision?: string;
  error?: { code: string; message: string; current_revision?: string };
}

export interface LinkItem {
  source: string;
  target: string;
  kind: string;
  source_revision?: string;
}

export interface SessionInfo {
  actor: string;
  scopes: string[];
  expires_at?: string;
  csrf_token?: string;
}

export class ApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly currentRevision?: string;
  constructor(
    status: number,
    code: string,
    message: string,
    currentRevision?: string,
  ) {
    super(message);
    this.status = status;
    this.code = code;
    this.currentRevision = currentRevision;
  }
}

export function randomOperationId(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

let csrfToken: string | null = null;

export function setCsrfToken(token: string | null): void {
  csrfToken = token;
}

function fetchApi(path: string, init: RequestInit = {}): Promise<Response> {
  const headers = new Headers(init.headers);
  headers.set(API_VERSION_HEADER, API_VERSION);
  const method = (init.method ?? "GET").toUpperCase();
  if (csrfToken && method !== "GET" && method !== "HEAD") {
    headers.set("X-CSRF-Token", csrfToken);
  }
  return fetch(`/api/v1${path}`, {
    ...init,
    headers,
    credentials: "same-origin",
  });
}

async function request<T>(path: string, init: RequestInit): Promise<T> {
  const response = await fetchApi(path, init);
  if (response.status === 204) return undefined as T;
  const text = await response.text();
  let body: unknown = undefined;
  try {
    body = text ? JSON.parse(text) : undefined;
  } catch {
    body = undefined;
  }
  if (!response.ok) {
    const detail = (
      body as {
        error?: { code?: string; message?: string; current_revision?: string };
      }
    )?.error;
    throw new ApiError(
      response.status,
      detail?.code ?? "UNKNOWN",
      detail?.message ?? `HTTP ${response.status}`,
      detail?.current_revision,
    );
  }
  return body as T;
}

/**
 * Extension → media type, mirroring the server's authority map (domain
 * kind.rs media_type_for). The store listing carries no media_type, so the
 * client derives the same value the server would serve the file with.
 */
export function mediaTypeForPath(path: string): string {
  const name = path.split("/").pop() ?? path;
  const dot = name.lastIndexOf(".");
  const ext = dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
  switch (ext) {
    case "md":
    case "markdown":
      return "text/markdown";
    case "txt":
    case "ini":
      return "text/plain";
    case "csv":
      return "text/csv";
    case "tsv":
      return "text/tab-separated-values";
    case "json":
      return "application/json";
    case "yaml":
    case "yml":
      return "application/yaml";
    case "toml":
      return "application/toml";
    case "html":
    case "htm":
      return "text/html";
    case "svg":
      return "image/svg+xml";
    case "png":
      return "image/png";
    case "jpg":
    case "jpeg":
      return "image/jpeg";
    case "gif":
      return "image/gif";
    case "webp":
      return "image/webp";
    case "pdf":
      return "application/pdf";
    case "sh":
    case "bash":
      return "text/x-shellscript";
    case "py":
      return "text/x-python";
    case "rs":
      return "text/x-rust";
    case "js":
    case "mjs":
    case "cjs":
      return "text/javascript";
    case "ts":
    case "tsx":
      return "text/typescript";
    case "rb":
      return "text/x-ruby";
    case "pl":
      return "text/x-perl";
    case "lua":
      return "text/x-lua";
    default:
      return "application/octet-stream";
  }
}

export function isTextMedia(mediaType?: string): boolean {
  const base = mediaType?.split(";")[0]?.trim() ?? "";
  return (
    base.startsWith("text/") ||
    base === "application/json" ||
    base === "application/yaml" ||
    base === "application/toml"
  );
}

const httpApi = {
  getCapabilities(): Promise<Pick<brains.Capabilities, "features" | "vault" | "limits">> {
    return request("/capabilities", {});
  },
  convertDocument(path: string, to?: string): Promise<brains.ConversionResult> {
    return request("/files/convert", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ path, to }),
    });
  },
  importUrl(url: string, path: string): Promise<brains.UrlImportResult> {
    return request("/files/import/url", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ url, path }),
    });
  },
  resourceStatus(): Promise<brains.ResourceReport> {
    return request("/resources", {});
  },
  updateResourceSettings(
    input: brains.ResourceSettingsInput,
  ): Promise<brains.ResourceReport> {
    return request("/resources/settings", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(input),
    });
  },
  fileUrl(path: string): string {
    const url = new URL("/api/v1/file", window.location.origin);
    url.searchParams.set("path", path);
    return url.href;
  },
  async createSession(token: string): Promise<SessionInfo> {
    const session = await request<SessionInfo>("/session", {
      method: "POST",
      headers: { Authorization: `Bearer ${token}` },
    });
    setCsrfToken(session.csrf_token ?? null);
    return session;
  },

  async getSession(): Promise<SessionInfo> {
    const session = await request<SessionInfo>("/session", {});
    setCsrfToken(session.csrf_token ?? null);
    return session;
  },

  async deleteSession(): Promise<void> {
    await request<{ ok: true }>("/session", { method: "DELETE" });
    setCsrfToken(null);
  },

  async rotateToken(currentToken: string, replacementToken: string): Promise<void> {
    await request<{ ok: true }>("/token/rotate", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ current_token: currentToken, replacement_token: replacementToken } satisfies brains.TokenRotationInput),
    });
    setCsrfToken(null);
  },

  async revokeSessions(): Promise<void> {
    await request<{ ok: true }>("/session/revoke", { method: "POST" });
    setCsrfToken(null);
  },

  async listFiles(query: {
    prefix?: string;
    cursor?: string | null;
    limit?: number;
    include_deleted?: boolean;
    source?: "store" | "index";
    tags?: string[];
    sort?: string;
    status?: string;
    type?: string;
    trust?: string;
    stale?: boolean;
  }): Promise<FilePage> {
    return request<FilePage>("/files/query", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(query),
    });
  },

  async readRaw(path: string, signal?: AbortSignal): Promise<FileSnapshot> {
    const response = await fetchApi(`/file?path=${encodeURIComponent(path)}`, { signal });
    if (!response.ok) throw await errorFrom(response);
    const etag = response.headers.get("ETag") ?? "";
    const mediaType = response.headers.get("X-Brain-Media-Type") ?? "application/octet-stream";
    return {
      bytes: new Uint8Array(await response.arrayBuffer()),
      etag: etag.replace(/"/g, ""),
      mediaType,
    };
  },

  async readText(path: string): Promise<{ text: string; etag: string }> {
    const { bytes, etag, mediaType } = await this.readRaw(path);
    if (!isTextMedia(mediaType)) throw new ApiError(415, "UNSUPPORTED_MEDIA_TYPE", "The file is not text");
    return { text: new TextDecoder("utf-8", { fatal: true }).decode(bytes), etag };
  },

  async readMeta(path: string, signal?: AbortSignal): Promise<Entry> {
    return request<Entry>(
      `/file?path=${encodeURIComponent(path)}&format=meta`,
      { signal },
    );
  },

  /**
   * The single save path (design §13.2): one save in flight, explicit
   * precondition, operation id kept for lost-response forensics.
   */
  async saveText(
    path: string,
    body: string,
    precondition: Precondition,
    operationId: string = randomOperationId(),
    mediaType = "text/markdown; charset=utf-8",
    executable?: boolean,
  ): Promise<MutationResult> {
    const headers: Record<string, string> = {
      "Content-Type": mediaType,
      "X-Operation-ID": operationId,
    };
    if (executable !== undefined) headers["X-Executable"] = String(executable);
    if (precondition.mode === "create") {
      headers["If-None-Match"] = "*";
    } else {
      headers["If-Match"] = `"${precondition.baseRevision}"`;
    }
    return request<MutationResult>(`/file?path=${encodeURIComponent(path)}`, {
      method: "PUT",
      headers,
      body,
    });
  },

  async saveBinary(
    path: string,
    body: ArrayBuffer,
    precondition: Precondition,
    mediaType: string,
    operationId: string = randomOperationId(),
  ): Promise<MutationResult> {
    const digest = await sha256Hex(body);
    const headers: Record<string, string> = {
      "Content-Type": mediaType,
      "X-Content-SHA256": digest,
      "X-Operation-ID": operationId,
    };
    if (precondition.mode === "create") headers["If-None-Match"] = "*";
    else headers["If-Match"] = `"${precondition.baseRevision}"`;
    return request<MutationResult>(`/file?path=${encodeURIComponent(path)}`, {
      method: "PUT",
      headers,
      body,
    });
  },

  async trash(
    path: string,
    baseRevision: string,
    operationId: string = randomOperationId(),
  ): Promise<MutationResult> {
    return request<MutationResult>(`/file?path=${encodeURIComponent(path)}`, {
      method: "DELETE",
      headers: {
        "If-Match": `"${baseRevision}"`,
        "X-Operation-ID": operationId,
      },
    });
  },

  /** Permanent delete of a TOMBSTONED path (If-Match = tombstone revision).
   * 409 PURGE_REQUIRES_TRASHED when the path is still live. */
  async purge(
    path: string,
    baseRevision: string,
    operationId: string = randomOperationId(),
  ): Promise<{
    path: string;
    purged: boolean;
    index_state: string;
    operation_id: string;
  }> {
    return request(`/trash?path=${encodeURIComponent(path)}`, {
      method: "DELETE",
      headers: {
        "If-Match": `"${baseRevision}"`,
        "X-Operation-ID": operationId,
      },
    });
  },

  async history(path: string, cursor?: string | null, signal?: AbortSignal, limit = 20): Promise<HistoryPage> {
    const params = new URLSearchParams({ path, limit: String(limit) });
    if (cursor) params.set("cursor", cursor);
    return request<HistoryPage>(`/revisions?${params}`, { signal });
  },

  async readRevisionMeta(path: string, revision: string, signal?: AbortSignal): Promise<RevisionDto> {
    const params = new URLSearchParams({ path, revision, format: "meta" });
    return request<RevisionDto>(`/revision?${params}`, { signal });
  },

  async readRevisionText(path: string, revision: string): Promise<string> {
    const bytes = await this.readRevisionRaw(path, revision);
    return new TextDecoder().decode(bytes);
  },

  async readRevisionRaw(path: string, revision: string): Promise<Uint8Array> {
    const response = await fetchApi(`/revision?path=${encodeURIComponent(path)}&revision=${revision}`);
    if (!response.ok) throw await errorFrom(response);
    return new Uint8Array(await response.arrayBuffer());
  },

  async restore(
    path: string,
    revision: string,
    baseRevision: string,
    operationId: string = randomOperationId(),
  ): Promise<MutationResult> {
    return request<MutationResult>("/restore", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "If-Match": `"${baseRevision}"`,
        "X-Operation-ID": operationId,
      },
      body: JSON.stringify({ path, revision }),
    });
  },

  async search(query: {
    q: string;
    tags?: string[];
    mode: "literal" | "fts" | "hybrid";
    prefix?: string;
    cursor?: string | null;
    status?: string;
    type?: string;
    trust?: string;
    stale?: boolean;
  }): Promise<SearchPage> {
    return request<SearchPage>("/search", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(query),
    });
  },

  async links(
    path: string,
    direction: "outbound" | "backlinks", cursor?: string | null,
  ): Promise<{ items: LinkItem[]; next_cursor?: string | null }> {
    return request(
      `/links?path=${encodeURIComponent(path)}&direction=${direction}${cursor ? "&cursor=" + encodeURIComponent(cursor) : ""}`,
      {},
    );
  },

  /** Server-side copy (duplicate): the source keeps its revision. */
  async copy(
    source: string,
    target: string,
    expectedSourceRevision: string,
  ): Promise<TransferResult> {
    return request<TransferResult>("/copy", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        source,
        target,
        expected_source_revision: expectedSourceRevision,
        operation_id: randomOperationId(),
      }),
    });
  },

  /** Server-side move — rename is a move whose target path differs. */
  async move(
    source: string,
    target: string,
    expectedSourceRevision: string,
    operationId = randomOperationId(),
  ): Promise<TransferResult> {
    return request<TransferResult>("/move", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        source,
        target,
        expected_source_revision: expectedSourceRevision,
        operation_id: operationId,
      }),
    });
  },
};

async function errorFrom(response: Response): Promise<ApiError> {
  let detail: { code?: string; message?: string; current_revision?: string } =
    {};
  try {
    detail = (await response.json())?.error ?? {};
  } catch {
    /* non-JSON error body */
  }
  return new ApiError(
    response.status,
    detail.code ?? "UNKNOWN",
    detail.message ?? `HTTP ${response.status}`,
    detail.current_revision,
  );
}

/**
 * The app talks to this one object. When built for the GitHub Pages demo
 * (VITE_DEMO_MODE=1) it uses page-local files; otherwise it uses HTTP.
 */
export const IS_DEMO = import.meta.env.VITE_DEMO_MODE === "1";

export const api: typeof httpApi = IS_DEMO ? demoApi : httpApi;

async function sha256Hex(buffer: ArrayBuffer): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", buffer);
  return Array.from(new Uint8Array(digest), (b) =>
    b.toString(16).padStart(2, "0"),
  ).join("");
}
