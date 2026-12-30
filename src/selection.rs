use std::{cmp::Reverse, collections::BTreeMap};

use crate::contract::{Decision, Evidence, Reason, Snapshot};

/// Choose a model and effort from a validated version 1 snapshot.
///
/// An explicit choice must qualify or the assignment is deferred. Otherwise,
/// maximize direct task quality, then unreserved units. Break ties by lower
/// effort, then lexicographically smallest candidate ID.
pub fn select(snapshot: &Snapshot) -> Decision {
    let choice = snapshot
        .candidates
        .iter()
        .filter_map(|(id, candidate)| {
            if snapshot
                .explicit_selection
                .as_ref()
                .is_some_and(|pin| pin != id)
                || candidate.eligibility(&snapshot.task) != Reason::Eligible
            {
                return None;
            }
            let Evidence::Observed { quality, .. } = candidate.evidence else {
                return None;
            };
            let free = candidate.remaining_capacity - candidate.reserved_capacity;
            Some((
                Reverse(quality),
                Reverse(free),
                candidate.effort,
                id.as_str(),
            ))
        })
        .min()
        .map(|(_, _, _, id)| id);

    snapshot
        .decision(choice)
        .expect("selection and validation use the same eligibility and pin rules")
}

/// Return the decision and the evidence consulted for each candidate's reason.
/// Compatibility failures precede the evidence check. A missing observation
/// appears as Evidence::Missing, distinct from an observed score of zero.
pub fn select_with_evidence(snapshot: &Snapshot) -> (Decision, BTreeMap<&str, &Evidence>) {
    let decision = select(snapshot);
    let evidence = snapshot
        .candidates
        .iter()
        .filter(|(id, _)| {
            !matches!(
                decision.reasons[*id],
                Reason::Unavailable | Reason::UnsupportedEffort | Reason::MissingCapability
            )
        })
        .map(|(id, candidate)| (id.as_str(), &candidate.evidence))
        .collect();
    (decision, evidence)
}
