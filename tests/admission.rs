use capacity::{Bucket, Bucket::*, Status, Window};
use reservations::{Error, Ledger, Reservation::*};
use std::sync::Barrier;
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, thread};
use task_model_router::admission::{Quotas, ledger_id};
use task_model_router::contract::{Outcome, Reason, Snapshot};
use task_model_router::selection::select;

fn fixture(test: impl FnOnce(&Ledger)) {
    let path = std::env::temp_dir().join(format!(
        "router-{}-{}",
        std::process::id(),
        thread::current().name().unwrap()
    ));
    fs::create_dir(&path).unwrap();
    test(&Ledger::open(&path).unwrap());
    fs::remove_dir_all(path).unwrap();
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn window(limit: u64) -> Window<'static> {
    Window {
        name: "hour",
        observed_at: now(),
        reset_at: now() + 600,
        limit,
        used: 0,
        reserved: 0,
    }
}

fn statuses<'a>(windows: &'a [Window<'a>], other: &'a [Window<'a>]) -> [Status<'a>; 2] {
    let status = Status {
        bucket: Gemini,
        available: true,
        observed_at: now(),
        windows,
    };
    [
        status,
        Status {
            bucket: ThirdParty,
            windows: other,
            ..status
        },
    ]
}

fn quotas<'a>(statuses: &'a [Status<'a>]) -> Quotas<'a> {
    Quotas {
        statuses,
        gemini_windows: &["hour"],
        third_party_windows: &["hour"],
        max_age_seconds: 60,
    }
}

fn template() -> Snapshot {
    let mut snapshot =
        Snapshot::parse(include_str!("../examples/minimal/selected.input.json")).unwrap();
    snapshot.timestamp = now();
    snapshot.explicit_selection = None;
    let evidence = snapshot.candidates["velpin-high"].evidence.clone();
    snapshot.candidates.get_mut("orlune-low").unwrap().evidence = evidence;
    snapshot
}

fn pool(model: &str) -> Option<Bucket> {
    match model {
        "velpin" => Some(Gemini),
        "orlune" => Some(ThirdParty),
        _ => None,
    }
}

fn active(ledger: &Ledger, bucket: Bucket) -> u64 {
    ledger
        .snapshot()
        .unwrap()
        .iter()
        .find(|row| row.bucket_id == ledger_id(bucket))
        .map_or(0, |row| row.reserved_capacity)
}

#[test]
fn shrink_keeps_leases_excludes_only_affected_models_and_recovers_on_release() {
    fixture(|ledger| {
        let windows = &[window(2)];
        let other = &[window(1)];
        let initial = statuses(windows, other);
        let before = quotas(&initial);
        let Created(first) = before.admit(ledger, "a", Gemini, 60).unwrap() else {
            panic!()
        };
        assert!(matches!(
            before.admit(ledger, "b", Gemini, 60),
            Ok(Created(_))
        ));
        let windows = &[Window {
            used: 1,
            ..window(2)
        }];
        let reduced = statuses(windows, other);
        let after = quotas(&reduced);
        let mut shared = template();
        let mut low = shared.candidates["velpin-high"].clone();
        low.effort = task_model_router::contract::Effort::Low;
        shared.candidates.insert("velpin-low".into(), low);
        let snapshot = after.project(ledger, shared, pool).unwrap();
        assert!(!snapshot.candidates.contains_key("velpin-low"));
        assert!(!snapshot.candidates.contains_key("velpin-high"));
        assert!(
            matches!(select(&snapshot).outcome, Outcome::Selected { id, .. } if id == "orlune-low")
        );
        let mut pinned = template();
        pinned.explicit_selection = Some("velpin-high".into());
        assert!(matches!(
            after.project(ledger, pinned, pool),
            Err(Error::InvalidInput)
        ));
        assert_eq!(
            after.admit(ledger, "a", Gemini, 120).unwrap(),
            Existing(first)
        );
        assert!(matches!(
            after.admit(ledger, "c", Gemini, 60),
            Err(Error::Full(_))
        ));
        assert_eq!(active(ledger, Gemini), 2);
        assert!(matches!(
            after.admit(ledger, "d", ThirdParty, 60),
            Ok(Created(_))
        ));

        assert!(ledger.release("a").unwrap());
        let full = after.project(ledger, template(), pool).unwrap();
        let candidate = &full.candidates["velpin-high"];
        assert_eq!(
            (candidate.remaining_capacity, candidate.reserved_capacity),
            (1, 1)
        );
        assert_eq!(
            select(&full).reasons["velpin-high"],
            Reason::InsufficientCapacity
        );
        assert!(matches!(
            after.admit(ledger, "c", Gemini, 60),
            Err(Error::Full(_))
        ));
        assert!(ledger.release("b").unwrap());
        let open = after.project(ledger, template(), pool).unwrap();
        assert_eq!(select(&open).reasons["velpin-high"], Reason::Selected);
        assert!(matches!(
            after.admit(ledger, "c", Gemini, 60),
            Ok(Created(_))
        ));
        assert_eq!(active(ledger, Gemini), 1);
        assert_eq!(active(ledger, ThirdParty), 1);
    });
}

#[test]
fn expiry_frees_space_without_resurrecting_old_ids() {
    fixture(|ledger| {
        let windows = &[window(2)];
        let other = &[window(1)];
        let initial = statuses(windows, other);
        let before = quotas(&initial);
        before.admit(ledger, "a", Gemini, 1).unwrap();
        let Created(last) = before.admit(ledger, "b", Gemini, 1).unwrap() else {
            panic!()
        };
        let windows = &[window(1)];
        let reduced = statuses(windows, other);
        let after = quotas(&reduced);
        assert_eq!(active(ledger, Gemini), 2);
        assert!(matches!(
            after.admit(ledger, "c", Gemini, 60),
            Err(Error::Full(_))
        ));
        thread::sleep(
            last.expires_at
                .duration_since(SystemTime::now())
                .unwrap_or_default(),
        );
        assert_eq!(active(ledger, Gemini), 0);
        assert!(matches!(
            after.admit(ledger, "a", Gemini, 60),
            Err(Error::Finished)
        ));
        assert!(matches!(
            after.admit(ledger, "c", Gemini, 60),
            Ok(Created(_))
        ));
    });
}

#[test]
fn invalid_quota_cannot_grant_work_or_erase_existing_leases() {
    fixture(|ledger| {
        let other = &[window(1)];
        let valid = statuses(other, other);
        quotas(&valid).admit(ledger, "a", Gemini, 60).unwrap();
        let base = window(5);
        for bad in [
            Window {
                observed_at: now() - 61,
                ..base
            },
            Window {
                observed_at: now() + 600,
                ..base
            },
            Window {
                reset_at: now(),
                ..base
            },
            Window { used: 6, ..base },
            Window {
                reserved: 6,
                ..base
            },
            Window {
                name: "week",
                ..base
            },
        ] {
            let windows = &[bad];
            let input = statuses(windows, other);
            let quota = quotas(&input);
            let snapshot = quota.project(ledger, template(), pool).unwrap();
            assert!(!snapshot.candidates.contains_key("velpin-high"));
            assert_eq!(select(&snapshot).reasons["orlune-low"], Reason::Selected);
            assert!(matches!(
                quota.admit(ledger, "b", Gemini, 60),
                Err(Error::InvalidInput)
            ));
            assert_eq!(active(ledger, Gemini), 1);
        }
        let mut stale = valid;
        stale[0].observed_at = now() - 61;
        assert!(matches!(
            quotas(&stale).admit(ledger, "b", Gemini, 60),
            Err(Error::InvalidInput)
        ));
        let mut offline = valid;
        offline[0].available = false;
        let quota = quotas(&offline);
        let snapshot = quota.project(ledger, template(), pool).unwrap();
        assert_eq!(
            select(&snapshot).reasons["velpin-high"],
            Reason::Unavailable
        );
        assert!(matches!(
            quota.admit(ledger, "b", Gemini, 60),
            Err(Error::InvalidInput)
        ));
        assert_eq!(active(ledger, Gemini), 1);
    });
}

#[test]
fn contenders_share_the_tightest_window_and_count_each_hold_once() {
    fixture(|ledger| {
        let windows = &[
            window(3),
            Window {
                name: "day",
                reserved: 8,
                ..window(10)
            },
        ];
        let other = &[window(1)];
        let input = statuses(windows, other);
        let quota = &quotas(&input);
        quota.admit(ledger, "a", Gemini, 60).unwrap();
        let snapshot = quota.project(ledger, template(), pool).unwrap();
        let candidate = &snapshot.candidates["velpin-high"];
        assert_eq!(
            (candidate.remaining_capacity, candidate.reserved_capacity),
            (10, 9)
        );
        let barrier = &Barrier::new(8);
        thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|id| {
                    scope.spawn(move || {
                        barrier.wait();
                        match quota.admit(ledger, &format!("job{id}"), Gemini, 60) {
                            Ok(Created(_)) => 1,
                            Err(Error::Full(_)) => 0,
                            result => panic!("{result:?}"),
                        }
                    })
                })
                .collect();
            assert_eq!(
                handles.into_iter().map(|h| h.join().unwrap()).sum::<u64>(),
                1
            );
        });
        assert_eq!(active(ledger, Gemini), 2);
        let snapshot = quota.project(ledger, template(), pool).unwrap();
        assert_eq!(snapshot.candidates["velpin-high"].reserved_capacity, 10);
        let exhausted = &[Window {
            reserved: u64::MAX,
            ..window(u64::MAX)
        }];
        let input = statuses(exhausted, other);
        let quota = quotas(&input);
        assert!(
            !quota
                .project(ledger, template(), pool)
                .unwrap()
                .candidates
                .contains_key("velpin-high")
        );
        assert!(matches!(
            quota.admit(ledger, "extra", Gemini, 60),
            Err(Error::Full(_))
        ));
        assert_eq!(active(ledger, Gemini), 2);
    });
}

