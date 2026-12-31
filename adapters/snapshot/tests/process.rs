use std::io::Write;
use std::process::{Command, Output, Stdio};
use task_model_router::contract::{Effort, Evidence, Outcome, Reason, Snapshot};

fn run(rows: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_snapshot"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(rows.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn assemble(rows: &str) -> String {
    let output = run(rows);
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn reject(rows: &str) {
    let output = run(rows);
    assert_eq!(output.status.code(), Some(1), "{rows}\n{output:?}");
    assert!(output.stdout.is_empty(), "{rows}");
    assert!(!output.stderr.is_empty(), "{rows}");
}

#[test]
fn assembled_input_matches_the_contract_example() {
    let rows = "task 1780315200 patch_review 80 172800 read_diff
explicit velpin-high
candidate velpin-high velpin high shared true true read_diff
candidate orlune-low orlune low spare true true read_diff
capacity shared 3 2
capacity spare 42 2
observation velpin-high velpin high patch_review 80 1780142400";
    let expected = include_str!("../../../examples/minimal/selected.input.json");
    assert_eq!(
        Snapshot::parse(&assemble(rows)).unwrap(),
        Snapshot::parse(expected).unwrap()
    );
}

#[test]
fn empty_inventory_permits_deferral() {
    let snapshot = Snapshot::parse(&assemble("task 0 review 0 0")).unwrap();
    assert!(snapshot.candidates.is_empty());
    assert_eq!(snapshot.decision(None).unwrap().outcome, Outcome::Deferred);
}

#[test]
fn shuffled_inputs_keep_exact_observations_and_shared_reserves() {
    let rows = "task 100 review 0 10 read edit
candidate z iris low pool true true edit read
candidate a iris high pool true true read edit
candidate m iris-pro high pool-pro true true read edit
capacity pool 3 3
capacity pool-pro 7 2
observation m iris-pro high audit 99 80
observation z iris low review 0 90";
    let shuffled = rows
        .lines()
        .rev()
        .collect::<Vec<_>>()
        .join("\n")
        .replace("read edit", "edit read");
    let json = assemble(rows);
    assert_eq!(json, assemble(&shuffled));
    let snapshot = Snapshot::parse(&json).unwrap();
    assert_eq!(snapshot.timestamp, 100);
    assert_eq!(snapshot.task.class, "review");
    assert_eq!(snapshot.task.minimum_quality, 0);
    assert_eq!(snapshot.task.max_evidence_age_seconds, 10);
    assert_eq!(
        snapshot.task.required_capabilities,
        ["edit".into(), "read".into()].into()
    );
    assert_eq!(snapshot.explicit_selection, None);
    let candidates = &snapshot.candidates;
    assert_eq!(candidates.len(), 3);
    for id in ["a", "z"] {
        let c = &candidates[id];
        assert_eq!(c.model, "iris");
        assert_eq!((c.remaining_capacity, c.reserved_capacity), (3, 3));
        assert_eq!(c.capabilities, snapshot.task.required_capabilities);
    }
    assert_eq!(candidates["a"].effort, Effort::High);
    assert_eq!(candidates["a"].evidence, Evidence::Missing);
    assert_eq!(candidates["z"].effort, Effort::Low);
    assert_eq!(
        candidates["z"].evidence,
        Evidence::Observed {
            source: "review".into(),
            quality: 0,
            age_seconds: 10,
        }
    );
    let pro = &candidates["m"];
    assert_eq!(pro.model, "iris-pro");
    assert_eq!((pro.remaining_capacity, pro.reserved_capacity), (7, 2));
    assert_eq!(
        pro.evidence,
        Evidence::Observed {
            source: "audit".into(),
            quality: 99,
            age_seconds: 20,
        }
    );
    let reasons = snapshot.decision(None).unwrap().reasons;
    assert_eq!(reasons["a"], Reason::MissingEvidence);
    assert_eq!(reasons["z"], Reason::InsufficientCapacity);
    assert_eq!(reasons["m"], Reason::IndirectEvidence);
}

#[test]
fn unavailable_explicit_choice_blocks_an_eligible_alternative() {
    let json = assemble(
        "explicit pinned
task 50 review 80 5
candidate pinned iris medium shared false true
candidate other iris-pro low shared true true
candidate unsupported iris-pro high shared true false
capacity shared 3 2
observation other iris-pro low review 80 45",
    );
    let snapshot = Snapshot::parse(&json).unwrap();
    assert_eq!(snapshot.explicit_selection.as_deref(), Some("pinned"));
    assert_eq!(snapshot.candidates["pinned"].effort, Effort::Medium);
    let decision = task_model_router::selection::select(&snapshot);
    assert_eq!(decision.outcome, Outcome::Deferred);
    assert_eq!(decision.reasons["pinned"], Reason::Unavailable);
    assert_eq!(decision.reasons["other"], Reason::Eligible);
    assert_eq!(decision.reasons["unsupported"], Reason::UnsupportedEffort);
}

const BASE: &str = "task 10 review 60 8
candidate x iris low pool true true
capacity pool 2 1";

#[test]
fn no_observations_leave_evidence_missing() {
    let snapshot = Snapshot::parse(&assemble(BASE)).unwrap();
    assert_eq!(snapshot.candidates["x"].evidence, Evidence::Missing);
    assert_eq!(
        snapshot.decision(None).unwrap().reasons["x"],
        Reason::MissingEvidence
    );
}

#[test]
fn mismatched_keys_and_missing_capacity_fail_closed() {
    for row in [
        "observation y iris low review 70 10",
        "observation x iris-pro low review 70 10",
        "observation x iris high review 70 10",
        "candidate y iris high pool-pro true true",
        "explicit unknown",
    ] {
        reject(&format!("{BASE}\n{row}"));
    }
}

#[test]
fn duplicate_keys_never_overwrite_rows() {
    for rows in [
        "task 10 review 60 8",
        "candidate x other high pool true true",
        "candidate y iris low pool true true",
        "capacity pool 4 1",
        "explicit x\nexplicit x",
        "observation x iris low review 70 10\nobservation x iris low audit 80 9",
    ] {
        reject(&format!("{BASE}\n{rows}"));
    }
}

#[test]
fn invalid_inputs_emit_no_snapshot() {
    for rows in [
        "",
        "capacity pool 1 0",
        "task 10 review 0 1 read read",
        "task 10 review 0 1\ncapacity pool 1 2",
        "task 10 bad/class 0 1",
    ] {
        reject(rows);
    }
    for row in [
        "observation x iris low review 101 10",
        "observation x iris low review 70 11",
        "candidate y iris max pool true true",
        "candidate y iris high pool true maybe",
        "candidate y iris high pool true true read read",
        "unknown x",
    ] {
        reject(&format!("{BASE}\n{row}"));
    }
}
