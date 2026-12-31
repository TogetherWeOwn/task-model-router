use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use task_model_router::contract::Snapshot;

const BIN: &str = env!("CARGO_BIN_EXE_outcomes");
const INPUT: &str = "../../cases/02a.input.json";
const BASELINE: &str = "../../cases/02b.output.json";

struct Store(PathBuf);

impl Store {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "outcomes test {}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.arg(args[0]).arg(&self.0).args(&args[1..]);
        cmd
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.command(args).output().unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn reject(&self, args: &[&str]) -> Output {
        let output = self.command(args).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?} {output:?}");
        assert!(output.stdout.is_empty());
        output
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn check_row(row: &str, input: &str, baseline: &str, result: Option<&str>) {
    let fields = row.split('\t').collect::<Vec<_>>();
    assert_eq!(&fields[2..], result.as_slice());
    let snapshot = fs::read_to_string(fields[0]).unwrap();
    let decision = fs::read_to_string(fields[1]).unwrap();
    assert_eq!(snapshot, fs::read_to_string(input).unwrap());
    assert_eq!(decision, fs::read_to_string(baseline).unwrap());
    Snapshot::parse(&snapshot)
        .unwrap()
        .parse_decision(&decision)
        .unwrap();
}

#[test]
fn export_preserves_the_original_baseline_and_distinguishes_absent_results() {
    let store = Store::new();
    let copy = store.0.join("source");
    fs::copy(INPUT, &copy).unwrap();
    store.ok(&["record", "c", "one", copy.to_str().unwrap(), BASELINE]);
    fs::write(copy, "changed").unwrap();
    store.ok(&["record", "b", "one", INPUT, BASELINE]);
    store.ok(&["finish", "b", "one", "incomplete"]);
    let deferred = "../../examples/minimal/deferred.input.json";
    let decision = "../../examples/minimal/deferred.output.json";
    store.ok(&["record", "a", "one", deferred, decision]);
    for value in ["success", "failure", "incomplete"] {
        store.reject(&["finish", "a", "one", value]);
    }
    assert_eq!(store.ok(&["status", "a", "one"]), "deferred\n");
    assert_eq!(store.ok(&["status", "b", "one"]), "incomplete\n");
    assert_eq!(store.ok(&["status", "c", "one"]), "missing\n");
    let rows = store.ok(&["export"]);
    let lines = rows.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 3);
    check_row(lines[0], deferred, decision, None);
    check_row(lines[1], INPUT, BASELINE, None);
    check_row(lines[2], INPUT, BASELINE, None);
    assert_ne!(lines[1], lines[2]);
    assert_eq!(store.ok(&["export"]), rows);
}

#[test]
fn late_final_and_retries_keep_one_row_and_reject_conflicts() {
    let store = Store::new();
    let record = ["record", "task", "original", INPUT, BASELINE];
    store.ok(&record);
    let pending = store.ok(&["export"]);
    check_row(pending.trim_end_matches('\n'), INPUT, BASELINE, None);
    store.ok(&["finish", "task", "original", "incomplete"]);
    store.ok(&["record", "task", "retry", INPUT, BASELINE]);
    assert_eq!(store.ok(&["status", "task", "retry"]), "missing\n");
    assert_eq!(store.ok(&["export"]), pending);
    for attempt in ["original", "original", "retry"] {
        store.ok(&["finish", "task", attempt, "success"]);
        store.reject(&["finish", "task", attempt, "failure"]);
    }
    store.ok(&record);
    store.ok(&["finish", "task", "original", "incomplete"]);
    store.reject(&[
        "record",
        "task",
        "other",
        INPUT,
        "../../cases/02a.output.json",
    ]);
    store.reject(&[
        "record",
        "task",
        "original",
        "../../cases/02b.input.json",
        BASELINE,
    ]);
    store.reject(&["finish", "task", "other", "success"]);
    assert_eq!(store.ok(&["status", "task", "original"]), "success\n");
    let rows = store.ok(&["export"]);
    assert_eq!(rows, format!("{}\tsuccess\n", pending.trim_end()));
    check_row(
        rows.trim_end_matches('\n'),
        INPUT,
        BASELINE,
        Some("success"),
    );
}

