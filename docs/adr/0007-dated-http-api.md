# ADR 0007. Dated HTTP contracts

**Status** Accepted for Brains 0.14.0.

The native server, Cloudflare Worker, CLI and published SDKs can run different releases. An older client needs to keep reading and writing its existing wire format after a server upgrade.

## Decision

Keep the routes under `/api/v1`. A request can select a supported contract with one `Brains-Version` header containing an exact ISO date. The initial public date is `2026-12-01`. An absent header always selects that initial date. This allows older clients, copied URLs and saved scripts to keep working. `capabilities.api_version` continues to report the protocol family `"1"`.

One shared HTTP layer resolves the date before authentication, quota admission or an operation. It passes the typed date to a single generated router, echoes the selected date on responses, and adds `Brains-Version` to `Vary`. Authentication errors, quota refusals, bodyless HEAD responses and conditional 304 responses go through the same layer. A version rejection has no selected date. A malformed, duplicate, comma-joined or unknown value returns 400 with `INVALID_API_VERSION`. A retired date returns 410 with `RETIRED_API_VERSION`. For HEAD, read the code from `X-Brain-Error-Code`. Health checks and static assets bypass version selection.

The server implements operations for the latest supported contract. When a historical wire shape differs, its service calls the xidl-generated request upcast, invokes the current operation once, and projects the outcome or typed error back to the selected date. A projection needing a business decision requires an explicit adapter. The remote CLI, web app, MCP service binding and generated SDKs pin the date they ship.

Every dated operation declares its 400 and 410 error shapes in the IDL, including header-only variants for HEAD. This lets clients decode negotiation failures and lets the freeze check protect those shapes. Rust callers of `FilesClient::capabilities` and `SessionsClient::current` now receive `FilesCapabilitiesError` and `SessionsCurrentError`, respectively.

## Publishing a change

The catalog lists dates in order and retains retired dates. The first date and the latest date remain supported. Generate the version enum, lookup, client pins, public SDKs and OpenAPI from this catalog and the IDL. The committed lock records every shipped date. CI checks the proposed IDL against both the proposed lock and the base branch's lock. This preserves an older contract even if a change also replaces its lock.

To add an optional field, append a supported date and annotate the field with that date's generated enum member. Register its router, implement any historical projections, regenerate the artifacts and lock, and run both dated clients through the same operation. The commands and field example are in the [HTTP contract guide](../../api/README.md).