fn fresh_input(timestamp: u64) -> String {
    include_str!("../cases/02a.input.json")
        .replace("1780315200", &timestamp.to_string())
        .replace("1780228800", &(timestamp - 10).to_string())
        .replacen("velpin-high", "orlune-high", 1)
        .replacen("\"velpin\"", "\"orlune\"", 1)
}

#[test]
fn retry_recovers_original_choice_after_shrink_and_expiry_reclaims_it() {
    fixture(|ledger| {
        let input = fresh_input(now());
        let open = [window(2)];
        let other = [window(1)];
        let initial = statuses(&open, &other);
        let before = quotas(&initial);
        let first = before
            .choose_and_reserve(ledger, "first", &input, pool, 1)
            .unwrap()
            .unwrap();
        assert_eq!(first.id, "velpin-low");
        let Created(lease) = first.reservation else {
            panic!()
        };
        let closed = [window(0)];
        let reduced = statuses(&closed, &other);
        let after = quotas(&reduced);
        let retry = after
            .choose_and_reserve(ledger, "first", &input, pool, 1)
            .unwrap()
            .unwrap();
        assert_eq!(retry.reservation, Existing(lease));
        assert_eq!(retry.id, first.id);
        assert!(matches!(
            after.choose_and_reserve(
                ledger,
                "first",
                &input.replace("velpin-low", "different"),
                pool,
                1
            ),
            Err(Error::Conflict)
        ));
        assert!(matches!(
            after.admit(ledger, "first", Gemini, 60),
            Err(Error::Conflict)
        ));
        let next = after
            .choose_and_reserve(ledger, "next", &input, pool, 60)
            .unwrap()
            .unwrap();
        assert_eq!(next.id, "orlune-high");
        assert!(matches!(next.reservation, Created(_)));
        assert_eq!(active(ledger, Gemini), 1);
        assert_eq!(active(ledger, ThirdParty), 1);
        thread::sleep(
            lease
                .expires_at
                .duration_since(SystemTime::now())
                .unwrap_or_default(),
        );
        assert!(matches!(
            before.choose_and_reserve(ledger, "first", &input, pool, 1),
            Err(Error::Finished)
        ));
        assert_eq!(active(ledger, Gemini), 0);
        let replacement = before
            .choose_and_reserve(ledger, "new", &input, pool, 60)
            .unwrap()
            .unwrap();
        assert_eq!(replacement.id, "velpin-low");
        assert!(ledger.release("new").unwrap());
        assert!(matches!(
            before.choose_and_reserve(ledger, "new", &input, pool, 60),
            Err(Error::Finished)
        ));
    });
}

