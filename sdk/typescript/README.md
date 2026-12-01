# TypeScript HTTP SDK

Import `brains` from `./brains.client` for the generated Files, Sessions and Archives clients. Each request carries the SDK's release date in `Brains-Version`. A custom fetch transport can import `API_VERSION` and `API_VERSION_HEADER` from `./api-version`.

Catch `BadRequest` or `Gone` from `./brains.errors` and inspect `error.code` on the exception body. For a HEAD request, catch `HeadBadRequest` or `HeadGone` and read the exception's `code`. This works for every dated operation, including `FilesClient.capabilities` and `SessionsClient.current`.

Requests without a header keep the initial `2026-12-01` contract. A malformed or unknown date returns 400 `INVALID_API_VERSION`. A retired date returns 410 `RETIRED_API_VERSION`. The code constants are exported from `./brains.errors`. A rejected HEAD request carries its code in `X-Brain-Error-Code`. The [HTTP contract guide](../../api/README.md) explains response headers and how to introduce a field with `@added`.
