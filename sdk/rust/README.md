# Rust HTTP SDK

Import `brains_sdk::FilesClient`, `SessionsClient` or `ArchivesClient`. The generated clients send `Brains-Version` on every HTTP operation. `FilesClient::API_VERSION` exposes the shipped date and `API_VERSION_HEADER` exposes the header name. Standalone CLI profiles access the local library directly.

`FilesClient::capabilities` now returns `FilesCapabilitiesError` and `SessionsClient::current` returns `SessionsCurrentError`. Update functions that name the old framework error to return the operation's enum, or use `?` in a function returning `Box<dyn std::error::Error>`. In exhaustive matches, handle the new `BadRequest` and `Gone` variants and read the payload's `error.code` to recognize a rejected date. These Rust signature changes leave headerless HTTP requests unaffected.

Older clients without a header keep the initial `2026-12-01` contract. An unsupported header returns 400 `INVALID_API_VERSION`, and a retired date returns 410 `RETIRED_API_VERSION`. The response carries the selected date when one was accepted. A rejected HEAD request carries its code in `X-Brain-Error-Code`. For the catalog, adapter rules and `@added` field example, see the [HTTP contract guide](../../api/README.md).
