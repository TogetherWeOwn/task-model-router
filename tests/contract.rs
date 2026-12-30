use task_model_router::contract::{Effort, Evidence, Outcome, Reason, Snapshot, Versions};

const SELECTED_INPUT: &str = include_str!("../examples/minimal/selected.input.json");
const SELECTED_OUTPUT: &str = include_str!("../examples/minimal/selected.output.json");
const DEFERRED_INPUT: &str = include_str!("../examples/minimal/deferred.input.json");
const DEFERRED_OUTPUT: &str = include_str!("../examples/minimal/deferred.output.json");

#[test]
fn selected_at_quality_age_and_capacity_limits() {
    let snapshot = Snapshot::parse(SELECTED_INPUT).unwrap();
    assert_eq!(snapshot.explicit_selection.as_deref(), Some("velpin-high"));
    assert_eq!(
        snapshot.candidates["velpin-high"].evidence,
        Evidence::Observed {
            source: "patch_review".into(),
            age_seconds: 172800,
            quality: 80,
        }
    );
    let decision = snapshot.parse_decision(SELECTED_OUTPUT).unwrap();
    assert_eq!(
        decision.outcome,
        Outcome::Selected {
            id: "velpin-high".into(),
            model: "velpin".into(),
            effort: Effort::High,
        }
    );
    assert_eq!(
        decision.versions,
        Versions {
            schema_version: 1,
            policy_version: 1,
            evidence_version: 1,
        }
    );
    assert_eq!(decision.reasons["velpin-high"], Reason::Selected);
    assert_eq!(decision.reasons["orlune-low"], Reason::MissingEvidence);
    assert!(snapshot.decision(None).is_err());
}

#[test]
fn deferred_when_nothing_qualifies() {
    let snapshot = Snapshot::parse(DEFERRED_INPUT).unwrap();
    assert_eq!(snapshot.explicit_selection, None);
    assert_eq!(
        snapshot.candidates["orlune-low"].evidence,
        Evidence::Missing
    );
    let decision = snapshot.parse_decision(DEFERRED_OUTPUT).unwrap();
    assert_eq!(decision.outcome, Outcome::Deferred);
    assert_eq!(
        decision.reasons["velpin-high"],
        Reason::InsufficientCapacity
    );
    assert_eq!(decision.reasons["orlune-low"], Reason::MissingEvidence);
    for id in snapshot.candidates.keys() {
        assert!(snapshot.decision(Some(id)).is_err());
    }
}

fn change(json: &str, old: &str, new: &str) -> String {
    assert!(json.contains(old), "fixture lacks {old}");
    json.replacen(old, new, 1)
}

#[test]
fn releasing_one_reserved_unit_allows_an_unpinned_selection() {
    let input = change(
        DEFERRED_INPUT,
        r#""reserved_capacity": 2"#,
        r#""reserved_capacity": 1"#,
    );
    let snapshot = Snapshot::parse(&input).unwrap();
    assert!(snapshot.parse_decision(DEFERRED_OUTPUT).is_err());
    let selected = snapshot.parse_decision(SELECTED_OUTPUT).unwrap();
    assert_eq!(selected, snapshot.decision(Some("velpin-high")).unwrap());
}

#[test]
fn explicit_choice_cannot_fall_back_to_an_eligible_candidate() {
    let input = change(
        SELECTED_INPUT,
        r#""explicit_selection": "velpin-high""#,
        r#""explicit_selection": "orlune-low""#,
    );
    let snapshot = Snapshot::parse(&input).unwrap();
    assert!(snapshot.decision(Some("velpin-high")).is_err());
    let decision = snapshot.decision(None).unwrap();
    assert_eq!(decision.outcome, Outcome::Deferred);
    assert_eq!(decision.reasons["velpin-high"], Reason::Eligible);
}

#[test]
fn a_single_failed_requirement_rules_out_the_choice() {
    for (old, new, reason) in [
        (
            r#""available": true"#,
            r#""available": false"#,
            Reason::Unavailable,
        ),
        (
            r#""effort_supported": true"#,
            r#""effort_supported": false"#,
            Reason::UnsupportedEffort,
        ),
        (
            r#""capabilities": ["read_diff"]"#,
            r#""capabilities": []"#,
            Reason::MissingCapability,
        ),
        (
            r#""source": "patch_review""#,
            r#""source": "summary""#,
            Reason::IndirectEvidence,
        ),
        ("1780315200", "1780315201", Reason::StaleEvidence),
        (
            r#""quality": 80"#,
            r#""quality": 79"#,
            Reason::BelowMinimumQuality,
        ),
    ] {
        let snapshot = Snapshot::parse(&change(SELECTED_INPUT, old, new)).unwrap();
        assert_eq!(
            snapshot.decision(None).unwrap().reasons["velpin-high"],
            reason
        );
    }
}

