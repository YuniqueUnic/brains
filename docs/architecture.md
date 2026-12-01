# Architecture

This document describes Brains as implemented in this repository: the crate
graph, the storage format, the commit protocol, the auth model, standalone access, and the two server
runtimes. For operational procedures (run, back up, rebuild the
index), see [runbook.md](runbook.md). For a machine-readable API contract,
see [../api/brains.idl](../api/brains.idl) and
[../sdk/openapi/brains-openapi.json](../sdk/openapi/brains-openapi.json).

## Design invariants

1. **Immutable history.** Blobs and revisions are content-addressed and never
   modified after write. "Undo" means restoring an old revision as a new one;
   generations only move forward.
2. **One atomic commit point per path.** The per-path HEAD record is swapped
   with a compare-and-swap (CAS). Two writers on the same base: exactly one
   `200`, the loser gets `412` with the current revision.
3. **Delete is a tombstone.** Trashing writes a new revision that marks the
   path deleted; nothing is destroyed. Restore reads back through history.
4. **The directory layout is the backup.** Copying the vault directory is a
   complete raw backup. Indexes (Turso/D1) are rebuildable projections.
5. **Honest degradation.** A missing or stale index answers `building`/`503`
   instead of faking complete results; listings report truncation.

## Crate graph

Dependencies point toward the domain core; nothing in `domain` knows about
HTTP, filesystems, SQLite, or Cloudflare.

```
domain ← format ← ports ← application ← api-http ← apps/server (native)
                              ↑              ↖ apps/worker (cloudflare)
            adapter-fs ───────┤
            adapter-turso ───┤        client ← apps/cli (bsx)
            adapter-r2 ───────┤
            adapter-d1 ───────┘        sdk/rust (generated, external consumers)

api-types: HTTP DTOs shared by api-http and client
```

| Crate | Responsibility |
|---|---|
| `brains-domain` | Vault paths, HEAD/revision records, scopes and principals, limits, signed cursors, error taxonomy |
| `brains-format` | Frontmatter + markdown parsing, title extraction, `[[link]]` extraction |
| `brains-ports` | Storage traits (`HeadStore`, `RevisionStore`, `BlobStore`, `IndexStore`) declared as `-> impl Future + Send` (RPITIT) |
| `brains-application` | The single commit protocol, queries, search, links, reindex, patch, copy/move, first-boot template seeding |
| `brains-adapter-fs` | Native storage: one JSON file per HEAD/revision, content-addressed blobs with hardlink dedup, path locks |
| `brains-adapter-turso` | Native Turso index (optional Tantivy FTS + literal windows) |
| `brains-adapter-r2` | Cloudflare R2 storage: ETag as CAS token, create-only via `If-None-Match: *` |
| `brains-adapter-d1` | Cloudflare D1 index; shared projection and literal query, SQLite FTS5 schema |
| `brains-api-types` | Transport DTOs (snake_case JSON), the HTTP surface shapes |
| `brains-api-http` | The shared axum layer: routing, auth middleware, preconditions, ETag helpers, error mapping. Both runtimes serve this one router |
| `brains-local` | Native FS/Turso assembly for server and standalone CLI; no HTTP, auth or background runtime |
| `brains-client` | Library interface; HTTP and direct local adapters; shared archive, sync and export |
| `brains-server` | Native binary: config, listener, SPA hosting, first-boot seeding |
| `brains-worker` | Cloudflare Worker binary: per-request bindings (R2/D1/env secrets), Static Assets for the SPA |
| `brains-cli` | The `bsx` command line client |
| `brains-sdk` | Generated Rust client SDK (from the IDL, for external consumers) |

## Standalone and remote access

CLI commands depend on `Library`, implemented by `LocalClient` and `BrainClient`.
LocalClient calls application services through `brains-local` native assembly;
BrainClient uses HTTP. FileEndpoint and ArchiveEndpoint keep one implementation
of import/export/sync for both modes. Application owns query normalization and
write rules; HTTP owns authentication and wire conversion.

A native data directory has one process owner. FsStore clones retain the OS lock
for the lifetime of all adapters; Vault closes its index before releasing these
handles. A server holds ownership while running; use its remote profile during
that time. Different directories can collaborate through existing sync/archive.
Each vault owns its Turso index. A missing index is built from all authoritative
HEADs into a temporary DB, checkpointed and closed with error checks, then renamed.
No legacy root index is read. This does not provide a transaction across HEAD and
index or serialize concurrent requests inside one server.

## Storage layout

Native format v2 maps exact UTF-8 identities to lowercase SHA-256 filenames. A cold copy preserves this layout for a native restore.

```
<data-dir>/
  vaults/<vault>/
    format.json            # {"format": "brains", "format_version": 2, "vault": "..."}
    heads/<sha256(path)>.json       # one mutable HEAD per exact logical path
    revisions/<hex>.json   # immutable revision metadata (parent chain)
    blobs/<sha256(content-key)>    # immutable bytes for the original revision key
    locks/<sha256(path)>.lock      # per-path exclusive lock
    index.turso-fts.db*              # per-vault rebuildable Turso index
  .brains.lock             # directory ownership for CLI/server
  auth.json  secret.key    # token registry / session signing key
```

