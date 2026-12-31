use harness_usage::{
    AccountCapture, AccountState, AssessmentState, CaptureTime, Error, Harness, ModelFamily, Pool,
    Snapshot, WindowScope, WindowState, normalize,
};
use serde_json::{Value, json};

const NOW: u64 = 2_000_000;
const SECOND: u64 = 1_000_000;
const KEY: [u8; 32] = [9; 32];
const CAPTURE: CaptureTime = CaptureTime {
    started_at_us: NOW * SECOND,
    finished_at_us: NOW * SECOND,
};

fn capture<'a>(harness: Harness, name: &'a str, cache: Option<&'a [u8]>) -> AccountCapture<'a> {
    AccountCapture {
        harness,
        name,
        cordoned: false,
        ends_at: None,
        cache,
    }
}

fn cache(windows: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "as_of": (NOW - 10) * SECOND,
        "updated_at": NOW - 10,
        "windows": windows
    }))
    .unwrap()
}

fn run(harness: Harness, bytes: &[u8]) -> Snapshot {
    normalize(
        &[capture(harness, "synthetic-private-label", Some(bytes))],
        CAPTURE,
        600,
        &KEY,
    )
    .unwrap()
}

#[test]
fn separates_antigravity_pools_and_preserves_a_timestamped_idle_window() {
    let snapshot = run(
        Harness::Antigravity,
        include_bytes!("fixtures/antigravity.json"),
    );
    let [gemini, third_party] = snapshot.statuses.as_slice() else {
        panic!("one status per pool");
    };
    assert_eq!(gemini.pool, Pool::AntigravityGemini);
    assert_eq!(third_party.pool, Pool::AntigravityThirdParty);
    assert_eq!(gemini.account_id, third_party.account_id);
    assert_eq!(gemini.shared.state, AssessmentState::Ready);
    assert_eq!(gemini.shared.remaining_fraction, Some(0.6));
    assert_eq!(gemini.shared.limiting_delta_bps, Some(3667));
    assert_eq!(third_party.account_state, AccountState::Blocked);
    assert_eq!(third_party.blocked_until, Some(NOW + 6000));
    assert_eq!(
        third_party.shared.state,
        AssessmentState::AccountUnavailable
    );
    assert_eq!(third_party.shared.limiting_delta_bps, Some(1307));
    assert_eq!(third_party.windows[0].state, WindowState::FreshIdle);
    assert_eq!(third_party.windows[0].reset_at, None);
    assert_eq!(third_party.windows[0].duration_seconds, Some(18_000));
    assert_eq!(third_party.windows[0].remaining_fraction, 1.0);
    assert_eq!(third_party.windows[0].delta_bps, None);

    let json = serde_json::to_string(&snapshot).unwrap();
    assert!(!json.contains("synthetic-private"));
    assert!(!json.contains("_3p"));
}

#[test]
fn preserves_scoped_claude_windows_and_requires_configured_model_windows() {
    let bytes = cache(json!({
        "five_hour": {"used": 0.02, "resets_at": NOW + 17_850},
        "seven_day": {"used": 0.4, "resets_at": NOW + 604_680},
        "seven_day_opus": {"used": 0.75, "resets_at": NOW + 604_680},
        "seven_day_sonnet": {"used": 1.0, "resets_at": NOW - 1}
    }));
    let snapshot = run(Harness::Claude, &bytes);
    let status = &snapshot.statuses[0];
    assert_eq!(status.shared.limiting_delta_bps, Some(3999));
    assert_eq!(
        status.model_families[&ModelFamily::Opus].limiting_delta_bps,
        Some(7499)
    );
    assert_eq!(
        status.model_families[&ModelFamily::Opus].remaining_fraction,
        Some(0.25)
    );
    assert_eq!(
        status.model_families[&ModelFamily::Sonnet].state,
        AssessmentState::UnusableWindow
    );
    assert_eq!(
        status.model_families[&ModelFamily::Haiku].state,
        AssessmentState::Ready
    );
    assert_eq!(
        status
            .assess(Some(ModelFamily::Haiku), &["seven_day_haiku"])
            .state,
        AssessmentState::MissingWindow
    );
    assert_eq!(
        status.assess(None, &["seven_day_opus"]).state,
        AssessmentState::MissingWindow
    );
}

