use router_ranking::{
    Availability, Candidate, CapacityIssue, ChoiceKey, ChoiceStatus, Concurrent, Deferral,
    EvidenceBasis, Exclusion, Measurement, Metric, Pin, Policy, Pool, PoolStatus, Provenance,
    RankedChoice, Ranking, RankingInput, Retry, Score, Task, TaskClass, Window, WindowCycle,
    WindowUsage, rank,
};
use std::collections::{BTreeMap, BTreeSet};

const NOW: u64 = 10_000;

fn candidate(model: &str, effort: &str, effort_order: u16, pool: &str) -> Candidate {
    Candidate {
        key: ChoiceKey {
            provider: "example".into(),
            model: model.into(),
            effort: effort.into(),
        },
        effort_order,
        capabilities: BTreeSet::from(["code".into()]),
        pools: BTreeMap::from([(pool.into(), Availability::Available)]),
        policy: Policy::Allowed,
        evidence: Vec::new(),
    }
}

fn percent(used_bps: u64, remaining: u64, duration: u64) -> Window {
    Window {
        observed_at: NOW,
        cycle: WindowCycle::Active {
            reset_at: NOW + remaining,
            duration_seconds: duration,
            usage: WindowUsage::Percent { used_bps },
        },
    }
}

fn pool() -> Pool {
    Pool {
        observed_at: NOW,
        concurrent: Concurrent {
            limit: 3,
            in_flight: 1,
            reserved: 1,
        },
        required_windows: BTreeSet::from(["weekly".into()]),
        windows: BTreeMap::from([("weekly".into(), percent(5_000, 302_400, 604_800))]),
    }
}

fn input(candidates: Vec<Candidate>) -> RankingInput {
    RankingInput {
        now: NOW,
        max_capacity_age_seconds: 30,
        max_evidence_age_seconds: 50,
        task: Task {
            class: TaskClass::General,
            required_capabilities: BTreeSet::from(["code".into()]),
            pin: Pin::default(),
        },
        candidates,
        pools: BTreeMap::from([("a".into(), pool())]),
    }
}

fn measurement(metric: Metric, value: f64, observed_at: u64) -> Measurement {
    Measurement {
        metric,
        value,
        observed_at,
        provenance: Provenance {
            source: "fixture".into(),
            extract_version: "extract-1".into(),
            mapping_version: "mapping-1".into(),
            record_id: "fixture-1".into(),
            captured_at: observed_at,
            fields: vec!["/score".into()],
        },
    }
}

fn selected(ranking: &Ranking) -> (&RankedChoice, &str, &Score) {
    let choice = ranking.selected().unwrap();
    let ChoiceStatus::Eligible { pool, score } = &choice.status else {
        panic!("expected an eligible choice");
    };
    (choice, pool, score)
}

#[test]
fn evidence_ranks_capable_pairs_and_never_acts_as_a_floor() {
    let mut quick = candidate("swift", "low", 1, "a");
    let mut deep = candidate("deep", "high", 3, "a");
    let quality = Metric::QualityIndex {
        class: TaskClass::Coding,
    };
    quick.evidence = vec![
        measurement(quality, 20.0, NOW),
        measurement(Metric::BenchmarkCostUsd, 0.1, NOW),
        measurement(Metric::TaskSeconds, 1.0, NOW),
    ];
    deep.evidence = vec![
        measurement(quality, 90.0, NOW - 50),
        measurement(Metric::BenchmarkCostUsd, 20.0, NOW),
        measurement(Metric::TaskSeconds, 200.0, NOW),
    ];
    let mut request = input(vec![quick, deep, candidate("untested", "medium", 2, "a")]);
    request.task.class = TaskClass::Coding;
    let route = rank(&request).unwrap();
    assert_eq!(selected(&route).0.key.model, "deep");
    assert!(
        route
            .choices
            .iter()
            .all(|c| matches!(c.status, ChoiceStatus::Eligible { .. }))
    );

    request.task.class = TaskClass::Quick;
    for candidate in &mut request.candidates[..2] {
        candidate.evidence[0].metric = Metric::QualityIndex {
            class: TaskClass::General,
        };
    }
    assert_eq!(selected(&rank(&request).unwrap()).0.key.model, "swift");

    request.task.pin.model = Some("swift".into());
    request.candidates[0].evidence[0].value = 0.0;
    let chosen = rank(&request).unwrap();
    assert_eq!(selected(&chosen).2.quality.utility_bps, 0);
    assert_eq!(selected(&chosen).2.quality.basis, EvidenceBasis::Direct);
}

