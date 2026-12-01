# Changelog

## Unreleased

### Fixes

* **cli:** Transient network connection, timeout, and interrupted response errors now exit with code 6 (previously 8). The sync command retries the affected step and reports the path to resume. Local filesystem and malformed-response errors retain exit code 8.

### Features

* **server:** `--disable` / `BRAINS_DISABLE=document_conversion,semantic` stops advertising selected capabilities; only the two honestly-withholdable names are accepted and unknown names fail startup. The image and release builds ship the full capability set by default.
* **docs:** new capability matrix ([docs/capabilities.md](docs/capabilities.md)); README (en/zh) gains the binstall + self-update install path and a shipped-command overview; docker/native-release docs cover the knobs.

### Refactoring

* **domain:** capability assembly single-sourced (`Capabilities::with_document_conversion`); the permanently-false speculative feature flags (regex_search, server_side_validate, checkout_push_pull, git_mirror, presigned_attachment_upload) are removed from `capabilities.features`.
* **api-http:** `service.rs` (1445 lines) split into `service/{error,dto,conditional,files,transfer,session}` — every file under the 800-line budget — deduplicating the copy/move conflict arms, six quoted-ETag constructions, two media-type fallbacks and extracting upload digest validation.

### Features

* **convert:** xberg 1.0.0-rc.5 → 1.3.10 with the full format set re-enabled: DOCX, XLSX, PPTX and HTML join PDF/CSV/plain text (`bsx convert`, capabilities `media_types`). The rc.5 lock existed only because its office/excel/html feature gates referenced `zip` unconditionally; the zip-9-based 1.3.x line fixed that. Every format verified by real conversion.
* **cli:** `bsx update [--check] [--version <tag>] [--yes]`: self-upgrade from GitHub releases — platform-matched tarball, published-sha256 verification, atomic in-place replacement of bsx (and a sibling brains-server); non-interactive runs require `--yes`.
* **cli:** cargo-binstall metadata on `brains-cli`/`brains-server`: `cargo binstall --git <repo>` installs release binaries without compiling, matched per rust target.
* **web:** hybrid search (`/hybrid` token and a three-state mode switch) with per-hit retrieval provenance (`literal#1 · fts#2`) and an honest unavailable-retriever notice; the properties panel shows lifecycle and trust (status, trust tier, stale_after, verified-by, source count).

### Bug Fixes

* `bsx cp`/`mv`/`patch`/`diff` help text no longer leaks internal planning annotations like `(P1)`.

## [0.14.0](https://github.com/YuniqueUnic/brains/compare/v0.13.0...v0.14.0) (2026-12-01)


### ⚠ BREAKING CHANGES

* **api:** Rust SDK FilesClient::capabilities and SessionsClient::current now return FilesCapabilitiesError and SessionsCurrentError, respectively. Use the operation error enum (or propagate with ? into a general error) and handle BadRequest and Gone in exhaustive matches. Headerless HTTP clients continue using the 2026-12-01 contract with no code changes.
* **sdk:** Direct callers of the generated TypeScript throw…Error methods must pass the HTTP status, decoded body and optional Headers in place of a Response. Ordinary endpoint calls keep their signatures.
* **adapter-fs:** Native store format v1 requires offline migration. Stop writers and run bsx store migrate --from <old-data-dir> --to <new-data-dir> before pointing the local profile or server at the new data directory.

### Features

