use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::{env, fs, process, thread};
use task_model_router::contract::Snapshot;

const SELECTED: &str = include_str!("../examples/minimal/selected.input.json");

fn choose(input: &[u8]) -> Output {
    let dir = env::temp_dir().join(format!(
        "choose-{}-{}",
        process::id(),
        thread::current().name().unwrap()
    ));
    fs::create_dir(&dir).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_choose"))
        .current_dir(&dir)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    fs::remove_dir(dir).unwrap();
    output
}

fn check_decision(input: &str, expected: &str) {
    let output = choose(input.as_bytes());
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let json = String::from_utf8(output.stdout).unwrap();
    assert!(json.ends_with('\n'));
    let snapshot = Snapshot::parse(input).unwrap();
    assert_eq!(
        snapshot.parse_decision(&json).unwrap(),
        snapshot.parse_decision(expected).unwrap()
    );
}

fn check_rejection(input: &[u8]) {
    let output = choose(input);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(!output.stderr.is_empty());
}

#[test]
fn readme_examples_work_in_an_empty_directory() {
    check_decision(
        SELECTED,
        include_str!("../examples/minimal/selected.output.json"),
    );
    check_decision(
        include_str!("../examples/minimal/deferred.input.json"),
        include_str!("../examples/minimal/deferred.output.json"),
    );
}

#[test]
fn ranks_ties_skips_stale_evidence_and_defers_unavailable_pins() {
    for case in ["02a", "05a", "08a"] {
        let read = |kind| fs::read_to_string(format!("cases/{case}.{kind}.json")).unwrap();
        check_decision(&read("input"), &read("output"));
    }
}

#[test]
fn rejects_invalid_or_trailing_input_without_a_decision() {
    for input in [
        b"".as_slice(),
        b"\xff",
        b"{",
        b"{}",
        SELECTED
            .replace("\"schema_version\": 1", "\"schema_version\": 2")
            .as_bytes(),
        format!("{SELECTED} garbage").as_bytes(),
        format!("{SELECTED}{SELECTED}").as_bytes(),
    ] {
        check_rejection(input);
    }
}

#[test]
fn byte_limit_includes_trailing_whitespace() {
    let mut input = SELECTED.to_owned();
    input.push_str(&" ".repeat(1_048_576 - input.len()));
    check_decision(
        &input,
        include_str!("../examples/minimal/selected.output.json"),
    );
    input.push(' ');
    check_rejection(input.as_bytes());
}
