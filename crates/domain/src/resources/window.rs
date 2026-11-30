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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixedPeriod {
    pub start: i64,
    pub end: i64,
}

impl From<FixedPeriod> for UsageWindow {
    fn from(period: FixedPeriod) -> Self {
        Self {
            start: period.start,
            end: Some(period.end),
        }
    }
}

/// Existing fixed periods keep their ledger identity when a monthly schedule takes over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum BillingCycle {
    Fixed(FixedPeriod),
    Monthly {
        anchor_day: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        carry: Option<FixedPeriod>,
    },
}

impl BillingCycle {
    pub fn monthly(anchor_day: u8) -> Self {
        Self::Monthly {
            anchor_day,
            carry: None,
        }
    }

    pub fn validate(&self) -> DomainResult<()> {
        let period = match self {
            Self::Fixed(period) => Some(period),
            Self::Monthly {
                anchor_day: 1..=31,
                carry,
            } => carry.as_ref(),
            Self::Monthly { .. } => {
                return Err(DomainError::InvalidArgument(
                    "monthly billing day must be from 1 through 31".into(),
                ));
            }
        };
        if period.is_some_and(|period| period.start >= period.end) {
            return Err(DomainError::InvalidArgument(
                "billing period needs a start before its end".into(),
            ));
        }
        Ok(())
    }

    /// A previous fixed ledger remains charged until the first full renewal after its end.
    fn carried_end(&self, charged_until: i64) -> DomainResult<Option<i64>> {
        match self {
            Self::Monthly {
                anchor_day,
                carry: Some(previous),
            } if charged_until >= previous.end => {
                let last = OffsetDateTime::from_unix_timestamp(previous.end - 1)
                    .map_err(|e| DomainError::InvalidArgument(e.to_string()))?;
                Ok(Some(monthly_period(*anchor_day, last)?.end))
            }
            _ => Ok(None),
        }
    }

    fn periods_at(&self, now: OffsetDateTime) -> DomainResult<(FixedPeriod, FixedPeriod)> {
        self.validate()?;
        let (anchor_day, carry) = match self {
            Self::Fixed(period) => return Ok((*period, *period)),
            Self::Monthly { anchor_day, carry } => (anchor_day, carry),
        };
        let period = monthly_period(*anchor_day, now)?;
        if let Some(previous) = carry
            && period.start < previous.end
            && period.end > previous.start
        {
            // Never grant a second allowance during any month overlapping the fixed period.
            let end = self
                .carried_end(previous.end)?
                .expect("active carry has a fixed end");
            return Ok((
                FixedPeriod {
                    start: previous.start,
                    end,
                },
                *previous,
            ));
        }
        Ok((period, period))
    }

    pub fn window_at(&self, now: OffsetDateTime) -> DomainResult<UsageWindow> {
        self.periods_at(now).map(|(period, _)| period.into())
    }

    fn updated(
        previous: Option<&Self>,
        requested: Option<Self>,
        charged_until: Option<i64>,
        now: OffsetDateTime,
    ) -> DomainResult<Option<Self>> {
        if previous == requested.as_ref() {
            return Ok(requested);
        }
        if let (
            Some(Self::Monthly {
                anchor_day: old, ..
            }),
            Some(Self::Monthly { anchor_day, .. }),
        ) = (previous, &requested)
            && old == anchor_day
        {
            return Ok(previous.cloned());
        }
        let old = previous.map(|c| c.periods_at(now)).transpose()?;
        let new = requested.as_ref().map(|c| c.periods_at(now)).transpose()?;
        if let (Some(Self::Fixed(fixed)), Some(Self::Monthly { anchor_day, .. }), Some((active, _))) =
            (previous, &requested, new)
            && old != new
            && fixed.start <= now.unix_timestamp()
            && active.start < fixed.end
        {
            // Include charges in flight while settings are saved.
            return Ok(Some(Self::Monthly {
                anchor_day: *anchor_day,
                carry: Some(*fixed),
            }));
        }
        if let Some(boundary) = charged_until
            && old != new
            && new.is_none_or(|(active, _)| active.start < boundary)
        {
            let renewal = OffsetDateTime::from_unix_timestamp(boundary)
                .ok()
                .and_then(|t| {
                    t.format(&time::format_description::well_known::Rfc3339)
                        .ok()
                })
                .unwrap_or_else(|| format!("Unix time {boundary}"));
            return Err(DomainError::InvalidArgument(format!(
                "This billing period has recorded usage. Keep its schedule or choose a renewal day whose current period starts on or after {renewal}. A fixed period can be switched to monthly while keeping its usage."
            )));
        }
        Ok(requested)
    }
}