#[test]
fn missing_stale_and_future_evidence_leave_an_effort_tie() {
    let mut low = candidate("model", "low", 1, "a");
    let mut high = candidate("model", "high", 5, "a");
    let quality = Metric::QualityIndex {
        class: TaskClass::General,
    };
    low.evidence = vec![measurement(quality, 99.0, NOW + 1)];
    high.evidence = vec![measurement(quality, 96.0, NOW - 51)];
    let mut request = input(vec![high, low]);
    let first = rank(&request).unwrap();
    assert_eq!(selected(&first).0.key.effort, "low");
    assert_eq!(
        selected(&first).2.quality.basis,
        EvidenceBasis::NoUsableMeasurement
    );
    assert_eq!(selected(&first).2.total_bps, 5_000);

    request.candidates.reverse();
    let bytes = serde_json::to_string(&request).unwrap();
    let decoded = serde_json::from_str::<RankingInput>(&bytes).unwrap();
    let second = rank(&decoded).unwrap();
    assert_eq!(first, second);
    let restored: Ranking = serde_json::from_str(&serde_json::to_string(&second).unwrap()).unwrap();
    assert_eq!(restored, second);
}

#[test]
fn partial_and_full_pins_keep_every_specified_component() {
    let mut restricted = candidate("sable", "high", 3, "a");
    restricted.policy = Policy::Denied {
        rule: "restricted".into(),
    };
    restricted.capabilities.clear();
    let mut request = input(vec![
        candidate("sable", "low", 1, "a"),
        restricted,
        candidate("swift", "high", 3, "a"),
    ]);

    request.task.pin.model = Some("sable".into());
    assert_eq!(selected(&rank(&request).unwrap()).0.key.effort, "low");

    request.task.pin = Pin {
        effort: Some("high".into()),
        ..Pin::default()
    };
    assert_eq!(selected(&rank(&request).unwrap()).0.key.model, "swift");

    request.task.pin.model = Some("sable".into());
    let blocked = rank(&request).unwrap();
    assert_eq!(blocked.deferral, Some(Deferral::NoEligibleChoice));
    let ChoiceStatus::Excluded { blockers } = &blocked.choices[0].status else {
        panic!("expected excluded choice");
    };
    assert_eq!(blockers[0].retry, Retry::PolicyChange);
    assert!(matches!(
        blockers[1].reason,
        Exclusion::MissingCapabilities { .. }
    ));
    assert!(blocked.selected().is_none());

    request.task.pin.provider = Some("different-provider".into());
    assert_eq!(
        rank(&request).unwrap().deferral,
        Some(Deferral::PinNotFound)
    );
    request.candidates.clear();
    assert_eq!(
        rank(&request).unwrap().deferral,
        Some(Deferral::EmptyInventory)
    );
}

#[test]
fn capacity_stays_with_the_account_that_can_launch_the_pair() {
    let mut restricted = candidate("sable", "low", 1, "a");
    restricted.pools.insert(
        "b".into(),
        Availability::Unavailable {
            retry_at: Some(NOW + 10),
        },
    );
    let fallback = candidate("swift", "low", 1, "b");
    let mut request = input(vec![restricted, fallback]);
    request.pools.insert("b".into(), pool());
    request.pools.get_mut("a").unwrap().concurrent.reserved = 2;

    let result = rank(&request).unwrap();
    assert_eq!(selected(&result).1, "b");
    assert_eq!(selected(&result).0.key.model, "swift");
    let rejected = &result.choices[1];
    assert_eq!(rejected.status, ChoiceStatus::NoEligiblePool);
    let PoolStatus::Excluded { blockers } = &rejected.pools["a"] else {
        panic!("exhausted account was eligible");
    };
    assert_eq!(
        blockers[0].reason,
        Exclusion::ConcurrentLimit { free_slots: 0 }
    );
    let PoolStatus::Excluded { blockers } = &rejected.pools["b"] else {
        panic!("unavailable account lent its capacity");
    };
    assert_eq!(
        blockers[0].retry,
        Retry::AvailabilityRefresh {
            not_before: Some(NOW + 10)
        }
    );

    request.task.pin.model = Some("sable".into());
    assert!(rank(&request).unwrap().selected().is_none());
    request.pools.get_mut("a").unwrap().concurrent.reserved = 1;
    let recovered = rank(&request).unwrap();
    assert_eq!(selected(&recovered).1, "a");
}