Cloudflare retains the original R2 object keys and stores its index in D1. Use a complete history archive to transfer between runtimes. For native v1 data, stop writers and run `bsx store migrate --from OLD --to NEW` before switching your data directory.
The HEAD record carries `revision`, `generation`, and `state`
(`live`/`trashed`); it is the single serialization point for writers.

## Commit protocol

Every mutation flows through one protocol in `brains-application`:

1. **Validate**: scope check (`Principal` scopes vs path), text decode check,
   size limits.
2. **Write blob** (content-addressed, create-only).
3. **Write revision record** (parent = previous HEAD revision, action =
   `put`/`trash`/`restore`/`copy`/`patch`).
4. **Swap HEAD with CAS**: native uses a file lock + compare; R2 uses ETag
   conditional puts. Losers surface as `412 REVISION_CONFLICT` with the
   current revision.
5. **Project to index** (best effort): upsert searchable rows or delete them
   for tombstones. Index state (`ready`/`building`) is reported with every
   mutation. `X-Operation-ID` is recorded on the revision for tracing. The server does not deduplicate writes by operation ID. Sync retries the original revision precondition. If the response was lost, the client checks the published HEAD, its operation ID, immutable parent and intended content or action before accepting the write. A permanent purge deliberately erases the path’s incarnation; coordinate purges with active synchronization.

Reads never touch locks: `GET` returns HEAD + revision content with a strong
ETag (`"revision-hex"`); conditional `GET` honors `If-None-Match` with a weak
comparison and answers `304`.

Sync checkpoints each completed path. A failed request can leave a blob or immutable revision before the conditional HEAD update, or a new HEAD before lexical indexing or the local checkpoint. Content, media type and executable mode are published together in one revision. Trash publishes a tombstone. Restoring a trashed file before writing different content can involve two revisions. A rerun compares both HEADs with the last checkpoint, adopts verified matching outcomes, and repairs pending lexical rows through administrator reindex pages when needed. Concurrent conflicting changes remain visible. A plain 1102, transient rate limit or unavailable gateway retries the failing operation with exponential backoff and jitter. Each step has a 30-second retry budget and at most six attempts. Generated backoff is capped at 14 seconds. HTTP Retry-After seconds and dates set a minimum delay. If that delay exceeds the remaining budget the client returns immediately. When those attempts are exhausted, the CLI exits with code 6 and reports the path to resume.

## Index as a projection

The index (Turso locally, D1 on Cloudflare) holds searchable projections:
entry metadata, FTS tokens, tag/title frontmatter, and wiki-links. It can be
deleted and rebuilt at any time (`POST /maintenance/reindex` or
`bsx reindex --all-pages`) from authoritative storage. Literal search uses
bounded scan windows and never reports `complete` falsely.

## Auth model

- **Tokens**: the root token registers into `auth.json` (native) or
  `TOKEN_REGISTRY_JSON` (cloud, sha256-hashed). Scopes are path prefixes:
  `read:/`, `write:/`, `admin:/`.
- **Sessions**: the web UI exchanges a token for an HMAC-signed cookie
  (`brains_session`, HttpOnly, SameSite=Lax) plus a CSRF token; cookie-driven
  mutations require the CSRF header and an allowed Origin.
- **API clients**: `Authorization: Bearer <token>` on every call.

## API contract

The wire contract lives in [api/brains.idl](../api/brains.idl). `scripts/install-xidlc.sh` installs the compiler version pinned by `xidl-rust-axum` in the workspace Cargo manifest. Set `XIDLC` to that binary and run `scripts/gen-api.sh` to regenerate the following artifacts.

- `crates/api-http/src/contract` holds the axum server route table, request extraction and response serialization used by the native server and Worker.
- `sdk/openapi/brains-openapi.json` describes the API in OpenAPI 3.1.
- `sdk/rust` provides the Rust client crate (`brains-sdk`).
- `sdk/typescript` provides the TypeScript client and types. The HTTP SDK acceptance fixture pins the client and codec from the public npm registry.

The IDL declares conditional GET responses, error headers and the JSON or raw-byte representations of files and revisions. Both runtimes attach their application handlers and authentication middleware to the generated routes.

The TypeScript clients decode errors during ordinary endpoint calls. With xidl 0.115.0, a direct call to a generated `throw…Error` method takes the HTTP status, decoded body and optional `Headers`. For example, use `files.throwGetFileError(response.status, body, response.headers)` in place of `files.throwGetFileError(response)`. Pass `undefined` for a bodyless response and supply the headers to retain its ETag.

## Runtime profiles

| | native (`brains-server`) | cloudflare (`brains-worker`) |
|---|---|---|
| Storage | local FS | R2 (same key layout) |
| Index | Turso (optional Tantivy) | D1 (SQLite FTS5) |
| Auth store | `auth.json` + `secret.key` | `TOKEN_REGISTRY_JSON` + signing key secrets |
| Static assets | `--web-dist` served by axum | Workers Static Assets |
| HTTP layer | `brains-api-http::build_router` | the same `build_router` |

Because both runtimes serve one router, the HTTP contract, error mapping, and
auth semantics cannot drift between them. The full browser e2e
suite runs against both.