#[test]
fn rejects_bad_inputs_without_leaking_payloads_or_publishing_rows() {
    let store = Store::new();
    let bad = store.0.join("invalid");
    fs::write(&bad, r#"{"prompt":"private_payload"}"#).unwrap();
    let err = store.reject(&["record", "x", "y", bad.to_str().unwrap(), BASELINE]);
    assert!(!String::from_utf8_lossy(&err.stderr).contains("private_payload"));
    store.reject(&[
        "record",
        "x",
        "y",
        INPUT,
        "../../examples/minimal/deferred.output.json",
    ]);
    for id in ["", ".", "..", "a/b", "one\ttwo", "one\ntwo"] {
        store.reject(&["record", id, "y", INPUT, BASELINE]);
        store.reject(&["record", "x", id, INPUT, BASELINE]);
    }
    store.reject(&["finish", "x", "y", "success"]);
    assert_eq!(store.ok(&["export"]), "");
    store.ok(&["record", "x", "y", INPUT, BASELINE]);
    store.reject(&["finish", "x", "y", "unknown"]);
    assert_eq!(store.ok(&["status", "x", "y"]), "missing\n");
}

#[cfg(target_os = "linux")]
#[test]
fn interrupted_writes_publish_neither_partial_pairs_nor_partial_results() {
    let store = Store::new();
    let interrupt = |limit: &str, args: &[&str]| {
        use std::os::unix::process::ExitStatusExt;
        // Limit writes in this child only. SIGXFSZ stops it mid-publication.
        let status = Command::new("sh")
            .args([
                "-c",
                r#"ulimit -c 0 && ulimit -f "$0" && exec "$@""#,
                limit,
                BIN,
                args[0],
            ])
            .arg(&store.0)
            .args(&args[1..])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(25));
    };
    let record = ["record", "job", "a", INPUT, BASELINE];
    interrupt("1", &record);
    assert_eq!(store.ok(&["export"]), "");
    store.ok(&record);
    let finish = ["finish", "job", "a", "failure"];
    interrupt("0", &finish);
    let pending = store.ok(&["export"]);
    check_row(pending.trim_end_matches('\n'), INPUT, BASELINE, None);
    store.ok(&finish);
    let rows = store.ok(&["export"]);
    check_row(
        rows.trim_end_matches('\n'),
        INPUT,
        BASELINE,
        Some("failure"),
    );
}

#[test]
fn concurrent_finals_have_one_winner() {
    let store = Store::new();
    store.ok(&["record", "job", "a", INPUT, BASELINE]);
    let first = store
        .command(&["finish", "job", "a", "success"])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let second = store
        .command(&["finish", "job", "a", "failure"])
        .output()
        .unwrap();
    let winner = first.wait_with_output().unwrap().status.success();
    assert_ne!(winner, second.status.success());
    let result = if winner { "success" } else { "failure" };
    check_row(
        store.ok(&["export"]).trim_end_matches('\n'),
        INPUT,
        BASELINE,
        Some(result),
    );
}

#[test]
fn export_revalidates_all_pairs_before_emitting_any_rows() {
    let store = Store::new();
    for assignment in ["a", "b"] {
        store.ok(&["record", assignment, "one", INPUT, BASELINE]);
    }
    let rows = store.ok(&["export"]);
    let path = rows.lines().nth(1).unwrap().split('\t').nth(1).unwrap();
    assert!(std::path::Path::new(path).starts_with(store.0.canonicalize().unwrap()));
    let decision = fs::read_to_string(path).unwrap();
    fs::write(
        path,
        decision.replace("\"evidence_version\": 1", "\"evidence_version\": 2"),
    )
    .unwrap();
    store.reject(&["export"]);
    store.reject(&["finish", "b", "one", "success"]);
    fs::remove_file(path).unwrap();
    store.reject(&["export"]);
}

fn contents(root: &std::path::Path) -> std::collections::BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut entries = std::collections::BTreeMap::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            entries.extend(contents(&path));
            entries.insert(path, None);
        } else {
            let bytes = fs::read(&path).unwrap();
            entries.insert(path, Some(bytes));
        }
    }
    entries
}