#[test]
fn missing_evidence_is_distinct_from_zero_quality() {
    let input = change(
        SELECTED_INPUT,
        r#""minimum_quality": 80"#,
        r#""minimum_quality": 0"#,
    );
    let input = change(&input, r#""quality": 80"#, r#""quality": 0"#);
    let snapshot = Snapshot::parse(&input).unwrap();
    let decision = snapshot.decision(Some("velpin-high")).unwrap();
    assert_eq!(decision.reasons["orlune-low"], Reason::MissingEvidence);
}

#[test]
fn rejects_invalid_bounds_ids_and_fields() {
    for (old, new) in [
        (r#""minimum_quality": 80"#, r#""minimum_quality": 101"#),
        (r#""quality": 80"#, r#""quality": 101"#),
        ("1780142400", "1780315201"),
        ("172800", "-1"),
        (r#""reserved_capacity": 2"#, r#""reserved_capacity": 4"#),
        ("orlune-low", "velpin-high"),
        ("velpin-high", "unknown-id"),
        (r#""high""#, r#""unbounded""#),
        (
            r#""state": "missing""#,
            r#""state": "missing", "quality": 0"#,
        ),
        (r#""evidence""#, r#""other""#),
        (r#""read_diff""#, r#""read_diff", "read_diff""#),
    ] {
        assert!(
            Snapshot::parse(&change(SELECTED_INPUT, old, new)).is_err(),
            "{new}"
        );
    }
}

#[test]
fn rejects_unknown_versions_on_both_sides() {
    let snapshot = Snapshot::parse(SELECTED_INPUT).unwrap();
    for key in ["schema_version", "policy_version", "evidence_version"] {
        let old = format!(r#""{key}": 1"#);
        let new = format!(r#""{key}": 2"#);
        assert!(Snapshot::parse(&change(SELECTED_INPUT, &old, &new)).is_err());
        assert!(
            snapshot
                .parse_decision(&change(SELECTED_OUTPUT, &old, &new))
                .is_err()
        );
    }
}

#[test]
fn rejects_inconsistent_outcomes_and_reasons() {
    let snapshot = Snapshot::parse(SELECTED_INPUT).unwrap();
    for (old, new) in [
        ("velpin-high", "unknown-id"),
        (r#""velpin""#, r#""orlune""#),
        (r#""high""#, r#""low""#),
        ("missing_evidence", "eligible"),
        (r#""velpin-high": "selected","#, ""),
        (r#""reasons": {"#, r#""reasons": {"extra": "eligible","#),
    ] {
        assert!(
            snapshot
                .parse_decision(&change(SELECTED_OUTPUT, old, new))
                .is_err(),
            "{new}"
        );
    }
    let deferred = Snapshot::parse(DEFERRED_INPUT).unwrap();
    let contradictory = change(
        DEFERRED_OUTPUT,
        r#""deferred""#,
        r#""deferred", "selected": {}"#,
    );
    assert!(deferred.parse_decision(&contradictory).is_err());
}

#[test]
fn reads_json_tokens_and_rejects_malformed_documents() {
    let escaped = change(SELECTED_INPUT, "velpin-high", r"velpin\u002dhigh");
    assert_eq!(Snapshot::parse(&escaped), Snapshot::parse(SELECTED_INPUT));
    for value in [
        "01",
        "1.0",
        "1e0",
        "18446744073709551616",
        "null",
        "true",
        "",
    ] {
        assert!(Snapshot::parse(&change(SELECTED_INPUT, "172800", value)).is_err());
    }
    for bad in [
        format!("{SELECTED_INPUT} false"),
        change(SELECTED_INPUT, "{", r#"{"\u0074imestamp": 0,"#),
        change(SELECTED_INPUT, "velpin-high", r"velpin\u002xhigh"),
        change(SELECTED_INPUT, r#""read_diff"]"#, r#""read_diff",]"#),
        change(SELECTED_INPUT, "172800", &"[".repeat(10000)),
    ] {
        assert!(Snapshot::parse(&bad).is_err());
    }
}
