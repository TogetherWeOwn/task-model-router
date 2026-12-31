#[path = "../../baseline/src/json.rs"]
mod json;

use json::Value;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use task_model_router::{
    contract::{Decision, Effort, Evidence, Outcome, Reason, Snapshot},
    selection,
};

const EXAMPLE: &str = include_str!("../synthetic.rows");

impl std::ops::Index<&str> for Value {
    type Output = Value;
    fn index(&self, key: &str) -> &Value {
        let Value::Object(map) = self else {
            panic!("expected object")
        };
        &map[key]
    }
}

fn run(rows: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_model-input"))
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

fn build(rows: &str) -> (Value, Snapshot, Decision) {
    let output = run(rows);
    assert!(output.status.success(), "{output:?}");
    let result = json::parse(std::str::from_utf8(&output.stdout).unwrap()).unwrap();
    let snapshot = Snapshot::parse(&result["snapshot"].to_string()).unwrap();
    let decision = snapshot
        .parse_decision(&result["decision"].to_string())
        .unwrap();
    assert_eq!(decision, selection::select(&snapshot));
    (result, snapshot, decision)
}

#[test]
fn exact_half_and_decimal_neighbor_change_the_winner() {
    let (_, snapshot, decision) = build(EXAMPLE);
    assert_eq!(
        snapshot.candidates["deep"].evidence,
        Evidence::Observed {
            source: "review".into(),
            quality: 15,
            age_seconds: 100,
        }
    );
    assert_eq!(
        decision.outcome,
        Outcome::Selected {
            id: "deep".into(),
            model: "kite".into(),
            effort: Effort::High,
        }
    );
    let below = EXAMPLE.replace(":29,", ":28.999999999999999999,");
    let (_, snapshot, decision) = build(&below);
    assert_eq!(
        snapshot.candidates["deep"].evidence,
        Evidence::Observed {
            source: "review".into(),
            quality: 14,
            age_seconds: 100,
        }
    );
    assert_eq!(decision.reasons["deep"], Reason::BelowMinimumQuality);
    assert_eq!(
        decision.outcome,
        Outcome::Selected {
            id: "fast".into(),
            model: "kite".into(),
            effort: Effort::Low,
        }
    );
}

#[test]
fn complete_reports_keep_numeric_spelling_and_provenance_by_effort() {
    let input = EXAMPLE.replace("null", "1e400");
    let (result, _, _) = build(&input);
    let deep = &result["reports"]["deep"];
    assert_eq!(
        deep["metrics"],
        json::parse(
            r#"{
        "/accuracy":{"value":29,"unit":"points","observed_at":999900},
        "/extra/0/a~1b~0c":{"value":-3.20e-2,"observed_at":999950},
        "/extra/1":{"value":0,"observed_at":999950},
        "/extra/2":{"value":9007199254740993,"observed_at":999950},
        "/extra/3":{"value":1e400,"observed_at":999950}
    }"#
        )
        .unwrap()
    );
    assert_eq!(
        deep["provenance"],
        json::parse(
            r#"{"provider":"Artificial Analysis","record_id":"synthetic-high","revision":2}"#
        )
        .unwrap()
    );
    assert_eq!(
        result["reports"]["fast"]["provenance"]["record_id"],
        Value::String("synthetic-low".into())
    );
    let reversed = input.lines().rev().collect::<Vec<_>>().join("\n");
    assert_eq!(run(&input).stdout, run(&reversed).stdout);
}

