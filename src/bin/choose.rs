use capacity::{Bucket, Status, Window};
use reservations::{Ledger, Reservation, is_token};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::time::UNIX_EPOCH;
use task_model_router::admission::{Quotas, ledger_id};
use task_model_router::contract::{Decision, Effort, Outcome, Snapshot};
use task_model_router::selection::select;

const MAX_INPUT_BYTES: usize = 1024 * 1024;

fn effort_name(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
    }
}

fn encode(decision: &Decision) -> String {
    let versions = decision.versions;
    let mut json = format!(
        r#"{{"schema_version":{},"policy_version":{},"evidence_version":{},"#,
        versions.schema_version, versions.policy_version, versions.evidence_version
    );
    // The v1 parser restricts IDs and model names to [A-Za-z0-9_.-]+.
    match &decision.outcome {
        Outcome::Deferred => json.push_str(r#""status":"deferred","#),
        Outcome::Selected { id, model, effort } => {
            let effort = effort_name(*effort);
            write!(
                json,
                r#""status":"selected","selected":{{"id":"{id}","model":"{model}","effort":"{effort}"}},"#
            )
            .unwrap();
        }
    }
    json.push_str(r#""reasons":{"#);
    for (index, (id, reason)) in decision.reasons.iter().enumerate() {
        if index != 0 {
            json.push(',');
        }
        write!(json, r#""{id}":"{}""#, reason.as_str()).unwrap();
    }
    json.push_str("}}\n");
    json
}

type Failure = Box<dyn std::error::Error>;

#[derive(Default)]
struct Pool<'a> {
    status: Option<(bool, u64)>,
    required: Vec<&'a str>,
    windows: Vec<Window<'a>>,
}

fn reserve(
    [directory, assignment, ttl, max_age, path]: &[String; 5],
    input: &str,
) -> Result<String, Failure> {
    if assignment.len() > 255 {
        return Err("assignment ID exceeds 255 bytes".into());
    }
    if !is_token(assignment) {
        return Err("assignment ID must be a nonempty v1 token".into());
    }
    let config = std::fs::read_to_string(path)?;
    let mut models = BTreeMap::new();
    let mut gemini = Pool::default();
    let mut third_party = Pool::default();
    for line in config.lines().filter(|line| !line.trim().is_empty()) {
        let fields: Vec<_> = line.split_whitespace().collect();
        let (bucket, pool) = match fields[0] {
            "gemini" => (Bucket::Gemini, &mut gemini),
            "third-party" => (Bucket::ThirdParty, &mut third_party),
            _ => return Err("unknown pool".into()),
        };
        match &fields[1..] {
            ["model", model] => {
                if models.insert(*model, bucket).is_some() {
                    return Err("duplicate model mapping".into());
                }
            }
            ["status", available, observed, required @ ..]
                if pool.status.is_none() && !required.is_empty() =>
            {
                pool.status = Some((available.parse()?, observed.parse()?));
                pool.required.extend_from_slice(required);
            }
            ["window", name, observed, reset, limit, used, reserved] => {
                pool.windows.push(Window {
                    name,
                    observed_at: observed.parse()?,
                    reset_at: reset.parse()?,
                    limit: limit.parse()?,
                    used: used.parse()?,
                    reserved: reserved.parse()?,
                });
            }
            _ => return Err("invalid quota row".into()),
        }
    }
    let statuses: Vec<_> = [
        (Bucket::Gemini, &gemini),
        (Bucket::ThirdParty, &third_party),
    ]
    .into_iter()
    .filter_map(|(bucket, pool)| {
        let (available, observed_at) = pool.status?;
        Some(Status {
            bucket,
            available,
            observed_at,
            windows: &pool.windows,
        })
    })
    .collect();
    let quotas = Quotas {
        statuses: &statuses,
        gemini_windows: &gemini.required,
        third_party_windows: &third_party.required,
        max_age_seconds: max_age.parse()?,
    };
    let ledger = Ledger::open(directory).map_err(|e| format!("{e:?}"))?;
    let Some(admission) = quotas
        .choose_and_reserve(
            &ledger,
            assignment,
            input,
            |model| models.get(model).copied(),
            ttl.parse()?,
        )
        .map_err(|e| format!("{e:?}"))?
    else {
        return Ok("{\"status\":\"deferred\"}\n".into());
    };
    let (status, lease) = match admission.reservation {
        Reservation::Created(lease) => ("created", lease),
        Reservation::Existing(lease) => ("existing", lease),
    };
    let deadline = lease.expires_at.duration_since(UNIX_EPOCH)?;
    Ok(format!(
        r#"{{"status":"{status}","id":"{}","model":"{}","effort":"{}","pool":"{}","expires_at":{},"nanos":{}}}"#,
        admission.id,
        admission.model,
        effort_name(admission.effort),
        ledger_id(admission.bucket),
        deadline.as_secs(),
        deadline.subsec_nanos()
    ) + "\n")
}

fn main() -> Result<(), Failure> {
    let args: Vec<_> = std::env::args_os()
        .skip(1)
        .map(|s| s.into_string().map_err(|_| "invalid argument"))
        .collect::<Result<_, _>>()?;
    let reservation = match args.as_slice() {
        [] => None,
        [flag, params @ ..] if flag == "--reserve" => Some(
            params
                .try_into()
                .map_err(|_| "expected DIR ID TTL MAX_AGE QUOTAS")?,
        ),
        _ => {
            return Err(
                "usage: choose [--reserve DIR ID TTL MAX_AGE QUOTAS] < snapshot.json".into(),
            );
        }
    };
    let mut input = String::new();
    io::stdin()
        .lock()
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_string(&mut input)?;
    if input.len() > MAX_INPUT_BYTES {
        return Err(format!("snapshot exceeds {MAX_INPUT_BYTES} bytes").into());
    }

    let output = if let Some(params) = reservation {
        reserve(params, &input)?
    } else {
        let snapshot = Snapshot::parse(&input)?;
        let decision = select(&snapshot);
        let output = encode(&decision);
        if snapshot.parse_decision(&output)? != decision {
            return Err("encoded decision differs from selection".into());
        }
        output
    };
    let mut stdout = io::stdout().lock();
    stdout.write_all(output.as_bytes())?;
    stdout.flush()?;
    Ok(())
}