#[test]
fn invalid_record_leaves_absent_empty_and_populated_stores_unchanged() {
    let fixtures = Store::new();
    let bad = fixtures.0.join("BAD");
    fs::write(&bad, "{}").unwrap();
    let bad = bad.to_str().unwrap();
    let selected = "../../examples/minimal/selected.input.json";
    let store = Store::new();
    let absent = store.0.join("absent");
    let populated = Store::new();
    fs::write(populated.0.join("sentinel"), b"\0\xffkeep").unwrap();
    let registered = Store::new();
    registered.ok(&["record", "job", "original", INPUT, BASELINE]);
    registered.ok(&["finish", "job", "original", "success"]);

    let oversized = "x".repeat(256);
    for args in [
        [oversized.as_str(), "a", INPUT, BASELINE],
        ["new", &oversized, INPUT, BASELINE],
        ["job", &oversized, INPUT, BASELINE],
        ["job", "a", selected, bad],
        ["job", "a", bad, BASELINE],
        ["..", "a", INPUT, BASELINE],
        ["job", ".", INPUT, BASELINE],
        [
            "job",
            "a",
            INPUT,
            "../../examples/minimal/deferred.output.json",
        ],
    ] {
        for root in [&absent, &store.0, &populated.0, &registered.0] {
            let before = root.exists().then(|| contents(root));
            let output = Command::new(BIN)
                .arg("record")
                .arg(root)
                .args(args)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1), "{args:?} {output:?}");
            assert!(output.stdout.is_empty());
            assert_eq!(root.exists().then(|| contents(root)), before, "{args:?}");
        }
    }
}

#[test]
fn record_accepts_255_byte_ids_in_absent_empty_and_populated_stores() {
    let limit = "x".repeat(255);
    for (assignment, attempt) in [(limit.as_str(), "a"), ("job", limit.as_str())] {
        let parent = Store::new();
        let absent = parent.0.join("absent");
        let empty = Store::new();
        let populated = Store::new();
        populated.ok(&["record", "job", "original", INPUT, BASELINE]);

        for root in [&absent, &empty.0, &populated.0] {
            let output = Command::new(BIN)
                .arg("record")
                .arg(root)
                .args([assignment, attempt, INPUT, BASELINE])
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(
                root.join("assignments")
                    .join(assignment)
                    .join("attempts")
                    .join(attempt)
                    .is_dir()
            );
        }
    }
}

#[test]
fn rejected_status_and_finish_do_not_create_or_change_a_store() {
    let empty = Store::new();
    let absent = empty.0.join("absent");
    let registered = Store::new();
    registered.ok(&["record", "job", "a", INPUT, BASELINE]);
    let oversized = "x".repeat(256);

    for root in [&absent, &empty.0, &registered.0] {
        let before = root.exists().then(|| contents(root));
        for (assignment, attempt) in [
            (oversized.as_str(), "a"),
            ("job", oversized.as_str()),
            ("unknown", "a"),
            ("job", "unknown"),
        ] {
            for command in ["status", "finish"] {
                let mut child = Command::new(BIN);
                child.arg(command).arg(root).args([assignment, attempt]);
                if command == "finish" {
                    child.arg("success");
                }
                let output = child.output().unwrap();
                assert_eq!(output.status.code(), Some(1), "{output:?}");
                assert!(output.stdout.is_empty());
                assert_eq!(root.exists().then(|| contents(root)), before);
            }
        }
    }
}

#[test]
fn concurrent_conflicting_records_publish_only_the_winning_pair() {
    let store = Store::new();
    let a = ["record", "job", "a", INPUT, BASELINE];
    let b = [
        "record",
        "job",
        "b",
        "../../examples/minimal/selected.input.json",
        "../../examples/minimal/selected.output.json",
    ];
    let first = store
        .command(&a)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let second = store.command(&b).output().unwrap();
    let first = first.wait_with_output().unwrap();
    let (winner, loser, conflict) = match (first.status.code(), second.status.code()) {
        (Some(0), Some(1)) => (a, b, second),
        (Some(1), Some(0)) => (b, a, first),
        _ => panic!("{first:?} {second:?}"),
    };
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("different documents"));
    let rows = store.ok(&["export"]);
    assert_eq!(rows.lines().count(), 1);
    check_row(rows.trim_end(), winner[3], winner[4], None);
    store.ok(&winner);
    store.ok(&["record", "job", "retry", winner[3], winner[4]]);
    store.reject(&loser);
    store.reject(&["status", "job", loser[2]]);
    for attempt in [winner[2], "retry"] {
        assert_eq!(store.ok(&["status", "job", attempt]), "missing\n");
    }
    assert_eq!(store.ok(&["export"]), rows);
}
