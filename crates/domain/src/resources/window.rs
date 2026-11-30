use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use time::{Date, Month, OffsetDateTime, UtcOffset};

use crate::{DomainError, DomainResult};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Window {
    None,
    Calendar {
        size: u32,
        unit: String,
        timezone: String,
    },
    BillingCycle {
        r#ref: String,
    },
    Rolling {
        size: u32,
        unit: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageWindow {
    pub start: i64,
    pub end: Option<i64>,
}

/// The distinct shapes preserve existing fixed-period profiles and ledger keys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum BillingCycle {
    Fixed { start: i64, end: i64 },
    Monthly { anchor_day: u8 },
}

impl BillingCycle {
    pub fn validate(&self) -> DomainResult<()> {
        match *self {
            Self::Fixed { start, end } if start < end => Ok(()),
            Self::Monthly { anchor_day: 1..=31 } => Ok(()),
            Self::Fixed { .. } => Err(DomainError::InvalidArgument(
                "billing period needs a start before its end".into(),
            )),
            Self::Monthly { .. } => Err(DomainError::InvalidArgument(
                "monthly billing day must be from 1 through 31".into(),
            )),
        }
    }

    pub fn window_at(&self, now: OffsetDateTime) -> DomainResult<UsageWindow> {
        self.validate()?;
        let (start, end) = match *self {
            Self::Fixed { start, end } => (start, end),
            Self::Monthly { anchor_day } => {
                let now = now.to_offset(UtcOffset::UTC);
                let month = now.month();
                let year = now.year();
                let boundary = |year, month: Month| {
                    Date::from_calendar_date(year, month, anchor_day.min(month.length(year)))
                        .map(|d| d.midnight().assume_utc().unix_timestamp())
                        .map_err(|e| DomainError::InvalidArgument(e.to_string()))
                };
                let this = boundary(year, month)?;
                if now.unix_timestamp() < this {
                    (
                        boundary(year - i32::from(month == Month::January), month.previous())?,
                        this,
                    )
                } else {
                    (
                        this,
                        boundary(year + i32::from(month == Month::December), month.next())?,
                    )
                }
            }
        };
        Ok(UsageWindow {
            start,
            end: Some(end),
        })
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ResourceContext {
    #[serde(default)]
    pub billing_cycles: BTreeMap<String, Option<BillingCycle>>,
    pub gateway_log_generation: Option<String>,
}

impl Window {
    pub fn resolve(
        &self,
        now: OffsetDateTime,
        context: &ResourceContext,
    ) -> DomainResult<UsageWindow> {
        match self {
            Self::None => Ok(UsageWindow {
                start: 0,
                end: None,
            }),
            Self::BillingCycle { r#ref } => context
                .billing_cycles
                .get(r#ref)
                .and_then(Option::as_ref)
                .map(|cycle| cycle.window_at(now))
                .transpose()?
                .filter(|w| {
                    w.start <= now.unix_timestamp()
                        && w.end.is_some_and(|end| now.unix_timestamp() < end)
                })
                .ok_or_else(|| {
                    DomainError::ResourcePolicy(format!(
                        "billing cycle {ref} is unconfigured or expired; a vault administrator can set the provider’s UTC billing day or current period in Usage & allowances → Billing periods"
                    ))
                }),
            Self::Calendar {
                size,
                unit,
                timezone,
            } => {
                if timezone != "UTC" {
                    return Err(DomainError::ResourcePolicy(format!(
                        "calendar timezone {timezone} is not supported by this runtime"
                    )));
                }
                let seconds = interval_seconds(*size, unit)?;
                let start = now.unix_timestamp().div_euclid(seconds) * seconds;
                Ok(UsageWindow {
                    start,
                    end: Some(start + seconds),
                })
            }
            Self::Rolling { .. } => Err(DomainError::ResourcePolicy(
                "rolling rate limits are enforced by their provider, not by a fixed-window counter"
                    .into(),
            )),
        }
    }
}

fn interval_seconds(size: u32, unit: &str) -> DomainResult<i64> {
    let base: i64 = match unit {
        "second" => 1,
        "minute" => 60,
        "hour" => 3600,
        "day" => 86400,
        _ => {
            return Err(DomainError::InvalidArgument(format!(
                "unsupported calendar unit: {unit}"
            )));
        }
    };
    if size == 0 {
        return Err(DomainError::InvalidArgument(
            "window size must be positive".into(),
        ));
    }
    Ok(base * i64::from(size))
}
