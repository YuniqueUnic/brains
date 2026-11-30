use crate::{DomainError, resources::*};

mod observations;

fn profile() -> ResourceProfile {
    ResourceProfile::parse(CLOUDFLARE_FREE_PROFILE).unwrap()
}

#[test]
fn capacity_measurements_keep_their_identity_when_display_units_change() {
    let mut profile = profile();
    let original = profile
        .capacity("d1", "storage", "database", 10_000_000.0)
        .unwrap();
    let rule = profile
        .rules
        .iter_mut()
        .find(|rule| rule.id == "d1-database-storage")
        .unwrap();
    rule.id = "storage-alias".into();
    rule.measure.unit = "GB".into();
    rule.limit = ProviderLimit::Ceiling { value: 0.5 };
    rule.policy.maximum = Some(0.4);
    let changed = profile
        .capacity("d1", "storage", "database", 10_000_000.0)
        .unwrap();
    assert_eq!(original.key, changed.key);
    assert_eq!(changed.amount, 10_000_000.0);
    assert_eq!(changed.limit, 400_000_000.0);
}

#[test]
fn policy_edits_keep_consumption_identity_and_calendar_reset_changes_only_bucket() {
    let mut profile = profile();
    let now = time::OffsetDateTime::from_unix_timestamp(1_793_059_200).unwrap();
    let first = profile
        .charge(
            "workers",
            "requests",
            1.0,
            "account",
            UsageEvidence::Bounded,
            now,
        )
        .unwrap();
    assert_eq!(first.limit, 80_000.0);
    profile.profile.id = "updated-price-snapshot".into();
    let rule = profile
        .rules
        .iter_mut()
        .find(|rule| rule.id == "worker-requests")
        .unwrap();
    rule.id = "request-alias".into();
    rule.policy.maximum = Some(600.0);
    let changed = profile
        .charge(
            "workers",
            "requests",
            1.0,
            "account",
            UsageEvidence::Bounded,
            now,
        )
        .unwrap();
    assert_eq!(first.key, changed.key);
    assert_eq!(changed.limit, 600.0);
    let next = profile
        .charge(
            "workers",
            "requests",
            1.0,
            "account",
            UsageEvidence::Bounded,
            now + time::Duration::days(1),
        )
        .unwrap();
    assert_ne!(changed.key, next.key);
    assert_eq!(changed.meter, next.meter);
}

#[test]
fn unknown_cost_needs_explicit_observation_and_retains_evidence() {
    let mut profile = profile();
    let now = time::OffsetDateTime::now_utc();
    assert!(matches!(
        profile.charge(
            "workers_ai",
            "compute",
            0.0,
            "account",
            UsageEvidence::Unknown,
            now
        ),
        Err(DomainError::ResourcePolicy(_))
    ));
    profile
        .rules
        .iter_mut()
        .find(|rule| rule.id == "workers-ai-neurons")
        .unwrap()
        .policy
        .when_charge_unknown = Some(AdmissionAction::Observe);
    let observed = profile
        .charge(
            "workers_ai",
            "compute",
            0.0,
            "account",
            UsageEvidence::Unknown,
            now,
        )
        .unwrap();
    assert_eq!(observed.evidence, UsageEvidence::Unknown);
}

#[test]
fn unrelated_unknown_catalog_entries_do_not_block_known_meters() {
    let profile = profile();
    let now = time::OffsetDateTime::now_utc();
    assert!(
        profile
            .charge(
                "workers",
                "requests",
                1.0,
                "account",
                UsageEvidence::Bounded,
                now
            )
            .is_ok()
    );
    assert!(matches!(
        profile.charge(
            "r2",
            "class_a_operations",
            1.0,
            "account",
            UsageEvidence::Bounded,
            now
        ),
        Err(DomainError::ResourcePolicy(_))
    ));
}

#[test]
fn fractional_storage_allowance_is_normalized_before_rounding() {
    let mut profile = profile();
    let rule = profile
        .rules
        .iter_mut()
        .find(|rule| rule.id == "d1-account-storage")
        .unwrap();
    rule.limit = ProviderLimit::Allowance { value: 0.5 };
    assert_eq!(
        rule.effective_limit(&profile.policy).unwrap(),
        Some(400_000_000.0)
    );
}