#[test]
fn a_new_cache_timestamp_does_not_refresh_untouched_windows() {
    let windows = |update_week| {
        let week = if update_week {
            json!({"used": 0.3, "resets_at": NOW + 70_000, "observed_at": NOW - 10})
        } else {
            json!({"used": 0.2, "resets_at": NOW + 70_000, "observed_at": NOW - 601})
        };
        cache(json!({
            "five_hour": {"used": 0.1, "resets_at": NOW + 10_000, "observed_at": NOW - 10},
            "seven_day": week,
        }))
    };
    let partial = run(Harness::Claude, &windows(false));
    assert_eq!(partial.statuses[0].account_state, AccountState::Available);
    assert_eq!(partial.statuses[0].windows[0].state, WindowState::Fresh);
    assert_eq!(partial.statuses[0].windows[1].state, WindowState::Stale);
    assert_eq!(partial.statuses[0].shared.limiting_delta_bps, None);

    let full = run(Harness::Claude, &windows(true));
    assert_eq!(full.statuses[0].shared.state, AssessmentState::Ready);
    assert_eq!(full.statuses[0].shared.remaining_fraction, Some(0.7));
}

#[test]
fn retains_codex_duration_and_does_not_require_a_secondary_window_by_default() {
    let bytes = cache(json!({
        "primary": {"used": 0.25, "resets_at": NOW + 30 * 86400 - 600, "minutes": 43_200}
    }));
    let snapshot = run(Harness::Codex, &bytes);
    let status = &snapshot.statuses[0];
    let [window] = status.windows.as_slice() else {
        panic!("one plan window");
    };
    assert_eq!(status.shared.state, AssessmentState::Ready);
    assert_eq!(window.duration_seconds, Some(2_592_000));
    assert_eq!(window.observed_no_earlier_than, Some(NOW - 600));
    assert_eq!(window.observed_at, None);
    assert_eq!(window.delta_bps, Some(2498));
    assert_eq!(
        status.assess(None, &["secondary"]).state,
        AssessmentState::MissingWindow
    );
    let later = normalize(
        &[capture(Harness::Codex, "slot", Some(&bytes))],
        CaptureTime {
            finished_at_us: CAPTURE.finished_at_us + 1,
            ..CAPTURE
        },
        600,
        &KEY,
    )
    .unwrap();
    assert_eq!(later.statuses[0].windows[0].state, WindowState::Stale);
}

#[test]
fn fails_closed_on_missing_legacy_idle_unknown_duration_and_clock_skew() {
    for (window, expected) in [
        (json!({"used": 0.0, "resets_at": 0}), WindowState::Idle),
        (
            json!({"used": 0.0, "resets_at": NOW + 300}),
            WindowState::UnknownDuration,
        ),
        (
            json!({"used": 0.0, "resets_at": NOW, "minutes": 300}),
            WindowState::Expired,
        ),
        (
            json!({"used": 0.1, "resets_at": NOW + 300, "minutes": 300, "observed_at": NOW + 1}),
            WindowState::ClockSkew,
        ),
        (
            json!({"used": 0.1, "resets_at": NOW + 18_000, "minutes": 300, "observed_at": NOW - 10}),
            WindowState::ClockSkew,
        ),
        (
            json!({"used": 0.1, "resets_at": NOW + 300, "minutes": 300, "observed_at": NOW + 300}),
            WindowState::ClockSkew,
        ),
    ] {
        let snapshot = run(Harness::Codex, &cache(json!({"primary": window})));
        let status = &snapshot.statuses[0];
        assert_eq!(status.windows[0].state, expected);
        assert_eq!(status.shared.state, AssessmentState::UnusableWindow);
        assert_eq!(status.shared.remaining_fraction, None);
    }
    let missing = run(Harness::Codex, &cache(json!({})));
    assert_eq!(
        missing.statuses[0].shared.state,
        AssessmentState::MissingWindow
    );
}

