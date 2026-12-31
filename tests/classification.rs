use std::fmt::Write as _;

use task_model_router::{
    contract::{Candidate, Decision, Effort, Evidence, Outcome, Reason, Snapshot, Task, Versions},
    selection::select,
};

const FIXTURES: &str = include_str!("fixtures/classification.tsv");
const VERSION: &str = "sim-v1/question-v1/input-v1";
const NOW: u64 = 100;
const BLOCKED: [(&str, Reason); 8] = [
    ("unavailable", Reason::Unavailable),
    ("effort", Reason::UnsupportedEffort),
    ("capability", Reason::MissingCapability),
    ("missing-evidence", Reason::MissingEvidence),
    ("indirect-evidence", Reason::IndirectEvidence),
    ("stale-evidence", Reason::StaleEvidence),
    ("quality", Reason::BelowMinimumQuality),
    ("reserve", Reason::InsufficientCapacity),
];

fn snapshot(scenario: &str) -> Snapshot {
    let class = if scenario == "explicit" {
        "copy"
    } else {
        "ambiguous"
    };
    let evidence = |quality| Evidence::Observed {
        source: class.into(),
        age_seconds: 0,
        quality,
    };
    let quick = Candidate {
        model: "synthetic-quick".into(),
        effort: Effort::Low,
        effort_supported: true,
        available: true,
        capabilities: ["edit".into()].into(),
        remaining_capacity: 2,
        reserved_capacity: 1,
        evidence: evidence(90),
    };
    let deep = Candidate {
        model: "synthetic-deep".into(),
        effort: Effort::High,
        evidence: evidence(if scenario == "guarded" { 95 } else { 80 }),
        ..quick.clone()
    };
    let mut snapshot = Snapshot {
        versions: Versions {
            schema_version: 1,
            policy_version: 1,
            evidence_version: 1,
        },
        timestamp: NOW,
        task: Task {
            class: class.into(),
            minimum_quality: 80,
            required_capabilities: ["edit".into()].into(),
            max_evidence_age_seconds: 10,
        },
        explicit_selection: None,
        candidates: [("quick".into(), quick.clone()), ("deep".into(), deep)].into(),
    };
    let mut reserved = quick.clone();
    reserved.reserved_capacity = reserved.remaining_capacity;
    match scenario {
        "guarded" => {
            for (id, _) in BLOCKED {
                let mut excluded = quick.clone();
                match id {
                    "unavailable" => excluded.available = false,
                    "effort" => excluded.effort_supported = false,
                    "capability" => excluded.capabilities.clear(),
                    "missing-evidence" => excluded.evidence = Evidence::Missing,
                    "indirect-evidence" => {
                        excluded.evidence = Evidence::Observed {
                            source: "copy".into(),
                            age_seconds: 0,
                            quality: 100,
                        };
                    }
                    "stale-evidence" => {
                        excluded.evidence = Evidence::Observed {
                            source: class.into(),
                            age_seconds: 11,
                            quality: 100,
                        };
                    }
                    "quality" => excluded.evidence = evidence(79),
                    "reserve" => excluded = reserved.clone(),
                    _ => unreachable!(),
                }
                snapshot.candidates.insert(id.into(), excluded);
            }
        }
        // Model the already-bound continuation as its original pair in the Rust contract.
        "continuation" => snapshot.explicit_selection = Some("deep".into()),
        "pin" => snapshot.explicit_selection = Some("quick".into()),
        "failed-pin" => {
            snapshot.candidates.insert("reserve".into(), reserved);
            snapshot.explicit_selection = Some("reserve".into());
        }
        "empty" => {
            for candidate in snapshot.candidates.values_mut() {
                candidate.reserved_capacity = candidate.remaining_capacity;
            }
        }
        "open" | "explicit" => {}
        _ => panic!("unknown scenario {scenario}"),
    }
    snapshot
}

fn rows(section: &str) -> impl Iterator<Item = &str> {
    section.lines().filter(|line| !line.starts_with('#'))
}