#[test]
fn cropped_vectors_are_normalized_and_invalid_shapes_are_rejected() {
    assert_eq!(
        crate::retrieval::normalize_prefix(&[3.0, 4.0, 9.0], 2).unwrap(),
        vec![0.6, 0.8]
    );
    assert!(crate::retrieval::normalize_prefix(&[0.0, 0.0], 2).is_err());
    assert!(crate::retrieval::normalize_prefix(&[1.0], 2).is_err());
    assert!(crate::retrieval::normalize_prefix(&[f32::NAN], 1).is_err());
}

#[test]
fn monthly_billing_renews_at_utc_midnight_and_retains_its_anchor_after_a_short_month() {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    let at = |s| OffsetDateTime::parse(s, &Rfc3339).unwrap();
    let cycle = BillingCycle::monthly(31);
    for (instant, start, end) in [
        (
            "2024-02-28T23:59:59Z",
            "2024-01-31T00:00:00Z",
            "2024-02-29T00:00:00Z",
        ),
        (
            "2024-02-28T19:00:00-05:00",
            "2024-02-29T00:00:00Z",
            "2024-03-31T00:00:00Z",
        ),
        (
            "2025-02-28T00:00:00Z",
            "2025-02-28T00:00:00Z",
            "2025-03-31T00:00:00Z",
        ),
        (
            "2025-12-31T00:00:00Z",
            "2025-12-31T00:00:00Z",
            "2026-01-31T00:00:00Z",
        ),
    ] {
        let window = cycle.window_at(at(instant)).unwrap();
        assert_eq!(
            (window.start, window.end),
            (at(start).unix_timestamp(), Some(at(end).unix_timestamp()))
        );
    }
}

#[test]
fn charged_fixed_period_survives_monthly_adoption_and_later_schedule_edits() {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    let at = |s| OffsetDateTime::parse(s, &Rfc3339).unwrap();
    let nov1 = at("2026-11-01T00:00:00Z").unix_timestamp();
    let nov28 = at("2026-11-28T00:00:00Z").unix_timestamp();
    let dec10 = at("2026-12-10T00:00:00Z").unix_timestamp();
    let jan10 = at("2027-01-10T00:00:00Z").unix_timestamp();
    let mut profile = profile();
    let fixed = |start, end| Some(BillingCycle::Fixed(FixedPeriod { start, end }));
    profile
        .context
        .billing_cycles
        .insert("r2".into(), fixed(nov1, nov28));
    let charge = |p: &ResourceProfile, time| {
        p.charge(
            "r2",
            "class_a_operations",
            1.0,
            "account",
            UsageEvidence::Exact,
            time,
        )
        .unwrap()
    };
    let nov20 = at("2026-11-20T00:00:00Z");
    let original = charge(&profile, nov20);
    profile
        .context
        .update_cycle(
            "r2".into(),
            Some(BillingCycle::monthly(10)),
            Some(nov28),
            nov20,
        )
        .unwrap();
    for time in [nov20, at("2026-12-09T23:59:59Z")] {
        let carried = charge(&profile, time);
        assert_eq!(carried.key, original.key);
        assert_eq!(carried.window.end, Some(dec10));
    }
    let dec11 = at("2026-12-11T00:00:00Z");
    let renewed = charge(&profile, at("2026-12-10T00:00:00Z"));
    assert_ne!(original.key, renewed.key);
    assert_eq!(
        renewed.window,
        UsageWindow {
            start: dec10,
            end: Some(jan10)
        }
    );
    // The ledger still contains only the November charge when the owner edits settings.
    profile
        .context
        .update_cycle("r2".into(), fixed(dec10, jan10), Some(nov28), dec11)
        .unwrap();
    let mut restored = ResourceProfile::parse(&serde_json::to_string(&profile).unwrap()).unwrap();
    let overlap = fixed(at("2026-12-01T00:00:00Z").unix_timestamp(), jan10);
    assert!(
        restored
            .context
            .update_cycle("r2".into(), overlap, Some(nov28), dec11)
            .is_err()
    );
    assert_eq!(charge(&restored, dec11).key, renewed.key);
}
