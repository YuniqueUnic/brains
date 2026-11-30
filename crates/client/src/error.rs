//! Transport and application failures surfaced by the client.
use brains_domain::DomainError;

#[derive(Debug)]
pub struct ClientError {
    pub status: u16,
    pub code: Option<String>,
    pub message: String,
    pub current_revision: Option<String>,
    pub retry_after: Option<std::time::Duration>,
}

impl ClientError {
    pub fn transport(message: String) -> Self {
        Self {
            status: 0,
            code: None,
            message,
            current_revision: None,
            retry_after: None,
        }
    }

    pub(crate) fn invalid(code: &str, message: &str) -> Self {
        Self {
            status: 422,
            code: Some(code.into()),
            message: message.to_owned(),
            current_revision: None,
            retry_after: None,
        }
    }

    pub(crate) fn http_io(error: reqwest::Error) -> Self {
        let transient =
            error.is_connect() || error.is_timeout() || error.is_body() || error.is_request();
        let mut result = Self::transport(error.to_string());
        if transient {
            result.code = Some("NETWORK_UNAVAILABLE".into());
        }
        result
    }

    pub const RETRY_EXHAUSTED: &str = "RETRY_EXHAUSTED";
    const TRANSIENT_CODES: &[&str] = &[
        "EDGE_RESOURCE_LIMIT",
        "EDGE_TEMPORARILY_UNAVAILABLE",
        "NETWORK_UNAVAILABLE",
        "STORAGE_UNAVAILABLE",
        "INDEX_UNAVAILABLE",
        "RATE_LIMITED",
    ];

    pub fn is_exhausted(&self) -> bool {
        self.code.as_deref() == Some(Self::RETRY_EXHAUSTED)
    }

    /// Explicit quota and policy errors need operator action.
    pub fn is_transient(&self) -> bool {
        match self.code.as_deref() {
            Some(code) => Self::TRANSIENT_CODES.contains(&code),
            None => matches!(self.status, 429 | 500 | 502 | 503 | 504 | 520..=524),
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

impl ClientError {
    pub(crate) fn from_response(response: reqwest::blocking::Response) -> Self {
        use std::time::{Duration, SystemTime};
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| {
                value
                    .parse::<u64>()
                    .map(Duration::from_secs)
                    .ok()
                    .or_else(|| {
                        httpdate::parse_http_date(value)
                            .ok()
                            .map(|date| date.duration_since(SystemTime::now()).unwrap_or_default())
                    })
            });
        let body = response.text().unwrap_or_default();
        match serde_json::from_str::<ErrorShape>(&body) {
            Ok(shape) => ClientError {
                status,
                retry_after,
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
                    retry_after,
                    code: code.map(str::to_owned),
                    message,
                    current_revision: None,
                }
            }
        }
    }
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
            retry_after: None,
            code: Some(error.code().into()),
            message: error.to_string(),
            current_revision: error.current_revision().map(str::to_owned),
        }
    }
}
