//! Typed HTTP client shared by the CLI. Every remote mutation carries an
//! explicit revision precondition — the client never reads-and-overwrites
//! behind the user's back (design §12.1).

pub mod archive;
pub mod auth;
pub mod check;
pub mod convert;
pub mod endpoint;
pub mod export;
pub mod filesystem;
pub mod import;
pub mod library;
pub mod local;
pub mod okf;
pub mod retry;
pub mod seed;
pub mod sync;
#[cfg(feature = "url-import")]
pub mod url_import;
pub mod verify;
pub mod working_copy;
pub use library::Library;

use brains_api_types::{
    DiffResult, Entry, FilePage, HistoryPage, LinkPage, MutationResult, PatchBody, PatchResult,
    ReindexPage, RestoreBody, SearchPage, Session, TransferBody, TransferResult,
};
use brains_domain::Capabilities;
use brains_domain::DomainError;

#[derive(Debug)]
pub struct ClientError {
    pub status: u16,
    pub code: Option<String>,
    pub message: String,
    pub current_revision: Option<String>,
}

impl ClientError {
    pub fn transport(message: String) -> Self {
        Self {
            status: 0,
            code: None,
            message,
            current_revision: None,
        }
    }

    pub(crate) fn invalid(code: &str, message: &str) -> Self {
        Self {
            status: 422,
            code: Some(code.into()),
            message: message.to_owned(),
            current_revision: None,
        }
    }

    fn http_io(error: reqwest::Error) -> Self {
        let transient =
            error.is_connect() || error.is_timeout() || error.is_body() || error.is_request();
        let mut result = Self::transport(error.to_string());
        if transient {
            result.code = Some("NETWORK_UNAVAILABLE".into());
        }
        result
    }

    /// Only repeat failures that can clear without changing the request or
    /// the operator's resource settings. Quota exhaustion has its own reset.
    pub fn is_transient(&self) -> bool {
        match self.code.as_deref() {
            Some(
                "EDGE_RESOURCE_LIMIT"
                | "EDGE_TEMPORARILY_UNAVAILABLE"
                | "NETWORK_UNAVAILABLE"
                | "STORAGE_UNAVAILABLE"
                | "INDEX_UNAVAILABLE"
                | "RATE_LIMITED",
            ) => true,
            None => self.status == 429 || matches!(self.status, 500 | 502 | 503 | 504 | 520..=524),
            _ => false,
        }
    }

    /// Process exit code per design §12.2.
    pub fn exit_code(&self) -> i32 {
        if self.is_transient() {
            return 6;
        }
        match self.status {
            0 => 8, // network/transport
            400 | 413 | 422 | 428 => 2,
            401 | 403 => 4,
            404 | 410 => 3,
            409 | 412 => 5,
            429 | 503 => 6,
            501 => 9,
            _ => 8,
        }
    }
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.status == 0 {
            write!(f, "I/O error: {}", self.message)
        } else {
            write!(
                f,
                "{}: {}",
                self.code.as_deref().unwrap_or("REQUEST_FAILED"),
                self.message
            )
        }
    }
}

impl std::error::Error for ClientError {}

impl From<ClientError> for DomainError {
    fn from(error: ClientError) -> Self {
        DomainError::Internal(error.to_string())
    }
}

pub type ClientResult<T> = Result<T, ClientError>;

pub struct BrainClient {
    http: reqwest::blocking::Client,
    base_url: String,
    token: String,
}

#[derive(serde::Deserialize)]
struct ErrorShape {
    error: ErrorDetailShape,
}

#[derive(serde::Deserialize)]
struct ErrorDetailShape {
    code: String,
    message: String,
    #[serde(default)]
    current_revision: Option<String>,
}

