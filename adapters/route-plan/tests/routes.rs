use harness_usage::{AccountCapture, CaptureTime, Harness, normalize};
use route_plan::dispatch_state::{Block, Pin, Provider};
use route_plan::{Admission, Error, Event, Input, Issue, Pool, Router, Snapshot, preview};
use router_ranking::{Deferral, EvidenceBasis};
use serde_json::{Value, json};
use std::sync::Barrier;
use std::time::{SystemTime, UNIX_EPOCH};

const REPORT: &str = include_str!("../fixtures/report.json");
const CODEX: &str = include_str!("../fixtures/codex.json");
const CLAUDE: &str = include_str!("../fixtures/claude.json");

fn at() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 10
}

fn dated(s: &str, now: u64) -> String {
    [
        1780000060, 1780000050, 1780000040, 1780010000, 1780400000, 1780200000,
    ]
    .into_iter()
    .fold(s.to_string(), |s, n| {
        s.replace(&n.to_string(), &(now + n - 1780000060).to_string())
    })
}

fn input(now: u64) -> Input {
    Input {
        task: serde_json::from_str(include_str!("../fixtures/task.json")).unwrap(),
        inventory: serde_json::from_str(&dated(include_str!("../fixtures/inventory.json"), now))
            .unwrap(),
    }
}

fn capture(now: u64, second: &str, claude: &str) -> Snapshot {
    let a = dated(CODEX, now);
    let b = dated(second, now);
    let c = dated(claude, now);
    let accounts = [
        (Harness::Codex, "a", &a),
        (Harness::Codex, "b", &b),
        (Harness::Claude, "a", &c),
    ]
    .map(|(harness, name, cache)| AccountCapture {
        harness,
        name,
        cordoned: false,
        ends_at: None,
        cache: Some(cache.as_bytes()),
    });
    normalize(
        &accounts,
        CaptureTime {
            started_at_us: now * 1_000_000,
            finished_at_us: now * 1_000_000,
        },
        300,
        &[42; 32],
    )
    .unwrap()
}

fn pin(input: &mut Input, model: &str) {
    input.task.request.pin = Some(Pin {
        provider: None,
        model: Some(model.to_string()),
        effort: None,
    });
}

#[test]
fn joins_only_verified_records_and_redacts_the_explanation() {
    let now = at();
    let mut i = input(now);
    let s = capture(now, CODEX, CLAUDE);
    let report = REPORT.replace("1780000000", &(now - 60).to_string());
    let explanation = preview(&i, &s, &report).unwrap();
    let choice = &explanation.choices[0];
    assert_eq!(
        choice.basis.as_ref().unwrap().quality,
        EvidenceBasis::Direct
    );
    assert_eq!(choice.target.model, "kite");
    assert_eq!(choice.target.effort, "xhigh");
    assert_eq!(
        explanation
            .choices
            .iter()
            .filter(|c| c.score_bps.is_some())
            .count(),
        1
    );
    let text = serde_json::to_string(&explanation).unwrap();
    for secret in [
        "benchmark-a",
        "synthetic-map-1",
        "/evaluations",
        &s.statuses[0].account_id[..32],
        "remaining_fraction",
    ] {
        assert!(!text.contains(secret));
    }
    i.inventory.pairs[0].evidence[0].record_id = "different".into();
    let unknown = preview(&i, &s, &report).unwrap();
    assert_eq!(
        unknown.choices[0].basis.as_ref().unwrap().quality,
        EvidenceBasis::NoUsableMeasurement
    );
    assert!(choice.score_bps > unknown.choices[0].score_bps);
    i.inventory.pairs[0].evidence[0].record_id = "benchmark-a".into();
    i.inventory.max_evidence_age_seconds = 1;
    assert_eq!(
        preview(&i, &s, &report).unwrap().choices[0]
            .basis
            .as_ref()
            .unwrap()
            .quality,
        EvidenceBasis::NoUsableMeasurement
    );
}

