use router_dispatch_state::*;
use std::fs::{self, File};
use std::process::{Command, exit};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tempfile::{TempDir, tempdir};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn request(id: &str) -> Request {
    Request {
        id: id.into(),
        consumer: Consumer::T3,
        session_id: Some("session".into()),
        task_class: "coding".into(),
        required_capabilities: vec!["tools".into()],
        pin: None,
        ttl_seconds: 60,
    }
}

fn offer(pool: Pool) -> Offer {
    let provider = match pool {
        Pool::Codex => Provider::Codex,
        Pool::Claude => Provider::Claude,
        _ => Provider::Antigravity,
    };
    let at = now() - 10;
    Offer {
        target: Target {
            provider,
            model: "sample".into(),
            effort: "high".into(),
        },
        capacity: Capacity {
            pool,
            source_id: "source-a".into(),
            ceiling: 1,
            available: true,
            observed_at: at,
            max_age_seconds: 120,
            required_windows: vec!["short".into(), "weekly".into()],
            windows: ["short", "weekly"]
                .into_iter()
                .map(|name| Window {
                    name: name.into(),
                    observed_at: at,
                    reset_at: at + 3600,
                    usage: WindowUsage::Percent { used_bps: 2500 },
                })
                .collect(),
        },
        policy_version: "v1".into(),
        evidence_version: "s1".into(),
        reasons: vec!["task_fit".into()],
    }
}

fn create(store: &Store, id: &str, offers: &[Offer]) -> Attempt {
    let admission = store.admit(&request(id), 1, offers).unwrap();
    let Admission::Created(a) = admission else {
        panic!("{admission:?}")
    };
    a
}

fn blocked(store: &Store, id: &str, o: &Offer, reason: Block) {
    let admission = store
        .admit(&request(id), 1, std::slice::from_ref(o))
        .unwrap();
    let Admission::Deferred(a) = admission else {
        panic!("{admission:?}")
    };
    assert_eq!(a.skipped, [reason]);
    assert!(a.decision.is_none());
}

fn fixture() -> (TempDir, Store) {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    (dir, store)
}

#[test]
fn pin_fields_session_and_consumer_bind_identity() {
    for pin in [
        Pin {
            provider: Some(Provider::Claude),
            model: None,
            effort: None,
        },
        Pin {
            provider: None,
            model: Some("alternative".into()),
            effort: None,
        },
        Pin {
            provider: None,
            model: None,
            effort: Some("low".into()),
        },
    ] {
        let (_dir, store) = fixture();
        let mut r = request("a");
        r.pin = Some(pin);
        let mut matched = offer(Pool::Claude);
        matched.target.model = "alternative".into();
        matched.target.effort = "low".into();
        let offers = [offer(Pool::Codex), matched.clone()];
        let Admission::Created(a) = store.admit(&r, 1, &offers).unwrap() else {
            panic!()
        };
        assert_eq!(a.skipped, [Block::Pin]);
        assert_eq!(a.decision.unwrap().offer, matched);
        assert!(matches!(
            store.admit(&r, 1, &[]),
            Ok(Admission::Existing(_))
        ));
        for changed in [
            Request {
                pin: None,
                ..r.clone()
            },
            Request {
                session_id: None,
                ..r.clone()
            },
            Request {
                consumer: Consumer::Github,
                ..r.clone()
            },
            Request {
                task_class: "review".into(),
                ..r.clone()
            },
            Request {
                required_capabilities: vec![],
                ..r.clone()
            },
            Request {
                ttl_seconds: 5,
                ..r.clone()
            },
        ] {
            assert!(matches!(
                store.admit(&changed, 1, &offers),
                Err(Error::Conflict)
            ));
        }
        r.id = "b".into();
        let Admission::Deferred(b) = store.admit(&r, 1, &offers).unwrap() else {
            panic!()
        };
        assert_eq!(b.skipped, [Block::Pin, Block::Full]);
    }
}

#[test]
fn malformed_metadata_and_oversize_ids_have_no_effect() {
    let (dir, store) = fixture();
    let mut o = offer(Pool::Codex);
    for id in ["", ".", "..", "a/b", "a b", &"a".repeat(256)] {
        assert!(matches!(
            store.admit(&request(id), 1, std::slice::from_ref(&o)),
            Err(Error::InvalidInput)
        ));
    }
    for reasons in [
        vec![],
        vec!["free text".into()],
        vec!["x".repeat(65)],
        (0..17).map(|i| i.to_string()).collect(),
    ] {
        o.reasons = reasons;
        assert!(matches!(
            store.admit(&request("bad"), 1, std::slice::from_ref(&o)),
            Err(Error::InvalidInput)
        ));
    }
    let mut external = serde_json::to_value(request("a")).unwrap();
    external["prompt"] = "ignored?".into();
    assert!(serde_json::from_value::<Request>(external).is_err());
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    create(&store, &"a".repeat(255), &[offer(Pool::Codex)]);
}

#[test]
fn pools_sources_and_independent_concurrency() {
    let (_dir, store) = fixture();
    let mut a = offer(Pool::Codex);
    a.capacity.ceiling = 2;
    a.capacity.windows[0].usage = WindowUsage::Percent { used_bps: 9999 };
    create(&store, "one", std::slice::from_ref(&a));
    create(&store, "two", std::slice::from_ref(&a));
    blocked(&store, "three", &a, Block::Full);
    let mut b = a.clone();
    b.capacity.source_id = "source-b".into();
    b.capacity.observed_at -= 1;
    let fallback = create(&store, "four", &[a, b.clone()]);
    assert_eq!(fallback.skipped, [Block::Full]);
    assert_eq!(fallback.decision.unwrap().offer, b);
    for (id, pool) in [
        ("g", Pool::AntigravityGemini),
        ("t", Pool::AntigravityThirdParty),
        ("c", Pool::Claude),
    ] {
        let o = offer(pool);
        create(&store, id, std::slice::from_ref(&o));
        blocked(&store, &format!("{id}2"), &o, Block::Full);
    }
}