* **adapter-fs:** digest-addressed native store layout (format v2) ([#139](https://github.com/YuniqueUnic/brains/issues/139)) ([06c43ec](https://github.com/YuniqueUnic/brains/commit/06c43ecd5f1a5e52573a20d514de5fcbde07d404))
* **api:** dated Brains-Version HTTP API ([#143](https://github.com/YuniqueUnic/brains/issues/143)) ([8545681](https://github.com/YuniqueUnic/brains/commit/8545681f8e2779c9164949b0c2641cb4951b8e0b))
* **refactor:** allow case-only moves ([#140](https://github.com/YuniqueUnic/brains/issues/140)) ([c6cca4b](https://github.com/YuniqueUnic/brains/commit/c6cca4b9e52212d917f47cad0d161a153201c9b6))


### Bug Fixes

* **sdk:** upgrade xidl to 0.115.0 ([#142](https://github.com/YuniqueUnic/brains/issues/142)) ([eaaaa57](https://github.com/YuniqueUnic/brains/commit/eaaaa5781cf7f89b24a4f393e7710b19b5fe7ba8))

## [0.13.0](https://github.com/YuniqueUnic/brains/compare/v0.12.0...v0.13.0) (2026-12-01)


### Features

* **index:** index copy provenance for bounded, scoped move lookup ([#133](https://github.com/YuniqueUnic/brains/issues/133)) ([96a2c50](https://github.com/YuniqueUnic/brains/commit/96a2c501c7c6a93ab5216e40393e0fd753b9a7df))


### Bug Fixes

* **export:** publish directories without replacing an existing destination ([#136](https://github.com/YuniqueUnic/brains/issues/136)) ([b2fa7cd](https://github.com/YuniqueUnic/brains/commit/b2fa7cd80b571b23a450346f53f51aebdbf508e8))
* **working-copy:** reject path aliases before checkout or pull ([#135](https://github.com/YuniqueUnic/brains/issues/135)) ([a550ba1](https://github.com/YuniqueUnic/brains/commit/a550ba16c5177986fa3362d1edfaa3cf0a51a93d))

## [0.12.0](https://github.com/YuniqueUnic/brains/compare/v0.11.0...v0.12.0) (2026-12-01)


### Features

* **semantic:** add opt-in native vault retrieval with validated generations ([#129](https://github.com/YuniqueUnic/brains/issues/129)) ([b441dcc](https://github.com/YuniqueUnic/brains/commit/b441dcc4e0b54a41ec1de98876f2710db5295695))

## [0.11.0](https://github.com/YuniqueUnic/brains/compare/v0.10.0...v0.11.0) (2026-11-30)


### Features

* **refactor:** preserve links and history in checkout and browser moves ([#128](https://github.com/YuniqueUnic/brains/issues/128)) ([7d4020a](https://github.com/YuniqueUnic/brains/commit/7d4020a6963520c4bcc13302480aa07d50497c57))

## [0.10.0](https://github.com/YuniqueUnic/brains/compare/v0.9.2...v0.10.0) (2026-11-30)


### Features

* **cli:** apply and resume reviewed vault moves and redirects ([#124](https://github.com/YuniqueUnic/brains/issues/124)) ([fcc8236](https://github.com/YuniqueUnic/brains/commit/fcc8236beb93c488481f9f6e599c866c156a51f8))
* **refactor:** share revision-pinned vault move plans across SDKs ([#122](https://github.com/YuniqueUnic/brains/issues/122)) ([24c9b07](https://github.com/YuniqueUnic/brains/commit/24c9b07a0a830c8db7619174bc91a916cf288d74))

## [0.9.2](https://github.com/YuniqueUnic/brains/compare/v0.9.1...v0.9.2) (2026-11-30)


### Bug Fixes

* **seed:** write mode-specific starter guides, check Markdown code-aware and refresh only unedited templates ([#120](https://github.com/YuniqueUnic/brains/issues/120)) ([fded122](https://github.com/YuniqueUnic/brains/commit/fded1223a0878e607c2f769025bfc8a9d54ab46d))
* **sync:** recover interrupted writes and roll Cloudflare billing periods ([#121](https://github.com/YuniqueUnic/brains/issues/121)) ([50e008d](https://github.com/YuniqueUnic/brains/commit/50e008df2ac12bbd2dbb9551412707edb2c2752f))

## [0.9.1](https://github.com/YuniqueUnic/brains/compare/v0.9.0...v0.9.1) (2026-11-01)


### Bug Fixes

* **web:** expose token and session controls in demo and account menu ([#84](https://github.com/YuniqueUnic/brains/issues/84)) ([4dd07f2](https://github.com/YuniqueUnic/brains/commit/4dd07f2135a65937643144edcbdd192e27550cd0))

## [0.9.0](https://github.com/YuniqueUnic/brains/compare/v0.8.4...v0.9.0) (2026-11-01)


### Features

* **auth:** support token rotation and server-side session revocation ([#80](https://github.com/YuniqueUnic/brains/issues/80)) ([9e919e6](https://github.com/YuniqueUnic/brains/commit/9e919e699e8cb1f6c98a48f6828a47ac759826d8))


### Bug Fixes

* **ci:** approve release PR checks and complete automated publishing ([#82](https://github.com/YuniqueUnic/brains/issues/82)) ([e4a635d](https://github.com/YuniqueUnic/brains/commit/e4a635dc03dbc552086e07b4730dc995adc6e063))

## [0.8.4](https://github.com/YuniqueUnic/brains/compare/v0.8.3...v0.8.4) (2026-10-30)


### Bug Fixes

* **resources:** bound D1 closing cost by materialized rows ([1da5459](https://github.com/YuniqueUnic/brains/commit/1da5459cc2731182ea40b4564d5f8ec556e2c84c))
* **resources:** finalize D1 receipts across failures and UTC windows ([ef9487b](https://github.com/YuniqueUnic/brains/commit/ef9487bb365f4a5583afbc9f1dfe211fa2000a0e))

## [0.8.3](https://github.com/YuniqueUnic/brains/compare/v0.8.2...v0.8.3) (2026-10-29)


### Bug Fixes

* **resources:** measure D1 ledger bookkeeping cost ([de41f07](https://github.com/YuniqueUnic/brains/commit/de41f0763265e1512f5664b41db429cdb8248f4e))

## [0.8.2](https://github.com/YuniqueUnic/brains/compare/v0.8.1...v0.8.2) (2026-10-28)


### Bug Fixes

* **search:** handle natural questions and recover managed source items ([#63](https://github.com/YuniqueUnic/brains/issues/63)) ([709bc54](https://github.com/YuniqueUnic/brains/commit/709bc54d30856ffe7b350e7165e5b200a1674e50))

## [0.8.1](https://github.com/YuniqueUnic/brains/compare/v0.8.0...v0.8.1) (2026-10-28)


### Performance Improvements

* **web:** lazy-load note context and control managed search refresh ([e1b58c4](https://github.com/YuniqueUnic/brains/commit/e1b58c493725bed1d2092d7471b869e505f1240c))

## [0.8.0](https://github.com/YuniqueUnic/brains/compare/v0.7.0...v0.8.0) (2026-10-28)


### Features

* **windows:** support native CLI and server workflows ([dea57a8](https://github.com/YuniqueUnic/brains/commit/dea57a84b3c0c8365ee1dd3d4946b8f0a5a60c04))


### Bug Fixes

* **cloudflare:** bound metered work and pause failed background jobs ([cbc7cf7](https://github.com/YuniqueUnic/brains/commit/cbc7cf795916b6ebaae8ee56ee713dcc4f8ccb84))
* **convert:** separate revision IDs and blocking library IO ([9a22c3b](https://github.com/YuniqueUnic/brains/commit/9a22c3bf0a920d01af2d9d20e64740f1eda8a09a))

## [0.7.0](https://github.com/YuniqueUnic/brains/compare/v0.6.1...v0.7.0) (2026-10-28)


### Features

* **cloudflare:** add cloud ingestion, semantic search and resource budgets ([#53](https://github.com/YuniqueUnic/brains/issues/53)) ([612143e](https://github.com/YuniqueUnic/brains/commit/612143eea453285819f53f6142a070943cc25f3d))
* manage Cloudflare usage and allowances in settings ([#55](https://github.com/YuniqueUnic/brains/issues/55)) ([03db880](https://github.com/YuniqueUnic/brains/commit/03db88056ec00e1cd0facb91a7de01d99350450d))

## [0.6.1](https://github.com/YuniqueUnic/brains/compare/v0.6.0...v0.6.1) (2026-10-17)


### Bug Fixes

* honest capability advertisements and reachable document conversion ([#42](https://github.com/YuniqueUnic/brains/issues/42)) ([b790853](https://github.com/YuniqueUnic/brains/commit/b7908534611891d7d483df966d98bc0f776438a7))

## [0.6.0](https://github.com/YuniqueUnic/brains/compare/v0.5.0...v0.6.0) (2026-10-17)


### Features

* bsx self-update, cargo-binstall support, web hybrid/meta integration ([#26](https://github.com/YuniqueUnic/brains/issues/26)) ([b4ea863](https://github.com/YuniqueUnic/brains/commit/b4ea8632f0066134c58fada9ab226197177fd892))

## [0.5.0](https://github.com/YuniqueUnic/brains/compare/v0.4.0...v0.5.0) (2026-10-17)

### Features

* **format:** resolve root-relative Markdown links from the vault root (#12); root-relative targets are the recommended OKF link form. A reindex (`bsx reindex --all-pages`) is needed to correct existing edges (parser version bumped to 4).
* **format/index:** parse and index lifecycle, trust and provenance frontmatter (#13): `status`, `stale_after`, `generated`, `verified`, `sources`, `description`; derived trust tiers; `meta_json` projection on Turso and D1 (D1 migration `0002_meta_json.sql`); `status`/`type`/`trust`/`stale` filters in `POST /files/query`, `POST /search` and the CLI.
* **cli:** `bsx check [--prefix] [--json] [--okf]` (#14, #20): read-only report of stale, unconfirmed, unsupported-inferred notes, unresolved and escaping links, footnote/source mismatches and frontmatter problems; exit 10 when findings exist; OKF conformance mode.
* **cli:** `bsx checkpoint show|update` (#15): conventional `<scope>/checkpoint.md` continuity note, ordinary versioned file, CAS rules.
* **guides:** seeded `ai-guide.md` and `memory-writing.md` teach when to recall, record and skip memory plus the lifecycle/trust fields (#16); mirrored in `docs/ai-integration.md`.
* **cli:** tracked working copy `bsx checkout|status|pull|push` (#21): manifest-based base revisions, three-way text merges on pull, CAS-guarded push, conflicts never overwritten.
* **cli:** OKF v0.2 interop (#20): `bsx export --format okf [--with-log]`, `bsx import --format okf`, `bsx index-scope`, OKF conformance in `bsx check --okf`.
* **ports:** embedding provider port (#17): `EmbeddingProvider`/`VectorIndex` with a `NoopEmbeddingProvider` locally; capabilities report the `semantic` block; Worker declares semantic state from its bindings (explicitly unavailable until the Workers AI adapter is attached).
* **search:** `mode=hybrid` weighted reciprocal rank fusion (#18) over the available retrievers, with per-hit `retrieved_by` ranks and honest `unavailable` reporting.
* **convert:** embedded Xberg PDF converter behind the `convert` feature (#19): `bsx convert <attachment>` writes a versioned companion note with provenance frontmatter; capabilities report `document_conversion`. Office/Excel/HTML stay off at xberg 1.0.0-rc.5 (upstream cfg/zip breakage tracked for re-enable).
* **cli:** `bsx import-url` (#22): fetch-and-render ladder (markdown negotiation, Readability static HTML, optional `moli` render, document storage) with strict-by-default network policy (https only, private/metadata targets refused, robots respected, bounded size/redirects) and provenance frontmatter.
* **cli:** `bsx seed --refresh`: replace existing template paths whose content differs from the built-in templates (sha256 no-op detection, CAS-guarded against concurrent edits); trashed paths stay trashed — old vaults pick up new guides explicitly.
* **client:** remote requests speak the IDL-generated wire contract: the CLI's HTTP store now posts `ListFilesQuery`/`SearchQuery` instead of raw application structs, so a Rust-side field rename (`type_`) can never again silently drop a filter (`type`) on the wire.

### Bug Fixes

* import-url pins every request to the DNS addresses validated by the SSRF check (`ClientBuilder::resolve`), closing the check-to-connect rebinding window; redirect hops and the robots probe share the same per-host pins.
* literal scans keep lifecycle filters inside the candidate window so paging stays exact.
* `bsx checkpoint update --create` and `--if-revision` are now rejected as mutually exclusive instead of silently ignoring the revision precondition.

## [0.4.0](https://github.com/YuniqueUnic/brains/compare/v0.3.0...v0.4.0) (2026-10-11)


### Features

* **build:** report unified identity across CLI server and Worker ([625d04b](https://github.com/YuniqueUnic/brains/commit/625d04b12fd08366587170f83d8ea1a3005c9741))
* **release:** publish verified multi-platform server images and pin runners ([96c6c9e](https://github.com/YuniqueUnic/brains/commit/96c6c9e5f485cfca3730fb4e82a55c1b5ea56703))
* **server:** support persistent non-root containers and graceful shutdown ([78581fd](https://github.com/YuniqueUnic/brains/commit/78581fd5d98bef5b0bd60452d6350b61f631180d))


### Bug Fixes

* **auth:** atomically persist private files and reject empty root tokens ([264f160](https://github.com/YuniqueUnic/brains/commit/264f1606f034c750d6106cabc9cff1cdbcbd14ea))
* **build:** preserve strict identity validation in source images ([6677da7](https://github.com/YuniqueUnic/brains/commit/6677da795c4c9433de8d76608fdfde35cd2b97ed))
* **build:** retain Worker metadata needed by wasm-bindgen ([721f62e](https://github.com/YuniqueUnic/brains/commit/721f62e5dd0d3f4e5d5e946a65c21a62b1c46ddb))
* **deploy:** serialize image tags and verify sessions across container rebuilds ([6bdc44e](https://github.com/YuniqueUnic/brains/commit/6bdc44e3cb0040fa3b90dc9c57333aef0bd9d89a))


### Performance Improvements

* **build:** tune development and release profiles for smaller artifacts ([f584915](https://github.com/YuniqueUnic/brains/commit/f584915b3a07f92abc7f4dbb94ffc65e8807c319))

## [0.3.0](https://github.com/YuniqueUnic/brains/compare/v0.2.0...v0.3.0) (2026-10-10)


### Features

* Add FilesClient and SessionClient with CRUD operations for file management and session handling ([1d32a7f](https://github.com/YuniqueUnic/brains/commit/1d32a7fcf03cbf4f80d866b53299cce46c57e3e7))
* add network path copy functionality and improve editor status handling ([f252ca4](https://github.com/YuniqueUnic/brains/commit/f252ca4f6812518a6bedf8c9253bfe6b170fda9d))
* Add TypeScript definitions and Zod schemas for Brains API ([43922f9](https://github.com/YuniqueUnic/brains/commit/43922f9e10f54bb0850fb2649205ae4805875c93))
* **api-http:** generate the HTTP transport from api/brains.idl ([26fb7de](https://github.com/YuniqueUnic/brains/commit/26fb7de4d1a91687eec9a00d352432587f938aed))
* **e2e:** implement end-to-end tests for BrainStore functionality ([376c437](https://github.com/YuniqueUnic/brains/commit/376c4374edec689fbc508613928d73ec14bf81f8))
* enhance initial vault experience with template notes and AI integration ([d1b378d](https://github.com/YuniqueUnic/brains/commit/d1b378d58b3b0813bcd49ce8d660cc82bfcffbc0))
* enhance mobile layout with ARIA roles and tab synchronization ([24ae84f](https://github.com/YuniqueUnic/brains/commit/24ae84f2a9fa2997178cb3b31e397981ce72da07))
* Enhance sync error handling with detailed failure stages and improve hover preview responsiveness ([c6dda7b](https://github.com/YuniqueUnic/brains/commit/c6dda7b348b8a3be3b750c7f26e38bb031b62a75))
* enhance verification documentation and add new scripts for worker packaging and execution ([afe639b](https://github.com/YuniqueUnic/brains/commit/afe639bb63f4a07a04605a3f8431ad46dcccc648))
* implement theme provider with light/dark/system modes and i18n support ([91acefd](https://github.com/YuniqueUnic/brains/commit/91acefda41ad418ef272a9c0c2c3790a6ee9dbbc))
* implement workspace dialogs for file and folder management ([f60bac9](https://github.com/YuniqueUnic/brains/commit/f60bac99e0c340f92aae5dfbfe80e309756883e1))
* Revamp UI/UX for Knowledge Workbench ([1f6af8c](https://github.com/YuniqueUnic/brains/commit/1f6af8c124781852cecdc97391d99f46a7098003))
* support standalone local libraries and remote collaboration in bsx ([9148a61](https://github.com/YuniqueUnic/brains/commit/9148a616f357f4f72fc8d632b70a2a6f6f34e541))
* **ui:** add HoverMenu and SliderRow components for enhanced UI interactions ([39bcc77](https://github.com/YuniqueUnic/brains/commit/39bcc7701f58a39ed66d2dba6f41ec4a40cde6de))
* use Turso with optional Tantivy search in native libraries ([c628990](https://github.com/YuniqueUnic/brains/commit/c6289905733c0828f17bedf15762a81c560661a7))
* **web:** render metadata and share resizable reference previews ([79e13b1](https://github.com/YuniqueUnic/brains/commit/79e13b17291f6e05ac6589bea45aab3c83a305ac))
* **workspace:** enhance clipboard import functionality and improve file movement logic ([39bcc77](https://github.com/YuniqueUnic/brains/commit/39bcc7701f58a39ed66d2dba6f41ec4a40cde6de))


### Bug Fixes

* **api:** restore HEAD metadata and validate merged business workflows ([15c335a](https://github.com/YuniqueUnic/brains/commit/15c335ac7c1dd8c69f84ae0e4e72f55ad52db130))
* **ci:** install components from the pinned Rust toolchain ([1058ce8](https://github.com/YuniqueUnic/brains/commit/1058ce81c0d7f01de341cf1d577b1cba8e89ae0e))
* **deps:** update the shared lockfile for E2E TypeScript 7 ([6240036](https://github.com/YuniqueUnic/brains/commit/62400361ac3b3910e7c3785bbf965cf30a9a2242))
* **domain:** decode escaped values in signed pagination cursors ([5ca0224](https://github.com/YuniqueUnic/brains/commit/5ca02242d080f2e1f595f19f18e1ef233f27d2d2))
* **format:** parse YAML metadata consistently and refresh old indexes ([ff4ad5b](https://github.com/YuniqueUnic/brains/commit/ff4ad5b8f3391e58d268afee957a5f0f33d29c83))
* **http:** align generated SDKs with patch and representation contracts ([a267b54](https://github.com/YuniqueUnic/brains/commit/a267b54d1613070d20dada0f142090c57c4b243e))
* **http:** preserve typed text-transfer errors with compiler-only builtins ([4c2bd87](https://github.com/YuniqueUnic/brains/commit/4c2bd871bdf72a03d0198444d0cf49335c0a3cb6))
* **i18n:** update English and Chinese translations for improved clarity ([39bcc77](https://github.com/YuniqueUnic/brains/commit/39bcc7701f58a39ed66d2dba6f41ec4a40cde6de))
* normalize indexed relationships before SQLite and D1 updates ([e3ffcdf](https://github.com/YuniqueUnic/brains/commit/e3ffcdfb973a7b339b64855b283ca4e5f2576a4c))
* repair preview resizing, tag search and file navigation ([b0c4a44](https://github.com/YuniqueUnic/brains/commit/b0c4a44b0c1e5e8b62cfb48449cb3e73f72e1c15))
* **sdk:** regenerate with xidlc 0.96 and simplify the gen pipeline ([187fc58](https://github.com/YuniqueUnic/brains/commit/187fc589ac279bd669cac1d7aace7c5349033cf0))
* update error handling for domain errors ([f60bac9](https://github.com/YuniqueUnic/brains/commit/f60bac99e0c340f92aae5dfbfe80e309756883e1))
* update selectors for file item interactions in screenshots script ([b3537f5](https://github.com/YuniqueUnic/brains/commit/b3537f5dddcff8b7f86ea9c71c1c7f85715e259b))
* **upload:** improve upload conflict handling and streamline upload process ([39bcc77](https://github.com/YuniqueUnic/brains/commit/39bcc7701f58a39ed66d2dba6f41ec4a40cde6de))
* **web:** make the public demo preserve files and navigation state ([fbd427c](https://github.com/YuniqueUnic/brains/commit/fbd427c48c3329c2ef16d694ef0d594e50269b44))
* **web:** repair source editing and keyboard search workflows ([7ef04e8](https://github.com/YuniqueUnic/brains/commit/7ef04e87bcb3fcfbfeeb0221b6a7f68f107c46fe))