#[test]
fn admission_checks_snapshot_and_evidence_time_and_never_redirects_a_pin() {
    fixture(|ledger| {
        let stamp = now();
        let stale = Window {
            observed_at: stamp - 61,
            ..window(10)
        };
        let windows = [stale];
        let other = [window(1)];
        let observations = statuses(&windows, &other);
        let quota = quotas(&observations);
        let choose = |input: &str| quota.choose_and_reserve(ledger, "job", input, pool, 60);
        for timestamp in [stamp - 61, stamp + 600] {
            assert!(matches!(
                choose(&fresh_input(timestamp)),
                Err(Error::InvalidInput)
            ));
        }
        let aged = fresh_input(stamp - 30).replace("172800", "20");
        assert_eq!(choose(&aged).unwrap(), None);
        let input = fresh_input(stamp);
        let pinned = input.replacen('{', r#"{"explicit_selection":"velpin-low","#, 1);
        assert!(matches!(choose(&pinned), Err(Error::InvalidInput)));
        assert!(ledger.snapshot().unwrap().is_empty());
        assert_eq!(choose(&input).unwrap().unwrap().id, "orlune-high");
    });
}

#[test]
fn choose_processes_share_last_units_and_replay_one_receipt() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let path = std::env::temp_dir().join(format!("choose-race-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let stamp = now();
    let reset = stamp + 600;
    let input = fresh_input(stamp);
    fs::write(
        path.join("quotas"),
        format!(
            "gemini model velpin
gemini status true {stamp} hour
gemini window hour {stamp} {reset} 10 0 0
gemini window day {stamp} {reset} 5 1 3
third-party model orlune
third-party status true {stamp} hour
third-party window hour {stamp} {reset} 1 0 0
"
        ),
    )
    .unwrap();
    let spawn = |ledger: &str, id: &str| {
        Command::new(env!("CARGO_BIN_EXE_choose"))
            .current_dir(&path)
            .env_clear()
            .args(["--reserve", ledger, id, "60", "60", "quotas"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let race = |same: bool| {
        let mut children: Vec<_> = (0..10)
            .map(|i| {
                let id = if same {
                    "same".to_string()
                } else {
                    format!("job{i}")
                };
                spawn("ledger", &id)
            })
            .collect();
        for child in &mut children {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
        }
        children
            .into_iter()
            .map(|child| {
                let output = child.wait_with_output().unwrap();
                assert!(output.status.success(), "{output:?}");
                assert!(output.stderr.is_empty());
                String::from_utf8(output.stdout).unwrap()
            })
            .collect::<Vec<_>>()
    };
    let same = race(true);
    let created: Vec<_> = same.iter().filter(|s| s.contains("\"created\"")).collect();
    assert_eq!(created.len(), 1);
    assert!(created[0].contains("\"id\":\"velpin-low\""));
    for receipt in &same {
        assert_eq!(receipt.replace("\"existing\"", "\"created\""), *created[0]);
    }
    let different = race(false);
    assert_eq!(
        different
            .iter()
            .filter(|s| s.contains("\"created\"") && s.contains("\"orlune-high\""))
            .count(),
        1
    );
    assert_eq!(
        different
            .iter()
            .filter(|s| s.as_str() == "{\"status\":\"deferred\"}\n")
            .count(),
        9
    );
    let ledger = Ledger::open(path.join("ledger")).unwrap();
    assert_eq!(active(&ledger, Gemini), 1);
    assert_eq!(active(&ledger, ThirdParty), 1);

    let reserve = |destination: &str, id: &str| {
        let mut child = spawn(destination, id);
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let committed = path.join("ledger").join("ledger");
    let before = fs::read(&committed).unwrap();
    for id in [
        "bad/id",
        "",
        "two words",
        "a\tb",
        "a\nb",
        "é",
        &"x".repeat(256),
    ] {
        for destination in ["id-boundary", "ledger"] {
            let rejected = reserve(destination, id);
            assert_eq!(rejected.status.code(), Some(1), "{id:?}: {rejected:?}");
            assert!(rejected.stdout.is_empty(), "{id:?}");
            assert!(!rejected.stderr.is_empty(), "{id:?}");
            assert!(
                !path.join("id-boundary").exists(),
                "{id:?} created a ledger directory"
            );
            assert_eq!(fs::read(&committed).unwrap(), before, "{id:?}");
            assert_eq!(fs::read_dir(path.join("ledger")).unwrap().count(), 1);
        }
    }

    let accepted = reserve("id-boundary", &"x".repeat(255));
    assert!(accepted.status.success(), "{accepted:?}");
    assert!(String::from_utf8_lossy(&accepted.stdout).contains("\"status\":\"created\""));
    fs::remove_dir_all(path).unwrap();
}
