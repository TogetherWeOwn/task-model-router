#[path = "../src/json.rs"]
mod json;

use json::Value;
use std::io::Write;
use std::process::{Command, Output, Stdio};

const SAMPLE: &str = include_str!("../synthetic.json");

fn run(input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_baseline"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn success(input: &str) -> String {
    let output = run(input);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    let Value::Object(map) = value else {
        panic!("expected object")
    };
    &map[key]
}

fn check_task(input: &str, task: &str, expected: &str) {
    let output = json::parse(&success(input)).unwrap();
    assert_eq!(
        get(get(&output, "evidence"), task),
        &json::parse(expected).unwrap()
    );
}

#[test]
fn deterministic_v1_evidence_and_auditable_inputs() {
    let first = success(SAMPLE);
    assert_eq!(first, success(SAMPLE));
    let out = json::parse(&first).unwrap();
    let input = json::parse(SAMPLE).unwrap();
    for key in [
        "model",
        "effort",
        "provenance",
        "record",
        "tasks",
        "metadata",
        "timestamp",
        "observed_at",
    ] {
        assert_eq!(get(&out, key), get(&input, key));
    }
    assert_eq!(get(&out, "evidence_version"), &Value::Number("1".into()));
    assert_eq!(
        get(&out, "evidence"),
        &json::parse(
            r#"{
        "batch":{"state":"missing"},
        "review":{"state":"observed","source":"review","observed_at":1000,"quality":73}
    }"#
        )
        .unwrap()
    );
}

#[test]
fn every_numeric_leaf_keeps_its_path_value_unit_and_time() {
    let out = json::parse(&success(SAMPLE)).unwrap();
    assert_eq!(
        get(&out, "metrics"),
        &json::parse(
            r#"{
        "/evaluations/synthetic/accuracy":{"value":0.8,"unit":"fraction","observed_at":1000},
        "/evaluations/synthetic/failures":{"value":0,"unit":"count","observed_at":1050},
        "/experimental/0/a~1b~0c":{"value":-3.2e-2,"observed_at":1050},
        "/latency/first":{"value":250,"unit":"ms","observed_at":1050},
        "/latency/total":{"value":2.5,"unit":"s","observed_at":999},
        "/pricing/input":{"value":1.25,"unit":"USD/M input tokens","observed_at":1050},
        "/pricing/output":{"value":5,"unit":"USD/M output tokens","observed_at":1050}
    }"#
        )
        .unwrap()
    );
}

#[test]
fn new_fields_and_another_effort_need_no_code_change() {
    let input = SAMPLE
        .replace("paper-kite", "blue-kite")
        .replace("high\"", "low\"")
        .replace(
            r#""label": "sample""#,
            r#""new": {"x": 9007199254740993}, "new.x": 4"#,
        );
    let out = json::parse(&success(&input)).unwrap();
    assert_eq!(get(&out, "model"), &Value::String("blue-kite".into()));
    assert_eq!(get(&out, "effort"), &Value::String("low".into()));
    for (path, value) in [
        ("/experimental/0/new/x", "9007199254740993"),
        ("/experimental/0/new.x", "4"),
    ] {
        assert_eq!(
            get(get(get(&out, "metrics"), path), "value"),
            &Value::Number(value.into())
        );
    }
}

#[test]
fn explicit_bounds_weights_and_direction_control_quality() {
    let input = SAMPLE
        .replace("250", "175")
        .replace("\"weight\": 3", "\"weight\": 1");
    check_task(
        &input,
        "review",
        r#"{"state":"observed","source":"review","observed_at":1000,"quality":78}"#,
    );
    check_task(
        &input.replace("lower", "higher"),
        "review",
        r#"{"state":"observed","source":"review","observed_at":1000,"quality":53}"#,
    );
    check_task(
        &input.replace("175", "500"),
        "review",
        r#"{"state":"observed","source":"review","observed_at":1000,"quality":40}"#,
    );
}