#[test]
fn fails_closed_on_any_member_and_never_redirects_a_pin() {
    let now = at();
    let mut i = input(now);
    for cache in [
        CODEX.replace("0.36", "1.0"),
        CODEX.replace("1780000040", "1779999000"),
        CODEX.replace("secondary", "new_limit"),
        CODEX.replace("1780400000", "1780000059"),
        CODEX.replace("1780000040", "1780000061"),
        CODEX.replace("0.18", "1.0"),
        CODEX.replace("\"as_of\"", "\"disabled_by_user\":true,\"as_of\""),
    ] {
        let s = capture(now, &cache, CLAUDE);
        assert_eq!(
            preview(&i, &s, REPORT).unwrap().deferral,
            Some(Deferral::NoEligibleChoice)
        );
    }
    let s = capture(now, CODEX, CLAUDE);
    i.inventory.pools[0].accounts.pop();
    let p = preview(&i, &s, REPORT).unwrap();
    assert!(
        p.choices
            .iter()
            .any(|c| c.issue == Some(Issue::RosterChanged))
    );
    assert!(p.deferral.is_some());
    pin(&mut i, "unsupported");
    assert_eq!(
        preview(&i, &s, REPORT).unwrap().deferral,
        Some(Deferral::PinNotFound)
    );
}

#[test]
fn claude_windows_constrain_only_the_applicable_family() {
    let now = at();
    let mut i = input(now);
    let s = capture(now, CODEX, &CLAUDE.replace("0.85", "1.0"));
    pin(&mut i, "atlas");
    let dir = tempfile::tempdir().unwrap();
    let router = Router::open(dir.path().join("store")).unwrap();
    assert!(matches!(
        router.admit(&i, &s, REPORT).unwrap().0,
        Admission::Deferred(_)
    ));
    pin(&mut i, "lumen");
    i.task.request.id = "sonnet".into();
    let Admission::Created(a) = router.admit(&i, &s, REPORT).unwrap().0 else {
        panic!()
    };
    let c = a.decision.unwrap().offer.capacity;
    assert_eq!(c.windows.len(), 2);
    assert!(c.windows.iter().all(|w| !w.name.ends_with("opus")));
    pin(&mut i, "atlas");
    let mut cache: Value = serde_json::from_str(CLAUDE).unwrap();
    cache["windows"]
        .as_object_mut()
        .unwrap()
        .remove("seven_day_opus");
    let no_family = cache.to_string();
    assert!(
        preview(&i, &capture(now, CODEX, &no_family), REPORT)
            .unwrap()
            .deferral
            .is_some()
    );
}