#[test]
fn overlapping_windows_are_advisory_and_bucket_specific() {
    let (result, snapshot, decision) = build(EXAMPLE);
    assert_eq!(
        result["candidate_buckets"],
        json::parse(r#"{"deep":"gemini","fast":"third-party"}"#).unwrap()
    );
    assert_eq!(result["pacing"], json::parse(r#"{
        "gemini":{"weekly":{"state":"active","target_bps":5000,"delta_bps":-1000},
                  "five_hour":{"state":"active","target_bps":2500,"delta_bps":2000},"limiting_delta_bps":2000},
        "third-party":{"weekly":{"state":"active","target_bps":5000,"delta_bps":1500},
                       "five_hour":{"state":"active","target_bps":7500,"delta_bps":-1500},"limiting_delta_bps":1500}
    }"#).unwrap());
    let deep = &snapshot.candidates["deep"];
    assert_eq!((deep.remaining_capacity, deep.reserved_capacity), (5, 2));
    let (without, plain, choice) = build(EXAMPLE.split_once("pace ").unwrap().0);
    assert_eq!(without["pacing"], json::parse("{}").unwrap());
    assert_eq!((plain, choice), (snapshot, decision));
}

#[test]
fn stale_and_absent_windows_keep_the_other_signal() {
    let rows = EXAMPLE
        .replace("1000000 1013500", "999939 1013500")
        .replace(" 1000000 1004500 6000", "");
    let (result, _, decision) = build(&rows);
    let pace = &result["pacing"];
    assert_eq!(
        pace["gemini"]["five_hour"]["state"],
        Value::String("stale".into())
    );
    assert_eq!(
        pace["gemini"]["weekly"]["delta_bps"],
        Value::Number("-1000".into())
    );
    assert_eq!(pace["gemini"]["limiting_delta_bps"], Value::Null);
    assert_eq!(pace["third-party"]["five_hour"], Value::Null);
    assert_eq!(
        pace["third-party"]["limiting_delta_bps"],
        Value::Number("1500".into())
    );
    assert_eq!(decision.reasons["deep"], Reason::Selected);
}

#[test]
fn missing_metrics_other_tasks_and_expired_baselines_never_borrow_evidence() {
    for input in [
        EXAMPLE.replace(":29,", ":null,"),
        EXAMPLE.replace("999900", "999899"),
        EXAMPLE.replace("999900", "1000001"),
        EXAMPLE.replacen("\"review\"", "\"batch\"", 1),
        EXAMPLE
            .lines()
            .filter(|s| !s.starts_with("baseline deep"))
            .collect::<Vec<_>>()
            .join("\n"),
    ] {
        let (_, snapshot, decision) = build(&input);
        assert_eq!(snapshot.candidates["deep"].evidence, Evidence::Missing);
        assert_eq!(decision.reasons["deep"], Reason::MissingEvidence);
        assert_eq!(decision.reasons["fast"], Reason::Selected);
    }
    let (_, _, decision) = build(&EXAMPLE.replace("15 100 read", "15 99 read"));
    assert_eq!(decision.reasons["deep"], Reason::StaleEvidence);
}

#[test]
fn pins_and_shared_reserves_constrain_the_real_choice() {
    let pinned = format!("explicit fast\n{EXAMPLE}");
    let (_, snapshot, decision) = build(&pinned);
    assert_eq!(snapshot.explicit_selection.as_deref(), Some("fast"));
    assert_eq!(decision.reasons["fast"], Reason::Selected);
    let (_, _, decision) = build(&pinned.replace("third-party true", "third-party false"));
    assert_eq!(decision.outcome, Outcome::Deferred);
    assert_eq!(decision.reasons["fast"], Reason::Unavailable);
    assert_eq!(decision.reasons["deep"], Reason::Eligible);
    let shared = EXAMPLE.replace("low third-party", "low gemini");
    assert_eq!(build(&shared).2.reasons["fast"], Reason::Selected);
    let (_, _, decision) = build(&shared.replace("5 2", "5 5"));
    assert_eq!(decision.outcome, Outcome::Deferred);
    for id in ["deep", "fast"] {
        assert_eq!(decision.reasons[id], Reason::InsufficientCapacity);
    }
}

#[test]
fn ambiguous_or_invalid_inputs_fail_without_partial_reports() {
    for input in [
        EXAMPLE
            .replace("\"high\"", "\"low\"")
            .replace(":29,", ":null,"),
        EXAMPLE.replace("kite high", "kite low"),
        EXAMPLE.replace("baseline deep", "baseline unknown"),
        EXAMPLE.replace("\"timestamp\":1000000", "\"timestamp\":999999"),
        EXAMPLE.replace(":29,", ":1e400,"),
        EXAMPLE.replace("capacity gemini 5 2", ""),
        format!(
            "{EXAMPLE}{}",
            EXAMPLE
                .lines()
                .find(|s| s.starts_with("baseline deep"))
                .unwrap()
        ),
        format!("{EXAMPLE}pace 60 gemini 1000000 1302400 100"),
        format!("{EXAMPLE}observation deep kite high review 99 1000000"),
        format!("{EXAMPLE}pace 60 unknown 1000000 1302400 100"),
    ] {
        let result = run(&input);
        assert_eq!(result.status.code(), Some(1), "{input}");
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
}

#[test]
fn supplied_weighted_record_keeps_both_tasks_but_routes_only_review() {
    let record = include_str!("../../baseline/synthetic.json").replace('\n', "");
    let rows = format!(
        "task 1100 review 73 100
candidate k paper-kite high pool true true
capacity pool 1 0
baseline k {record}"
    );
    let (result, snapshot, decision) = build(&rows);
    assert_eq!(
        snapshot.candidates["k"].evidence,
        Evidence::Observed {
            source: "review".into(),
            quality: 73,
            age_seconds: 100,
        }
    );
    assert_eq!(decision.reasons["k"], Reason::Selected);
    assert_eq!(
        result["reports"]["k"]["evidence"]["batch"],
        json::parse(r#"{"state":"missing"}"#).unwrap()
    );
    assert_eq!(
        build(&rows.replace("task 1100 review", "task 1100 batch"))
            .2
            .outcome,
        Outcome::Deferred
    );
}

#[test]
fn measured_zero_beats_missing_and_quality_precedes_capacity() {
    let zero = EXAMPLE
        .replace("review 15", "review 0")
        .replace(":29,", ":null,")
        .replace(":30}", ":0}");
    let (_, snapshot, decision) = build(&zero);
    assert_eq!(
        snapshot.candidates["fast"].evidence,
        Evidence::Observed {
            source: "review".into(),
            quality: 0,
            age_seconds: 50,
        }
    );
    assert_eq!(decision.reasons["fast"], Reason::Selected);
    assert_eq!(decision.reasons["deep"], Reason::MissingEvidence);
    let (_, _, decision) = build(&EXAMPLE.replace(":30}", ":32}"));
    assert_eq!(decision.reasons["fast"], Reason::Selected);
    assert_eq!(decision.reasons["deep"], Reason::Eligible);
}

#[test]
fn envelope_keeps_same_model_efforts_separate_when_buckets_swap() {
    let (original, _, _) = build(EXAMPLE);
    let swapped = EXAMPLE
        .replace("low third-party", "low gemini")
        .replace("high gemini", "high third-party");
    let (result, snapshot, decision) = build(&swapped);
    let Value::Object(fields) = &result else {
        panic!("expected an envelope")
    };
    assert_eq!(fields.len(), 5);
    assert_eq!(
        result["candidate_buckets"],
        json::parse(r#"{"deep":"third-party","fast":"gemini"}"#).unwrap()
    );
    assert_eq!(result["reports"], original["reports"]);
    assert_eq!(result["pacing"], original["pacing"]);
    assert_eq!(snapshot.candidates.len(), 2);
    for (id, effort, capacity, record, age) in [
        ("deep", Effort::High, (3, 1), "synthetic-high", 100),
        ("fast", Effort::Low, (5, 2), "synthetic-low", 50),
    ] {
        let candidate = &snapshot.candidates[id];
        assert_eq!(candidate.model, "kite");
        assert_eq!(candidate.effort, effort);
        assert_eq!(
            (candidate.remaining_capacity, candidate.reserved_capacity),
            capacity
        );
        assert_eq!(
            candidate.evidence,
            Evidence::Observed {
                source: "review".into(),
                quality: 15,
                age_seconds: age,
            }
        );
        assert_eq!(
            result["reports"][id]["provenance"]["record_id"],
            Value::String(record.into())
        );
    }
    assert_eq!(decision.reasons["fast"], Reason::Selected);
    assert_eq!(decision.reasons["deep"], Reason::Eligible);
}

fn reject_envelope(rows: &str) {
    let output = run(rows);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(!output.stderr.is_empty());
}

#[test]
fn envelope_depth_counts_values_from_the_root() {
    // The sample's null is at depth 5, including the report wrapper.
    let nested = |leaf: &str| format!("{}{leaf}{}", "[".repeat(27), "]".repeat(27));
    for leaf in ["null", "[]", "{}", r#""\"\\[[[{{{]}""#] {
        let value = nested(leaf);
        let (result, _, _) = build(&EXAMPLE.replace("null", &value));
        let extra = &result["reports"]["deep"]["record"]["extra"];
        assert!(extra.to_string().contains(&value));
    }
    reject_envelope(&EXAMPLE.replace("null", &nested("[null]")));
    reject_envelope(&EXAMPLE.replace("null", &nested(r#"{"x":0}"#)));
}

#[test]
fn envelope_size_counts_serialized_utf8_and_final_newline() {
    const LIMIT: usize = 1_048_576;
    let normal = run(EXAMPLE);
    assert!(normal.status.success());
    assert!(normal.stdout.ends_with(b"\n"));
    for id in ["synthetic-high", "synthetic-low"] {
        let room = LIMIT - normal.stdout.len() + id.len();
        // A tab expands to six bytes in the serialized JSON string.
        let serialized = r"é\u0009";
        let padding = "x".repeat(room - serialized.len());
        let rows = EXAMPLE.replace(id, &format!(r"é\t{padding}"));
        let output = run(&rows);
        assert!(output.status.success());
        assert_eq!(output.stdout.len(), LIMIT);
        assert!(output.stdout.ends_with(b"\n"));
        let expected = std::str::from_utf8(&normal.stdout)
            .unwrap()
            .replace(id, &format!("{serialized}{padding}"));
        assert!(output.stdout == expected.as_bytes());
        reject_envelope(&EXAMPLE.replace(id, &format!(r"é\t{padding}x")));
    }
}