#[test]
fn fresh_required_windows_and_reset_boundaries() {
    let (_dir, store) = fixture();
    let mut o = offer(Pool::Claude);
    o.capacity.windows.pop();
    blocked(&store, "missing", &o, Block::MissingWindow);
    let mut o = offer(Pool::Claude);
    o.capacity.windows[1].observed_at = now() - 200;
    blocked(&store, "stale", &o, Block::Stale);
    o.capacity.windows[1].observed_at = now() + 100;
    blocked(&store, "future", &o, Block::Future);
    o.capacity.windows[1].observed_at = now() - 5;
    o.capacity.windows[1].reset_at = now();
    blocked(&store, "reset", &o, Block::Reset);
    let mut o = offer(Pool::Codex);
    o.capacity.windows[0].reset_at = now();
    o.capacity.windows[0].usage = WindowUsage::Percent { used_bps: 10000 };
    blocked(&store, "old", &o, Block::Reset);
    o.capacity.windows[0].observed_at = now();
    o.capacity.windows[0].reset_at += 1800;
    o.capacity.windows[0].usage = WindowUsage::Percent { used_bps: 0 };
    create(&store, "reset-ok", &[o]);
}

#[test]
fn cuts_survive_deferral_replay_and_restart() {
    let (dir, store) = fixture();
    let original = offer(Pool::Codex);
    let mut cut = original.clone();
    cut.capacity.observed_at += 1;
    cut.capacity.ceiling = 0;
    blocked(&store, "cut", &cut, Block::Full);
    let store = Store::open(dir.path()).unwrap();
    blocked(&store, "old", &original, Block::Rollback);
    cut.capacity.ceiling = 1;
    blocked(&store, "same", &cut, Block::Rollback);
    cut.capacity.observed_at += 1;
    create(&store, "new", std::slice::from_ref(&cut));
    let mut lower = cut.clone();
    lower.capacity.ceiling = 0;
    assert!(matches!(
        store.admit(&request("new"), 1, &[lower]),
        Ok(Admission::Existing(_))
    ));
    store.reconcile("new", 1, Event::ConfirmedNoStart).unwrap();
    blocked(&store, "again", &cut, Block::Rollback);
}

#[test]
fn window_rollback_and_unselected_pool_exhaustion_are_remembered() {
    let (_dir, store) = fixture();
    let original = offer(Pool::Claude);
    let mut cut = original.clone();
    cut.capacity.windows[1].observed_at += 1;
    cut.capacity.windows[1].usage = WindowUsage::Percent { used_bps: 10000 };
    create(&store, "first", &[offer(Pool::Codex), cut.clone()]);
    blocked(&store, "old", &original, Block::Rollback);
    blocked(&store, "cut", &cut, Block::Exhausted);
    cut.capacity.windows[1].usage = WindowUsage::Percent { used_bps: 0 };
    blocked(&store, "equal", &cut, Block::Rollback);
    cut.capacity.windows[1].observed_at += 1;
    blocked(&store, "reduced", &cut, Block::Rollback);
    cut.capacity.windows.pop();
    cut.capacity.required_windows.pop();
    blocked(&store, "dropped", &cut, Block::Rollback);
}

#[test]
fn metered_allowance_is_independent_of_parallelism() {
    let (_dir, store) = fixture();
    let mut o = offer(Pool::Codex);
    o.capacity.ceiling = 100;
    o.capacity.windows[0].usage = WindowUsage::Metered {
        limit: 10,
        used: 4,
        reserved: 2,
        units_per_assignment: 3,
    };
    create(&store, "first", std::slice::from_ref(&o));
    blocked(&store, "second", &o, Block::Full);
    let mut cut = o.clone();
    cut.capacity.windows[0].usage = WindowUsage::Metered {
        limit: 8,
        used: 4,
        reserved: 2,
        units_per_assignment: 3,
    };
    blocked(&store, "cut", &cut, Block::Exhausted);
    blocked(&store, "old", &o, Block::Rollback);
}

#[test]
fn retry_numbers_fence_late_messages_and_bound_launches() {
    let (_dir, store) = fixture();
    let r = request("a");
    let offers = [offer(Pool::Codex)];
    assert!(matches!(store.admit(&r, 2, &offers), Err(Error::Conflict)));
    assert!(matches!(
        store.admit(&r, 1, &[]),
        Ok(Admission::Deferred(_))
    ));
    assert!(matches!(
        store.admit(&r, 1, &offers),
        Ok(Admission::Existing(_))
    ));
    assert!(matches!(
        store.admit(&r, 2, &offers),
        Ok(Admission::Created(_))
    ));
    assert!(matches!(store.admit(&r, 3, &offers), Err(Error::Conflict)));
    let prior = store.reconcile("a", 2, Event::ConfirmedNoStart).unwrap();
    assert!(matches!(
        store.admit(&r, 3, &offers),
        Ok(Admission::Created(_))
    ));
    assert_eq!(
        store.reconcile("a", 2, Event::ConfirmedNoStart).unwrap(),
        prior
    );
    blocked(&store, "b", &offers[0], Block::Full);
    store.reconcile("a", 3, Event::ConfirmedNoStart).unwrap();
    assert!(matches!(
        store.admit(&r, 4, &offers),
        Err(Error::RetryLimit)
    ));
    create(&store, "c", &offers);
}

#[test]
fn mismatches_and_terminal_results_require_the_independent_run() {
    let (dir, store) = fixture();
    let o = offer(Pool::Codex);
    create(&store, "job", std::slice::from_ref(&o));
    let actual = Actual {
        run_id: "r1".into(),
        provider: Some(Provider::Claude),
        model: Some("different".into()),
        effort: Some("medium".into()),
    };
    let start = Event::Started(actual.clone());
    let a = store.reconcile("job", 1, start.clone()).unwrap();
    assert_eq!(
        a.decision.as_ref().unwrap().mismatches,
        [Mismatch::Provider, Mismatch::Model, Mismatch::Effort]
    );
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.reconcile("job", 1, start.clone()).unwrap(), a);
    blocked(
        &store,
        "next",
        &offer(Pool::Claude),
        Block::ReconcileMismatch,
    );
    let stopped = |run: Actual, outcome| Event::Stopped {
        actual: run,
        outcome,
        usage: Some(Usage {
            input_tokens: 23,
            output_tokens: 0,
        }),
    };
    for bad in [
        Event::ConfirmedNoStart,
        stopped(
            Actual {
                run_id: "r2".into(),
                ..actual.clone()
            },
            Outcome::Success,
        ),
        stopped(
            Actual {
                model: Some("inconsistent".into()),
                ..actual.clone()
            },
            Outcome::Success,
        ),
    ] {
        assert!(matches!(
            store.reconcile("job", 1, bad),
            Err(Error::Conflict)
        ));
    }
    let final_event = stopped(actual.clone(), Outcome::Success);
    let done = store.reconcile("job", 1, final_event.clone()).unwrap();
    assert_eq!(
        store.reconcile("job", 1, final_event.clone()).unwrap(),
        done
    );
    assert_eq!(
        done.decision.as_ref().unwrap().observation,
        Some(final_event)
    );
    assert_eq!(
        store.inspect("job").unwrap().unwrap().attempts,
        std::slice::from_ref(&done)
    );
    assert!(matches!(
        store.reconcile("job", 1, stopped(actual, Outcome::Failure)),
        Err(Error::Conflict)
    ));
    assert!(matches!(
        store.admit(&request("job"), 2, &[]),
        Err(Error::Conflict)
    ));
    let mut o = o;
    let refreshed = next_sample_after(done.resolved_at.unwrap());
    for window in &mut o.capacity.windows {
        window.observed_at = refreshed;
    }
    create(&store, "new", &[o]);
    assert!(matches!(
        store.reconcile("new", 1, start),
        Err(Error::Conflict)
    ));
}

