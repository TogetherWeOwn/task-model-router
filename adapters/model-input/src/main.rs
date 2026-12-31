use std::{io, process::ExitCode};
use task_model_router::{
    contract::{Effort, Outcome, Snapshot},
    selection,
};

// These adapters expose their parsers only inside their binaries. Include the
// original modules so this executable needs no sibling processes at runtime.
#[allow(dead_code)]
mod baseline {
    include!("../../baseline/src/main.rs");

    pub use json::{Value as Json, parse};

    pub fn score(raw: &str) -> Result<Value> {
        adapt(parse(raw)?)
    }

    pub struct Report<'a> {
        pub model: &'a str,
        pub effort: &'a str,
        pub timestamp: u64,
        pub observation: Option<(&'a str, u8, u64)>,
    }

    pub fn for_task<'a>(value: &'a Value, class: &str) -> Result<Report<'a>> {
        let report = object(value)?;
        let evidence = object(field(report, "evidence")?)?;
        let observation = match evidence.get(class) {
            None => None,
            Some(entry) => {
                let item = object(entry)?;
                if string(item, "state")? == "missing" {
                    None
                } else {
                    let Value::Number(quality) = field(item, "quality")? else {
                        return Err("expected numeric quality".into());
                    };
                    Some((
                        string(item, "source")?,
                        quality.parse().map_err(|_| "invalid quality")?,
                        seconds(field(item, "observed_at")?)?,
                    ))
                }
            }
        };
        Ok(Report {
            model: string(report, "model")?,
            effort: string(report, "effort")?,
            timestamp: seconds(field(report, "timestamp")?)?,
            observation,
        })
    }
}

use baseline::Json;
type Result<T> = std::result::Result<T, String>;

fn number(value: impl ToString) -> Json {
    Json::Number(value.to_string())
}

#[allow(dead_code)]
mod windows {
    include!("../../pacing/src/main.rs");
    use super::{Json, number};

    fn status(pace: Pace) -> Json {
        match pace {
            Pace::Active {
                target_bps,
                delta_bps,
            } => Json::Object(
                [
                    ("state".into(), Json::String("active".into())),
                    ("target_bps".into(), number(target_bps)),
                    ("delta_bps".into(), number(delta_bps)),
                ]
                .into(),
            ),
            _ => Json::Object([("state".into(), Json::String(signal(pace)))].into()),
        }
    }

    pub fn evaluate(line: &str, now: u64) -> super::Result<(&str, Json)> {
        let (age, row) = super::split(line);
        let sample = parse(row).ok_or("invalid pace observation")?;
        let pace = sample.pace(now, age.parse().map_err(|_| "invalid pace age")?);
        Ok((
            super::split(row).0,
            Json::Object(
                [
                    ("weekly".into(), status(pace.weekly)),
                    (
                        "five_hour".into(),
                        pace.five_hour.map_or(Json::Null, status),
                    ),
                    (
                        "limiting_delta_bps".into(),
                        pace.limiting_delta_bps().map_or(Json::Null, number),
                    ),
                ]
                .into(),
            ),
        ))
    }
}

// Split only the row prefix. Preserve whitespace and numeric spelling in JSON.
fn split(line: &str) -> (&str, &str) {
    let line = line.trim_ascii_start();
    line.split_once(|c: char| c.is_ascii_whitespace())
        .unwrap_or((line, ""))
}

#[allow(dead_code)]
mod snapshot {
    include!("../../snapshot/src/main.rs");
    use super::{Json, baseline, split, windows};

