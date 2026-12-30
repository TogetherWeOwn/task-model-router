use std::io::Write;
use std::process::{Command, Stdio};

fn replay(input: &str, expected_code: i32) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_replay"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(expected_code));
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn recorded_result_belongs_only_to_the_baseline() {
    let input = "cases/02a.input.json\tcases/02b.output.json\tsuccess\n";
    let report = replay(input, 0);
    assert_eq!(report, replay(input, 0));
    assert_eq!(
        report,
        r#"line=1 snapshot="cases/02a.input.json" evidence_version=1 disagreement=true
  baseline="velpin-high" ("velpin", High) actual=success
  proposed="velpin-low" ("velpin", Low)
  "velpin-high"=eligible
  "velpin-low"=selected
deferrals=0 disagreements=1 missing_outcomes=0 invalid_inputs=0
"#
    );
}

#[test]
fn malformed_record_does_not_hide_later_cases_or_invent_outcomes() {
    let input = "cases/01a.input.json\tcases/01a.output.json\n\
                 cases/01a.input.json\tcases/01a.input.json\n\
                 cases/07a.input.json\tcases/07a.output.json\n";
    let report = replay(input, 1);
    assert_eq!(report, replay(input, 1));
    let (first, rest) = report.split_once("line=2 invalid=").unwrap();
    assert!(first.contains("line=1 snapshot="));
    assert!(first.contains("actual=missing"));
    assert!(first.contains("\"orlune-high\"=below_minimum_quality"));
    assert!(rest.contains("line=3 snapshot="));
    assert!(rest.contains("baseline=deferred actual=missing\n  proposed=deferred"));
    assert!(rest.contains("\"velpin-high\"=insufficient_capacity"));
    assert!(rest.ends_with("deferrals=1 disagreements=0 missing_outcomes=2 invalid_inputs=1\n"));
}

#[test]
fn rejects_bad_rows_and_outcomes_for_deferred_assignments() {
    let report = replay(
        "broken\ncases/07a.input.json\tcases/07a.output.json\tfailure\n",
        1,
    );
    assert!(report.contains("line=1 invalid="));
    assert!(report.contains("line=2 invalid="));
    assert!(report.ends_with("deferrals=0 disagreements=0 missing_outcomes=0 invalid_inputs=2\n"));
}