fn child(dir: &TempDir, mode: &str, id: &str) -> std::process::Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "worker"])
        .env("DISPATCH_TEST_DIR", dir.path())
        .env("DISPATCH_TEST_MODE", mode)
        .env("DISPATCH_TEST_ID", id)
        .spawn()
        .unwrap()
}

#[test]
fn worker() {
    let Ok(root) = std::env::var("DISPATCH_TEST_DIR") else {
        return;
    };
    let store = Store::open(root).unwrap();
    let mode = std::env::var("DISPATCH_TEST_MODE").unwrap();
    let mut r = request(&std::env::var("DISPATCH_TEST_ID").unwrap());
    if mode == "release" {
        store.reconcile(&r.id, 1, Event::ConfirmedNoStart).unwrap();
        exit(44);
    }
    if mode == "github" {
        r.consumer = Consumer::Github;
    }
    if mode == "short" {
        r.ttl_seconds = 1;
    }
    let candidate = if mode == "signed-out" {
        absent(now() - 3)
    } else {
        offer(Pool::Codex)
    };
    exit(match store.admit(&r, 1, &[candidate]) {
        Ok(Admission::Created(_)) => 41,
        Ok(Admission::Deferred(_)) => 42,
        Ok(Admission::Existing(_)) => 43,
        Err(Error::Io(_)) => 45,
        other => panic!("{other:?}"),
    });
}

#[test]
fn two_processes_compete_for_one_slot_or_one_receipt() {
    for same in [false, true] {
        let (dir, _store) = fixture();
        let lock = File::open(dir.path()).unwrap();
        lock.lock().unwrap();
        let mut a = child(&dir, "t3", "a");
        let mut b = if same {
            child(&dir, "t3", "a")
        } else {
            child(&dir, "github", "b")
        };
        drop(lock);
        let mut codes = [
            a.wait().unwrap().code().unwrap(),
            b.wait().unwrap().code().unwrap(),
        ];
        codes.sort();
        assert_eq!(codes, [41, if same { 43 } else { 42 }]);
    }
}

#[test]
fn lost_receipt_and_expiry_still_require_reconciliation() {
    let (dir, _) = fixture();
    assert_eq!(child(&dir, "short", "a").wait().unwrap().code(), Some(41));
    let store = Store::open(dir.path()).unwrap();
    let a = store.inspect("a").unwrap().unwrap().attempts.remove(0);
    let end = a.decision.as_ref().unwrap().expires_at;
    std::thread::sleep(end.duration_since(SystemTime::now()).unwrap_or_default());
    let o = offer(Pool::Codex);
    let mut r = request("a");
    r.ttl_seconds = 1;
    assert_eq!(store.admit(&r, 1, &[]).unwrap(), Admission::Existing(a));
    assert!(matches!(store.admit(&r, 2, &[]), Err(Error::Conflict)));
    blocked(&store, "b", &o, Block::Full);
    let actual = Actual {
        run_id: "observed".into(),
        provider: Some(Provider::Codex),
        model: Some("sample".into()),
        effort: None,
    };
    store
        .reconcile("a", 1, Event::Started(actual.clone()))
        .unwrap();
    blocked(&store, "c", &o, Block::Full);
    store
        .reconcile(
            "a",
            1,
            Event::Stopped {
                actual,
                outcome: Outcome::Failure,
                usage: None,
            },
        )
        .unwrap();
    blocked(&store, "d", &o, Block::Stale);
}

fn hold_ledger(dir: &TempDir) -> File {
    let path = dir.path().join("reservations");
    fs::create_dir_all(&path).unwrap();
    let lock = File::open(path).unwrap();
    lock.lock().unwrap();
    lock
}

fn wait_for_intent(dir: &TempDir) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(bytes) = fs::read(dir.path().join("dispatch.json")) {
            let state: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if !state["pending"].is_null() {
                return;
            }
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
}

#[test]
fn death_before_ledger_commit_never_claims_a_launch() {
    let (dir, store) = fixture();
    let lock = hold_ledger(&dir);
    let mut process = child(&dir, "t3", "job");
    wait_for_intent(&dir);
    process.kill().unwrap();
    process.wait().unwrap();
    drop(lock);
    let a = store.inspect("job").unwrap().unwrap().attempts.remove(0);
    assert_eq!(a.skipped, [Block::Interrupted]);
    assert!(a.decision.is_none());
    assert!(matches!(
        store.admit(&request("job"), 2, &[offer(Pool::Codex)]),
        Ok(Admission::Created(_))
    ));
}

#[test]
fn recover_ledger_commit_after_failed_publication_and_death_before_release() {
    let (dir, store) = fixture();
    let lock = hold_ledger(&dir);
    let mut process = child(&dir, "t3", "job");
    wait_for_intent(&dir);
    let temp = dir.path().join("dispatch.tmp");
    fs::create_dir(&temp).unwrap();
    drop(lock);
    assert_eq!(process.wait().unwrap().code(), Some(45));
    fs::rename(temp, dir.path().join("fault")).unwrap();
    let Admission::Existing(a) = store.admit(&request("job"), 1, &[]).unwrap() else {
        panic!()
    };
    assert_eq!(a.decision.unwrap().offer.target, offer(Pool::Codex).target);
    blocked(&store, "other", &offer(Pool::Codex), Block::Full);

    let lock = hold_ledger(&dir);
    let mut process = child(&dir, "release", "job");
    wait_for_intent(&dir);
    process.kill().unwrap();
    process.wait().unwrap();
    drop(lock);
    let store = Store::open(dir.path()).unwrap();
    create(&store, "next", &[offer(Pool::Codex)]);
    let a = store.inspect("job").unwrap().unwrap().attempts.remove(0);
    assert_eq!(
        a.decision.unwrap().observation,
        Some(Event::ConfirmedNoStart)
    );
}