#[test]
fn one_slot_across_families_even_under_concurrent_admission() {
    let now = at();
    let s = capture(now, CODEX, CLAUDE);
    let dir = tempfile::tempdir().unwrap();
    let barrier = Barrier::new(2);
    let results = std::thread::scope(|ctx| {
        let threads = ["atlas", "lumen"].map(|model| {
            let mut i = input(now);
            pin(&mut i, model);
            i.task.request.id = model.into();
            if model == "atlas" {
                i.task.request.consumer = route_plan::dispatch_state::Consumer::Github;
                i.inventory.consumer = i.task.request.consumer;
            }
            let (dir, barrier, s) = (&dir, &barrier, &s);
            ctx.spawn(move || {
                let router = Router::open(dir.path().join("store")).unwrap();
                barrier.wait();
                router.admit(&i, s, REPORT).unwrap().0
            })
        });
        threads.map(|h| h.join().unwrap())
    });
    assert_eq!(
        results
            .iter()
            .filter(|a| matches!(a, Admission::Created(_)))
            .count(),
        1
    );
    assert_eq!(
        results
            .iter()
            .filter(|a| matches!(a, Admission::Deferred(_)))
            .count(),
        1
    );
    assert_eq!(
        Router::open(dir.path().join("store"))
            .unwrap()
            .unresolved()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn replay_recovery_and_quota_cuts_survive_restart() {
    let now = at();
    let s = capture(now, &CODEX.replace("0.36", "0.9998"), CLAUDE);
    let mut i = input(now);
    let dir = tempfile::tempdir().unwrap();
    let Admission::Created(created) = Router::open(dir.path().join("store"))
        .unwrap()
        .admit(&i, &s, REPORT)
        .unwrap()
        .0
    else {
        panic!()
    };
    let c = &created.decision.as_ref().unwrap().offer.capacity;
    assert_eq!(c.windows.len(), 4);
    assert_eq!(c.ceiling, 1);
    let router = Router::open(dir.path().join("store")).unwrap();
    let mut cut = input(now + 1);
    cut.inventory.pools[0].ceiling = 2;
    assert_eq!(
        router.admit(&cut, &s, REPORT).unwrap().0,
        Admission::Existing(created.clone())
    );
    assert_eq!(
        router.inspect("review-42").unwrap().unwrap().attempts,
        [created]
    );
    assert_eq!(router.unresolved().unwrap().len(), 1);
    router
        .reconcile("review-42", 1, Event::ConfirmedNoStart)
        .unwrap();
    router
        .reconcile("review-42", 1, Event::ConfirmedNoStart)
        .unwrap();
    assert!(router.unresolved().unwrap().is_empty());
    i.task.attempt = 2;
    let Admission::Deferred(a) = router.admit(&i, &s, REPORT).unwrap().0 else {
        panic!()
    };
    assert_eq!(a.skipped, [Block::Rollback]);
    i.task.attempt = 3;
    i.inventory.pools[0].observed_at = now + 2;
    assert!(matches!(
        router.admit(&i, &s, REPORT).unwrap().0,
        Admission::Created(_)
    ));
}

#[test]
fn store_skips_superseded_top_choice_and_keeps_rank_order() {
    let now = at();
    let s = capture(now, CODEX, CLAUDE);
    let mut i = input(now);
    i.task.request.pin = None;
    let winner = preview(&i, &s, REPORT).unwrap().choices[0].pool;
    let dir = tempfile::tempdir().unwrap();
    let router = Router::open(dir.path().join("store")).unwrap();
    let mut cut = input(now);
    let p = cut
        .inventory
        .pools
        .iter_mut()
        .find(|p| p.pool == winner)
        .unwrap();
    p.observed_at += 1;
    p.ceiling = 0;
    pin(&mut cut, "unsupported");
    cut.task.request.id = "cut".into();
    assert!(matches!(
        router.admit(&cut, &s, REPORT).unwrap().0,
        Admission::Deferred(_)
    ));
    let Admission::Created(a) = router.admit(&i, &s, REPORT).unwrap().0 else {
        panic!()
    };
    assert!(!a.skipped.is_empty() && a.skipped.iter().all(|b| *b == Block::Rollback));
    assert_ne!(a.decision.unwrap().offer.capacity.pool, winner);
}

#[test]
fn invalid_inputs_and_unknown_capabilities_offer_no_authority() {
    let now = at();
    let s = capture(now, CODEX, CLAUDE);
    let mut i = input(now);
    i.task.request.required_capabilities.push("missing".into());
    assert!(preview(&i, &s, REPORT).unwrap().deferral.is_some());
    assert!(matches!(preview(&i, &s, "{}"), Err(Error::InvalidReport)));
    i.task.request.id = "a".repeat(256);
    assert!(matches!(preview(&i, &s, REPORT), Err(Error::InvalidInput)));
    i.task.request.id = "a".repeat(255);
    assert!(preview(&i, &s, REPORT).is_ok());
    i.inventory.pairs.push(input(now).inventory.pairs.remove(0));
    assert!(matches!(preview(&i, &s, REPORT), Err(Error::InvalidInput)));
}

#[test]
fn antigravity_third_party_is_independent_of_exhausted_gemini() {
    let now = at();
    let cache = json!({"as_of":now*1_000_000,"updated_at":now,"windows":{
        "five_hour":{"used":1.0,"resets_at":now+300,"observed_at":now},
        "seven_day":{"used":0.1,"resets_at":now+300,"observed_at":now},
        "five_hour_3p":{"used":0.1,"resets_at":now+300,"observed_at":now},
        "seven_day_3p":{"used":0.0,"resets_at":0,"observed_at":now}
    }})
    .to_string();
    let s = normalize(
        &[AccountCapture {
            harness: Harness::Antigravity,
            name: "a",
            cordoned: false,
            ends_at: None,
            cache: Some(cache.as_bytes()),
        }],
        CaptureTime {
            started_at_us: now * 1_000_000,
            finished_at_us: now * 1_000_000,
        },
        300,
        &[42; 32],
    )
    .unwrap();
    let mut i = input(now);
    i.inventory.pairs.clear();
    i.inventory.pools.clear();
    for pool in ["antigravity_gemini", "antigravity_third_party"] {
        let authority: Value = json!({"pool":pool,"accounts":[s.statuses[0].account_id],"observed_at":now,"ceiling":1,
            "external_in_flight":0,"external_reserved":0,"required_windows":[],"required_families":[]});
        i.inventory
            .pools
            .push(serde_json::from_value(authority).unwrap());
        i.inventory.pairs.push(
            serde_json::from_value(json!({"pool":pool,"model":pool,"effort":"xhigh",
            "effort_order":4,"capabilities":["tools"],"evidence":[]}))
            .unwrap(),
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let Admission::Created(a) = Router::open(dir.path().join("store"))
        .unwrap()
        .admit(&i, &s, REPORT)
        .unwrap()
        .0
    else {
        panic!()
    };
    let offer = a.decision.unwrap().offer;
    assert_eq!(offer.target.provider, Provider::Antigravity);
    assert_eq!(offer.capacity.pool, Pool::AntigravityThirdParty);
}

#[test]
fn does_not_count_local_reservations_twice_or_reuse_a_different_request() {
    let now = at();
    let mut i = input(now);
    let s = capture(now, CODEX, CLAUDE);
    i.inventory.pools[0].ceiling = 4;
    let dir = tempfile::tempdir().unwrap();
    let router = Router::open(dir.path().join("store")).unwrap();
    assert!(matches!(
        router.admit(&i, &s, REPORT).unwrap().0,
        Admission::Created(_)
    ));
    pin(&mut i, "kite");
    assert!(matches!(
        router.admit(&i, &s, REPORT),
        Err(Error::State(route_plan::dispatch_state::Error::Conflict))
    ));
    i.task.request.id = "next".into();
    assert!(matches!(
        router.admit(&i, &s, REPORT).unwrap().0,
        Admission::Created(_)
    ));
    i.task.request.id = "third".into();
    assert!(matches!(
        router.admit(&i, &s, REPORT).unwrap().0,
        Admission::Deferred(_)
    ));
    i.task.request.consumer = route_plan::dispatch_state::Consumer::Github;
    assert!(matches!(
        router.admit(&i, &s, REPORT),
        Err(Error::InvalidInput)
    ));
}

#[test]
fn aging_snapshot_and_lost_optional_windows_block_before_commit() {
    let now = at();
    let mut i = input(now);
    let old = capture(now - 301, CODEX, CLAUDE);
    assert!(preview(&i, &old, REPORT).unwrap().deferral.is_some());
    let dir = tempfile::tempdir().unwrap();
    let router = Router::open(dir.path().join("store")).unwrap();
    i.inventory.pools[0].required_windows.clear();
    let s = capture(now, CODEX, CLAUDE);
    i.inventory.pools[0].observed_at = now - 301;
    assert!(matches!(
        router.admit(&i, &s, REPORT).unwrap().0,
        Admission::Deferred(_)
    ));
    let mut cache: Value = serde_json::from_str(CODEX).unwrap();
    cache["windows"]
        .as_object_mut()
        .unwrap()
        .remove("secondary");
    let incomplete = capture(now, &cache.to_string(), CLAUDE);
    i.inventory.pools[0].observed_at = now;
    i.task.attempt = 2;
    let Admission::Deferred(a) = router.admit(&i, &incomplete, REPORT).unwrap().0 else {
        panic!()
    };
    assert_eq!(a.skipped, [Block::Rollback]);
}

#[test]
fn start_deadline_covers_status_window_age_and_reset() {
    let now = at();
    let mut i = input(now);
    i.task.request.ttl_seconds = 3600;
    for (status_age, reset, expected) in [(0, 900, 281), (120, 900, 181), (0, 90, 90)] {
        let dir = tempfile::tempdir().unwrap();
        i.inventory.pools[0].observed_at = now - status_age;
        let s = capture(
            now,
            &CODEX.replace("1780010000", &(now + reset).to_string()),
            CLAUDE,
        );
        let Admission::Created(a) = Router::open(dir.path().join("store"))
            .unwrap()
            .admit(&i, &s, REPORT)
            .unwrap()
            .0
        else {
            panic!()
        };
        let d = a.decision.unwrap();
        assert_eq!(
            route_plan::launch_before(&d)
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            now + expected
        );
        assert!(route_plan::launch_before(&d) < d.expires_at);
    }
}

#[test]
fn signed_out_slot_remains_in_the_roster_and_is_checked_again_on_return() {
    let now = at();
    let mut i = input(now);
    let expired = CODEX.replace("0.36", "1.0");
    let signed_out = expired.replace("\"as_of\"", "\"signed_out_at\":1780000050,\"as_of\"");
    let mut sample = capture(now, &signed_out, CLAUDE);
    assert!(preview(&i, &sample, REPORT).unwrap().deferral.is_none());
    let returned = capture(now, &expired, CLAUDE);
    assert_eq!(
        preview(&i, &returned, REPORT).unwrap().deferral,
        Some(Deferral::NoEligibleChoice)
    );
    for s in &mut sample.statuses {
        if s.pool == harness_usage::Pool::Codex {
            s.account_state = harness_usage::AccountState::SignedOut;
        }
    }
    assert_eq!(
        preview(&i, &sample, REPORT).unwrap().deferral,
        Some(Deferral::NoEligibleChoice)
    );
    i.inventory.pools[0].accounts.pop();
    assert!(
        preview(&i, &sample, REPORT)
            .unwrap()
            .choices
            .iter()
            .any(|c| c.issue == Some(Issue::RosterChanged))
    );
}

#[test]
fn a_new_inventory_timestamp_cannot_refresh_an_old_roster_capture() {
    let now = at();
    let i = input(now);
    let mut sample = capture(now, CODEX, CLAUDE);
    sample.capture_started_at_us -= 301_000_000;
    assert!(preview(&i, &sample, REPORT).unwrap().deferral.is_some());
}

#[test]
fn only_the_verified_agent_configuration_can_supply_pair_evidence() {
    let now = at();
    let mut i = input(now);
    i.task.request.task_class = "coding_agent".into();
    let mut report: Value = serde_json::from_str(REPORT).unwrap();
    report["input"]["sources"]["agent"] = json!({"endpoint":"coding_agents","captured_at":now-60});
    let records = report["records"].as_array_mut().unwrap();
    for (id, index) in [("agent-a", 65), ("agent-b", 5)] {
        records.push(json!({"source":"agent","record_id":id,"candidate":{"model":"kite","effort":"xhigh"},"metrics":{"/coding_agent_index":{"state":"measured","unit":"index_points","direction":"higher","value":index}}}));
    }
    let report = report.to_string();
    let basis = |i: &Input| {
        preview(i, &capture(now, CODEX, CLAUDE), &report)
            .unwrap()
            .choices[0]
            .basis
            .as_ref()
            .unwrap()
            .quality
    };
    let agent = |id: &str| route_plan::EvidenceRef {
        source: "agent".into(),
        record_id: id.into(),
    };
    i.inventory.pairs[0].evidence = vec![agent("agent-a")];
    assert_eq!(basis(&i), EvidenceBasis::Direct);
    i.inventory.pairs[0].evidence.push(agent("agent-b"));
    assert_eq!(basis(&i), EvidenceBasis::NoUsableMeasurement);
}

fn signed_out(now: u64) -> Snapshot {
    let cache = CODEX.replace("\"as_of\"", "\"signed_out_at\":1780000050,\"as_of\"");
    capture(now, &cache, CLAUDE)
}

#[test]
fn signed_out_peer_after_published_cut_allows_remaining_rotation() {
    let now = at();
    let dir = tempfile::tempdir().unwrap();
    let open = || Router::open(dir.path().join("store")).unwrap();
    let mut i = input(now);
    i.inventory.pools[0].ceiling = 2;
    let both = capture(now, CODEX, CLAUDE);
    assert!(matches!(
        open().admit(&i, &both, REPORT).unwrap().0,
        Admission::Deferred(_)
    ));
    i.inventory.pools[0].ceiling = 3;
    i.inventory.pools[0].observed_at += 1;
    i.task.request.id = "remaining".into();
    let out = signed_out(now);
    assert!(preview(&i, &out, REPORT).unwrap().deferral.is_none());
    let result = open().admit(&i, &out, REPORT).unwrap().0;
    let Admission::Created(a) = result else {
        panic!("{result:?}")
    };
    assert_eq!(a.decision.as_ref().unwrap().offer.capacity.windows.len(), 2);
    assert_eq!(
        open().admit(&i, &out, REPORT).unwrap().0,
        Admission::Existing(a)
    );
    i.task.request.id = "competing".into();
    assert!(matches!(
        open().admit(&i, &out, REPORT).unwrap().0,
        Admission::Deferred(_)
    ));
    assert_eq!(open().unresolved().unwrap().len(), 1);
}

#[test]
fn return_needs_every_window_after_latest_sign_out_even_on_restart() {
    let now = at();
    let dir = tempfile::tempdir().unwrap();
    let open = || Router::open(dir.path().join("store")).unwrap();
    let mut i = input(now);
    let mut submit = |id: &str, stamp, sample: &Snapshot| {
        i.task.request.id = id.into();
        i.inventory.pools[0].observed_at = stamp;
        open().admit(&i, sample, REPORT).unwrap().0
    };
    let out = signed_out(now);
    assert!(matches!(submit("out", now, &out), Admission::Created(_)));
    open().reconcile("out", 1, Event::ConfirmedNoStart).unwrap();
    let later = signed_out(now + 2);
    assert!(matches!(
        submit("out", now + 2, &later),
        Admission::Existing(_)
    ));
    let fresh = CODEX
        .replace("1780000050", "1780000060")
        .replace("1780000040", "1780000060");
    let samples = [
        capture(now + 1, &fresh, CLAUDE),
        capture(now + 2, &fresh, CLAUDE),
        capture(now + 3, &CODEX.replace("1780000050", "1780000060"), CLAUDE),
    ];
    for (n, sample) in samples.iter().enumerate() {
        let Admission::Deferred(a) = submit(&format!("old-{n}"), now + 3, sample) else {
            panic!()
        };
        assert_eq!(a.skipped, [Block::Rollback]);
    }
    let returned = capture(now + 4, &fresh, CLAUDE);
    let Admission::Created(a) = submit("returned", now + 4, &returned) else {
        panic!()
    };
    assert_eq!(a.decision.unwrap().offer.capacity.windows.len(), 4);
    open()
        .reconcile("returned", 1, Event::ConfirmedNoStart)
        .unwrap();
    assert!(matches!(
        submit("delayed", now + 5, &later),
        Admission::Deferred(_)
    ));
    assert!(matches!(
        submit("current", now + 6, &returned),
        Admission::Created(_)
    ));
}

#[test]
fn invalid_slot_or_incomplete_roster_is_never_an_exemption() {
    let now = at();
    let i = input(now);
    for fault in 0..10 {
        let mut sample = signed_out(now);
        let index = sample
            .statuses
            .iter()
            .position(|s| s.account_state == harness_usage::AccountState::SignedOut)
            .unwrap();
        let s = &mut sample.statuses[index];
        match fault {
            0 => s.cache_as_of_us = None,
            1 => s.cache_as_of_us = Some((now - 301) * 1_000_000),
            2 => s.cache_as_of_us = Some((now + 1) * 1_000_000),
            3 => s.account_state = harness_usage::AccountState::MissingCache,
            4 => s.account_id = "0".repeat(64),
            5 => s.shared.state = harness_usage::AssessmentState::Ready,
            6 => {
                sample.statuses.remove(index);
            }
            7 => s.account_state = harness_usage::AccountState::Stale,
            8 => s.windows[0].state = harness_usage::WindowState::Unverified,
            _ => s.windows[0].state = harness_usage::WindowState::ClockSkew,
        }
        assert!(
            preview(&i, &sample, REPORT).unwrap().deferral.is_some(),
            "fault {fault}"
        );
    }
}

#[test]
fn launch_deadline_includes_the_signed_out_cache() {
    let now = at();
    let dir = tempfile::tempdir().unwrap();
    let router = Router::open(dir.path().join("store")).unwrap();
    let cached = now - 150;
    let cache = CODEX.replace("\"as_of\"", "\"signed_out_at\":1780000050,\"as_of\"");
    let sample = capture(now, &dated(&cache, cached), CLAUDE);
    let Admission::Created(a) = router.admit(&input(now), &sample, REPORT).unwrap().0 else {
        panic!()
    };
    assert_eq!(
        route_plan::launch_before(&a.decision.unwrap()),
        UNIX_EPOCH + std::time::Duration::from_secs(cached + sample.max_age_seconds + 1)
    );
}

#[test]
fn single_slot_can_neither_launch_signed_out_nor_return_with_old_usage() {
    let now = at();
    let mut i = input(now);
    let dir = tempfile::tempdir().unwrap();
    let router = Router::open(dir.path().join("store")).unwrap();
    let mut sample = signed_out(now);
    let slot = sample
        .statuses
        .iter()
        .find(|s| s.account_state == harness_usage::AccountState::SignedOut)
        .unwrap()
        .account_id
        .clone();
    let only_b = |s: &mut Snapshot| {
        s.statuses
            .retain(|a| a.pool != harness_usage::Pool::Codex || a.account_id == slot)
    };
    only_b(&mut sample);
    i.inventory.pools[0].accounts = vec![slot.clone()];
    assert!(matches!(
        router.admit(&i, &sample, REPORT).unwrap().0,
        Admission::Deferred(_)
    ));
    let mut active = capture(now + 1, CODEX, CLAUDE);
    only_b(&mut active);
    i.inventory.pools[0].observed_at += 1;
    i.task.attempt = 2;
    assert!(matches!(
        router.admit(&i, &active, REPORT).unwrap().0,
        Admission::Deferred(_)
    ));
    let refreshed = CODEX
        .replace("1780000050", "1780000060")
        .replace("1780000040", "1780000060");
    let mut ready = capture(now + 2, &refreshed, CLAUDE);
    only_b(&mut ready);
    i.task.attempt = 3;
    i.inventory.pools[0].observed_at += 1;
    assert!(matches!(
        router.admit(&i, &ready, REPORT).unwrap().0,
        Admission::Created(_)
    ));
}
