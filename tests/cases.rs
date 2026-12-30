use std::{fs, path::Path};
use task_model_router::contract::{Outcome, Snapshot};

#[test]
fn casebook_decisions_match_contract() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("cases");
    for number in 1..=9 {
        for row in ['a', 'b'] {
            let case = format!("{number:02}{row}");
            let read = |kind: &str| {
                fs::read_to_string(root.join(format!("{case}.{kind}.json")))
                    .unwrap_or_else(|err| panic!("{case} {kind}: {err}"))
            };
            let snapshot =
                Snapshot::parse(&read("input")).unwrap_or_else(|err| panic!("{case}: {err:?}"));
            let expected = snapshot
                .parse_decision(&read("output"))
                .unwrap_or_else(|err| panic!("{case}: {err:?}"));
            let choice = match &expected.outcome {
                Outcome::Selected { id, .. } => Some(id.as_str()),
                Outcome::Deferred => None,
            };
            assert_eq!(snapshot.decision(choice).unwrap(), expected, "{case}");
        }
    }
}