#[test]
fn metered_units_cannot_be_spent_again_from_a_pre_run_sample() {
    let (_dir, store) = fixture();
    let mut o = offer(Pool::Codex);
    o.capacity.windows[0].usage = WindowUsage::Metered {
        limit: 1,
        used: 0,
        reserved: 0,
        units_per_assignment: 1,
    };
    create(&store, "one", std::slice::from_ref(&o));
    store
        .reconcile(
            "one",
            1,
            Event::Stopped {
                actual: Actual {
                    run_id: "one-run".into(),
                    provider: Some(Provider::Codex),
                    model: Some("sample".into()),
                    effort: None,
                },
                outcome: Outcome::Success,
                usage: None,
            },
        )
        .unwrap();
    blocked(&store, "two", &o, Block::Stale);
}

#[test]
fn percent_windows_need_a_later_sample_after_stop_and_restart() {
    let (dir, store) = fixture();
    let original = offer(Pool::Codex);
    create(&store, "first", std::slice::from_ref(&original));
    let event = Event::Stopped {
        actual: Actual {
            run_id: "run".into(),
            provider: Some(Provider::Codex),
            model: Some(original.target.model.clone()),
            effort: None,
        },
        outcome: Outcome::Success,
        usage: None,
    };
    let stopped = store.reconcile("first", 1, event.clone()).unwrap();
    let stopped_at = stopped.resolved_at.unwrap();
    let at = stopped_at.duration_since(UNIX_EPOCH).unwrap().as_secs();
    let store = Store::open(dir.path()).unwrap();
    blocked(&store, "pre-stop", &original, Block::Stale);

    let mut next = original.clone();
    for window in &mut next.capacity.windows {
        window.observed_at = at;
    }
    blocked(&store, "same-second", &next, Block::Stale);

    let refresh = next_sample_after(stopped_at);
    assert_eq!(store.reconcile("first", 1, event).unwrap(), stopped);
    next.capacity.observed_at = refresh;
    next.capacity.windows[0].observed_at = refresh;
    blocked(&store, "partial-refresh", &next, Block::Stale);
    next.capacity.windows[1].observed_at = refresh;

    let retry = request("same-second");
    let offers = [next];
    assert!(matches!(
        store.admit(&retry, 1, &offers),
        Ok(Admission::Existing(_))
    ));
    assert!(matches!(
        store.admit(&retry, 2, &offers),
        Ok(Admission::Created(_))
    ));
    blocked(&store, "concurrent", &offers[0], Block::Full);
    blocked(&store, "rollback", &original, Block::Rollback);
}

fn next_sample_after(stop: SystemTime) -> u64 {
    let next = stop.duration_since(UNIX_EPOCH).unwrap().as_secs() + 1;
    let time = UNIX_EPOCH + Duration::from_secs(next);
    std::thread::sleep(time.duration_since(SystemTime::now()).unwrap_or_default());
    next
}

#[test]
fn excluded_pool_updates_and_restart_inventory() {
    let (dir, store) = fixture();
    let mut o = offer(Pool::Codex);
    let mut cut = o.capacity.clone();
    cut.available = false;
    store.observe(&cut).unwrap();
    blocked(&store, "old", &o, Block::Rollback);
    o.capacity.observed_at += 1;
    create(&store, "a", std::slice::from_ref(&o));
    create(&store, "b", &[offer(Pool::Claude)]);
    let actual = Actual {
        run_id: "run".into(),
        provider: Some(Provider::Codex),
        model: None,
        effort: None,
    };
    store.reconcile("a", 1, Event::Started(actual)).unwrap();
    let store = Store::open(dir.path()).unwrap();
    let pending = store.unresolved().unwrap();
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].request.id, "a");
    assert_eq!(pending[1].request.id, "b");
    store.reconcile("b", 1, Event::ConfirmedNoStart).unwrap();
    assert_eq!(store.unresolved().unwrap(), pending[..1]);
}

#[test]
fn terminal_model_and_usage_leave_unobserved_effort_unknown() {
    let (dir, store) = fixture();
    create(&store, "partial", &[offer(Pool::Codex)]);
    let id_only = Actual {
        run_id: "partial-run".into(),
        provider: None,
        model: None,
        effort: None,
    };
    store
        .reconcile("partial", 1, Event::Started(id_only.clone()))
        .unwrap();
    let event = Event::Stopped {
        actual: Actual {
            model: Some("unexpected".into()),
            ..id_only
        },
        outcome: Outcome::Success,
        usage: Some(Usage {
            input_tokens: 15,
            output_tokens: 2,
        }),
    };
    let stopped = store.reconcile("partial", 1, event.clone()).unwrap();
    let reopened = Store::open(dir.path()).unwrap();
    assert_eq!(
        reopened.reconcile("partial", 1, event.clone()).unwrap(),
        stopped
    );
    let decision = stopped.decision.unwrap();
    assert_eq!(decision.mismatches, [Mismatch::Model]);
    assert_eq!(decision.observation, Some(event));
    assert_eq!(decision.offer.target.effort, "high");
    assert!(reopened.unresolved().unwrap().is_empty());
    blocked(&reopened, "after", &offer(Pool::Codex), Block::Stale);
}

#[test]
fn partial_stop_preserves_only_independently_observed_fields() {
    let (_dir, store) = fixture();
    create(&store, "a", &[offer(Pool::Codex)]);
    let actual = Actual {
        run_id: "r1".into(),
        provider: None,
        model: Some("changed".into()),
        effort: None,
    };
    store
        .reconcile("a", 1, Event::Started(actual.clone()))
        .unwrap();
    let partial = Event::Stopped {
        actual: Actual {
            model: None,
            ..actual.clone()
        },
        outcome: Outcome::Failure,
        usage: None,
    };
    let stopped = store.reconcile("a", 1, partial.clone()).unwrap();
    assert_eq!(store.reconcile("a", 1, partial).unwrap(), stopped);
    let decision = stopped.decision.unwrap();
    assert_eq!(decision.mismatches, [Mismatch::Model]);
    assert_eq!(
        decision.observation,
        Some(Event::Stopped {
            actual,
            outcome: Outcome::Failure,
            usage: None
        })
    );
}

