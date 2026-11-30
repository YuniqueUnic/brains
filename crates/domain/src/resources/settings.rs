//! Editable policy snapshots; usage and provider meter identity remain separate.

use super::*;
use serde::{Deserialize, Serialize};

pub const CLOUDFLARE_FREE_PROFILE: &str =
    include_str!("../../resources/cloudflare-free-2026-10-27.json");

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResourceSettings {
    pub revision: String,
    pub enforced: bool,
    pub profile: ResourceProfile,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuleUpdate {
    pub id: String,
    pub limit: ProviderLimit,
    pub policy: UsagePolicy,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BillingCycleUpdate {
    pub id: String,
    pub anchor_day: Option<u8>,
    pub start: Option<i64>,
    pub end: Option<i64>,
}

impl BillingCycleUpdate {
    pub fn cycle(&self) -> crate::DomainResult<Option<BillingCycle>> {
        let value = match (self.anchor_day, self.start, self.end) {
            (None, None, None) => return Ok(None),
            (Some(anchor_day), None, None) => BillingCycle::monthly(anchor_day),
            (None, Some(start), Some(end)) => BillingCycle::Fixed(FixedPeriod { start, end }),
            _ => {
                return Err(crate::DomainError::InvalidArgument(
                    "enter either a monthly billing day or both fixed period dates".into(),
                ));
            }
        };
        value.validate()?;
        Ok(Some(value))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResourceSettingsUpdate {
    pub expected_revision: String,
    pub enforced: bool,
    pub policy: PolicyDefaults,
    pub rules: Vec<RuleUpdate>,
    pub billing_cycles: Vec<BillingCycleUpdate>,
}
