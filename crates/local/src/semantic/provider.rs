//! One physical embedding request per admitted attempt. This client lives on the native projection thread.
use super::config::{Config, Space};
use brains_domain::{DomainError, DomainResult};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub struct Provider {
    http: Client,
    ledger: PathBuf,
}

#[derive(Default, Serialize, Deserialize)]
struct Usage {
    day: u64,
    requests: u32,
}

#[derive(Deserialize)]
struct Response {
    model: String,
    data: Vec<Embedding>,
}
#[derive(Deserialize)]
struct Embedding {
    index: usize,
    embedding: Vec<f32>,
}

impl Provider {
    pub fn new(dir: &Path) -> DomainResult<Self> {
        let http = Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .build()
            .map_err(|_| unavailable("could not initialize the embedding client"))?;
        Ok(Self {
            http,
            ledger: dir.join("semantic-usage.json"),
        })
    }

    fn allowance(ledger: &Path, ceiling: u32) -> DomainResult<Usage> {
        let day = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| DomainError::ResourcePolicy("invalid UTC clock".into()))?
            .as_secs()
            / 86400;
        let mut usage: Usage = match std::fs::read(ledger) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| {
                DomainError::ResourcePolicy("invalid native embedding usage ledger".into())
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Usage::default(),
            Err(_) => {
                return Err(DomainError::ResourcePolicy(
                    "cannot read native embedding usage ledger".into(),
                ));
            }
        };
        if usage.day < day {
            usage = Usage { day, requests: 0 };
        }
        if usage.day > day || usage.requests >= ceiling {
            return Err(DomainError::QuotaExceeded {
                rule: "native_embeddings.requests_per_utc_day".into(),
                reset_at: usage
                    .day
                    .checked_add(1)
                    .and_then(|d| d.checked_mul(86400))
                    .and_then(|seconds| i64::try_from(seconds).ok()),
            });
        }
        Ok(usage)
    }

    pub fn allowed(ledger: &Path, config: &Config, space: &Space) -> DomainResult<()> {
        let endpoint = config.endpoint_for(space)?;
        if endpoint
            .api_key_env
            .as_ref()
            .is_some_and(|var| std::env::var(var).ok().is_none_or(|s| s.is_empty()))
        {
            return Err(DomainError::ResourcePolicy(
                "configured embedding credential is unavailable".into(),
            ));
        }
        Self::allowance(ledger, config.max_requests_per_day).map(|_| ())
    }
    fn admit(&self, ceiling: u32) -> DomainResult<()> {
        let mut usage = Self::allowance(&self.ledger, ceiling)?;
        usage.requests += 1;
        // The data-directory owner and its single projection thread serialize all admissions.
        brains_adapter_fs::atomic_write(
            &self.ledger,
            &serde_json::to_vec(&usage)
                .map_err(|_| unavailable("cannot encode embedding usage"))?,
        )
    }

    pub fn embed(&self, config: &Config, space: &Space, text: &str) -> DomainResult<Vec<f32>> {
        let endpoint = config.endpoint_for(space)?;
        let mut request = self
            .http
            .post(&endpoint.url)
            .json(&serde_json::json!({"model":space.model,"input":text,"encoding_format":"float"}));
        if let Some(name) = &endpoint.api_key_env {
            let key = std::env::var(name)
                .ok()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    DomainError::ResourcePolicy(
                        "configured embedding credential is unavailable".into(),
                    )
                })?;
            request = request.bearer_auth(key);
        }
        self.admit(config.max_requests_per_day)?;
        let response = request
            .send()
            .map_err(|_| unavailable("embedding endpoint request failed"))?;
        if !response.status().is_success() {
            return Err(unavailable(&format!(
                "embedding endpoint returned HTTP {}",
                response.status().as_u16()
            )));
        }
        let limit = (space.dimensions * 32 + 4096) as u64;
        let mut bytes = Vec::new();
        response
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| unavailable("incomplete embeddings response"))?;
        if bytes.len() as u64 > limit {
            return Err(unavailable("oversize embeddings response"));
        }
        let response: Response = serde_json::from_slice(&bytes)
            .map_err(|_| unavailable("invalid embeddings response"))?;
        let mut data = response.data;
        if response.model != space.model || data.len() != 1 {
            return Err(unavailable(
                "embedding identity or result count differs from the requested model",
            ));
        }
        let e = data.pop().expect("one embedding");
        if e.index != 0
            || e.embedding.len() != space.dimensions
            || e.embedding.iter().any(|v| !v.is_finite())
            || !e.embedding.iter().any(|v| *v != 0.0)
        {
            return Err(unavailable(
                "embedding dimensions or values differ from the configured space",
            ));
        }
        Ok(e.embedding)
    }
}

pub fn unavailable(reason: &str) -> DomainError {
    DomainError::IndexUnavailable(reason.to_owned())
}