impl BrainClient {
    pub fn new(base_url: &str, token: &str) -> Self {
        Self {
            http: reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(60))
                .build()
                .expect("reqwest client"),
            base_url: base_url.trim_end_matches('/').to_owned(),
            token: token.to_owned(),
        }
    }

    fn url(&self, path: &str, query: &str) -> String {
        match query.is_empty() {
            true => format!("{}{path}", self.base_url),
            false => format!("{}{path}?{query}", self.base_url),
        }
    }

    fn auth(&self) -> reqwest::header::HeaderValue {
        use reqwest::header::HeaderValue;
        HeaderValue::from_str(&format!("Bearer {}", self.token)).expect("token header")
    }

    fn decode_error(&self, status: u16, body: &str) -> ClientError {
        match serde_json::from_str::<ErrorShape>(body) {
            Ok(shape) => ClientError {
                status,
                code: Some(shape.error.code),
                message: shape.error.message,
                current_revision: shape.error.current_revision,
            },
            Err(_) => {
                let edge = body.trim().split_once(':').and_then(|(prefix, number)| {
                    prefix
                        .eq_ignore_ascii_case("error code")
                        .then(|| number.trim().parse::<u16>().ok())
                        .flatten()
                });
                let (code, message) = match edge {
                    Some(1102) => (
                        Some("EDGE_RESOURCE_LIMIT"),
                        "Cloudflare Worker exceeded its CPU or memory limit (error 1102)".into(),
                    ),
                    Some(1105) => (
                        Some("EDGE_TEMPORARILY_UNAVAILABLE"),
                        "Cloudflare Worker is temporarily unavailable (error 1105)".into(),
                    ),
                    Some(1015) => (
                        Some("RATE_LIMITED"),
                        "Cloudflare temporarily rate-limited the request (error 1015)".into(),
                    ),
                    Some(1000..=1999) => (Some("EDGE_ERROR"), body.trim().to_owned()),
                    _ => (None, body.chars().take(300).collect()),
                };
                ClientError {
                    status,
                    code: code.map(str::to_owned),
                    message,
                    current_revision: None,
                }
            }
        }
    }

    fn send(
        &self,
        request: reqwest::blocking::RequestBuilder,
    ) -> ClientResult<reqwest::blocking::Response> {
        let response = request
            .header(reqwest::header::AUTHORIZATION, self.auth())
            .send()
            .map_err(ClientError::http_io)?;
        let status = response.status().as_u16();
        if status == 401 {
            let body = response.text().unwrap_or_default();
            return Err(self.decode_error(status, &body));
        }
        Ok(response)
    }

    fn expect_json<T: serde::de::DeserializeOwned>(
        &self,
        response: reqwest::blocking::Response,
    ) -> ClientResult<T> {
        let status = response.status().as_u16();
        let text = response.text().map_err(ClientError::http_io)?;
        if status >= 400 {
            return Err(self.decode_error(status, &text));
        }
        serde_json::from_str(&text)
            .map_err(|e| ClientError::transport(format!("malformed response: {e}")))
    }
}

impl Library for BrainClient {
    fn convert_document(
        &self,
        path: &str,
        to: Option<&str>,
    ) -> ClientResult<crate::convert::ConvertReport> {
        let body = brains_sdk::ConversionInput {
            path: path.into(),
            to: to.map(str::to_owned),
        };
        let response = self.send(
            self.http
                .post(self.url("/api/v1/files/convert", ""))
                .json(&body),
        )?;
        self.expect_json(response)
    }

    fn import_public_url(
        &self,
        url: &str,
        path: &str,
    ) -> ClientResult<brains_sdk::UrlImportResult> {
        let body = brains_sdk::UrlImportInput {
            url: url.into(),
            path: path.into(),
        };
        let response = self.send(
            self.http
                .post(self.url("/api/v1/files/import/url", ""))
                .json(&body),
        )?;
        self.expect_json(response)
    }

    fn resource_status(&self) -> ClientResult<brains_sdk::ResourceReport> {
        let response = self.send(self.http.get(self.url("/api/v1/resources", "")))?;
        self.expect_json(response)
    }
    fn capabilities(&self) -> ClientResult<Capabilities> {
        let response = self.send(self.http.get(self.url("/api/v1/capabilities", "")))?;
        self.expect_json(response)
    }

    fn session(&self) -> ClientResult<Session> {
        let response = self.send(self.http.get(self.url("/api/v1/session", "")))?;
        self.expect_json(response)
    }

    fn list_files(&self, query: &brains_application::listing::ListQuery) -> ClientResult<FilePage> {
        // The request body speaks the generated wire contract, not the
        // application struct: posting `ListQuery` directly silently dropped
        // every field whose JSON name differs from its Rust name (`type_`).
        let body = brains_sdk::ListFilesQuery {
            source: Some(query.source.to_string()),
            prefix: query.prefix.clone(),
            limit: Some(query.limit as i64),
            cursor: query.cursor.clone(),
            tags: (!query.tags.is_empty()).then(|| query.tags.clone()),
            kind: query.kind.map(|kind| kind.as_str().to_owned()),
            sort: Some(
                match query.sort {
                    brains_ports::ListOrder::Path => "path",
                    brains_ports::ListOrder::UpdatedDesc => "updated_desc",
                }
                .to_owned(),
            ),
            include_deleted: Some(query.include_deleted),
            status: query.status.clone(),
            r#type: query.type_.clone(),
            trust: query.trust.clone(),
            stale: query.stale,
        };
        let response = self.send(
            self.http
                .post(self.url("/api/v1/files/query", ""))
                .json(&body),
        )?;
        self.expect_json(response)
    }

    fn get_meta(&self, path: &str) -> ClientResult<Entry> {
        let query = format!("path={}", urlencode(path));
        let response = self.send(
            self.http
                .get(self.url("/api/v1/file", &query))
                .query(&[("format", "meta")]),
        )?;
        self.expect_json(response)
    }