#[test]
fn missing_history_never_initializes_an_empty_store_over_an_existing_one() {
    for file in ["reservations/ledger", "dispatch.json"] {
        let (dir, store) = fixture();
        create(&store, "a", &[offer(Pool::Codex)]);
        fs::rename(dir.path().join(file), dir.path().join("unavailable")).unwrap();
        assert!(
            store
                .admit(&request("b"), 1, &[offer(Pool::Codex)])
                .is_err()
        );
    }
}

fn family(base: &Offer, name: &str) -> Offer {
    let mut o = base.clone();
    o.target.model = format!("sample-{name}");
    o.capacity.source_id = format!("rotation.claude.{name}");
    let mut window = o.capacity.windows[1].clone();
    window.name = format!("slot.seven_day_{name}");
    o.capacity.required_windows.push(window.name.clone());
    o.capacity.windows.push(window);
    o
}

#[test]
fn family_views_race_for_one_rotation_slot() {
    let (_dir, store) = fixture();
    let base = offer(Pool::Claude);
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|s| {
        let jobs = ["opus", "sonnet"].map(|name| {
            let o = family(&base, name);
            let store = &store;
            let barrier = &barrier;
            s.spawn(move || {
                barrier.wait();
                store.admit(&request(name), 1, &[o]).unwrap()
            })
        });
        let mut outcomes = jobs.map(|job| match job.join().unwrap() {
            Admission::Created(_) => 1,
            Admission::Deferred(a) if a.skipped == [Block::Full] => 0,
            other => panic!("{other:?}"),
        });
        outcomes.sort();
        assert_eq!(outcomes, [0, 1]);
    });
}

#[test]
fn family_cut_is_local_but_shared_window_and_ceiling_cuts_cross_views() {
    for shared_window in [false, true] {
        let (dir, store) = fixture();
        let base = offer(Pool::Claude);
        let mut opus = family(&base, "opus");
        let sonnet = family(&base, "sonnet");
        opus.capacity.windows[2].usage = WindowUsage::Percent { used_bps: 10000 };
        opus.capacity.available = false;
        store.observe(&opus.capacity).unwrap();
        create(&store, "first", std::slice::from_ref(&sonnet));
        store
            .reconcile("first", 1, Event::ConfirmedNoStart)
            .unwrap();
        if shared_window {
            opus.capacity.windows[0].usage = WindowUsage::Percent { used_bps: 10000 };
        } else {
            opus.capacity.ceiling = 0;
        }
        store.observe(&opus.capacity).unwrap();
        let reopened = Store::open(dir.path()).unwrap();
        blocked(&reopened, "stale", &sonnet, Block::Rollback);
    }
}

#[test]
fn one_source_can_offer_different_applicable_family_windows() {
    let (_dir, store) = fixture();
    let base = offer(Pool::Claude);
    let mut a = family(&base, "opus");
    let mut b = family(&base, "sonnet");
    a.capacity.source_id = base.capacity.source_id.clone();
    b.capacity.source_id = base.capacity.source_id.clone();
    a.capacity.windows[2].usage = WindowUsage::Percent { used_bps: 10000 };
    let choice = create(&store, "first", &[a.clone(), b.clone()]);
    assert_eq!(choice.skipped, [Block::Exhausted]);
    assert_eq!(choice.decision.unwrap().offer, b);
    blocked(&store, "second", &a, Block::Exhausted);
    a.capacity.windows.pop();
    a.capacity.required_windows.pop();
    store
        .reconcile("first", 1, Event::ConfirmedNoStart)
        .unwrap();
    blocked(&store, "third", &a, Block::Rollback);
}

#[test]
fn older_status_cannot_add_a_missing_window_to_a_current_projection() {
    let (_dir, store) = fixture();
    let o = offer(Pool::Codex);
    store.observe(&o.capacity).unwrap();
    let mut old = o.capacity.clone();
    old.observed_at -= 1;
    old.required_windows.push("legacy".into());
    store.observe(&old).unwrap();
    create(&store, "ok", &[o]);
}

#[test]
fn changed_unit_estimate_cannot_discount_a_pending_launch() {
    let (_dir, store) = fixture();
    let mut o = offer(Pool::Codex);
    o.capacity.ceiling = 3;
    o.capacity.windows[0].usage = WindowUsage::Metered {
        limit: 10,
        used: 0,
        reserved: 0,
        units_per_assignment: 9,
    };
    create(&store, "expensive", std::slice::from_ref(&o));
    o.capacity.windows[0].observed_at += 1;
    o.capacity.windows[0].usage = WindowUsage::Metered {
        limit: 10,
        used: 0,
        reserved: 0,
        units_per_assignment: 2,
    };
    blocked(&store, "other", &o, Block::Full);
    store
        .reconcile("expensive", 1, Event::ConfirmedNoStart)
        .unwrap();
    create(&store, "retry", &[o]);
}

#[test]
fn extending_reset_cannot_revive_a_pre_reset_observation() {
    let (_dir, store) = fixture();
    let mut o = offer(Pool::Codex);
    o.capacity.windows[0].reset_at = now();
    store.observe(&o.capacity).unwrap();
    o.capacity.windows[0].reset_at += 3600;
    blocked(&store, "replayed", &o, Block::Rollback);
    o.capacity.windows[0].observed_at = now();
    create(&store, "new", &[o]);
}

#[test]
fn ledger_delay_rechecks_reset_before_authorizing_launch() {
    let (dir, store) = fixture();
    let lock = hold_ledger(&dir);
    let mut o = offer(Pool::Codex);
    let reset_at = now() + 1;
    o.capacity.windows[0].reset_at = reset_at;
    let admission = std::thread::scope(|s| {
        let handle = s.spawn(|| store.admit(&request("waiting"), 1, &[o]).unwrap());
        wait_for_intent(&dir);
        let reset = UNIX_EPOCH + Duration::from_secs(reset_at);
        std::thread::sleep(reset.duration_since(SystemTime::now()).unwrap_or_default());
        drop(lock);
        handle.join().unwrap()
    });
    let Admission::Deferred(attempt) = admission else {
        panic!("{admission:?}")
    };
    assert_eq!(attempt.skipped, [Block::Reset]);
    assert!(store.unresolved().unwrap().is_empty());
}

