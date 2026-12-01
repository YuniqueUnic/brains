//! One admission and one durable debit per physical request, shared by both native clients.
use super::config::{Config, Space};
use brains_domain::{
    DomainError, DomainResult,
    semantic_status::{BuildWait, WaitReason},
};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::Read,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub struct Provider {
    http: Client,
    admission: Arc<Admission>,
}
pub struct Admission {
    ledger: PathBuf,
    gate: Mutex<Gate>,
}
#[derive(Default)]
struct Gate {
    closed: bool,
    cooldown: BTreeMap<String, BuildWait>,
}
pub struct Vector {
    pub values: Vec<f32>,
    pub echoed_model: Option<String>,
}

#[derive(Debug)]
pub enum EmbedError {
    Local(BuildWait),
    Waiting(BuildWait),
    CheckInput(String),
    Input(String),
    Rejected(String),
}
impl EmbedError {
    fn waiting(
        reason: WaitReason,
        message: impl Into<String>,
        retry_at_unix_seconds: Option<i64>,
    ) -> Self {
        Self::Waiting(BuildWait {
            reason,
            message: message.into(),
            retry_at_unix_seconds,
        })
    }
    fn unavailable(message: impl Into<String>) -> Self {
        Self::waiting(WaitReason::Unavailable, message, None)
    }

    pub fn domain(&self) -> DomainError {
        match self {
            Self::Local(w) | Self::Waiting(w) => match w.reason {
                WaitReason::Quota => DomainError::QuotaExceeded {
                    rule: w.message.clone(),
                    reset_at: w.retry_at_unix_seconds,
                },
                WaitReason::Credentials => DomainError::ResourcePolicy(w.message.clone()),
                WaitReason::Unavailable => unavailable(&w.message),
            },
            Self::Input(s) | Self::CheckInput(s) | Self::Rejected(s) => unavailable(s),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Usage {
    day: u64,
    requests: u32,
}

#[derive(Deserialize)]
struct Response {
    model: Option<String>,
    data: Vec<Embedding>,
}
#[derive(Deserialize)]
struct Embedding {
    index: usize,
    embedding: Vec<f32>,
}

fn utc_seconds() -> Result<u64, EmbedError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| EmbedError::unavailable("invalid UTC clock"))
}
const DAILY_RULE: &str = "native_embeddings.requests_per_utc_day";
pub fn cooling_down(wait: &BuildWait) -> bool {
    wait.message != DAILY_RULE
        && wait
            .retry_at_unix_seconds
            .is_some_and(|end| utc_seconds().is_ok_and(|now| now < end.max(0) as u64))
}
fn parse_retry_at_unix_seconds(value: &str) -> Option<i64> {
    let seconds = if let Ok(delta) = value.parse::<u64>() {
        utc_seconds().ok()?.checked_add(delta)?
    } else {
        httpdate::parse_http_date(value)
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs()
    };
    i64::try_from(seconds).ok()
}
fn credential(config: &Config, space: &Space) -> Result<Option<String>, EmbedError> {
    let endpoint = config
        .endpoint_for(space)
        .map_err(|e| EmbedError::unavailable(e.to_string()))?;
    endpoint
        .api_key_env
        .as_ref()
        .map(|name| {
            std::env::var(name)
                .ok()
                .filter(|key| {
                    !key.is_empty() && reqwest::header::HeaderValue::from_str(key).is_ok()
                })
                .ok_or_else(|| {
                    EmbedError::Local(BuildWait {
                        reason: WaitReason::Credentials,
                        message: "configured embedding credential is unavailable or invalid".into(),
                        retry_at_unix_seconds: None,
                    })
                })
        })
        .transpose()
}

impl Admission {
    pub fn new(ledger: PathBuf) -> Self {
        Self {
            ledger,
            gate: Mutex::default(),
        }
    }
    pub fn close(&self) {
        self.gate.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
    }