fn monthly_period(anchor_day: u8, now: OffsetDateTime) -> DomainResult<FixedPeriod> {
    let now = now.to_offset(UtcOffset::UTC);
    let month = now.month();
    let year = now.year();
    let boundary = |year, month: Month| {
        Date::from_calendar_date(year, month, anchor_day.min(month.length(year)))
            .map(|d| d.midnight().assume_utc().unix_timestamp())
            .map_err(|e| DomainError::InvalidArgument(e.to_string()))
    };
    let this = boundary(year, month)?;
    let (start, end) = if now.unix_timestamp() < this {
        (
            boundary(year - i32::from(month == Month::January), month.previous())?,
            this,
        )
    } else {
        (
            this,
            boundary(year + i32::from(month == Month::December), month.next())?,
        )
    };
    Ok(FixedPeriod { start, end })
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ResourceContext {
    #[serde(default)]
    pub billing_cycles: BTreeMap<String, Option<BillingCycle>>,
    /// Persist extended, accounted boundaries across subsequent schedule changes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    accounted_through: BTreeMap<String, i64>,
    pub gateway_log_generation: Option<String>,
}

impl ResourceContext {
    pub fn update_cycle(
        &mut self,
        id: String,
        requested: Option<BillingCycle>,
        recorded_end: Option<i64>,
        now: OffsetDateTime,
    ) -> DomainResult<()> {
        let previous = self.billing_cycles.get(&id).and_then(Option::as_ref);
        let carry_end = match (previous, recorded_end) {
            (Some(schedule), Some(charged)) => schedule.carried_end(charged)?,
            _ => None,
        };
        let protected_end = recorded_end
            .max(carry_end)
            .max(self.accounted_through.get(&id).copied());
        let schedule = BillingCycle::updated(previous, requested, protected_end, now)?;
        if let Some(end) = carry_end {
            let saved = self.accounted_through.entry(id.clone()).or_insert(end);
            *saved = (*saved).max(end);
        }
        self.billing_cycles.insert(id, schedule);
        Ok(())
    }
}

impl Window {
    pub fn resolve(
        &self,
        now: OffsetDateTime,
        context: &ResourceContext,
    ) -> DomainResult<UsageWindow> {
        self.resolved_windows(now, context)
            .map(|(active, _)| active)
    }

    pub(super) fn resolved_windows(
        &self,
        now: OffsetDateTime,
        context: &ResourceContext,
    ) -> DomainResult<(UsageWindow, UsageWindow)> {
        match self {
            Self::None => {
                let window=UsageWindow {start:0,end:None};
                Ok((window.clone(),window))
            },
            Self::BillingCycle { r#ref } => context.billing_cycles.get(r#ref).and_then(Option::as_ref)
                .map(|cycle| cycle.periods_at(now)).transpose()?
                .filter(|(w,_)| w.start <= now.unix_timestamp() && now.unix_timestamp() < w.end)
                .map(|(window,ledger)| (window.into(),ledger.into()))
                .ok_or_else(|| DomainError::ResourcePolicy(format!("billing cycle {ref} is unconfigured or expired; a vault administrator can set the provider’s UTC billing day or current period in Usage & allowances → Billing periods"))),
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
                let window=UsageWindow { start, end: Some(start+seconds) };
                Ok((window.clone(),window))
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