    fn get_raw(&self, path: &str) -> ClientResult<(Vec<u8>, String)> {
        let query = format!("path={}", urlencode(path));
        let response = self.send(self.http.get(self.url("/api/v1/file", &query)))?;
        let status = response.status().as_u16();
        if status >= 400 {
            let text = response.text().unwrap_or_default();
            return Err(self.decode_error(status, &text));
        }
        let etag = response
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let bytes = response.bytes().map_err(ClientError::http_io)?;
        Ok((bytes.to_vec(), etag.trim_matches('"').to_owned()))
    }

    /// PUT one file's content. The SHA-256 digest is always computed locally
    /// and sent as `X-Content-SHA256` (design §22.3) — this is what makes
    /// binary media possible from CLI: the server requires the header for
    /// non-text uploads and re-verifies it server-side before CAS.
    fn put_content(
        &self,
        path: &str,
        body: &[u8],
        media_type: &str,
        executable: Option<bool>,
        precondition: Precondition,
        operation_id: Option<&str>,
    ) -> ClientResult<MutationResult> {
        use sha2::{Digest, Sha256};
        let digest = hex::encode(Sha256::digest(body));
        let query = format!("path={}", urlencode(path));
        let mut request = self
            .http
            .put(self.url("/api/v1/file", &query))
            .header(reqwest::header::CONTENT_TYPE, media_type)
            .header("X-Content-SHA256", digest);
        if let Some(executable) = executable {
            request = request.header("X-Executable", executable.to_string());
        }
        request = match precondition {
            Precondition::Create => request.header(reqwest::header::IF_NONE_MATCH, "*"),
            Precondition::IfRevision(rev) => {
                request.header(reqwest::header::IF_MATCH, format!("\"{rev}\""))
            }
        };
        if let Some(op) = operation_id {
            request = request.header("X-Operation-ID", op);
        }
        let response = self.send(request.body(body.to_vec()));
        self.expect_json(response?)
    }

    fn delete(
        &self,
        path: &str,
        if_revision: &str,
        operation_id: Option<&str>,
    ) -> ClientResult<MutationResult> {
        let query = format!("path={}", urlencode(path));
        let mut request = self
            .http
            .delete(self.url("/api/v1/file", &query))
            .header(reqwest::header::IF_MATCH, format!("\"{if_revision}\""));
        if let Some(op) = operation_id {
            request = request.header("X-Operation-ID", op);
        }
        let response = self.send(request);
        self.expect_json(response?)
    }

    fn history(&self, path: &str, cursor: Option<&str>, limit: usize) -> ClientResult<HistoryPage> {
        let mut query = format!("path={}", urlencode(path));
        if let Some(cursor) = cursor {
            query.push_str(&format!("&cursor={}", urlencode(cursor)));
        }
        query.push_str(&format!("&limit={limit}"));
        let response = self.send(self.http.get(self.url("/api/v1/revisions", &query)))?;
        self.expect_json(response)
    }

    fn revision_meta(
        &self,
        path: &str,
        revision: &str,
    ) -> ClientResult<brains_api_types::RevisionDto> {
        let query = format!("path={}&revision={revision}&format=meta", urlencode(path));
        let response = self.send(self.http.get(self.url("/api/v1/revision", &query)))?;
        self.expect_json(response)
    }

    fn revision_raw(&self, path: &str, revision: &str) -> ClientResult<Vec<u8>> {
        let query = format!("path={}&revision={revision}", urlencode(path));
        let response = self.send(self.http.get(self.url("/api/v1/revision", &query)))?;
        let status = response.status().as_u16();
        if status >= 400 {
            let text = response.text().unwrap_or_default();
            return Err(self.decode_error(status, &text));
        }
        let bytes = response.bytes().map_err(ClientError::http_io)?;
        Ok(bytes.to_vec())
    }

    fn restore(
        &self,
        path: &str,
        revision: &str,
        if_current: &str,
        operation_id: Option<&str>,
    ) -> ClientResult<MutationResult> {
        let mut request = self
            .http
            .post(self.url("/api/v1/restore", ""))
            .header(reqwest::header::IF_MATCH, format!("\"{if_current}\""))
            .header(reqwest::header::CONTENT_TYPE, "application/json");
        if let Some(op) = operation_id {
            request = request.header("X-Operation-ID", op);
        }
        let response = self.send(request.json(&RestoreBody {
            path: path.to_owned(),
            revision: revision.to_owned(),
        }));
        self.expect_json(response?)
    }