#[test]
fn metered_family_windows_charge_only_applicable_holds() {
    let (_dir, store) = fixture();
    let mut base = offer(Pool::Claude);
    base.capacity.ceiling = 3;
    let mut a = family(&base, "opus");
    let mut b = family(&base, "sonnet");
    for o in [&mut a, &mut b] {
        o.capacity.windows[2].usage = WindowUsage::Metered {
            limit: 1,
            used: 0,
            reserved: 0,
            units_per_assignment: 1,
        };
    }
    create(&store, "one", std::slice::from_ref(&a));
    blocked(&store, "same", &a, Block::Full);
    create(&store, "two", &[b]);
}

fn stop_first(store: &Store, outcome: Outcome) -> Attempt {
    store
        .reconcile(
            "first",
            1,
            Event::Stopped {
                actual: Actual {
                    run_id: "run".into(),
                    provider: None,
                    model: None,
                    effort: None,
                },
                outcome,
                usage: None,
            },
        )
        .unwrap()
}

fn with_meter(mut o: Offer, name: &str, limit: u64, cost: u64) -> Offer {
    o.capacity.required_windows.push(name.into());
    o.capacity.windows.push(Window {
        name: name.into(),
        observed_at: o.capacity.observed_at,
        reset_at: o.capacity.observed_at + 3600,
        usage: WindowUsage::Metered {
            limit,
            used: 0,
            reserved: 0,
            units_per_assignment: cost,
        },
    });
    o
}

#[test]
fn new_meter_blocks_uncertain_rotation_until_confirmed_no_start() {
    let (dir, store) = fixture();
    let mut base = offer(Pool::Claude);
    base.capacity.ceiling = 2;
    create(&store, "first", &[family(&base, "opus")]);
    let second = with_meter(family(&base, "sonnet"), "slot.shared", 1, 1);
    store.observe(&second.capacity).unwrap();
    let store = Store::open(dir.path()).unwrap();
    blocked(&store, "second", &second, Block::Full);
    store
        .reconcile("first", 1, Event::ConfirmedNoStart)
        .unwrap();
    create(&store, "retry", &[second]);
}

#[test]
fn new_meter_needs_a_later_sample_after_a_rotation_stops() {
    let (dir, store) = fixture();
    let mut base = offer(Pool::Claude);
    base.capacity.ceiling = 2;
    create(&store, "first", &[family(&base, "opus")]);
    let actual = Actual {
        run_id: "run".into(),
        provider: Some(Provider::Claude),
        model: Some("sample-opus".into()),
        effort: None,
    };
    store
        .reconcile("first", 1, Event::Started(actual.clone()))
        .unwrap();
    let mut second = with_meter(family(&base, "sonnet"), "slot.shared", 1, 1);
    store.observe(&second.capacity).unwrap();
    let stopped = store
        .reconcile(
            "first",
            1,
            Event::Stopped {
                actual,
                outcome: Outcome::Success,
                usage: None,
            },
        )
        .unwrap()
        .resolved_at
        .unwrap();
    let store = Store::open(dir.path()).unwrap();
    blocked(&store, "second", &second, Block::Stale);
    let refreshed = next_sample_after(stopped);
    for window in &mut second.capacity.windows {
        window.observed_at = refreshed;
    }
    second.capacity.windows.last_mut().unwrap().observed_at = refreshed - 1;
    blocked(&store, "same-second", &second, Block::Stale);
    second.capacity.windows.last_mut().unwrap().observed_at = refreshed;
    create(&store, "after-refresh", &[second]);
}

#[test]
fn new_meter_never_guesses_an_existing_hold_cost() {
    for pool in [
        Pool::Codex,
        Pool::Claude,
        Pool::AntigravityGemini,
        Pool::AntigravityThirdParty,
    ] {
        let (_dir, store) = fixture();
        let mut base = offer(pool);
        base.capacity.ceiling = 3;
        create(&store, "first", std::slice::from_ref(&base));
        let next = with_meter(base, "extra", u64::MAX, 1);
        blocked(&store, "second", &next, Block::Full);
        let mut other = next.clone();
        other.capacity.source_id = "unrelated".into();
        create(&store, "independent", &[other]);
        stop_first(&store, Outcome::Failure);
        let later = with_meter(next, "another", 100, 1);
        blocked(&store, "third", &later, Block::Stale);
    }
}

#[test]
fn new_meter_applies_only_to_the_matching_family() {
    let (_dir, store) = fixture();
    let mut base = offer(Pool::Claude);
    base.capacity.ceiling = 3;
    let mut opus = family(&base, "opus");
    opus.capacity.windows.pop();
    opus.capacity.required_windows.pop();
    create(&store, "first", std::slice::from_ref(&opus));
    let mut sonnet = with_meter(family(&base, "sonnet"), "other.seven_day_sonnet", 1, 1);
    create(&store, "sibling", std::slice::from_ref(&sonnet));
    let mut matching = with_meter(opus, "slot.seven_day_opus", 2, 1);
    blocked(&store, "second", &matching, Block::Full);
    let actual = Actual {
        run_id: "run".into(),
        provider: Some(Provider::Claude),
        model: Some("sample-opus".into()),
        effort: Some("low".into()),
    };
    store.reconcile("first", 1, Event::Started(actual)).unwrap();
    let stopped = stop_first(&store, Outcome::Cancelled);
    store
        .reconcile("sibling", 1, Event::ConfirmedNoStart)
        .unwrap();
    blocked(&store, "shared-stale", &sonnet, Block::Stale);
    let refreshed = next_sample_after(stopped.resolved_at.unwrap());
    for o in [&mut matching, &mut sonnet] {
        for w in &mut o.capacity.windows[..2] {
            w.observed_at = refreshed;
        }
    }
    blocked(&store, "third", &matching, Block::Stale);
    create(&store, "sibling-again", &[sonnet]);
}

