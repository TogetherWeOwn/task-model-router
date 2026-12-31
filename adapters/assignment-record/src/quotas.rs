// Extend choose --reserve with candidate and effort mappings.
use super::{Request, Result};
use capacity::{Bucket, Status, Window};
use reservations::Error;
use std::collections::BTreeMap;
use task_model_router::admission::{AdmissionRequest, Quotas};
use task_model_router::contract::Effort;

#[derive(Default)]
struct Pool<'a> {
    status: Option<(bool, u64)>,
    required: Vec<&'a str>,
    windows: Vec<Window<'a>>,
}

pub fn admit(request: &Request, config: &str, max_age: u64) -> Result<String> {
    let mut models = BTreeMap::new();
    let mut candidates = BTreeMap::new();
    let mut efforts = BTreeMap::new();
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
                if models.insert(*model, (bucket, false)).is_some() {
                    return Err("duplicate model mapping".into());
                }
            }
            ["candidate", id] => {
                if candidates.insert(*id, bucket).is_some() {
                    return Err("duplicate candidate mapping".into());
                }
            }
            ["model", model, level] => {
                let effort = match *level {
                    "low" => Effort::Low,
                    "medium" => Effort::Medium,
                    "high" => Effort::High,
                    _ => return Err("unknown effort".into()),
                };
                if efforts
                    .insert((model.to_string(), effort), (bucket, false))
                    .is_some()
                {
                    return Err("duplicate effort mapping".into());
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
        max_age_seconds: max_age,
    };
    let legacy = candidates.is_empty() && efforts.is_empty();
    let admission = AdmissionRequest::for_assignment(
        request.input,
        |id, candidate| {
            let model = candidate.model.as_str();
            let mut matches = [
                candidates.remove(id),
                efforts
                    .get_mut(&(model.to_string(), candidate.effort))
                    .map(|(pool, used)| {
                        *used = true;
                        *pool
                    }),
                models.get_mut(model).map(|(pool, used)| {
                    *used = true;
                    *pool
                }),
            ]
            .into_iter()
            .flatten();
            let pool = matches.next();
            // Legacy bare snapshots omit candidates without a mapped model.
            // Wrapped requests also check every claim in for_assignment.
            if (pool.is_none() && !legacy) || matches.any(|other| Some(other) != pool) {
                return Err(Error::InvalidInput);
            }
            Ok(pool)
        },
        request.ttl,
    )
    .map_err(|_| "invalid assignment input or bucket mapping")?;
    if !candidates.is_empty()
        || efforts
            .values()
            .chain(models.values())
            .any(|(_, used)| !used)
    {
        return Err("unknown candidate, model or effort mapping".into());
    }
    request.admit(&quotas, &admission)
}
