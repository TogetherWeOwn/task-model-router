//! Encode validated v1 documents. All text fields are ASCII tokens, including
//! capability names and evidence sources, so none require JSON escapes.

use std::collections::BTreeSet;
use std::fmt::Write;
use task_model_router::contract::{Decision, Effort, Evidence, Outcome, Snapshot, Versions};

pub fn effort(e: Effort) -> &'static str {
    match e {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
    }
}

fn versions(v: Versions) -> String {
    format!(
        r#""schema_version":{},"policy_version":{},"evidence_version":{}"#,
        v.schema_version, v.policy_version, v.evidence_version
    )
}

fn capabilities(names: &BTreeSet<String>) -> String {
    names
        .iter()
        .map(|name| format!(r#""{name}""#))
        .collect::<Vec<_>>()
        .join(",")
}

pub fn snapshot(s: &Snapshot) -> String {
    let task = &s.task;
    let mut json = format!(
        concat!(
            r#"{{{},"timestamp":{},"task":{{"class":"{}","minimum_quality":{},"#,
            r#""required_capabilities":[{}],"max_evidence_age_seconds":{}}},"#
        ),
        versions(s.versions),
        s.timestamp,
        task.class,
        task.minimum_quality,
        capabilities(&task.required_capabilities),
        task.max_evidence_age_seconds
    );
    if let Some(pin) = &s.explicit_selection {
        write!(json, r#""explicit_selection":"{pin}","#).unwrap();
    }
    json.push_str(r#""candidates":["#);
    for (i, (id, c)) in s.candidates.iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        write!(
            json,
            concat!(
                r#"{{"id":"{}","model":"{}","effort":"{}","effort_supported":{},"#,
                r#""available":{},"capabilities":[{}],"remaining_capacity":{},"#,
                r#""reserved_capacity":{},"evidence":"#
            ),
            id,
            c.model,
            effort(c.effort),
            c.effort_supported,
            c.available,
            capabilities(&c.capabilities),
            c.remaining_capacity,
            c.reserved_capacity
        )
        .unwrap();
        match &c.evidence {
            Evidence::Missing => json.push_str(r#"{"state":"missing"}"#),
            Evidence::Observed {source, age_seconds, quality} => write!(
                json,
                r#"{{"state":"observed","source":"{source}","observed_at":{},"quality":{quality}}}"#,
                s.timestamp - age_seconds
            ).unwrap(),
        }
        json.push('}');
    }
    json.push_str("]}\n");
    json
}

pub fn decision(d: &Decision) -> String {
    let mut json = format!("{{{},", versions(d.versions));
    match &d.outcome {
        Outcome::Deferred => json.push_str(r#""status":"deferred","#),
        Outcome::Selected {
            id,
            model,
            effort: level,
        } => write!(
            json,
            r#""status":"selected","selected":{{"id":"{id}","model":"{model}","effort":"{}"}},"#,
            effort(*level)
        )
        .unwrap(),
    }
    json.push_str(r#""reasons":{"#);
    for (i, (id, reason)) in d.reasons.iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        write!(json, r#""{id}":"{}""#, reason.as_str()).unwrap();
    }
    json.push_str("}}\n");
    json
}

#[test]
fn round_trip_v1_documents() {
    for (input, output) in [
        (
            include_str!("../../../cases/02a.input.json"),
            include_str!("../../../cases/02a.output.json"),
        ),
        (
            include_str!("../../../examples/minimal/deferred.input.json"),
            include_str!("../../../examples/minimal/deferred.output.json"),
        ),
    ] {
        let original = Snapshot::parse(input).unwrap();
        let expected = original.parse_decision(output).unwrap();
        let stored = Snapshot::parse(&snapshot(&original)).unwrap();
        assert_eq!(stored, original);
        assert_eq!(
            stored.parse_decision(&decision(&expected)).unwrap(),
            expected
        );
    }
}
