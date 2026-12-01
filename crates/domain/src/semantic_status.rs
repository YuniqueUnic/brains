//! Operator-visible state of a native model-space projection.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GenerationPhase {
    Building,
    Validating,
    Active,
    Rejected,
}

impl GenerationPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Building => "building",
            Self::Validating => "validating",
            Self::Active => "active",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitReason {
    Quota,
    Credentials,
    Unavailable,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BuildWait {
    pub reason: WaitReason,
    pub message: String,
    /// Earliest retry time, in seconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at_unix_seconds: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GenerationStatus {
    pub model_id: String,
    pub phase: GenerationPhase,
    pub ready: u64,
    pub pending: u64,
    pub skipped: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<BuildWait>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub echoed_model: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectionStatus {
    pub target: GenerationStatus,
    /// Present only while a different active generation continues to serve queries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<GenerationStatus>,
}

/// Automatic projection repairs must not activate a migrated provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReindexIntent {
    Requested,
    Repair,
}
