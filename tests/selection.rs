use std::fs;
use task_model_router::{
    contract::{Effort, Evidence, Outcome, Reason, Snapshot},
    selection::{select, select_with_evidence},
};

#[test]
fn matches_all_independent_decisions_and_reasons() {
    for number in 1..=9 {
        for row in ['a', 'b'] {
            let case = format!("cases/{number:02}{row}");
            let input = fs::read_to_string(format!("{case}.input.json")).unwrap();
            let output = fs::read_to_string(format!("{case}.output.json")).unwrap();
            let snapshot = Snapshot::parse(&input).unwrap();
            assert_eq!(
                select(&snapshot),
                snapshot.parse_decision(&output).unwrap(),
                "{case}"
            );
        }
    }
}

#[test]
fn exact_limits_and_missing_evidence_are_reported() {
    let snapshot =
        Snapshot::parse(include_str!("../examples/minimal/selected.input.json")).unwrap();
    let (decision, evidence) = select_with_evidence(&snapshot);
    assert_eq!(
        decision,
        snapshot
            .parse_decision(include_str!("../examples/minimal/selected.output.json"))
            .unwrap()
    );
    assert_eq!(
        evidence["velpin-high"],
        &Evidence::Observed {
            source: "patch_review".into(),
            age_seconds: 172800,
            quality: 80,
        }
    );
    assert_eq!(evidence["orlune-low"], &Evidence::Missing);
}

#[test]
fn failed_pin_defers_even_with_an_eligible_alternative() {
    let snapshot = Snapshot::parse(include_str!("../cases/08a.input.json")).unwrap();
    let (decision, evidence) = select_with_evidence(&snapshot);
    assert_eq!(decision.outcome, Outcome::Deferred);
    assert_eq!(decision.reasons["orlune-low"], Reason::Unavailable);
    assert_eq!(decision.reasons["velpin-high"], Reason::Eligible);
    assert!(!evidence.contains_key("orlune-low"));
    assert!(evidence.contains_key("velpin-high"));
}

#[test]
fn capacity_ranks_after_quality_and_excludes_reserves() {
    let mut snapshot = Snapshot::parse(include_str!("../cases/01b.input.json")).unwrap();
    let orlune = snapshot.candidates.get_mut("orlune-high").unwrap();
    orlune.reserved_capacity = 41;
    let velpin = snapshot.candidates.get_mut("velpin-high").unwrap();
    velpin.reserved_capacity = 1;
    assert_eq!(select(&snapshot).reasons["velpin-high"], Reason::Selected);

    let orlune = snapshot.candidates.get_mut("orlune-high").unwrap();
    orlune.remaining_capacity = u64::MAX;
    snapshot.candidates.get_mut("velpin-high").unwrap().evidence = Evidence::Observed {
        source: "patch_review".into(),
        age_seconds: 0,
        quality: 81,
    };
    assert_eq!(select(&snapshot).reasons["velpin-high"], Reason::Selected);
}

#[test]
fn zero_score_ties_use_id_in_both_input_orders() {
    let candidate = |id: &str| {
        format!(
            r#"{{
        "id":"{id}", "model":"{id}", "effort":"medium",
        "available":true, "effort_supported":true, "capabilities":[],
        "remaining_capacity":1, "reserved_capacity":0,
        "evidence":{{"state":"observed","source":"review","quality":0,"observed_at":1}}
    }}"#
        )
    };
    for ids in [["a", "b"], ["b", "a"]] {
        let input = format!(
            r#"{{
            "schema_version":1,"policy_version":1,"evidence_version":1,"timestamp":1,
            "task":{{"class":"review","minimum_quality":0,"required_capabilities":[],
                     "max_evidence_age_seconds":0}},
            "candidates":[{}]
        }}"#,
            ids.map(candidate).join(",")
        );
        let snapshot = Snapshot::parse(&input).unwrap();
        let decision = select(&snapshot);
        assert_eq!(
            decision.outcome,
            Outcome::Selected {
                id: "a".into(),
                model: "a".into(),
                effort: Effort::Medium,
            }
        );
        assert_eq!(decision.reasons["b"], Reason::Eligible);
    }
}

#[test]
fn exhaustion_or_no_candidates_defers() {
    let mut snapshot = Snapshot::parse(include_str!("../cases/07a.input.json")).unwrap();
    let decision = select(&snapshot);
    assert_eq!(decision.outcome, Outcome::Deferred);
    assert_eq!(
        decision.reasons["velpin-high"],
        Reason::InsufficientCapacity
    );
    snapshot.candidates.clear();
    let empty = select(&snapshot);
    assert_eq!(empty.outcome, Outcome::Deferred);
    assert!(empty.reasons.is_empty());
}

#[test]
fn missing_evidence_cannot_win_at_a_zero_floor() {
    let mut snapshot = Snapshot::parse(include_str!("../cases/02a.input.json")).unwrap();
    snapshot.task.minimum_quality = 0;
    let low = snapshot.candidates.get_mut("velpin-low").unwrap();
    low.evidence = Evidence::Missing;
    low.remaining_capacity = u64::MAX;

    let decision = select(&snapshot);
    assert_eq!(decision.reasons["velpin-low"], Reason::MissingEvidence);
    assert_eq!(decision.reasons["velpin-high"], Reason::Selected);

    snapshot.explicit_selection = Some("velpin-low".into());
    assert_eq!(select(&snapshot).outcome, Outcome::Deferred);
}