#[test]
fn percent_usage_needs_no_unit_estimate_and_each_window_can_block() {
    let mut request = input(vec![candidate("sable", "low", 1, "a")]);
    let usage = request.pools.get_mut("a").unwrap();
    usage
        .windows
        .insert("short".into(), percent(9_999, 300, 18_000));
    let ready = rank(&request).unwrap();
    let PoolStatus::Eligible { capacity } = &selected(&ready).0.pools["a"] else {
        panic!("expected eligible percentage-based pool");
    };
    assert_eq!(capacity.free_slots, 1);
    assert_eq!(capacity.windows["short"].free_units, None);
    assert!(capacity.windows["short"].pace_delta_bps.unwrap() > 0);

    request
        .pools
        .get_mut("a")
        .unwrap()
        .windows
        .insert("short".into(), percent(10_000, 300, 18_000));
    let exhausted = rank(&request).unwrap();
    let PoolStatus::Excluded { blockers } = &exhausted.choices[0].pools["a"] else {
        panic!("expected short-window exhaustion");
    };
    assert_eq!(
        blockers[0].reason,
        Exclusion::WindowExhausted {
            window: "short".into(),
            used_bps: 10_000,
        }
    );
    assert_eq!(
        blockers[0].retry,
        Retry::CapacityAvailable {
            reset_at: Some(NOW + 300)
        }
    );
}

#[test]
fn capacity_refresh_is_required_for_missing_stale_future_or_reset_windows() {
    let mut request = input(vec![candidate("sable", "low", 1, "a")]);
    for (window, issue) in [
        (None, CapacityIssue::MissingWindow),
        (
            Some(Window {
                observed_at: NOW - 31,
                ..percent(0, 60, 100)
            }),
            CapacityIssue::Stale,
        ),
        (
            Some(Window {
                observed_at: NOW + 1,
                ..percent(0, 60, 100)
            }),
            CapacityIssue::Future,
        ),
        (
            Some(Window {
                observed_at: NOW - 1,
                ..percent(0, 0, 100)
            }),
            CapacityIssue::Reset,
        ),
        (Some(percent(0, 101, 100)), CapacityIssue::InvalidWindow),
    ] {
        request.pools.get_mut("a").unwrap().windows =
            window.into_iter().map(|w| ("weekly".into(), w)).collect();
        let decision = rank(&request).unwrap();
        assert_eq!(decision.deferral, Some(Deferral::NoEligibleChoice));
        let PoolStatus::Excluded { blockers } = &decision.choices[0].pools["a"] else {
            panic!("expected refresh needed");
        };
        assert_eq!(
            blockers[0].reason,
            Exclusion::CapacityUnknown {
                issue,
                window: Some("weekly".into())
            }
        );
        assert!(matches!(blockers[0].retry, Retry::CapacityRefresh { .. }));
    }

    request.pools.clear();
    let missing = rank(&request).unwrap();
    let PoolStatus::Excluded { blockers } = &missing.choices[0].pools["a"] else {
        panic!("pool without capacity qualified");
    };
    assert_eq!(
        blockers[0].reason,
        Exclusion::CapacityUnknown {
            issue: CapacityIssue::MissingPool,
            window: None,
        }
    );
}

#[test]
fn verified_idle_has_no_fake_reset_and_metered_usage_subtracts_holds() {
    let mut request = input(vec![candidate("sable", "low", 1, "a")]);
    request.pools.get_mut("a").unwrap().windows.insert(
        "weekly".into(),
        Window {
            observed_at: NOW - 30,
            cycle: WindowCycle::VerifiedIdle { used_bps: 0 },
        },
    );
    let ready = rank(&request).unwrap();
    let PoolStatus::Eligible { capacity } = &selected(&ready).0.pools["a"] else {
        panic!("expected fresh idle window to qualify");
    };
    assert_eq!(capacity.pacing, 5_000);
    assert_eq!(capacity.windows["weekly"].reset_at, None);
    assert_eq!(capacity.windows["weekly"].pace_delta_bps, None);

    let metered = |reserved| Window {
        observed_at: NOW,
        cycle: WindowCycle::Active {
            reset_at: NOW + 50,
            duration_seconds: 100,
            usage: WindowUsage::Metered {
                limit: 10,
                used: 5,
                reserved,
                units_per_assignment: 3,
            },
        },
    };
    for (reserved, eligible) in [(2, true), (3, false), (u64::MAX, false)] {
        request
            .pools
            .get_mut("a")
            .unwrap()
            .windows
            .insert("metered".into(), metered(reserved));
        assert_eq!(rank(&request).unwrap().selected().is_some(), eligible);
    }
}