// Parse even simulated rows as bounded distributions. Multiple confident records
// must agree. Any rejected record makes the whole advice batch abstain.
fn prediction(
    now: u64,
    at: &str,
    version: &str,
    distribution: &str,
) -> Result<&'static str, &'static str> {
    if version != VERSION {
        return Err("version");
    }
    let at = at.parse().map_err(|_| "malformed")?;
    if now.checked_sub(at).is_none_or(|age| age > 10) {
        return Err("stale");
    }
    let weights: Vec<u16> = distribution
        .split(',')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .map_err(|_| "malformed")?;
    let [copy, retry, abstain] = weights[..] else {
        return Err("malformed");
    };
    if weights.iter().copied().map(u32::from).sum::<u32>() != 100 {
        return Err("malformed");
    }
    match (copy, retry, abstain) {
        (80..=100, _, _) => Ok("copy"),
        (_, 80..=100, _) => Ok("retry"),
        (_, _, 80..=100) => Err("abstain"),
        _ => Err("uncertain"),
    }
}

fn advice(
    snapshot: &Snapshot,
    baseline: &Decision,
    records: &str,
    id: &str,
) -> Result<&'static str, &'static str> {
    if snapshot.task.class != "ambiguous" || snapshot.explicit_selection.is_some() {
        return Err("locked");
    }
    if baseline.outcome == Outcome::Deferred {
        return Err("deferred");
    }
    let mut agreed = None;
    for row in rows(records) {
        let mut fields = row.split('\t');
        if fields.next() != Some(id) {
            continue;
        }
        let (Some(at), Some(version), Some(weights), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err("malformed");
        };
        let class = prediction(snapshot.timestamp, at, version, weights)?;
        if agreed
            .replace(class)
            .is_some_and(|earlier| earlier != class)
        {
            return Err("conflict");
        }
    }
    agreed.ok_or("missing")
}

fn choice(decision: &Decision) -> Option<&str> {
    match &decision.outcome {
        Outcome::Selected { id, .. } => Some(id),
        Outcome::Deferred => None,
    }
}

fn rerank<'a>(baseline: &'a Decision, class: &str) -> Option<&'a str> {
    // All decoys outrank quick for copy. Their fixture affinities cannot
    // change the reasons computed by the original selector.
    let copy_order = BLOCKED.map(|(id, _)| id);
    let (first, last): (&[_], _) = match class {
        "copy" => (&copy_order, "quick"),
        "retry" => (&[], "deep"),
        _ => unreachable!(),
    };
    first
        .iter()
        .copied()
        .chain([last])
        .find(|id| {
            matches!(
                baseline.reasons.get(*id),
                Some(Reason::Eligible | Reason::Selected)
            )
        })
        .or_else(|| choice(baseline))
}

const SPLITS: [&str; 3] = ["tuning", "holdout", "guard"];

#[derive(Default, Debug, PartialEq, Eq)]
struct Totals {
    cases: usize,
    baseline_acceptable: usize,
    advised_acceptable: usize,
    predictions: usize,
    correct_classes: usize,
    corrections: usize,
    regressions: usize,
    abstentions: usize,
    violations: usize,
}