#[test]
fn preserves_a_full_window_and_opaque_unknown_windows() {
    let primary =
        json!({"used": 1.0, "resets_at": NOW + 300, "minutes": 300, "observed_at": NOW - 10});
    let snapshot = run(Harness::Codex, &cache(json!({"primary": primary})));
    assert_eq!(
        snapshot.statuses[0].shared.state,
        AssessmentState::Exhausted
    );
    assert_eq!(snapshot.statuses[0].shared.remaining_fraction, Some(0.0));

    let snapshot = run(
        Harness::Codex,
        &cache(json!({
            "primary": primary,
            "private-window-label": {"used": 0.3, "resets_at": NOW + 20, "minutes": 10, "observed_at": NOW - 10},
        })),
    );
    let status = &snapshot.statuses[0];
    let unknown = status
        .windows
        .iter()
        .find(|window| window.scope == WindowScope::Unknown)
        .unwrap();
    assert!(unknown.name.starts_with("opaque-"));
    assert_eq!(unknown.remaining_fraction, 0.7);
    assert_eq!(status.shared.state, AssessmentState::UnusableWindow);
    assert!(
        !serde_json::to_string(&snapshot)
            .unwrap()
            .contains("private-window-label")
    );
}

#[test]
fn checks_account_roster_and_duplicates_without_echoing_input() {
    let accounts = [
        capture(Harness::Codex, "synthetic-account", None),
        capture(Harness::Antigravity, "synthetic-account", None),
    ];
    let first = normalize(&accounts, CAPTURE, 600, &KEY).unwrap();
    let later = normalize(
        &accounts,
        CaptureTime {
            started_at_us: CAPTURE.started_at_us + 1,
            finished_at_us: CAPTURE.finished_at_us + 1,
        },
        600,
        &KEY,
    )
    .unwrap();
    assert_eq!(first.statuses, later.statuses);
    assert_ne!(first.statuses[0].account_id, first.statuses[1].account_id);
    let rekeyed = normalize(&accounts, CAPTURE, 600, &[10; 32]).unwrap();
    assert_ne!(first.statuses[0].account_id, rekeyed.statuses[0].account_id);
    assert!(
        first
            .statuses
            .iter()
            .all(|status| status.account_state == AccountState::MissingCache)
    );
    let repeated = [
        capture(Harness::Codex, "synthetic-account", None),
        capture(Harness::Codex, "synthetic-account", None),
    ];
    assert_eq!(
        normalize(&repeated, CAPTURE, 600, &KEY),
        Err(Error::DuplicateAccount)
    );
    assert_eq!(
        normalize(&[], CAPTURE, 600, &KEY),
        Err(Error::MissingAccounts)
    );

    let duplicate =
        br#"{"windows":{"private":{"used":0,"resets_at":0},"private":{"used":0,"resets_at":0}}}"#;
    let invalid = br#"{"windows":{"private":{"used":1.1,"resets_at":1}}}"#;
    let missing = br#"{"updated_at":1}"#;
    for (bytes, result) in [
        (duplicate.as_slice(), Error::DuplicateWindow),
        (invalid, Error::InvalidCache),
        (missing, Error::InvalidCache),
    ] {
        let account = capture(Harness::Codex, "synthetic-account", Some(bytes));
        assert_eq!(normalize(&[account], CAPTURE, 600, &KEY), Err(result));
        assert!(!result.to_string().contains("private"));
    }
}

