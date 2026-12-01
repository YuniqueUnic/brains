# HTTP route conventions

Use `/` to separate resource names and actions: `/files/import/url`, `/resources/settings`, `/maintenance/archive/revision`. Fixed route segments use lowercase ASCII letters and digits. Do not join words with hyphens or underscores, repeat separators, or add a trailing slash. Template parameter names may use underscores inside braces.

These rules apply to API routing templates. User file names, file-path query values, header names, query parameter names and operation identifiers have their own contracts and are not renamed by this rule.

`api/brains.idl` is the route source. Update every handwritten caller and document when changing a route, then regenerate SDKs and OpenAPI with `scripts/gen-api.sh`. Do not keep an old route alias without an explicit compatibility requirement. Run `python3 scripts/check-api-paths.py`; CI rejects nonconforming IDL and generated OpenAPI paths.

## Selecting a dated contract

Send `Brains-Version: 2026-12-01` to pin the wire format. An absent header always selects the initial date. Header names are case-insensitive. HTTP field-line whitespace around a valid date is ignored. Read the selected date from the response, including a 304 or an authentication failure. A malformed, repeated, comma-joined or unknown value returns 400 `INVALID_API_VERSION`. A retired date returns 410 `RETIRED_API_VERSION`. Both use the normal JSON error envelope. HEAD returns the code in `X-Brain-Error-Code` with an empty body. All API responses vary on `Brains-Version`. The public dates and lifecycle states are in the [catalog](versions.json).

## Adding a dated field

Append a supported date to the catalog and refer to its generated enum member. For example, after introducing a hypothetical `2027-02-01`, add this field to `brains::CapabilityLimits`.

```idl
@added(Versions::v2027_02_01) @optional uint64 max_archive_entries;
```

Generate the bindings with the compiler installed by `scripts/install-xidlc.sh`. The generated `DatedRouters` has a required router for each supported date and owns the dispatch match. In `crates/api-http/src/routes.rs`, supply the new router and bind each historical service to the generated request and result projections. Each admitted write calls the current operation once. Check the old lock before promoting the new date.

```sh
bash scripts/gen-api.sh
"$XIDLC" version lock api/brains.idl --lock-file api/brains.versions.lock.json \
  --artifact openapi --versions "$(python3 scripts/api-versions.py frozen)"
python3 scripts/api-versions.py check --compiler "$XIDLC" --base origin/main
```

Commit the catalog, IDL, generated outputs and lock together. CI repeats the comparison using the immutable base commit for the change. [Decision record](../docs/adr/0007-dated-http-api.md)