    fn allowance(&self, ceiling: u32) -> Result<Usage, EmbedError> {
        let day = utc_seconds()? / 86_400;
        let mut usage: Usage = match std::fs::read(&self.ledger) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| EmbedError::unavailable("invalid native embedding usage ledger"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Usage::default(),
            Err(_) => {
                return Err(EmbedError::unavailable(
                    "cannot read native embedding usage ledger",
                ));
            }
        };
        if usage.day < day {
            usage = Usage { day, requests: 0 };
        }
        if usage.day > day || usage.requests >= ceiling {
            let reset = usage
                .day
                .checked_add(1)
                .and_then(|d| d.checked_mul(86_400))
                .and_then(|s| i64::try_from(s).ok());
            return Err(EmbedError::Local(BuildWait {
                reason: WaitReason::Quota,
                message: DAILY_RULE.into(),
                retry_at_unix_seconds: reset,
            }));
        }
        Ok(usage)
    }
    fn open_gate(&self, space: &Space) -> Result<std::sync::MutexGuard<'_, Gate>, EmbedError> {
        let gate = self
            .gate
            .lock()
            .map_err(|_| EmbedError::unavailable("embedding admission lock poisoned"))?;
        if gate.closed {
            return Err(EmbedError::unavailable("native semantic worker closed"));
        }
        if let Some(wait) = gate.cooldown.get(&space.url).filter(|w| cooling_down(w)) {
            return Err(EmbedError::Waiting(wait.clone()));
        }
        Ok(gate)
    }
    pub fn allowed(&self, config: &Config, space: &Space) -> Result<(), EmbedError> {
        credential(config, space)?;
        let _gate = self.open_gate(space)?;
        self.allowance(config.max_requests_per_day).map(|_| ())
    }
    fn debit(&self, space: &Space, ceiling: u32) -> Result<(), EmbedError> {
        let _gate = self.open_gate(space)?;
        let mut usage = self.allowance(ceiling)?;
        usage.requests += 1;
        let bytes = serde_json::to_vec(&usage)
            .map_err(|_| EmbedError::unavailable("cannot encode embedding usage"))?;
        brains_adapter_fs::private_file::write(&self.ledger, bytes.as_slice())
            .map_err(|_| EmbedError::unavailable("cannot persist embedding usage"))
    }
}

impl Provider {
    pub fn new(admission: Arc<Admission>, timeout: Duration) -> DomainResult<Self> {
        let http = Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .build()
            .map_err(|_| unavailable("could not initialize the embedding client"))?;
        Ok(Self { http, admission })
    }

    pub fn embed(&self, config: &Config, space: &Space, text: &str) -> Result<Vector, EmbedError> {
        let key = credential(config, space)?;
        let mut request = self
            .http
            .post(&space.url)
            .json(&serde_json::json!({"model":space.model,"input":text,"encoding_format":"float"}));
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        let request = request
            .build()
            .map_err(|_| EmbedError::Rejected("invalid embedding request".into()))?;
        self.admission.debit(space, config.max_requests_per_day)?;
        let response = self
            .http
            .execute(request)
            .map_err(|_| EmbedError::unavailable("embedding endpoint request failed"))?;
        let code = response.status();
        if !code.is_success() {
            let message = format!("embedding endpoint returned HTTP {}", code.as_u16());
            let retry_at_unix_seconds = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|h| h.to_str().ok())
                .and_then(parse_retry_at_unix_seconds);
            let error = match code.as_u16() {
                401 | 403 => {
                    EmbedError::waiting(WaitReason::Credentials, message, retry_at_unix_seconds)
                }
                402 | 429 => EmbedError::waiting(WaitReason::Quota, message, retry_at_unix_seconds),
                408 | 409 | 425 | 500..=599 => {
                    EmbedError::waiting(WaitReason::Unavailable, message, retry_at_unix_seconds)
                }
                413 => EmbedError::Input(message),
                // Endpoints also use these codes for an unknown model or malformed request schema.
                // A control input distinguishes a document-specific rejection from a broken service.
                400 | 422 => EmbedError::CheckInput(message),
                300..=499 => EmbedError::Rejected(message),
                _ => EmbedError::unavailable(message),
            };
            if let EmbedError::Waiting(wait) = &error
                && cooling_down(wait)
            {
                self.admission
                    .gate
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .cooldown
                    .insert(space.url.clone(), wait.clone());
            }
            return Err(error);
        }
        let limit = (space.dimensions * 32 + 4096) as u64;
        let mut bytes = Vec::new();
        response
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| EmbedError::unavailable("incomplete embeddings response"))?;
        if bytes.len() as u64 > limit {
            return Err(EmbedError::Rejected("oversize embeddings response".into()));
        }
        let response: Response = serde_json::from_slice(&bytes)
            .map_err(|_| EmbedError::Rejected("invalid embeddings response".into()))?;
        let [e]: [Embedding; 1] = response
            .data
            .try_into()
            .map_err(|_| EmbedError::Rejected("expected one embedding".into()))?;
        if e.index != 0
            || e.embedding.len() != space.dimensions
            || e.embedding.iter().any(|v| !v.is_finite())
            || !e.embedding.iter().any(|v| *v != 0.0)
        {
            return Err(EmbedError::Rejected(
                "embedding dimensions or values differ from the configured space".into(),
            ));
        }
        // The configured space owns identity. Proxies may echo their underlying model name.
        let echoed_model = response
            .model
            .map(|s| s.chars().filter(|c| !c.is_control()).take(256).collect());
        Ok(Vector {
            values: e.embedding,
            echoed_model,
        })
    }
}
pub fn unavailable(reason: &str) -> DomainError {
    DomainError::IndexUnavailable(reason.to_owned())
}
