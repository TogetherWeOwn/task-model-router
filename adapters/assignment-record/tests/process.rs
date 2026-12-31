use reservations::{Ledger, ReservedCount};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use task_model_router::contract::{Effort, Outcome, Reason, Snapshot};
use task_model_router::selection::select;

struct Fixture {
    root: PathBuf,
    input: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

fn ok(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let root = std::env::temp_dir().join(format!(
            "assignment test {}-{}",
            std::process::id(),
            stamp.as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let now = stamp.as_secs();
        let reset = now + 600;
        fs::write(
            root.join("quotas"),
            format!(
                "gemini model velpin
gemini status true {now} hour
gemini window hour {now} {reset} 10 0 0
gemini window day {now} {reset} 5 1 3
"
            ),
        )
        .unwrap();
        // Both efforts look exhausted in the template. The extra day window
        // allows exactly one assignment across both efforts.
        let input = include_str!("../../../cases/02a.input.json")
            .replace("1780315200", &now.to_string())
            .replace("1780228800", &(now - 10).to_string())
            .replace("\"remaining_capacity\": 6", "\"remaining_capacity\": 2");
        assert_eq!(
            select(&Snapshot::parse(&input).unwrap()).outcome,
            Outcome::Deferred
        );
        Self { root, input }
    }

    fn reject(&self, id: &str, attempt: &str, ttl: &str, input: &str) {
        let source = self.root.join("rejected.json");
        fs::write(&source, input).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_assignment-record"))
            .current_dir(&self.root)
            .args(["admit", ".", id, attempt, ttl, "60", "quotas"])
            .stdin(fs::File::open(source).unwrap())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty());
    }

    fn race(&self, ids: &[&str], attempt: &str, ttl: &str) -> Vec<String> {
        self.run_processes(ids, attempt, ttl)
            .into_iter()
            .map(ok)
            .collect()
    }

    fn run_processes(&self, ids: &[&str], attempt: &str, ttl: &str) -> Vec<Output> {
        let mut children: Vec<_> = ids
            .iter()
            .map(|id| {
                Command::new(env!("CARGO_BIN_EXE_assignment-record"))
                    .current_dir(&self.root)
                    .env_clear()
                    .args(["admit", ".", *id, attempt, ttl, "60", "quotas"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for child in &mut children {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(self.input.as_bytes())
                .unwrap();
        }
        children
            .into_iter()
            .map(|c| c.wait_with_output().unwrap())
            .collect()
    }

    fn outcomes(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_outcomes"))
            .arg(args[0])
            .arg(self.root.join("outcomes"))
            .args(&args[1..])
            .output()
            .unwrap()
    }

    fn holds(&self) -> Vec<ReservedCount> {
        Ledger::open(self.root.join("ledger"))
            .unwrap()
            .snapshot()
            .unwrap()
    }
}

#[test]
fn processes_share_one_unit_and_record_each_assignment_once() {
    for same in [false, true] {
        let store = Fixture::new();
        let ids = if same {
            ["a"; 6]
        } else {
            ["a", "b", "c", "d", "e", "f"]
        };
        let receipts = store.race(&ids, "one", "60");
        let winners: Vec<_> = receipts
            .iter()
            .filter(|s| s.contains("\"created\""))
            .collect();
        assert_eq!(winners.len(), 1);
        assert!(winners[0].contains("\"velpin-low\""));
        assert_eq!(
            store.holds(),
            [ReservedCount {
                bucket_id: "gemini".into(),
                reserved_capacity: 1
            }]
        );
        if same {
            for receipt in &receipts {
                assert_eq!(receipt.replace("\"existing\"", "\"created\""), *winners[0]);
            }
        }

        let export = ok(store.outcomes(&["export"]));
        let expected = if same { 1 } else { ids.len() };
        assert_eq!(export.lines().count(), expected);
        for (i, row) in export.lines().enumerate() {
            let fields: Vec<_> = row.split('\t').collect();
            assert_eq!(fields.len(), 2);
            let snapshot = Snapshot::parse(&fs::read_to_string(fields[0]).unwrap()).unwrap();
            let decision = snapshot
                .parse_decision(&fs::read_to_string(fields[1]).unwrap())
                .unwrap();
            assert_eq!(decision, select(&snapshot));
            let selected = receipts[i].contains("\"created\"") || same;
            for id in ["velpin-high", "velpin-low"] {
                let c = &snapshot.candidates[id];
                assert_eq!(c.remaining_capacity, 4);
                assert_eq!(c.reserved_capacity, if selected { 3 } else { 4 });
            }
            if selected {
                assert_eq!(
                    decision.outcome,
                    Outcome::Selected {
                        id: "velpin-low".into(),
                        model: "velpin".into(),
                        effort: Effort::Low
                    }
                );
                assert_eq!(decision.reasons["velpin-high"], Reason::Eligible);
            } else {
                assert!(receipts[i].contains("\"deferred\""));
                assert_eq!(decision.outcome, Outcome::Deferred);
                assert_eq!(ok(store.outcomes(&["status", ids[i], "one"])), "deferred\n");
                assert!(
                    !store
                        .outcomes(&["finish", ids[i], "one", "success"])
                        .status
                        .success()
                );
            }
        }
        assert_eq!(ok(store.outcomes(&["export"])), export);
    }
}

#[test]
fn late_final_after_expiry_counts_once_across_attempts() {
    let store = Fixture::new();
    let first = store.race(&["job"], "first", "1").pop().unwrap();
    assert!(first.contains("\"created\""));
    assert_eq!(ok(store.outcomes(&["status", "job", "first"])), "missing\n");
    ok(store.outcomes(&["finish", "job", "first", "incomplete"]));
    assert_eq!(
        ok(store.outcomes(&["status", "job", "first"])),
        "incomplete\n"
    );
    let retry = store.race(&["job"], "retry", "1").pop().unwrap();
    assert_eq!(retry.replace("\"existing\"", "\"created\""), first);
    assert_eq!(ok(store.outcomes(&["status", "job", "retry"])), "missing\n");
    let pending = ok(store.outcomes(&["export"]));
    assert_eq!(pending.lines().count(), 1);
    assert_eq!(pending.trim_end().split('\t').count(), 2);
    std::thread::sleep(Duration::from_secs(1));
    assert!(store.holds().is_empty());
    store.reject("job", "new", "1", &store.input);
    assert!(
        !store
            .outcomes(&["finish", "job", "new", "success"])
            .status
            .success()
    );
    for attempt in ["first", "first", "retry"] {
        ok(store.outcomes(&["finish", "job", attempt, "success"]));
        assert!(
            !store
                .outcomes(&["finish", "job", attempt, "failure"])
                .status
                .success()
        );
    }
    assert_eq!(
        ok(store.outcomes(&["export"])),
        format!("{}\tsuccess\n", pending.trim_end())
    );
    assert!(store.holds().is_empty());
}

#[test]
fn killed_after_reservation_recovers_the_same_lease_and_one_record() {
    use capacity::Bucket;
    use reservations::Reservation;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use task_model_router::admission::Quotas;

    let store = Fixture::new();
    assert_eq!(ok(store.outcomes(&["export"])), "");
    // Block publication in the real recorder until the entire process group dies.
    let lock = fs::File::open(store.root.join("outcomes/.lock")).unwrap();
    lock.lock().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_assignment-record"))
        .current_dir(&store.root)
        .process_group(0)
        .args(["admit", ".", "job", "one", "60", "60", "quotas"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(store.input.as_bytes())
        .unwrap();
    let start = std::time::Instant::now();
    while store.holds().is_empty() {
        assert!(child.try_wait().unwrap().is_none());
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{}", child.id())])
            .status()
            .unwrap()
            .success()
    );
    let killed = child.wait_with_output().unwrap();
    assert_eq!(killed.status.signal(), Some(9));
    assert!(killed.stdout.is_empty());
    drop(lock);
    assert_eq!(ok(store.outcomes(&["export"])), "");

    // Independently ask the real router for this ID with no available pools.
    let ledger = Ledger::open(store.root.join("ledger")).unwrap();
    let closed = Quotas {
        statuses: &[],
        gemini_windows: &[],
        third_party_windows: &[],
        max_age_seconds: 60,
    };
    let read = || {
        closed
            .choose_and_reserve(&ledger, "job", &store.input, |_| Some(Bucket::Gemini), 60)
            .unwrap()
            .unwrap()
    };
    let original = read();
    let Reservation::Existing(lease) = original.reservation else {
        panic!()
    };
    let deadline = lease.expires_at.duration_since(UNIX_EPOCH).unwrap();
    assert_eq!(original.id, "velpin-low");
    assert_eq!(
        store.race(&["other"], "one", "60"),
        ["{\"status\":\"deferred\"}\n"]
    );
    fs::write(store.root.join("quotas"), "gemini model velpin\n").unwrap();
    let receipts = store.race(&["job", "job"], "one", "60");
    for receipt in receipts {
        assert_eq!(
            receipt,
            format!(
                "{{\"status\":\"existing\",\"id\":\"velpin-low\",\"model\":\"velpin\",\"effort\":\"low\",\"pool\":\"gemini\",\"expires_at\":{},\"nanos\":{}}}\n",
                deadline.as_secs(),
                deadline.subsec_nanos()
            )
        );
    }
    assert_eq!(read(), original);
    assert_eq!(
        store.holds(),
        [ReservedCount {
            bucket_id: "gemini".into(),
            reserved_capacity: 1
        }]
    );
    let rows = ok(store.outcomes(&["export"]));
    assert_eq!(rows.lines().count(), 2);
    let (input, decision) = rows.lines().next().unwrap().split_once('\t').unwrap();
    let snapshot = Snapshot::parse(&fs::read_to_string(input).unwrap()).unwrap();
    assert_eq!(snapshot.candidates["velpin-low"].reserved_capacity, 3);
    let saved = snapshot
        .parse_decision(&fs::read_to_string(decision).unwrap())
        .unwrap();
    assert!(matches!(saved.outcome, Outcome::Selected{id,..} if id==original.id));
    assert_eq!(ok(store.outcomes(&["status", "job", "one"])), "missing\n");
}

#[test]
fn pins_conflicts_and_deferred_retries_do_not_spend_another_unit() {
    let mut store = Fixture::new();
    store.reject("job", "..", "60", &store.input);
    store.reject("job", "a", "0", &store.input);
    let stamp = Snapshot::parse(&store.input).unwrap().timestamp;
    let future = store
        .input
        .replace(&stamp.to_string(), &(stamp + 600).to_string());
    store.reject("job", "a", "60", &future);
    assert!(store.holds().is_empty());
    assert_eq!(ok(store.outcomes(&["export"])), "");
    store.input = store
        .input
        .replacen('{', r#"{"explicit_selection":"velpin-high","#, 1);
    let first = store.race(&["job"], "a", "60").pop().unwrap();
    assert!(first.contains("\"created\"") && first.contains("\"velpin-high\""));
    let deferred = store.race(&["waiting"], "a", "60");
    assert_eq!(deferred, ["{\"status\":\"deferred\"}\n"]);
    let rows = ok(store.outcomes(&["export"]));
    store.reject("job", "b", "60", &format!("{} ", store.input));
    store.reject("job", "b", "61", &store.input);
    let path = store.root.join("quotas");
    let config = fs::read_to_string(&path).unwrap();
    fs::write(&path, config.replace("gemini", "third-party")).unwrap();
    store.reject("job", "b", "60", &store.input);
    assert!(!store.outcomes(&["status", "job", "b"]).status.success());
    assert_eq!(store.holds()[0].reserved_capacity, 1);
    fs::write(path, config).unwrap();
    assert!(
        Ledger::open(store.root.join("ledger"))
            .unwrap()
            .release("job")
            .unwrap()
    );
    assert_eq!(store.race(&["waiting"], "a", "60"), deferred);
    assert_eq!(ok(store.outcomes(&["export"])), rows);
    assert!(store.holds().is_empty());
    assert!(store.race(&["fresh"], "a", "60")[0].contains("\"created\""));
}

#[test]
fn aged_evidence_defers_with_no_hold_and_preserves_observation_times() {
    let mut store = Fixture::new();
    let stamp = Snapshot::parse(&store.input).unwrap().timestamp;
    store.input = store
        .input
        .replace(&stamp.to_string(), &(stamp - 5).to_string())
        .replace("172800", "7");
    let original = Snapshot::parse(&store.input).unwrap();
    assert_eq!(
        original.candidates["velpin-low"].eligibility(&original.task),
        Reason::InsufficientCapacity
    );
    assert_eq!(
        store.race(&["old"], "a", "60"),
        ["{\"status\":\"deferred\"}\n"]
    );
    assert!(store.holds().is_empty());
    let rows = ok(store.outcomes(&["export"]));
    let (input, decision) = rows.trim_end().split_once('\t').unwrap();
    let snapshot = Snapshot::parse(&fs::read_to_string(input).unwrap()).unwrap();
    let saved = snapshot
        .parse_decision(&fs::read_to_string(decision).unwrap())
        .unwrap();
    assert_eq!(saved.reasons["velpin-low"], Reason::StaleEvidence);
    assert_eq!(snapshot.versions, original.versions);
    assert_eq!(snapshot.task, original.task);
    let task_model_router::contract::Evidence::Observed { age_seconds, .. } =
        snapshot.candidates["velpin-low"].evidence
    else {
        panic!()
    };
    assert_eq!(snapshot.timestamp - age_seconds, stamp - 10);
}

fn history(store: &Fixture, ttl: u64) -> reservations::History {
    let request = task_model_router::admission::AdmissionRequest::new(
        &store.input,
        |_| Some(capacity::Bucket::Gemini),
        ttl,
    )
    .unwrap();
    Ledger::open(store.root.join("ledger"))
        .unwrap()
        .history("job", request.identity())
        .unwrap()
        .unwrap()
}

fn kill_before_pair(store: &Fixture, ttl: &str) {
    use std::os::unix::process::ExitStatusExt;
    // Block the first post-commit write without racing the child's rename.
    let dir = store.root.join("requests/job");
    fs::create_dir_all(&dir).unwrap();
    let pipe = dir.join("snapshot.json.tmp");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_assignment-record"))
        .current_dir(&store.root)
        .args(["admit", ".", "job", "a", ttl, "60", "quotas"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(store.input.as_bytes())
        .unwrap();
    let start = std::time::Instant::now();
    while !store.root.join("ledger/ledger").exists() {
        assert!(child.try_wait().unwrap().is_none());
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(2));
    }
    child.kill().unwrap();
    let killed = child.wait_with_output().unwrap();
    assert_eq!(killed.status.signal(), Some(9));
    assert!(killed.stdout.is_empty());
    assert!(!dir.join("decision.json").exists());
    fs::remove_file(pipe).unwrap();
    assert_eq!(ok(store.outcomes(&["export"])), "");
}

#[test]
fn live_commit_recovers_before_pair_publication() {
    let store = Fixture::new();
    kill_before_pair(&store, "60");
    let original = history(&store, 60);
    let deadline = original.expires_at.duration_since(UNIX_EPOCH).unwrap();
    fs::write(store.root.join("quotas"), "gemini model velpin\n").unwrap();
    for receipt in store.race(&["job", "job"], "b", "60") {
        assert!(receipt.contains("\"existing\""));
        assert!(receipt.contains("\"velpin-low\""));
        assert!(receipt.contains(&format!(
            "\"expires_at\":{},\"nanos\":{}}}",
            deadline.as_secs(),
            deadline.subsec_nanos()
        )));
    }
    assert_eq!(history(&store, 60), original);
    assert_eq!(store.holds()[0].reserved_capacity, 1);
    for attempt in ["a", "b"] {
        assert_eq!(ok(store.outcomes(&["status", "job", attempt])), "missing\n");
    }
    assert_eq!(ok(store.outcomes(&["export"])).lines().count(), 1);
}

#[test]
fn expired_commit_recovers_once_even_after_capacity_reuse() {
    for reuse in [false, true] {
        let store = Fixture::new();
        kill_before_pair(&store, "1");
        let original = history(&store, 1);
        assert_eq!(original.choice.candidate_id, "velpin-low");
        std::thread::sleep(
            original
                .expires_at
                .duration_since(SystemTime::now())
                .unwrap_or_default(),
        );
        if reuse {
            assert!(store.race(&["replacement"], "a", "60")[0].contains("\"created\""));
        }
        store.reject("job", "a", "2", &store.input);
        store.reject("job", "a", "1", &format!("{} ", store.input));
        let path = store.root.join("quotas");
        fs::write(&path, "third-party model velpin\n").unwrap();
        store.reject("job", "a", "1", &store.input);
        assert!(!store.outcomes(&["status", "job", "a"]).status.success());
        fs::write(path, "gemini model velpin\n").unwrap();
        for output in store.run_processes(&["job"; 4], "a", "1") {
            assert_eq!(output.status.code(), Some(1));
            assert!(output.stdout.is_empty());
        }
        assert_eq!(history(&store, 1), original);
        let rows = ok(store.outcomes(&["export"]));
        assert_eq!(rows.lines().count(), 1 + usize::from(reuse));
        let row = rows.lines().next().unwrap();
        let (input, decision) = row.split_once('\t').unwrap();
        let snapshot = Snapshot::parse(&fs::read_to_string(input).unwrap()).unwrap();
        let bytes = fs::read_to_string(decision).unwrap();
        let admitted = original
            .expires_at
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 1;
        assert_eq!(snapshot.timestamp, admitted);
        assert_eq!(
            original.evidence.unwrap(),
            format!("a\n{}{bytes}", fs::read_to_string(input).unwrap())
        );
        let saved = snapshot.parse_decision(&bytes).unwrap();
        assert_eq!(snapshot.candidates["velpin-low"].reserved_capacity, 3);
        assert_eq!(saved, select(&snapshot));
        assert!(matches!(saved.outcome, Outcome::Selected{id,..} if id=="velpin-low"));
        assert_eq!(ok(store.outcomes(&["status", "job", "a"])), "missing\n");
        store.reject("job", "b", "1", &store.input);
        assert!(
            !store
                .outcomes(&["finish", "job", "b", "success"])
                .status
                .success()
        );
        for _ in 0..2 {
            ok(store.outcomes(&["finish", "job", "a", "success"]));
        }
        assert!(
            !store
                .outcomes(&["finish", "job", "a", "failure"])
                .status
                .success()
        );
        store.reject("job", "a", "1", &store.input);
        assert_eq!(
            ok(store.outcomes(&["export"])),
            rows.replacen(row, &format!("{row}\tsuccess"), 1)
        );
        assert_eq!(fs::read_to_string(decision).unwrap(), bytes);
        assert_eq!(
            store
                .holds()
                .iter()
                .map(|r| r.reserved_capacity)
                .sum::<u64>(),
            u64::from(reuse)
        );
    }
}

fn kite(mapping: &str, low_pool: &str) -> Fixture {
    let mut store = Fixture::new();
    let now = Snapshot::parse(&store.input).unwrap().timestamp;
    fs::write(
        store.root.join("quotas"),
        format!(
            "{mapping}
gemini status true {now} hour
gemini window hour {now} {} 1 0 0
third-party status true {now} hour
third-party window hour {now} {} 1 0 0
",
            now + 600,
            now + 600
        ),
    )
    .unwrap();
    // The preview sees both candidates exhausted. Each actual pool has one unit.
    store.input = format!(
        r#"{{
            "snapshot": {},
            "decision": {{"schema_version":1,"policy_version":1,"evidence_version":1,
                "status":"deferred","reasons":{{"kite-high":"insufficient_capacity","kite-low":"insufficient_capacity"}}}},
            "reports": [],
            "candidate_buckets": {{"kite-high":"gemini","kite-low":"{low_pool}"}},
            "pacing": {{}}
        }}"#,
        store.input.replace("velpin", "kite")
    );
    store
}

#[test]
fn model_input_reselects_each_effort_and_charges_the_shared_pool_once() {
    for mapping in [
        "gemini candidate kite-high\nthird-party candidate kite-low",
        "gemini model kite high\nthird-party model kite low",
    ] {
        let store = kite(mapping, "third-party");
        let receipts = store.race(&["a", "b", "c", "d"], "one", "60");
        for (level, pool) in [("low", "third-party"), ("high", "gemini")] {
            let expected = format!(
                r#""status":"created","id":"kite-{level}","model":"kite","effort":"{level}","pool":"{pool}""#
            );
            assert_eq!(receipts.iter().filter(|s| s.contains(&expected)).count(), 1);
        }
        assert_eq!(
            receipts.iter().filter(|s| s.contains("deferred")).count(),
            2
        );
        assert_eq!(store.holds().len(), 2);
    }

    let store = kite(
        "gemini candidate kite-high\ngemini candidate kite-low",
        "gemini",
    );
    let receipts = store.race(&["a", "b", "c"], "one", "60");
    assert_eq!(
        receipts.iter().filter(|s| s.contains("kite-low")).count(),
        1
    );
    assert_eq!(
        receipts.iter().filter(|s| s.contains("deferred")).count(),
        2
    );
    assert_eq!(store.holds()[0].reserved_capacity, 1);
}

#[test]
fn invalid_model_input_cannot_publish_or_hold_capacity() {
    let store = kite(
        "gemini model kite high\nthird-party model kite low",
        "third-party",
    );
    for input in [
        store.input.replace("third-party", "gemini"),
        store.input.replace("third-party", "unknown"),
        store.input.replace(r#","kite-low":"third-party""#, ""),
        store.input.replace(
            r#""kite-low":"third-party""#,
            r#""kite-low":"third-party","extra":"gemini""#,
        ),
        store.input.replace(
            r#""kite-high":"gemini""#,
            r#""kite-high":"gemini","kite-high":"gemini""#,
        ),
        store
            .input
            .replace(r#""snapshot":"#, r#""snapshot":{},"snapshot":"#),
        store
            .input
            .replace(r#""schema_version": 1"#, r#""schema_version": 2"#),
        store
            .input
            .replace(r#""reports": []"#, r#""reports": [1.e2]"#),
        store.input.replace(r#""pacing": {}"#, r#""extra": {}"#),
        store
            .input
            .replace(r#""candidate_buckets""#, r#""unknown""#),
        store
            .input
            .replace(r#""decision": {"#, r#""decision": null, "other": {"#),
        format!("{} garbage", store.input),
    ] {
        store.reject("bad", "one", "60", &input);
    }
    let path = store.root.join("quotas");
    let config = fs::read_to_string(&path).unwrap();
    for extra in [
        "gemini candidate kite-low",
        "gemini candidate ghost",
        "gemini model kite medium",
        "gemini model kite HIGH",
        "gemini model kite high",
        "gemini model kite",
    ] {
        fs::write(&path, format!("{config}{extra}\n")).unwrap();
        store.reject("bad", "one", "60", &store.input);
    }
    fs::write(path, "gemini model kite high\n").unwrap();
    store.reject("bad", "one", "60", &store.input);
    assert!(store.holds().is_empty());
    assert_eq!(ok(store.outcomes(&["export"])), "");
}

#[test]
fn recover_after_kill_uses_original_evidence_even_when_next_task_changes_choice() {
    let mut store = Fixture::new();
    kill_before_pair(&store, "1");
    let original = history(&store, 1);
    let changed = store.input.rsplit_once(r#""quality": 90"#).unwrap();
    let fresh = format!(r#"{}"quality": 10{}"#, changed.0, changed.1);
    store.reject("job", "a", "1", &fresh);
    let recover = |attempt: &str| {
        Command::new(env!("CARGO_BIN_EXE_assignment-record"))
            .current_dir(&store.root)
            .args(["recover", ".", "job", attempt])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    assert!(!recover("wrong").wait().unwrap().success());
    assert_eq!(ok(store.outcomes(&["export"])), "");
    for round in 0..2 {
        let children = [recover("a"), recover("a"), recover("a")];
        for child in children {
            assert_eq!(ok(child.wait_with_output().unwrap()), "");
        }
        assert_eq!(history(&store, 1), original);
        if round == 0 {
            assert_eq!(store.holds()[0].reserved_capacity, 1);
            std::thread::sleep(
                original
                    .expires_at
                    .duration_since(SystemTime::now())
                    .unwrap_or_default(),
            );
        }
    }
    assert!(store.holds().is_empty());
    assert!(!store.outcomes(&["status", "job", "wrong"]).status.success());
    store.reject("job", "a", "1", &fresh);
    for _ in 0..2 {
        ok(store.outcomes(&["finish", "job", "a", "success"]));
    }
    let export = ok(store.outcomes(&["export"]));
    assert_eq!(export.lines().count(), 1);
    let fields: Vec<_> = export.trim_end().split('\t').collect();
    assert_eq!(&fields[2..], ["success"]);
    assert_eq!(
        original.evidence.unwrap(),
        format!(
            "a\n{}{}",
            fs::read_to_string(fields[0]).unwrap(),
            fs::read_to_string(fields[1]).unwrap()
        )
    );
    store.input = fresh;
    let receipt = &store.race(&["next"], "a", "60")[0];
    assert!(receipt.contains("created") && receipt.contains("velpin-high"));
}

#[test]
fn first_recovery_after_expiry_restores_wrapped_selection_without_touching_replacement() {
    let mut store = kite(
        "gemini candidate kite-high\nthird-party candidate kite-low",
        "third-party",
    );
    store.input = store.input.replace(
        r#""reports": []"#,
        r#""reports": [{"note":"quota \"preview\"","ratio":1.2e-2,"reset":null}]"#,
    );
    kill_before_pair(&store, "1");
    assert_eq!(store.holds()[0].bucket_id, "third-party");
    std::thread::sleep(Duration::from_secs(1));
    store.input = store.input.replace(r#""quality": 90"#, r#""quality": 99"#);
    store.reject("job", "a", "1", &store.input);
    assert_eq!(ok(store.outcomes(&["export"])), "");
    let replacement = store.race(&["new"], "b", "60");
    assert!(replacement[0].contains("kite-low"));
    let held = store.holds();
    fs::remove_file(store.root.join("quotas")).unwrap();
    let recover = Command::new(env!("CARGO_BIN_EXE_assignment-record"))
        .current_dir(&store.root)
        .args(["recover", ".", "job", "a"])
        .output()
        .unwrap();
    assert_eq!(ok(recover), "");
    assert_eq!(store.holds(), held);
    let export = ok(store.outcomes(&["export"]));
    assert_eq!(export.lines().count(), 2);
    for (row, quality) in export.lines().zip([90, 99]) {
        let (input, decision) = row.split_once('\t').unwrap();
        let snapshot = Snapshot::parse(&fs::read_to_string(input).unwrap()).unwrap();
        let saved = snapshot
            .parse_decision(&fs::read_to_string(decision).unwrap())
            .unwrap();
        assert!(matches!(saved.outcome, Outcome::Selected {id,..} if id == "kite-low"));
        assert!(matches!(snapshot.candidates["kite-low"].evidence,
            task_model_router::contract::Evidence::Observed {quality: q, ..} if q == quality));
    }
}

#[test]
fn bare_snapshot_still_omits_unmapped_models() {
    let mut store = Fixture::new();
    store.input = store
        .input
        .replacen(r#""model": "velpin""#, r#""model": "other""#, 1);
    let receipt = &store.race(&["job"], "a", "60")[0];
    assert!(receipt.contains("created") && receipt.contains("velpin-low"));
    let rows = ok(store.outcomes(&["export"]));
    let input = rows.split_once('\t').unwrap().0;
    let snapshot = Snapshot::parse(&fs::read_to_string(input).unwrap()).unwrap();
    assert_eq!(snapshot.candidates.len(), 1);
}

#[test]
fn preview_selection_cannot_override_real_capacity_or_change_a_retry() {
    let store = producer_input(include_str!("../../../cases/02b.output.json"));
    let path = store.root.join("quotas");
    let config = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        config.replace("gemini status true", "gemini status false"),
    )
    .unwrap();
    let first = &store.race(&["job"], "a", "60")[0];
    assert!(
        first.contains("created") && first.contains("kite-low") && first.contains("third-party")
    );
    fs::write(path, config).unwrap();
    let retry = &store.race(&["job"], "a", "60")[0];
    assert_eq!(retry.replace("existing", "created"), *first);
    store.reject(
        "job",
        "b",
        "60",
        &store.input.replace("kite-high", "kite-other"),
    );
    store.reject("job", "b", "60", &store.input.replace("0.25", "0.5"));
    assert_eq!(store.holds().len(), 1);
    assert_eq!(ok(store.outcomes(&["export"])).lines().count(), 1);
}

const PREVIEW: &str = include_str!("../../../cases/02a.output.json");

fn fresh_kite_snapshot() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    include_str!("../../../cases/02a.input.json")
        .replace("1780315200", &now.to_string())
        .replace("1780228800", &(now - 10).to_string())
        .replace("velpin", "kite")
}

fn producer_input(decision: &str) -> Fixture {
    with_preview(&fresh_kite_snapshot(), &decision.replace("velpin", "kite"))
}

fn with_preview(snapshot: &str, decision: &str) -> Fixture {
    let mut store = kite(
        "gemini model kite high\nthird-party model kite low",
        "third-party",
    );
    let now = Snapshot::parse(snapshot).unwrap().timestamp;
    store.input = format!(
        r#"{{
        "snapshot": {snapshot},
        "decision": {decision},
        "reports": [{{"bucket":"gemini","observed_at":{now},"available":true}},
                    {{"bucket":"third-party","observed_at":{now},"available":true}}],
        "candidate_buckets": {{"kite-high":"gemini","kite-low":"third-party"}},
        "pacing": {{"ratio":0.25,"next_reset":null}}
    }}"#
    );
    store
}

fn reject_before_publication(store: Fixture) {
    store.reject("job", "a", "60", &store.input);
    for name in ["requests", "ledger", "outcomes"] {
        assert!(!store.root.join(name).exists(), "unexpected {name}");
    }
    assert!(store.holds().is_empty());
    assert_eq!(ok(store.outcomes(&["export"])), "");
}

#[test]
fn record_and_admit_validate_the_same_original_preview() {
    let fresh = fresh_kite_snapshot();
    let exhausted = fresh.replace(r#""remaining_capacity": 6"#, r#""remaining_capacity": 2"#);
    let selected = PREVIEW.replace("velpin", "kite");
    let deferred = r#"{"schema_version":1,"policy_version":1,"evidence_version":1,
        "status":"deferred","reasons":{"kite-high":"insufficient_capacity","kite-low":"insufficient_capacity"}}"#;
    let both = selected.replace("eligible", "selected");
    let neither = selected.replace(r#""kite-low": "selected""#, r#""kite-low": "eligible""#);
    let swapped = both.replace(r#""kite-low": "selected""#, r#""kite-low": "eligible""#);
    let deferred_selected = r#"{"schema_version":1,"policy_version":1,"evidence_version":1,
        "status":"deferred","reasons":{"kite-high":"eligible","kite-low":"selected"}}"#;

    for (snapshot, decision, valid) in [
        (&fresh, swapped.as_str(), false),
        (&fresh, &both, false),
        (&fresh, deferred_selected, false),
        (&fresh, &neither, false),
        (&fresh, &selected, true),
        (&exhausted, deferred, true),
        (&exhausted, &selected, false),
        (&fresh, deferred, false),
    ] {
        let store = with_preview(snapshot, decision);
        fs::write(store.root.join("snapshot.json"), snapshot).unwrap();
        fs::write(store.root.join("preview.json"), decision).unwrap();
        let record = Command::new(env!("CARGO_BIN_EXE_outcomes"))
            .current_dir(&store.root)
            .args([
                "record",
                "baseline",
                "job",
                "a",
                "snapshot.json",
                "preview.json",
            ])
            .output()
            .unwrap();
        assert_eq!(
            record.status.code(),
            Some(if valid { 0 } else { 1 }),
            "{record:?}"
        );
        assert!(record.stdout.is_empty());
        if valid {
            let receipt = &store.race(&["job"], "a", "60")[0];
            assert!(receipt.contains("created") && receipt.contains("kite-low"));
            assert_eq!(store.holds()[0].bucket_id, "third-party");
            assert_eq!(ok(store.outcomes(&["export"])).lines().count(), 1);
        } else {
            reject_before_publication(store);
        }
    }

    let mut bare = producer_input(PREVIEW);
    bare.input = fresh;
    let receipt = &bare.race(&["job"], "a", "60")[0];
    assert!(receipt.contains("created") && receipt.contains("kite-low"));
}

#[test]
fn boundary_empty_decision() {
    reject_before_publication(producer_input("{}"));
}

#[test]
fn boundary_unknown_status() {
    reject_before_publication(producer_input(r#"{"status":"nonsense"}"#));
}

#[test]
fn boundary_unknown_model() {
    let store = producer_input(PREVIEW);
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(store.root.join("quotas"))
            .unwrap(),
        "gemini model ghost"
    )
    .unwrap();
    reject_before_publication(store);
}

#[test]
fn boundary_malformed_preview_fields() {
    for (from, to) in [
        (r#""schema_version": 1"#, r#""schema_version": 2"#),
        (r#""policy_version": 1,"#, ""),
        (r#""evidence_version": 1"#, r#""evidence_version": "1""#),
        (r#""status": "selected""#, r#""status": "deferred""#),
        (r#""status": "selected""#, r#""status": "other""#),
        (
            r#""status": "selected""#,
            r#""status": "selected","status":"selected""#,
        ),
        (r#""selected": {"#, r#""selected": null,"extra":{"#),
        (r#""id": "velpin-low""#, r#""id": "ghost""#),
        (r#""model": "velpin""#, r#""model": "other""#),
        (r#""effort": "low""#, r#""effort": "high""#),
        (r#""effort": "low""#, r#""effort": "low","extra":0"#),
        (r#""model": "velpin","#, ""),
        (r#""reasons": {"#, r#""reasons": {"ghost":"eligible","#),
        (r#""velpin-high": "eligible","#, ""),
        (r#""eligible""#, "false"),
        (r#""eligible""#, r#""unknown""#),
        (r#""reasons": {"#, r#""extra":true,"reasons":{"#),
    ] {
        reject_before_publication(producer_input(&PREVIEW.replace(from, to)));
    }
    for status in ["selected", "deferred"] {
        let missing = format!(
            r#"{{"schema_version":1,"policy_version":1,"evidence_version":1,"status":"{status}"}}"#
        );
        reject_before_publication(producer_input(&missing));
    }
    reject_before_publication(producer_input(
        r#"{"schema_version":1,"policy_version":1,"evidence_version":1,"status":"selected","reasons":{"kite-low":"selected","kite-high":"eligible"}}"#,
    ));
    reject_before_publication(producer_input("null"));
}

#[test]
fn selected_preview_cannot_spend_exhausted_units_under_contention() {
    let store = producer_input(PREVIEW);
    let receipts = store.race(&["a", "b", "c", "d"], "a", "60");
    for expected in [r#""id":"kite-low""#, r#""id":"kite-high""#] {
        assert_eq!(
            receipts
                .iter()
                .filter(|s| s.contains(expected) && s.contains("created"))
                .count(),
            1
        );
    }
    assert_eq!(
        receipts
            .iter()
            .filter(|s| s.as_str() == "{\"status\":\"deferred\"}\n")
            .count(),
        2
    );
    assert_eq!(store.holds().len(), 2);
    assert_eq!(ok(store.outcomes(&["export"])).lines().count(), 4);
}

#[test]
fn recovery_publishes_actual_selection_after_preview_disagrees() {
    let store = producer_input(PREVIEW);
    let path = store.root.join("quotas");
    let config = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        config.replace("third-party status true", "third-party status false"),
    )
    .unwrap();
    kill_before_pair(&store, "60");
    fs::write(path, config).unwrap();
    store.reject("job", "a", "60", &store.input.replace("0.25", "0.5"));
    assert_eq!(ok(store.outcomes(&["export"])), "");
    let receipts = store.race(&["job", "job"], "a", "60");
    assert_eq!(receipts[0], receipts[1]);
    assert!(receipts[0].contains("existing") && receipts[0].contains("kite-high"));
    assert_eq!(
        store.holds(),
        [ReservedCount {
            bucket_id: "gemini".into(),
            reserved_capacity: 1
        }]
    );
    let rows = ok(store.outcomes(&["export"]));
    assert_eq!(rows.lines().count(), 1);
    let (input, output) = rows.trim_end().split_once('\t').unwrap();
    let snapshot = Snapshot::parse(&fs::read_to_string(input).unwrap()).unwrap();
    let decision = snapshot
        .parse_decision(&fs::read_to_string(output).unwrap())
        .unwrap();
    assert!(matches!(decision.outcome, Outcome::Selected {id,..} if id == "kite-high"));
}
