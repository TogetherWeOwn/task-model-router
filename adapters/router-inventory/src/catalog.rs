use crate::{Result, WEEK, host::Slot};
use router_ranking::artificial_analysis::Baseline;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approved {
    model: String,
    efforts: Vec<String>,
}

#[derive(Deserialize)]
pub struct Live {
    providers: Vec<Instance>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Instance {
    provider_instance_id: String,
    driver_kind: String,
    can_run_child_task: bool,
    models: Vec<Model>,
}

#[derive(Deserialize)]
struct Model {
    id: String,
    options: Option<Vec<Descriptor>>,
}

#[derive(Deserialize)]
struct Descriptor {
    id: String,
    values: Vec<Value>,
}

fn one<T>(mut matches: impl Iterator<Item = T>) -> Option<T> {
    let value = matches.next()?;
    matches.next().is_none().then_some(value)
}

impl Instance {
    fn effort_order(&self, model: &str, effort: &str) -> Option<u16> {
        let row = one(self.models.iter().filter(|m| m.id == model))?;
        let options = row.options.as_ref()?;
        let values = |key: &str| one(options.iter().filter(|o| o.id == key)).map(|d| &d.values);
        if !values("serviceTier")?.iter().any(|v| v == "default") {
            return None;
        }
        let (index, _) = one(values("reasoningEffort")?
            .iter()
            .enumerate()
            .filter(|(_, v)| *v == effort))?;
        index.try_into().ok()
    }
}

#[derive(Deserialize)]
struct Report {
    input: Input,
}
#[derive(Deserialize)]
struct Input {
    mapping_version: String,
    sources: BTreeMap<String, Source>,
}
#[derive(Deserialize)]
struct Source {
    endpoint: String,
}

pub fn bind(
    approved: Vec<Approved>,
    live: Live,
    slots: &BTreeMap<String, Slot>,
    report: &str,
    now: u64,
) -> Result<(Vec<Value>, Value)> {
    let t3 = one(live
        .providers
        .iter()
        .filter(|p| p.provider_instance_id == "codex-auto"))
    .filter(|p| p.driver_kind == "codex" && p.can_run_child_task);
    let baseline = Baseline::from_report(report).map_err(|_| "invalid AA report")?;
    let Report { input } = serde_json::from_str(report).map_err(|_| "invalid AA mapping")?;
    let mut seen = BTreeSet::new();
    let mut catalog = Vec::new();
    let mut pairs = Vec::new();
    for row in &approved {
        let model = &row.model;
        if !matches!(model.as_str(), "gpt-6.2-sol" | "gpt-6.3-astra")
            || row.efforts.is_empty()
            || !seen.insert(model)
        {
            return Err("invalid approved model");
        }
        let mut efforts = BTreeSet::new();
        for effort in &row.efforts {
            if !matches!(
                effort.as_str(),
                "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
            ) && !(model == "gpt-6.3-astra" && effort == "persistent")
                || !efforts.insert(effort)
            {
                return Err("invalid approved effort");
            }
            let order = t3.and_then(|p| p.effort_order(model, effort));
            let unsupported: BTreeMap<_, _> = slots
                .iter()
                .filter_map(|(id, slot)| slot.exclusion(model, effort).map(|why| (id, why)))
                .collect();
            // The ranker owns AA parsing, units and dates. A model mapping cannot attest
            // that a coding-agent benchmark used this particular launcher.
            let mut refs = BTreeSet::new();
            for measurement in baseline.measurements(model, effort) {
                let p = &measurement.provenance;
                if p.mapping_version == input.mapping_version
                    && matches!(
                        input.sources[&p.source].endpoint.as_str(),
                        "models" | "models_free" | "model_detail"
                    )
                    && p.captured_at <= now
                    && now
                        .checked_sub(measurement.observed_at)
                        .is_some_and(|age| age <= WEEK)
                {
                    refs.insert((&p.source, &p.record_id));
                }
            }
            let evidence: Vec<_> = refs
                .into_iter()
                .map(|(source, record_id)| json!({"source":source,"record_id":record_id}))
                .collect();
            let verified =
                order.is_some() && unsupported.is_empty() && slots.values().any(|s| s.rotating);
            catalog.push(json!({
                "model":model, "effort":effort, "effort_order":order, "excluded_slots":unsupported,
                "verified_on_rotation":verified, "evidence":evidence
            }));
            // The current route-plan contract certifies the pair on the entire
            // configured roster. A signed-out slot can return before the next refresh.
            if verified && slots.values().all(|s| s.rotating) {
                pairs.push(json!({
                    "model":model, "effort":effort, "effort_order":order, "pool":"codex",
                    "capabilities":["tools"], "evidence":evidence
                }));
            }
        }
    }
    Ok((
        pairs,
        json!({"provider":"codex-auto","serviceTier":"default","mapping_version":input.mapping_version,"pairs":catalog}),
    ))
}