    fn search(&self, query: &brains_application::search::SearchQuery) -> ClientResult<SearchPage> {
        // Same wire-contract rule as `list_files` above.
        let body = brains_sdk::SearchQuery {
            q: query.q.clone(),
            mode: Some(
                match query.mode {
                    brains_application::search::SearchMode::Literal => "literal",
                    brains_application::search::SearchMode::Fts => "fts",
                    brains_application::search::SearchMode::Hybrid => "hybrid",
                }
                .to_owned(),
            ),
            prefix: query.prefix.clone(),
            tags: (!query.tags.is_empty()).then(|| query.tags.clone()),
            status: query.status.clone(),
            r#type: query.type_.clone(),
            trust: query.trust.clone(),
            stale: query.stale,
            scan_limit: Some(query.scan_limit as i64),
            cursor: query.cursor.clone(),
        };
        let response = self.send(self.http.post(self.url("/api/v1/search", "")).json(&body))?;
        self.expect_json(response)
    }

    fn links(&self, path: &str, backlinks: bool, cursor: Option<&str>) -> ClientResult<LinkPage> {
        let direction = if backlinks { "backlinks" } else { "outbound" };
        let mut query = format!("path={}&direction={direction}", urlencode(path));
        if let Some(cursor) = cursor {
            query.push_str(&format!("&cursor={}", urlencode(cursor)));
        }
        let response = self.send(self.http.get(self.url("/api/v1/links", &query)))?;
        self.expect_json(response)
    }

    fn reindex(&self, cursor: Option<&str>, limit: usize) -> ClientResult<ReindexPage> {
        let body = serde_json::json!({"cursor": cursor, "limit": limit});
        let response = self.send(
            self.http
                .post(self.url("/api/v1/maintenance/reindex", ""))
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body.to_string()),
        )?;
        self.expect_json(response)
    }

    fn patch(
        &self,
        path: &str,
        if_revision: &str,
        body: PatchBody,
        operation_id: Option<&str>,
    ) -> ClientResult<PatchResult> {
        let query = format!("path={}", urlencode(path));
        let mut request = self
            .http
            .patch(self.url("/api/v1/file", &query))
            .header(reqwest::header::IF_MATCH, format!("\"{if_revision}\""))
            .header(reqwest::header::CONTENT_TYPE, "application/json");
        if let Some(op) = operation_id {
            request = request.header("X-Operation-ID", op);
        }
        let response =
            self.send(request.body(serde_json::to_string(&body).expect("serializes")))?;
        self.expect_json(response)
    }

    fn transfer(&self, kind: TransferKind, body: TransferBody) -> ClientResult<TransferResult> {
        let path = match kind {
            TransferKind::Copy => "/api/v1/copy",
            TransferKind::Move => "/api/v1/move",
        };
        let response = self.send(
            self.http
                .post(self.url(path, ""))
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(serde_json::to_string(&body).expect("serializes")),
        )?;
        // The IDL declares 409 as TransferConflict with the same result body:
        // the target has been committed, so callers must see the partial outcome.
        if response.status() == reqwest::StatusCode::CONFLICT {
            return response
                .json()
                .map_err(|e| ClientError::transport(format!("transfer result: {e}")));
        }
        self.expect_json(response)
    }

    fn diff(&self, path: &str, from: &str, to: &str) -> ClientResult<DiffResult> {
        let query = format!("path={}&from={from}&to={to}", urlencode(path));
        let response = self.send(self.http.get(self.url("/api/v1/diff", &query)))?;
        self.expect_json(response)
    }
}

#[derive(Clone, Debug)]
pub enum Precondition {
    Create,
    IfRevision(String),
}

#[derive(Clone, Copy, Debug)]
pub enum TransferKind {
    Copy,
    Move,
}

pub fn urlencode(raw: &str) -> String {
    let mut out = String::new();
    for byte in raw.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

impl From<DomainError> for ClientError {
    fn from(error: DomainError) -> Self {
        let status = match error {
            DomainError::InvalidArgument(_) => 400,
            DomainError::InvalidFormat(_) | DomainError::ChecksumMismatch { .. } => 422,
            DomainError::Unauthenticated => 401,
            DomainError::Forbidden(_) => 403,
            DomainError::NotFound { .. } => 404,
            DomainError::Trashed { .. } => 410,
            DomainError::PurgeLive { .. } | DomainError::EditMismatch { .. } => 409,
            DomainError::RevisionConflict { .. } => 412,
            DomainError::TooLarge { .. } => 413,
            DomainError::PreconditionRequired => 428,
            DomainError::CapabilityUnsupported(_) => 501,
            DomainError::IndexUnavailable(_) | DomainError::StorageUnavailable(_) => 503,
            DomainError::QuotaExceeded { .. } => 429,
            DomainError::ResourcePolicy(_) => 503,
            DomainError::Internal(_) => 500,
        };
        Self {
            status,
            code: Some(error.code().into()),
            message: error.to_string(),
            current_revision: error.current_revision().map(str::to_owned),
        }
    }
}