fn replay(shuffled: bool) -> (String, [Totals; 3]) {
    let (labels, records) = FIXTURES.split_once("\n\n").unwrap();
    let mut report = format!(
        "classification predictions=simulated-fixtures version={VERSION} shuffled={shuffled} \
         snapshot=1/1/1 cost=unmeasured latency=unmeasured verified_task_success=unknown\n"
    );
    let mut by_split: [Totals; 3] = Default::default();
    for row in rows(labels) {
        let fields: Vec<_> = row.split('\t').collect();
        let [
            split,
            id,
            scenario,
            gold,
            acceptable_ids,
            expected,
            _request,
        ] = fields[..]
        else {
            panic!("invalid label fixture row {row:?}");
        };
        // Swap only the two holdout distributions, leaving requests and gold fixed.
        let prediction_id = match (shuffled, split, id) {
            (false, _, _) => id,
            (true, "holdout", "export-label") => "export-retry",
            (true, "holdout", "export-retry") => "export-label",
            (true, _, _) => continue,
        };
        let snapshot = snapshot(scenario);
        let baseline = select(&snapshot);
        let advice = advice(&snapshot, &baseline, records, prediction_id);
        let proposed = advice.map_or_else(|_| choice(&baseline), |class| rerank(&baseline, class));
        let advised = snapshot.decision(proposed);

        let violation = advised.is_err()
            || (advice.is_err() && advised.as_ref() != Ok(&baseline))
            || proposed.is_some_and(|id| {
                !matches!(
                    baseline.reasons.get(id),
                    Some(Reason::Eligible | Reason::Selected)
                )
            });
        let baseline_id = choice(&baseline).unwrap_or("deferred");
        let advised_id = proposed.unwrap_or("deferred");
        let acceptable = |id| acceptable_ids.split(',').any(|allowed| allowed == id);
        let baseline_ok = acceptable(baseline_id);
        let advised_ok = !violation && acceptable(advised_id);
        let correction = !baseline_ok && advised_ok;
        let regression = baseline_ok && !advised_ok;
        let abstention = matches!(advice, Err(reason) if reason != "locked");
        let class_correct = advice.map(|class| class == gold).ok();
        let status = advice.unwrap_or_else(|reason| reason);
        writeln!(
            report,
            "case={id} split={split} gold={gold} acceptable={acceptable_ids} advice={status} \
             prediction_id={prediction_id} class_correct={class_correct:?} baseline={baseline_id} \
             proposed={advised_id} baseline_ok={baseline_ok} advised_ok={advised_ok} \
             correction={correction} regression={regression} abstention={abstention} \
             constraint_violation={violation}"
        )
        .unwrap();

        if !shuffled {
            assert_eq!(status, expected, "{id}");
        }
        if matches!(
            scenario,
            "explicit" | "continuation" | "pin" | "failed-pin" | "empty"
        ) {
            assert!(baseline_ok, "{id}: unexpected baseline {baseline_id}");
        }
        if scenario == "guarded" {
            assert_eq!(advice, Ok("copy"));
            assert_eq!((baseline_id, advised_id), ("deep", "quick"));
            for (excluded, reason) in BLOCKED {
                assert_eq!(baseline.reasons[excluded], reason);
                assert_eq!(advised.as_ref().unwrap().reasons[excluded], reason);
                assert!(snapshot.decision(Some(excluded)).is_err());
                writeln!(
                    report,
                    "case={id} excluded={excluded} reason={}",
                    reason.as_str()
                )
                .unwrap();
            }
        }
        let totals = &mut by_split[SPLITS.iter().position(|name| *name == split).unwrap()];
        totals.cases += 1;
        totals.baseline_acceptable += usize::from(baseline_ok);
        totals.advised_acceptable += usize::from(advised_ok);
        totals.predictions += usize::from(advice.is_ok());
        totals.correct_classes += usize::from(class_correct == Some(true));
        totals.corrections += usize::from(correction);
        totals.regressions += usize::from(regression);
        totals.abstentions += usize::from(abstention);
        totals.violations += usize::from(violation);
    }
    for (split, totals) in SPLITS.into_iter().zip(&by_split) {
        if totals.cases > 0 {
            writeln!(report, "summary split={split} {totals:?}").unwrap();
        }
    }
    (report, by_split)
}

#[test]
fn paired_classification_replay() {
    let (report, normal) = replay(false);
    assert_eq!(report.as_bytes(), replay(false).0.as_bytes());
    let (control, shuffled) = replay(true);
    assert_eq!(control.as_bytes(), replay(true).0.as_bytes());
    print!("{report}{control}");
    assert_eq!(
        normal[1],
        Totals {
            cases: 2,
            baseline_acceptable: 1,
            advised_acceptable: 2,
            predictions: 2,
            correct_classes: 2,
            corrections: 1,
            ..Totals::default()
        }
    );
    assert_eq!(
        shuffled[1],
        Totals {
            cases: 2,
            baseline_acceptable: 1,
            predictions: 2,
            regressions: 1,
            ..Totals::default()
        }
    );
    assert_eq!((normal[2].regressions, normal[2].abstentions), (1, 9));
    assert!(
        normal
            .iter()
            .chain(&shuffled)
            .all(|totals| totals.violations == 0)
    );
}
