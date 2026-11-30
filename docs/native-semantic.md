# Semantic search in a native vault

Standalone `bsx` and `brains-server` can use the same vault-owned vector index. Hybrid search combines semantic matches with literal and full-text results. Clients send a text query and receive note paths, immutable revision IDs and per-retriever ranks. The vault checks each candidate against the current live HEAD and the reader's scope before returning note content.

## Enable a provider

Create a local profile and vault, or use an existing one.

```sh
bsx --profile research init ./brains-data --vault research
```

For offline inference, run an embeddings server with a model already present on your machine. For example, this starts an explicitly named Qwen3 embedding model with a 1,024-dimensional output. Keep the process running while indexing or searching. [llama.cpp server options](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md) · [Qwen model files](https://huggingface.co/Qwen/Qwen3-Embedding-0.6B-GGUF)

```sh
llama-server -m /path/to/Qwen3-Embedding-0.6B-Q8_0.gguf \
  --embeddings --pooling last --alias local-qwen --host 127.0.0.1 --port 8080
```

Save the following as `./brains-data/vaults/research/semantic.json`. A native server reads this file on startup. Each standalone CLI invocation opens the configured vault. The data directory has one owner at a time. Use a remote CLI profile to access a running native server.

```json
{
  "endpoints": {
    "local": { "url": "http://127.0.0.1:8080/v1/embeddings" }
  },
  "endpoint": "local",
  "model": "local-qwen",
  "dimensions": 1024,
  "chunk_chars": 1024,
  "max_requests_per_day": 500
}
```

For a network service, supply its full HTTPS embeddings URL. For bearer authentication add `"api_key_env": "BRAINS_EMBEDDING_KEY"` to that endpoint and set the named variable in the vault process environment. The vault config stores only the variable name. Each indexing request sends one note-body chunk to the selected provider. Each semantic search sends the query. The endpoint must return exactly one finite, nonzero float vector of the configured length. A proxy can echo its underlying model name. The vault records that name for diagnostics and uses the configured endpoint and model to identify the space. If the proxy changes the underlying weights, configure a new model name to trigger a rebuild. Plain HTTP is supported on literal loopback addresses, including `127.0.0.1` and `[::1]`. [OpenAI embeddings API](https://developers.openai.com/api/reference/resources/embeddings/methods/create)

```sh
bsx --profile research reindex --all-pages
bsx --profile research capabilities --json
bsx --profile research search 'How do I mend a punctured wheel?' --mode hybrid --json
```

The default vault has no configured provider. Startup, including the native server's automatic template seeding, makes no embedding calls or model downloads. To turn off a configured provider, remove `semantic.json` or start the native server with `--disable semantic`. The next enabled opening inventories the current HEADs so it can catch up on changes written while disabled.

## Rebuilds and failures

The projection splits each searchable text body into consecutive chunks of at most `chunk_chars` Unicode scalar values, with zero overlap. The default cap is 1,024 and the allowed range is 1–8,192. Attachments, oversized text, empty bodies and tombstones contribute no vectors. A revision enters the candidate set after all its chunks are stored. A retry resumes after the last stored chunk.

The full endpoint URL, configured model, dimensions, chunk cap and projection version identify a generation. Changing any of them builds a new target. Retain the old endpoint in `endpoints` while its generation serves searches. Opening the vault inventories current HEADs. Later commits update the pending set by path. The target becomes active when it covers current revisions, passes an embedding and retrieval probe, and the HEAD sequence still matches. The previous generation can continue serving throughout this work.

`bsx reindex --all-pages` prints the target phase, pending and skipped revision counts, and the model serving searches. Exit 7 indicates incomplete work, configuration trouble or a rejected generation. Both capabilities and the administrator's `POST /api/v1/maintenance/semantic/reconcile` response expose a typed `projection`. Its `target` reports `phase`, `ready`, `pending`, `skipped` and the last observed `echoed_model`. The optional `previous` describes a different generation still serving requests. The administrator response also lists up to 32 skipped revisions with the path, model and rejection reason. Send `{"limit":0}` to read progress or a limit of 1 or 2 to process pending revisions.

A transient provider failure, exhausted quota or missing credential leaves the target in `building` with a `waiting` reason and, when known, `waiting.retry_at_unix_seconds`, the earliest retry time in seconds since the Unix epoch. An ordinary publish or reconcile resumes pending work when admission permits. A dimension mismatch or invalid readiness response rejects the target. Correct the model configuration or run reindex to retry a repaired endpoint. When a provider rejects a particular revision's input, the vault drops its partial vectors, counts the revision as skipped and can activate the other notes. A new revision gets another attempt. Hybrid search reports incomplete semantic coverage while searchable revisions remain pending or skipped. If an endpoint gives an ambiguous HTTP 400 or 422, a separate readiness input distinguishes a rejected document from a service-wide error.

`max_requests_per_day` caps all physical requests for the UTC day, including failed attempts, queries, and probes. During a migration, writes may embed each chunk for both the serving generation and the target, doubling the indexing requests for those writes. If `api_key_env` is set, its value is sent as a Bearer token to that endpoint's configured URL. The indexer and query worker share the vault's durable usage ledger. The query worker gives the provider one second to respond. Under load or during an outage, hybrid search can return lexical results and identify the unavailable retriever.

The counter lives in `semantic-usage.json` independently of `semantic.turso.db`. To recover from an unreadable projection, stop the vault process, move the database and any `-wal` and `-shm` sidecars aside together, keep the configuration and usage ledger, and run reindex. Set the ceiling to zero to refuse all requests. Committed notes remain readable through a provider outage or projection rebuild.

## Ranking and scale

Turso scores each candidate revision by its nearest chunk using exact cosine distance. Default ranking considers up to 50 candidate revisions, validates up to 8, and returns up to 5 fused hits. All scores participate in ranking. The adapter uses the model's complete output without truncation or rescaling. Scope filters, live revision checks and bounded ranking can yield fewer results.

Exact scans grow with the number of chunks. On an Apple M4, a warmed release build of Turso 0.8.4 with 1,024-dimensional Qwen vectors took 199 ms at p95 for 25,000 one-chunk notes and 409 ms at 50,000. The latter was the first measured size above a 250 ms SQL budget. The fixture repeated four real vectors over distinct synthetic revisions and took 15 timed samples per size. These figures cover SQL ranking. Provider latency, storage inventory at standalone startup and per-result authorization add to end-to-end latency.