#[test]
fn codex_secondary_constrains_the_same_account_and_sign_in_invalidates_old_usage() {
    let both = json!({
        "primary": {"used": 0.1, "resets_at": NOW + 17_940, "minutes": 300, "observed_at": NOW - 10},
        "secondary": {"used": 0.8, "resets_at": NOW + 604_680, "minutes": 10_080, "observed_at": NOW - 11}
    });
    let snapshot = run(Harness::Codex, &cache(both.clone()));
    let status = &snapshot.statuses[0];
    assert_eq!(status.shared.limiting_delta_bps, Some(7999));
    assert!((status.shared.remaining_fraction.unwrap() - 0.2).abs() < f64::EPSILON);

    let after_sign_in = json!({
        "as_of": (NOW - 5) * SECOND,
        "updated_at": NOW - 5,
        "signed_in_at": NOW - 5,
        "windows": both
    });
    let snapshot = run(Harness::Codex, after_sign_in.to_string().as_bytes());
    assert_eq!(
        snapshot.statuses[0].shared.state,
        AssessmentState::UnusableWindow
    );
    assert!(
        snapshot.statuses[0]
            .windows
            .iter()
            .all(|w| w.state == WindowState::Unverified)
    );
}

#[test]
fn a_partial_update_cannot_revalidate_quota_from_before_account_invalidation() {
    for invalidation in [
        json!({"unsure_since": (NOW - 12) * SECOND}),
        json!({"unsure_since": (NOW - 12) * SECOND + 900_000}),
        json!({"signed_in_at": NOW - 12}),
    ] {
        let mut record = json!({
            "as_of": (NOW - 5) * SECOND,
            "updated_at": NOW - 5,
            "windows": {
                "primary": {"used": 0.1, "resets_at": NOW + 17_940, "minutes": 300, "observed_at": NOW - 5},
                "secondary": {"used": 0.8, "resets_at": NOW + 604_680, "minutes": 10_080, "observed_at": NOW - 12},
            }
        });
        record
            .as_object_mut()
            .unwrap()
            .extend(invalidation.as_object().unwrap().clone());

        let partial = run(Harness::Codex, record.to_string().as_bytes());
        let pool = &partial.statuses[0];
        assert_eq!(pool.account_state, AccountState::Available);
        assert_eq!(pool.windows[0].state, WindowState::Fresh);
        assert_eq!(pool.windows[1].state, WindowState::Unverified);
        assert_eq!(pool.shared.state, AssessmentState::UnusableWindow);
        assert_eq!(pool.shared.remaining_fraction, None);

        record["windows"]["secondary"]
            .as_object_mut()
            .unwrap()
            .remove("observed_at");
        let legacy = run(Harness::Codex, record.to_string().as_bytes());
        assert_eq!(legacy.statuses[0].windows[1].state, WindowState::Unverified);

        record["windows"]["secondary"]["observed_at"] = json!(NOW - 11);
        let full = run(Harness::Codex, record.to_string().as_bytes());
        assert_eq!(full.statuses[0].shared.state, AssessmentState::Ready);
    }
}

#[test]
fn unpaid_cache_requires_the_producers_object_shape() {
    for value in [
        json!(false),
        json!([3600, NOW + 600]),
        json!({}),
        json!({"wait": "3600", "until": NOW + 600}),
    ] {
        let bytes = json!({"windows": {}, "unpaid": value}).to_string();
        let account = capture(Harness::Codex, "slot", Some(bytes.as_bytes()));
        assert_eq!(
            normalize(&[account], CAPTURE, 600, &KEY),
            Err(Error::InvalidCache)
        );
    }

    let bytes = json!({"windows": {}, "unpaid": {"wait": 3600, "until": NOW + 600}}).to_string();
    let snapshot = run(Harness::Codex, bytes.as_bytes());
    assert_eq!(snapshot.statuses[0].account_state, AccountState::Unpaid);
}
