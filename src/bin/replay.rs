use std::fs;
use std::io::{self, BufRead};
use std::process::ExitCode;

use task_model_router::contract::{Outcome, Snapshot};
use task_model_router::selection::select;

#[derive(Default)]
struct Totals {
    deferrals: usize,
    disagreements: usize,
    missing_outcomes: usize,
    invalid_inputs: usize,
}

fn choice(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Deferred => "deferred".into(),
        Outcome::Selected { id, model, effort } => format!("{id:?} ({model:?}, {effort:?})"),
    }
}

fn read(path: &str) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{path:?}: {error}"))
}

fn replay(line: usize, row: &str, totals: &mut Totals) -> Result<(), String> {
    let fields: Vec<_> = row.split('\t').collect();
    let (input, output, actual) = match fields.as_slice() {
        [input, output] => (input, output, None),
        [input, output, result @ ("success" | "failure")] => (input, output, Some(*result)),
        _ => return Err("expected snapshot<TAB>baseline[<TAB>success|failure]".into()),
    };
    let snapshot = Snapshot::parse(&read(input)?).map_err(|e| format!("{input:?}: {e}"))?;
    let baseline = snapshot
        .parse_decision(&read(output)?)
        .map_err(|e| format!("{output:?}: {e}"))?;
    if actual.is_some() && baseline.outcome == Outcome::Deferred {
        return Err("a deferred baseline cannot have an actual outcome".into());
    }

    let proposed = select(&snapshot);
    let disagreement = baseline.outcome != proposed.outcome;
    totals.deferrals += usize::from(proposed.outcome == Outcome::Deferred);
    totals.disagreements += usize::from(disagreement);
    totals.missing_outcomes += usize::from(actual.is_none());

    println!(
        "line={line} snapshot={input:?} evidence_version={} disagreement={disagreement}",
        snapshot.versions.evidence_version
    );
    println!(
        "  baseline={} actual={}",
        choice(&baseline.outcome),
        actual.unwrap_or("missing")
    );
    println!("  proposed={}", choice(&proposed.outcome));
    for (id, reason) in proposed.reasons {
        println!("  {id:?}={}", reason.as_str());
    }
    Ok(())
}

fn main() -> io::Result<ExitCode> {
    let mut totals = Totals::default();
    for (index, bytes) in io::stdin().lock().split(b'\n').enumerate() {
        let line = index + 1;
        let bytes = bytes?;
        let result = std::str::from_utf8(&bytes)
            .map_err(|e| e.to_string())
            .and_then(|row| replay(line, row.trim_end_matches('\r'), &mut totals));
        if let Err(error) = result {
            totals.invalid_inputs += 1;
            println!("line={line} invalid={error:?}");
        }
    }
    println!(
        "deferrals={} disagreements={} missing_outcomes={} invalid_inputs={}",
        totals.deferrals, totals.disagreements, totals.missing_outcomes, totals.invalid_inputs
    );
    Ok(if totals.invalid_inputs == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
