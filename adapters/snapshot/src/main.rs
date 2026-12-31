use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::process::ExitCode;
use std::str::FromStr;
use task_model_router::contract::{Effort, Snapshot, Task};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Pair<'a> {
    model: &'a str,
    effort: Effort,
}

impl<'a> Pair<'a> {
    fn parse(model: &'a str, effort: &str) -> Result<Self, String> {
        let effort = match effort {
            "low" => Effort::Low,
            "medium" => Effort::Medium,
            "high" => Effort::High,
            _ => return Err("invalid effort".into()),
        };
        Ok(Self { model, effort })
    }
}

struct Inventory<'a> {
    pair: Pair<'a>,
    bucket: &'a str,
    available: bool,
    effort_supported: bool,
    capabilities: BTreeSet<String>,
}

struct Observation<'a> {
    pair: Pair<'a>,
    source: &'a str,
    quality: u8,
    observed_at: u64,
}

struct Capacity {
    remaining: u64,
    reserved: u64,
}

#[derive(Default)]
struct Rows<'a> {
    task: Option<(u64, Task)>,
    explicit: Option<&'a str>,
    candidates: BTreeMap<&'a str, Inventory<'a>>,
    capacities: BTreeMap<&'a str, Capacity>,
    observations: BTreeMap<&'a str, Observation<'a>>,
}

fn parse<T: FromStr>(value: &str, field: &str) -> Result<T, String> {
    value.parse().map_err(|_| format!("invalid {field}"))
}

fn capabilities(items: &[&str]) -> Result<BTreeSet<String>, String> {
    let set = items.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
    if set.len() != items.len() {
        return Err("duplicate capability".into());
    }
    Ok(set)
}

impl<'a> Rows<'a> {
    fn add(&mut self, line: &'a str) -> Result<(), String> {
        let fields: Vec<_> = line.split_ascii_whitespace().collect();
        // Restrict every string to contract tokens before interpolating JSON.
        for field in &fields {
            if !field
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            {
                return Err("invalid token".into());
            }
        }
        match fields.as_slice() {
            [] => {}
            ["task", time, class, minimum, age, caps @ ..] => {
                if self.task.is_some() {
                    return Err("duplicate task".into());
                }
                let task = Task {
                    class: class.to_string(),
                    minimum_quality: parse(minimum, "minimum quality")?,
                    required_capabilities: capabilities(caps)?,
                    max_evidence_age_seconds: parse(age, "maximum age")?,
                };
                self.task = Some((parse(time, "timestamp")?, task));
            }
            ["explicit", id] => {
                if self.explicit.replace(id).is_some() {
                    return Err("duplicate explicit selection".into());
                }
            }
            [
                "candidate",
                id,
                model,
                effort,
                bucket,
                available,
                supported,
                caps @ ..,
            ] => {
                let item = Inventory {
                    pair: Pair::parse(model, effort)?,
                    bucket,
                    available: parse(available, "availability")?,
                    effort_supported: parse(supported, "effort support")?,
                    capabilities: capabilities(caps)?,
                };
                if self.candidates.insert(id, item).is_some() {
                    return Err(format!("duplicate candidate {id}"));
                }
            }
            ["capacity", bucket, remaining, reserved] => {
                let capacity = Capacity {
                    remaining: parse(remaining, "remaining capacity")?,
                    reserved: parse(reserved, "reserved capacity")?,
                };
                if capacity.reserved > capacity.remaining {
                    return Err(format!("reserve exceeds capacity for {bucket}"));
                }
                if self.capacities.insert(bucket, capacity).is_some() {
                    return Err(format!("duplicate bucket {bucket}"));
                }
            }
            ["observation", id, model, effort, source, quality, time] => {
                let observation = Observation {
                    pair: Pair::parse(model, effort)?,
                    source,
                    quality: parse(quality, "quality")?,
                    observed_at: parse(time, "observation time")?,
                };
                if self.observations.insert(id, observation).is_some() {
                    return Err(format!("duplicate observation for {id}"));
                }
            }
            _ => return Err("unknown row or wrong field count".into()),
        }
        Ok(())
    }

    fn assemble(mut self) -> Result<String, String> {
        let (timestamp, task) = self.task.ok_or("missing task")?;
        let mut pairs = BTreeSet::new();
        let mut candidates = Vec::new();
        for (id, item) in self.candidates {
            if !pairs.insert(item.pair) {
                return Err(format!("duplicate model and effort for {id}"));
            }
            let capacity = self
                .capacities
                .get(item.bucket)
                .ok_or_else(|| format!("missing capacity for {}", item.bucket))?;
            let evidence = match self.observations.remove(id) {
                None => r#"{"state":"missing"}"#.to_owned(),
                Some(obs) if obs.pair != item.pair => {
                    return Err(format!("observation identity mismatch for {id}"));
                }
                Some(obs) => format!(
                    r#"{{"state":"observed","source":"{}","quality":{},"observed_at":{}}}"#,
                    obs.source, obs.quality, obs.observed_at
                ),
            };
            let effort = match item.pair.effort {
                Effort::Low => "low",
                Effort::Medium => "medium",
                Effort::High => "high",
            };
            candidates.push(format!(
                r#"{{"id":"{id}","model":"{}","effort":"{effort}",
"available":{},"effort_supported":{},"capabilities":{},
"remaining_capacity":{},"reserved_capacity":{},"evidence":{evidence}}}"#,
                item.pair.model,
                item.available,
                item.effort_supported,
                array(&item.capabilities),
                capacity.remaining,
                capacity.reserved
            ));
        }
        if let Some(id) = self.observations.keys().next() {
            return Err(format!("observation for unknown candidate {id}"));
        }
        let explicit = self
            .explicit
            .map(|id| format!(r#","explicit_selection":"{id}""#))
            .unwrap_or_default();
        let json = format!(
            r#"{{"schema_version":1,"policy_version":1,"evidence_version":1,"timestamp":{timestamp},
"task":{{"class":"{}","minimum_quality":{},"max_evidence_age_seconds":{},"required_capabilities":{}}},
"candidates":[{}]{explicit}}}"#,
            task.class,
            task.minimum_quality,
            task.max_evidence_age_seconds,
            array(&task.required_capabilities),
            candidates.join(",")
        );
        Snapshot::parse(&json)?;
        Ok(json)
    }
}

fn array(tokens: &BTreeSet<String>) -> String {
    let values = tokens
        .iter()
        .map(|s| format!(r#""{s}""#))
        .collect::<Vec<_>>();
    format!("[{}]", values.join(","))
}

fn run() -> Result<String, String> {
    let input = io::read_to_string(io::stdin()).map_err(|e| e.to_string())?;
    let mut rows = Rows::default();
    for (index, line) in input.lines().enumerate() {
        rows.add(line)
            .map_err(|e| format!("line {}: {e}", index + 1))?;
    }
    rows.assemble()
}

fn main() -> ExitCode {
    match run() {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