    pub fn build(input: &str) -> super::Result<Json> {
        let mut reports = BTreeMap::new();
        let mut samples = Vec::new();
        let mut rows = Rows::default();
        for line in input.lines() {
            match split(line) {
                ("baseline", rest) => {
                    let (id, raw) = split(rest);
                    if reports
                        .insert(id.to_owned(), baseline::score(raw)?)
                        .is_some()
                    {
                        return Err(format!("duplicate baseline for {id}"));
                    }
                }
                ("pace", rest) => samples.push(rest),
                ("observation", _) => return Err("supply baseline records for observations".into()),
                _ => rows.add(line)?,
            }
        }

        let (now, task) = rows.task.as_ref().ok_or("missing task")?;
        for (id, value) in &reports {
            let item = rows
                .candidates
                .get(id.as_str())
                .ok_or_else(|| format!("unknown candidate {id}"))?;
            let report = baseline::for_task(value, &task.class)?;
            if report.timestamp != *now || Pair::parse(report.model, report.effort)? != item.pair {
                return Err(format!("baseline identity or timestamp mismatch for {id}"));
            }
            if let Some((source, quality, observed_at)) = report.observation {
                rows.observations.insert(
                    id,
                    Observation {
                        pair: item.pair,
                        source,
                        quality,
                        observed_at,
                    },
                );
            }
        }

        let mut pacing = BTreeMap::new();
        for sample in samples {
            let (bucket, pace) = windows::evaluate(sample, *now)?;
            if !rows.capacities.contains_key(bucket) {
                return Err(format!("missing capacity for {bucket}"));
            }
            if pacing.insert(bucket.to_owned(), pace).is_some() {
                return Err(format!("duplicate pace for {bucket}"));
            }
        }
        let buckets = rows
            .candidates
            .iter()
            .map(|(id, item)| (id.to_string(), Json::String(item.bucket.into())))
            .collect();
        let snapshot = rows.assemble()?;
        let decision = super::decide(&Snapshot::parse(&snapshot)?);
        Ok(Json::Object(
            [
                ("snapshot".into(), baseline::parse(&snapshot)?),
                ("decision".into(), decision),
                ("reports".into(), Json::Object(reports)),
                ("candidate_buckets".into(), Json::Object(buckets)),
                ("pacing".into(), Json::Object(pacing)),
            ]
            .into(),
        ))
    }
}

fn decide(snapshot: &Snapshot) -> Json {
    let decision = selection::select(snapshot);
    let versions = decision.versions;
    let reasons = decision
        .reasons
        .into_iter()
        .map(|(id, reason)| (id, Json::String(reason.as_str().into())))
        .collect();
    let mut fields = std::collections::BTreeMap::from([
        ("schema_version".into(), number(versions.schema_version)),
        ("policy_version".into(), number(versions.policy_version)),
        ("evidence_version".into(), number(versions.evidence_version)),
        ("reasons".into(), Json::Object(reasons)),
    ]);
    let status = match decision.outcome {
        Outcome::Deferred => "deferred",
        Outcome::Selected { id, model, effort } => {
            let effort = match effort {
                Effort::Low => "low",
                Effort::Medium => "medium",
                Effort::High => "high",
            };
            fields.insert(
                "selected".into(),
                Json::Object(
                    [
                        ("id".into(), Json::String(id)),
                        ("model".into(), Json::String(model)),
                        ("effort".into(), Json::String(effort.into())),
                    ]
                    .into(),
                ),
            );
            "selected"
        }
    };
    fields.insert("status".into(), Json::String(status.into()));
    Json::Object(fields)
}

// Match src/contract.rs: the root is at zero and only child values add depth.
fn check_depth(value: &Json, depth: u8) -> Result<()> {
    if depth > 32 {
        return Err("envelope exceeds JSON depth limit of 32".into());
    }
    let check_child = |child| check_depth(child, depth + 1);
    match value {
        Json::Object(fields) => fields.values().try_for_each(check_child),
        Json::Array(items) => items.iter().try_for_each(check_child),
        _ => Ok(()),
    }
}

fn encode(envelope: Json) -> Result<String> {
    const MAX_BYTES: usize = 1024 * 1024;
    check_depth(&envelope, 0)?;
    let output = format!("{envelope}\n");
    if output.len() > MAX_BYTES {
        return Err(format!("envelope exceeds {MAX_BYTES} bytes"));
    }
    Ok(output)
}

fn main() -> ExitCode {
    let input = io::read_to_string(io::stdin()).map_err(|e| e.to_string());
    match input
        .and_then(|rows| snapshot::build(&rows))
        .and_then(encode)
    {
        Ok(output) => {
            print!("{output}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("model-input: {error}");
            ExitCode::FAILURE
        }
    }
}