#[test]
fn new_meter_first_published_after_stop_rejects_a_pre_stop_sample() {
    let (_dir, store) = fixture();
    let base = offer(Pool::Claude);
    create(&store, "first", &[family(&base, "haiku")]);
    stop_first(&store, Outcome::Success);
    let next = with_meter(family(&base, "fable"), "shared", 1, 1);
    blocked(&store, "second", &next, Block::Stale);
}

#[test]
fn shared_meter_sums_original_units_once_across_families() {
    let (_dir, store) = fixture();
    let mut base = offer(Pool::Claude);
    base.capacity.ceiling = 4;
    for (index, (name, cost)) in [("fable", 4), ("haiku", 3), ("opus", 2), ("sonnet", 1)]
        .into_iter()
        .enumerate()
    {
        let mut o = with_meter(family(&base, name), "slot.shared", 9, cost);
        o.capacity.windows.last_mut().unwrap().observed_at += index as u64;
        if name == "sonnet" {
            blocked(&store, name, &o, Block::Full);
        } else {
            create(&store, name, &[o]);
        }
    }
}

#[test]
fn new_meter_cannot_infer_units_from_an_expired_percentage_window() {
    let (_dir, store) = fixture();
    let mut o = offer(Pool::Codex);
    o.capacity.ceiling = 2;
    o.capacity.windows[0].reset_at = now() + 2;
    create(&store, "first", std::slice::from_ref(&o));
    let w = &mut o.capacity.windows[0];
    let reset = UNIX_EPOCH + Duration::from_secs(w.reset_at);
    std::thread::sleep(reset.duration_since(SystemTime::now()).unwrap_or_default());
    w.observed_at = now();
    w.reset_at += 3600;
    w.usage = WindowUsage::Metered {
        limit: 100,
        used: 0,
        reserved: 0,
        units_per_assignment: 3,
    };
    blocked(&store, "unknown", &o, Block::Full);
    store
        .reconcile("first", 1, Event::ConfirmedNoStart)
        .unwrap();
    create(&store, "resolved", &[o]);
}

#[test]
fn mismatch_stop_requires_fresh_actual_family_after_reopen() {
    let (dir, store) = fixture();
    let base = offer(Pool::Claude);
    let opus = family(&base, "opus");
    let mut sonnet = with_meter(family(&base, "sonnet"), "extra.seven_day_sonnet", 1, 1);
    store.observe(&sonnet.capacity).unwrap();
    create(&store, "first", &[opus]);
    let actual = Actual {
        run_id: "run".into(),
        provider: Some(Provider::Claude),
        model: Some(sonnet.target.model.clone()),
        effort: None,
    };
    store.reconcile("first", 1, Event::Started(actual)).unwrap();
    blocked(&store, "running", &sonnet, Block::ReconcileMismatch);
    let stopped = stop_first(&store, Outcome::Success);
    let store = Store::open(dir.path()).unwrap();
    blocked(&store, "stopped", &sonnet, Block::Stale);

    let refreshed = next_sample_after(stopped.resolved_at.unwrap());
    for w in &mut sonnet.capacity.windows {
        w.observed_at = refreshed;
    }
    create(&store, "refreshed", &[sonnet]);
}

#[test]
fn provider_mismatch_keeps_planned_and_possible_actual_pools_stale() {
    let (dir, store) = fixture();
    let planned = with_meter(offer(Pool::Codex), "meter", 1, 1);
    create(&store, "first", std::slice::from_ref(&planned));
    let stopped = Event::Stopped {
        actual: Actual {
            run_id: "run".into(),
            provider: Some(Provider::Antigravity),
            model: Some("sample".into()),
            effort: None,
        },
        outcome: Outcome::Failure,
        usage: None,
    };
    let done = store.reconcile("first", 1, stopped.clone()).unwrap();
    let store = Store::open(dir.path()).unwrap();
    store.reconcile("first", 1, stopped).unwrap();
    blocked(&store, "planned", &planned, Block::Stale);
    let refreshed = next_sample_after(done.resolved_at.unwrap());
    for (id, pool) in [
        ("gemini", Pool::AntigravityGemini),
        ("third-party", Pool::AntigravityThirdParty),
    ] {
        let mut next = offer(pool);
        next.capacity.source_id = "another".into();
        blocked(&store, id, &next, Block::Stale);
        for w in &mut next.capacity.windows {
            w.observed_at = refreshed;
        }
        let next = with_meter(next, "meter", 1, 1);
        blocked(&store, &format!("{id}-meter"), &next, Block::Stale);
    }
    create(
        &store,
        "unrelated",
        &[with_meter(offer(Pool::Claude), "meter", 1, 1)],
    );
}

#[test]
fn missing_launch_settings_cannot_narrow_the_stop_to_the_reservation() {
    for provider in [Some(Provider::Claude), None] {
        let (dir, store) = fixture();
        let base = offer(Pool::Claude);
        create(&store, "first", &[family(&base, "opus")]);
        let actual = Actual {
            run_id: "run".into(),
            provider,
            model: None,
            effort: None,
        };
        store.reconcile("first", 1, Event::Started(actual)).unwrap();
        let stopped = stop_first(&store, Outcome::Cancelled);
        let store = Store::open(dir.path()).unwrap();
        let mut sibling = family(&base, "sonnet");
        let refreshed = next_sample_after(stopped.resolved_at.unwrap());
        for w in &mut sibling.capacity.windows[..2] {
            w.observed_at = refreshed;
        }
        blocked(&store, "sibling", &sibling, Block::Stale);
        sibling.capacity.windows[2].observed_at = refreshed;
        let sibling = with_meter(sibling, "other.seven_day_sonnet", 1, 1);
        blocked(&store, "sibling-meter", &sibling, Block::Stale);
        let other = offer(Pool::Codex);
        if provider.is_none() {
            blocked(&store, "other", &other, Block::Stale);
        } else {
            create(&store, "other", &[other]);
        }
    }
}

const SLOT: &str = "0123456789abcdef0123456789abcdef";

fn rotation(at: u64) -> Offer {
    let mut o = offer(Pool::Codex);
    o.capacity.source_id = "rotation.codex".into();
    o.capacity.observed_at = at;
    for w in &mut o.capacity.windows {
        w.observed_at = at;
        w.reset_at = at + 3600;
    }
    o.capacity.ceiling = 3;
    o
}

fn absent(at: u64) -> Offer {
    let mut o = rotation(at);
    o.capacity.require_codex_sign_out(SLOT, at, at);
    o
}