#[test]
fn fresh_zero_is_observed_and_age_limit_is_inclusive() {
    let fresh = SAMPLE.replace("999", "1000").replace("2.5", "0");
    check_task(
        &fresh,
        "batch",
        r#"{"state":"observed","source":"batch","observed_at":1000,"quality":100}"#,
    );
    check_task(
        &fresh.replace("lower", "higher"),
        "batch",
        r#"{"state":"observed","source":"batch","observed_at":1000,"quality":0}"#,
    );
}

#[test]
fn unusable_component_prevents_partial_evidence() {
    for input in [
        SAMPLE.replace("0.8", "null"),
        SAMPLE.replace("0.8", "\"0.8\""),
        SAMPLE.replace("0.8", "false"),
        SAMPLE.replace("\"accuracy\"", "\"absent\""),
        SAMPLE.replace("1000", "999"),
        SAMPLE.replace("1050", "1101"),
        SAMPLE.replace("1050", "null"),
        SAMPLE.replace("1000", "null"),
        SAMPLE.replacen("\"ms\"", "\"s\"", 1),
        SAMPLE.replace("{\"unit\": \"ms\"}", "{}"),
        SAMPLE.replace("\"observed_at\": 1050,", ""),
    ] {
        check_task(&input, "review", r#"{"state":"missing"}"#);
    }
}

#[test]
fn invalid_requests_fail_without_partial_output() {
    for input in [
        SAMPLE.replace("higher", "sideways"),
        SAMPLE.replace("\"weight\": 3", "\"weight\": 0"),
        SAMPLE.replace("\"max\": 400", "\"max\": 100"),
        SAMPLE.replace("\"min\": 100,", ""),
        SAMPLE.replace("\"weight\": 3,", ""),
        SAMPLE.replace("high\"", "ultra\""),
        SAMPLE.replace("paper-kite", "bad model"),
        SAMPLE.replace("record_id", "other"),
        SAMPLE.replace("0.8", "NaN"),
        SAMPLE.replace("0.8", "01"),
        SAMPLE.replace("0.8", "0.8, \"accuracy\": 1"),
        format!("{SAMPLE} true"),
    ] {
        let output = run(&input);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
    }
}

#[test]
fn two_tasks_can_score_the_same_new_metric_differently() {
    let input = r#"{
        "model":"kite","effort":"medium","timestamp":30,
        "provenance":{"provider":"Artificial Analysis","record_id":"synthetic-02"},
        "record":{"extra":[{"delta":-0.5}]},
        "metadata":{"/extra/0/delta":{"unit":"points","observed_at":29}},
        "tasks":{
            "a":{"max_evidence_age_seconds":1,"weights":{
                "/extra/0/delta":{"unit":"points","weight":0.5,"min":-1,"max":1,"direction":"higher"}
            }},
            "b":{"max_evidence_age_seconds":1,"weights":{
                "/extra/0/delta":{"unit":"points","weight":2,"min":-2,"max":1,"direction":"lower"}
            }}
        }
    }"#;
    let out = json::parse(&success(input)).unwrap();
    assert_eq!(
        get(&out, "evidence"),
        &json::parse(
            r#"{
        "a":{"state":"observed","source":"a","observed_at":29,"quality":25},
        "b":{"state":"observed","source":"b","observed_at":29,"quality":50}
    }"#
        )
        .unwrap()
    );
}

