use crate::{
    Availability, Blocker, Candidate, ChoiceKey, ChoiceStatus, Deferral, EvidenceBasis,
    EvidenceScore, Exclusion, Measurement, Metric, POLICY_VERSION, Pin, Policy, PoolStatus,
    RankedChoice, Ranking, RankingInput, Retry, Score, TaskClass, capacity,
};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fmt,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InvalidInput {
    pub duplicate: ChoiceKey,
}

impl fmt::Display for InvalidInput {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ChoiceKey {
            provider,
            model,
            effort,
        } = &self.duplicate;
        write!(out, "duplicate candidate {provider}/{model}/{effort}")
    }
}

impl std::error::Error for InvalidInput {}

impl Ranking {
    /// The first eligible row, if one exists.
    pub fn selected(&self) -> Option<&RankedChoice> {
        self.choices
            .first()
            .filter(|choice| matches!(choice.status, ChoiceStatus::Eligible { .. }))
    }
}

/// Rank the inventory at the supplied time. Claim capacity against the selected
/// pool in the reservation system before dispatch.
pub fn rank(input: &RankingInput) -> Result<Ranking, InvalidInput> {
    let mut inventory = BTreeSet::new();
    for candidate in &input.candidates {
        if !inventory.insert(&candidate.key) {
            return Err(InvalidInput {
                duplicate: candidate.key.clone(),
            });
        }
    }

    let mut pool_scores = BTreeMap::new();
    let mut choices = Vec::with_capacity(input.candidates.len());
    for candidate in &input.candidates {
        let pools = candidate
            .pools
            .iter()
            .map(|(id, availability)| {
                let status = match availability {
                    Availability::Available => pool_scores
                        .entry(id)
                        .or_insert_with(|| {
                            capacity::assess(
                                input.pools.get(id),
                                input.now,
                                input.max_capacity_age_seconds,
                            )
                        })
                        .clone(),
                    Availability::Unavailable { retry_at } => PoolStatus::Excluded {
                        blockers: vec![Blocker {
                            reason: Exclusion::Unavailable,
                            retry: Retry::AvailabilityRefresh {
                                not_before: *retry_at,
                            },
                        }],
                    },
                    Availability::Unknown => PoolStatus::Excluded {
                        blockers: vec![Blocker {
                            reason: Exclusion::AvailabilityUnknown,
                            retry: Retry::AvailabilityRefresh { not_before: None },
                        }],
                    },
                };
                (id.clone(), status)
            })
            .collect();
        choices.push(rank_choice(input, candidate, pools));
    }

    choices.sort_by(|left, right| order(left).cmp(&order(right)));
    let deferral = if choices
        .first()
        .is_some_and(|choice| matches!(choice.status, ChoiceStatus::Eligible { .. }))
    {
        None
    } else if choices.is_empty() {
        Some(Deferral::EmptyInventory)
    } else if !input
        .candidates
        .iter()
        .any(|c| matches_pin(&input.task.pin, &c.key))
    {
        Some(Deferral::PinNotFound)
    } else {
        Some(Deferral::NoEligibleChoice)
    };
    Ok(Ranking {
        policy_version: POLICY_VERSION,
        choices,
        deferral,
    })
}

fn matches_pin(pin: &Pin, key: &ChoiceKey) -> bool {
    pin.provider
        .as_ref()
        .is_none_or(|value| value == &key.provider)
        && pin.model.as_ref().is_none_or(|value| value == &key.model)
        && pin.effort.as_ref().is_none_or(|value| value == &key.effort)
}

fn rank_choice(
    input: &RankingInput,
    candidate: &Candidate,
    pools: BTreeMap<String, PoolStatus>,
) -> RankedChoice {
    let mut blockers = Vec::new();
    if !matches_pin(&input.task.pin, &candidate.key) {
        blockers.push(Blocker {
            reason: Exclusion::PinMismatch,
            retry: Retry::RequestChange,
        });
    }
    if let Policy::Denied { rule } = &candidate.policy {
        blockers.push(Blocker {
            reason: Exclusion::PolicyDenied { rule: rule.clone() },
            retry: Retry::PolicyChange,
        });
    }
    let capabilities: BTreeSet<_> = input
        .task
        .required_capabilities
        .difference(&candidate.capabilities)
        .cloned()
        .collect();
    if !capabilities.is_empty() {
        blockers.push(Blocker {
            reason: Exclusion::MissingCapabilities { capabilities },
            retry: Retry::InventoryChange,
        });
    }
    if pools.is_empty() {
        blockers.push(Blocker {
            reason: Exclusion::NoApplicablePool,
            retry: Retry::InventoryChange,
        });
    }

    let status = if blockers.is_empty() {
        let pool = pools
            .iter()
            .filter_map(|(id, status)| match status {
                PoolStatus::Eligible { capacity } => {
                    Some((Reverse(capacity.pacing), Reverse(capacity.free_slots), id))
                }
                PoolStatus::Excluded { .. } => None,
            })
            .min();
        match pool {
            Some((Reverse(pacing), _, id)) => ChoiceStatus::Eligible {
                pool: id.clone(),
                score: Box::new(score(input, candidate, pacing)),
            },
            None => ChoiceStatus::NoEligiblePool,
        }
    } else {
        ChoiceStatus::Excluded { blockers }
    };
    RankedChoice {
        key: candidate.key.clone(),
        effort_order: candidate.effort_order,
        pools,
        status,
    }
}