#[test]
fn sign_out_does_not_clear_a_meter_or_change_the_scope_of_an_active_launch() {
    let (dir, store) = fixture();
    let at = now() - 15;
    let meter = format!("{SLOT}.weekly");
    let full = with_meter(rotation(at), &meter, 1, 1);
    create(&store, "prior", &[full]);
    let out = absent(at + 1);
    create(&store, "during", &[out]);
    let store = Store::open(dir.path()).unwrap();
    let mut returned = with_meter(rotation(at + 2), &meter, 1, 1);
    blocked(&store, "old-hold", &returned, Block::Full);
    store
        .reconcile("prior", 1, Event::ConfirmedNoStart)
        .unwrap();
    // Only the pre-sign-out attempt could spend this slot's units.
    let store = Store::open(dir.path()).unwrap();
    create(&store, "after", std::slice::from_ref(&returned));
    store
        .reconcile("after", 1, Event::ConfirmedNoStart)
        .unwrap();
    let stopped = store
        .reconcile(
            "during",
            1,
            Event::Stopped {
                actual: Actual {
                    run_id: "run".into(),
                    provider: Some(Provider::Codex),
                    model: Some("sample".into()),
                    effort: None,
                },
                outcome: Outcome::Success,
                usage: None,
            },
        )
        .unwrap();
    let store = Store::open(dir.path()).unwrap();
    blocked(&store, "pre-stop", &returned, Block::Stale);
    let refreshed = next_sample_after(stopped.resolved_at.unwrap());
    for w in &mut returned.capacity.windows[..2] {
        w.observed_at = refreshed;
    }
    create(&store, "later", &[returned]);
}

#[test]
fn sign_out_preserves_cumulative_exhaustion_and_published_cuts() {
    let (dir, store) = fixture();
    let at = now() - 15;
    let name = format!("{SLOT}.weekly");
    let mut exhausted = with_meter(rotation(at), &name, 1, 1);
    if let WindowUsage::Metered { used, .. } = &mut exhausted.capacity.windows[2].usage {
        *used = 1;
    }
    store.observe(&exhausted.capacity).unwrap();
    let mut cut = absent(at + 2);
    cut.capacity.ceiling = 0;
    store.observe(&cut.capacity).unwrap();
    let store = Store::open(dir.path()).unwrap();
    blocked(&store, "obsolete", &absent(at + 1), Block::Rollback);
    blocked(&store, "cut", &cut, Block::Full);
    create(&store, "good", &[absent(at + 3)]);
    let mut lower = with_meter(rotation(at + 4), &name, 1, 1);
    lower.capacity.windows[2].reset_at = exhausted.capacity.windows[2].reset_at;
    blocked(&store, "reset-usage", &lower, Block::Rollback);
    blocked(&store, "omitted", &rotation(at + 5), Block::Rollback);
    let mut current = rotation(at + 6);
    let mut meter = exhausted.capacity.windows.pop().unwrap();
    meter.observed_at = at + 6;
    current.capacity.required_windows.push(name);
    current.capacity.windows.push(meter);
    blocked(&store, "still-empty", &current, Block::Exhausted);
}

#[test]
fn signed_out_scope_is_exact_and_cannot_hide_a_different_slot() {
    let (_dir, store) = fixture();
    let at = now() - 15;
    let full = with_meter(rotation(at), &format!("{SLOT}.meter"), 2, 1);
    store.observe(&full.capacity).unwrap();
    let mut other = rotation(at + 1);
    other
        .capacity
        .require_codex_sign_out("1123456789abcdef0123456789abcdef", at, at + 1);
    blocked(&store, "wrong", &other, Block::Rollback);
    let mut overlap = full;
    overlap.capacity.require_codex_sign_out(SLOT, at, at);
    assert!(matches!(
        store.observe(&overlap.capacity),
        Err(Error::InvalidInput)
    ));
    let mut generic = offer(Pool::Codex);
    generic.capacity.require_codex_sign_out(SLOT, at, at);
    assert!(matches!(
        store.observe(&generic.capacity),
        Err(Error::InvalidInput)
    ));
    let mut invalid = rotation(at);
    invalid.capacity.require_codex_sign_out("short", at, at);
    assert!(matches!(
        store.observe(&invalid.capacity),
        Err(Error::InvalidInput)
    ));
    let mut missing = absent(at + 2);
    missing.capacity.required_windows.pop();
    blocked(&store, "stripped", &missing, Block::Rollback);
}

#[test]
fn interrupted_sign_out_survives_recovery_without_launching_or_losing_the_barrier() {
    let (dir, store) = fixture();
    let at = now() - 15;
    let name = format!("{SLOT}.weekly");
    let full = with_meter(rotation(at), &name, 2, 1);
    store.observe(&full.capacity).unwrap();
    let lock = hold_ledger(&dir);
    let mut process = child(&dir, "signed-out", "interrupted");
    wait_for_intent(&dir);
    process.kill().unwrap();
    process.wait().unwrap();
    drop(lock);
    let store = Store::open(dir.path()).unwrap();
    let saved = store.inspect("interrupted").unwrap().unwrap();
    assert_eq!(saved.attempts[0].skipped, [Block::Interrupted]);
    assert!(matches!(
        store.admit(&request("interrupted"), 1, &[]),
        Ok(Admission::Existing(_))
    ));
    assert!(store.unresolved().unwrap().is_empty());
    let mut stale = with_meter(rotation(now()), &name, 2, 1);
    stale.capacity.windows[2].observed_at = at;
    stale.capacity.windows[2].reset_at = at + 3600;
    blocked(&store, "stale", &stale, Block::Rollback);
    create(&store, "healthy", &[absent(now())]);
}

#[test]
fn a_delayed_sign_out_requires_current_status_and_never_waives_the_only_window() {
    let (_dir, store) = fixture();
    let mut stale = rotation(now());
    stale
        .capacity
        .require_codex_sign_out(SLOT, now() - 121, now());
    blocked(&store, "stale", &stale, Block::Stale);
    let mut only = absent(now());
    only.capacity.windows.clear();
    only.capacity.required_windows.drain(..2);
    blocked(&store, "none", &only, Block::MissingWindow);
    let future = absent(now() + 60);
    assert!(matches!(
        store.observe(&future.capacity),
        Err(Error::InvalidInput)
    ));
}