fn boundary(value: &str, direction: &str) -> String {
    SAMPLE
        .replace("999", "1000")
        .replace("2.5", value)
        .replace(r#""max": 10,"#, r#""max": 200,"#)
        .replace("lower", direction)
}

fn quality(input: &str, task: &str) -> String {
    let report = json::parse(&success(input)).unwrap();
    get(get(get(&report, "evidence"), task), "quality").to_string()
}

#[test]
fn every_half_point_and_its_decimal_neighbors() {
    for n in (1..200).step_by(2) {
        let below = format!("{}.999999999999999999", n - 1);
        let tie = n.to_string();
        let above = format!("{n}.000000000000000001");
        for (value, higher, lower) in [
            (below, n / 2, 100 - n / 2),
            (tie, n / 2 + 1, 100 - n / 2),
            (above, n / 2 + 1, 99 - n / 2),
        ] {
            for (direction, expected) in [("higher", higher), ("lower", lower)] {
                assert_eq!(
                    quality(&boundary(&value, direction), "batch"),
                    expected.to_string(),
                    "{value} {direction}"
                );
            }
        }
    }
}

#[test]
fn unequal_decimal_weights_round_only_after_normalization_and_averaging() {
    // At -0.33 the first fraction is 0.435 and the second is zero.
    // The first carries one third of the weight, giving 14.5 percent.
    let input = SAMPLE
        .replace(r#""weight": 3"#, r#""weight": 1e-1"#)
        .replace(r#""weight": 1,"#, r#""weight": 0.2,"#)
        .replace(r#""min": 0, "max": 1,"#, r#""min": -1.2, "max": 8e-1,"#)
        .replace("250", "400");
    for (value, expected) in [
        ("-0.330000000000000001", "14"),
        ("-0.33", "15"),
        ("-0.329999999999999999", "15"),
    ] {
        assert_eq!(quality(&input.replace("0.8", value), "review"), expected);
    }
}

#[path = "../../../src/contract.rs"]
pub mod contract;
#[path = "../../../src/selection.rs"]
pub mod selection;

#[test]
fn v1_selects_the_tie_and_defers_just_below_minimum_quality() {
    use contract::{Outcome, Reason, Snapshot};
    for (value, reason) in [
        ("29", Reason::Selected),
        ("28.999999999999999999", Reason::BelowMinimumQuality),
    ] {
        let report = json::parse(&success(&boundary(value, "higher"))).unwrap();
        let snapshot = format!(
            r#"{{
            "schema_version":1,"policy_version":1,"evidence_version":{},"timestamp":{},
            "task":{{"class":"batch","minimum_quality":15,"required_capabilities":[],
                     "max_evidence_age_seconds":100}},
            "candidates":[{{"id":"kite","model":{},"effort":{},"effort_supported":true,
                "available":true,"capabilities":[],"remaining_capacity":1,"reserved_capacity":0,
                "evidence":{}}}]
        }}"#,
            get(&report, "evidence_version"),
            get(&report, "timestamp"),
            get(&report, "model"),
            get(&report, "effort"),
            get(get(&report, "evidence"), "batch")
        );
        let decision = selection::select(&Snapshot::parse(&snapshot).unwrap());
        assert_eq!(decision.reasons["kite"], reason);
        assert_eq!(
            decision.outcome == Outcome::Deferred,
            reason != Reason::Selected
        );
    }
}

#[test]
fn scoring_overflow_fails_without_emitting_a_report() {
    for input in [
        SAMPLE.replace("0.8", "1e39"),
        SAMPLE.replace("0.8", "1e-39"),
        SAMPLE.replace("0.8", "1e2147483648"),
        SAMPLE
            .replace(r#""weight": 3"#, r#""weight": 1e38"#)
            .replace(r#""weight": 1,"#, r#""weight": 1e38,"#),
        SAMPLE.replace(r#""min": 100, "max": 400"#, r#""min": -1e38, "max": 1e38"#),
    ] {
        let out = run(&input);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert!(!out.stderr.is_empty());
    }
}

#[test]
fn full_precision_scores_and_unscored_numbers_stay_distinct() {
    let input = boundary("0.14499999999999999999999999999999999999", "higher")
        .replace(r#""max": 200,"#, r#""max": 1,"#)
        .replace("-3.2e-2", "1e400");
    let report = json::parse(&success(&input)).unwrap();
    assert_eq!(
        get(get(get(&report, "evidence"), "batch"), "quality"),
        &Value::Number("14".into())
    );
    assert_eq!(
        get(
            get(get(&report, "metrics"), "/experimental/0/a~1b~0c"),
            "value"
        ),
        &Value::Number("1e400".into())
    );
}