#[test]
fn short_and_weekly_reset_pacing_orders_eligible_pools() {
    let mut one = candidate("sable", "low", 1, "a");
    one.pools.insert("b".into(), Availability::Available);
    let mut request = input(vec![one, candidate("swift", "low", 1, "a")]);
    request.pools.insert("b".into(), pool());
    request
        .pools
        .get_mut("a")
        .unwrap()
        .windows
        .insert("short".into(), percent(8_000, 9_000, 18_000));

    let ready = rank(&request).unwrap();
    assert_eq!(selected(&ready).1, "b");
    assert_eq!(selected(&ready).0.key.model, "sable");
    assert_eq!(selected(&ready).2.pacing, 5_000);

    request
        .pools
        .get_mut("b")
        .unwrap()
        .windows
        .insert("weekly".into(), percent(9_000, 302_400, 604_800));
    let now = rank(&request).unwrap();
    assert_eq!(selected(&now).1, "a");
    assert_eq!(selected(&now).2.pacing, 3_500);
}

#[test]
fn rejects_duplicate_candidate_and_json_pool_keys() {
    let item = candidate("sable", "low", 1, "a");
    let req = input(vec![item.clone(), item.clone()]);
    assert_eq!(rank(&req).unwrap_err().duplicate, item.key);
    let json = serde_json::to_string(&input(vec![item])).unwrap();
    let duplicate = json.replace(
        r#""pools":{"a":{"state":"available"}}"#,
        r#""pools":{"a":{"state":"available"},"a":{"state":"unknown"}}"#,
    );
    assert_ne!(duplicate, json);
    assert!(serde_json::from_str::<RankingInput>(&duplicate).is_err());
}

#[test]
fn rejects_malformed_json_pin_before_it_can_fall_back() {
    let request = input(vec![
        candidate("sable", "low", 1, "a"),
        candidate("sable", "high", 3, "a"),
    ]);
    let mut snapshot = serde_json::to_value(&request).unwrap();
    snapshot["task"]["pin"] = serde_json::json!({"model":"sable","effort":"high"});
    let pinned = serde_json::from_value(snapshot.clone()).unwrap();
    assert_eq!(selected(&rank(&pinned).unwrap()).0.key.effort, "high");

    snapshot["task"]["pin"] = serde_json::json!({"model":"sable","reasoning_effort":"high"});
    assert!(serde_json::from_value::<RankingInput>(snapshot.clone()).is_err());
    snapshot["task"].as_object_mut().unwrap().remove("pin");
    snapshot["task"]["pins"] = serde_json::json!({"effort":"high"});
    assert!(serde_json::from_value::<RankingInput>(snapshot.clone()).is_err());
    snapshot["task"].as_object_mut().unwrap().remove("pins");
    snapshot["pin"] = serde_json::json!({"effort":"high"});
    assert!(serde_json::from_value::<RankingInput>(snapshot).is_err());
}

#[test]
fn impossible_usage_requires_a_fresh_observation() {
    let mut request = input(vec![candidate("sable", "low", 1, "a")]);
    for cycle in [
        percent(10_001, 300, 18_000).cycle,
        WindowCycle::VerifiedIdle { used_bps: 10_001 },
    ] {
        request.pools.get_mut("a").unwrap().windows.insert(
            "weekly".into(),
            Window {
                observed_at: NOW,
                cycle,
            },
        );
        let ranking = rank(&request).unwrap();
        let PoolStatus::Excluded { blockers } = &ranking.choices[0].pools["a"] else {
            panic!("impossible usage qualified");
        };
        assert_eq!(
            blockers[0].reason,
            Exclusion::CapacityUnknown {
                issue: CapacityIssue::InvalidWindow,
                window: Some("weekly".into()),
            }
        );
        assert_eq!(blockers[0].retry, Retry::CapacityRefresh { reset_at: None });
    }
}