fn order(choice: &RankedChoice) -> (bool, Reverse<u16>, u16, Reverse<u64>, &ChoiceKey) {
    match &choice.status {
        ChoiceStatus::Eligible { pool, score } => {
            let PoolStatus::Eligible { capacity } = &choice.pools[pool] else {
                unreachable!("rank_choice selects an eligible pool");
            };
            (
                false,
                Reverse(score.total_bps),
                choice.effort_order,
                Reverse(capacity.free_slots),
                &choice.key,
            )
        }
        _ => (true, Reverse(0), 0, Reverse(0), &choice.key),
    }
}

const NEUTRAL: f64 = 0.5;
type Rule = (Metric, Scale, bool);

#[derive(Clone, Copy)]
enum Scale {
    Index,
    Lower(f64),
    Higher(f64),
}

fn score(input: &RankingInput, candidate: &Candidate, pacing: u16) -> Score {
    use Metric::*;
    use Scale::*;

    let class = input.task.class;
    let quick = matches!(class, TaskClass::Quick | TaskClass::Triage);
    let focus = match class {
        TaskClass::Review => TaskClass::Engineering,
        TaskClass::Quick | TaskClass::Triage => TaskClass::General,
        other => other,
    };
    let adjacent = match focus {
        TaskClass::Coding => Some(TaskClass::Engineering),
        TaskClass::Agentic => Some(TaskClass::Operations),
        _ => None,
    };
    let mut quality_rules = vec![(QualityIndex { class: focus }, Index, true)];
    if let Some(class) = adjacent {
        quality_rules.push((QualityIndex { class }, Index, false));
    }
    if !matches!(focus, TaskClass::General | TaskClass::CodingAgent) {
        quality_rules.push((
            QualityIndex {
                class: TaskClass::General,
            },
            Index,
            false,
        ));
    }
    let quality = evidence(input, &candidate.evidence, &quality_rules);
    let (cost, latency) = if focus == TaskClass::CodingAgent {
        (
            evidence(
                input,
                &candidate.evidence,
                &[(CodingAgentCostUsd, Lower(5.0), true)],
            ),
            evidence(
                input,
                &candidate.evidence,
                &[(CodingAgentTaskSeconds, Lower(30.0), true)],
            ),
        )
    } else {
        (
            evidence(
                input,
                &candidate.evidence,
                &[
                    (BenchmarkCostUsd, Lower(5.0), true),
                    (BlendedPriceUsdPerMillion, Lower(10.0), false),
                ],
            ),
            evidence(
                input,
                &candidate.evidence,
                &[
                    (TaskSeconds, Lower(30.0), true),
                    (FirstAnswerTokenSeconds, Lower(10.0), quick),
                    (FirstTokenSeconds, Lower(2.0), false),
                    (OutputTokensPerSecond, Higher(50.0), false),
                ],
            ),
        )
    };
    let weights = if quick {
        [30, 23, 30, 17]
    } else {
        [60, 12, 10, 18]
    };
    let utilities = [
        quality.utility_bps,
        cost.utility_bps,
        latency.utility_bps,
        pacing,
    ];
    let weighted: u32 = weights
        .into_iter()
        .zip(utilities)
        .map(|(weight, utility)| weight * u32::from(utility))
        .sum();
    Score {
        total_bps: ((weighted + 50) / 100) as u16,
        quality,
        cost,
        latency,
        pacing,
    }
}

fn evidence(input: &RankingInput, measurements: &[Measurement], rules: &[Rule]) -> EvidenceScore {
    for &(metric, scale, direct) in rules {
        let measurement = measurements
            .iter()
            .filter(|m| {
                m.metric == metric
                    && m.value.is_finite()
                    && m.value >= 0.0
                    && input
                        .now
                        .checked_sub(m.observed_at)
                        .is_some_and(|age| age <= input.max_evidence_age_seconds)
            })
            .min_by(|a, b| {
                b.observed_at
                    .cmp(&a.observed_at)
                    .then_with(|| a.provenance.cmp(&b.provenance))
                    .then_with(|| a.value.total_cmp(&b.value))
            });
        if let Some(m) = measurement {
            let utility = match scale {
                Scale::Index => m.value.min(100.0) / 100.0,
                Scale::Lower(midpoint) => 1.0 / (1.0 + m.value / midpoint),
                Scale::Higher(midpoint) => m.value / (m.value + midpoint),
            };
            let utility = if direct {
                utility
            } else {
                (utility + NEUTRAL) / 2.0
            };
            return EvidenceScore {
                utility_bps: (utility * 10_000.0).round() as u16,
                measurement: Some(m.clone()),
                basis: if direct {
                    EvidenceBasis::Direct
                } else {
                    EvidenceBasis::Proxy
                },
            };
        }
    }
    EvidenceScore {
        utility_bps: 5_000,
        measurement: None,
        basis: EvidenceBasis::NoUsableMeasurement,
    }
}
