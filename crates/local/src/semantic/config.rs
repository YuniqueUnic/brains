//! The owner supplies network destinations and secrets by name, outside vault content.
use brains_domain::{DomainError, DomainResult};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, net::IpAddr};

fn chunk_default() -> usize {
    1024
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub endpoints: BTreeMap<String, Endpoint>,
    pub endpoint: String,
    pub model: String,
    pub dimensions: usize,
    pub max_requests_per_day: u32,
    #[serde(default = "chunk_default")]
    pub chunk_chars: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub url: String,
    pub api_key_env: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    pub url: String,
    pub model: String,
    pub dimensions: usize,
    pub chunk_chars: usize,
    pub version: i64,
}

impl Config {
    pub fn validate(&mut self) -> DomainResult<Space> {
        let invalid = |why: &str| DomainError::InvalidArgument(why.to_owned());
        if self.model.trim().is_empty()
            || self.model.len() > 256
            || !(1..=16_384).contains(&self.dimensions)
            || !(1..=8192).contains(&self.chunk_chars)
        {
            return Err(invalid(
                "semantic model, dimensions (1..16384) or chunk_chars (1..8192) is invalid",
            ));
        }
        let mut urls = std::collections::BTreeSet::new();
        for endpoint in self.endpoints.values_mut() {
            let url = Url::parse(&endpoint.url).map_err(|_| invalid("invalid embeddings URL"))?;
            let loopback = url.host_str().is_some_and(|h| {
                h.trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
            });
            if url.host_str().is_none()
                || !(url.scheme() == "https" || (loopback && url.scheme() == "http"))
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(invalid(
                    "embedding endpoints require HTTPS or a literal loopback HTTP address, without URL credentials, query or fragment",
                ));
            }
            if endpoint.api_key_env.as_deref().is_some_and(|s| {
                s.is_empty()
                    || !s.bytes().enumerate().all(|(i, c)| {
                        c == b'_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())
                    })
            }) {
                return Err(invalid("api_key_env must name an environment variable"));
            }
            endpoint.url = url.to_string();
            if !urls.insert(endpoint.url.clone()) {
                return Err(invalid(
                    "each semantic endpoint URL must have one credential definition",
                ));
            }
        }
        let target = self
            .endpoints
            .get(&self.endpoint)
            .ok_or_else(|| invalid("target semantic endpoint is not configured"))?;
        Ok(Space {
            url: target.url.clone(),
            model: self.model.clone(),
            dimensions: self.dimensions,
            chunk_chars: self.chunk_chars,
            version: brains_ports::VECTOR_INDEX_VERSION,
        })
    }

    pub fn endpoint_for(&self, space: &Space) -> DomainResult<&Endpoint> {
        self.endpoints
            .values()
            .find(|e| e.url == space.url)
            .ok_or_else(|| {
                DomainError::ResourcePolicy(
                    "the active generation's endpoint is no longer configured".into(),
                )
            })
    }
}

/// Consecutive Unicode scalar values, without overlap or byte replacement.
pub fn chunks(text: &str, cap: usize) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let end = rest
            .char_indices()
            .nth(cap)
            .map_or(rest.len(), |(offset, _)| offset);
        let (chunk, tail) = rest.split_at(end);
        rest = tail;
        Some(chunk)
    })
}
