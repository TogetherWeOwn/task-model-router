//! Read ranked evidence from the saved Artificial Analysis importer report.

use crate::{Measurement, Metric, Provenance, TaskClass};
use chrono::{DateTime, NaiveDate};
use serde::Deserialize;
use serde_json::Number;
use std::{collections::BTreeMap, fmt};

#[derive(Debug)]
pub enum ImportError {
    Json(serde_json::Error),
    UnsupportedVersion { schema: u32, catalog: u32 },
    MissingSource(String),
}

impl fmt::Display for ImportError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(error) => write!(out, "invalid Artificial Analysis report: {error}"),
            Self::UnsupportedVersion { schema, catalog } => {
                write!(
                    out,
                    "unsupported Artificial Analysis schema {schema} or catalog {catalog}"
                )
            }
            Self::MissingSource(source) => {
                write!(out, "missing Artificial Analysis source {source}")
            }
        }
    }
}

impl std::error::Error for ImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Json(error) => Some(error),
            _ => None,
        }
    }
}

/// Measurements keyed by the model and effort in the importer's mapping.
/// Apply them only to dispatcher rows covered by that mapping.
#[derive(Debug, Default)]
pub struct Baseline(BTreeMap<String, BTreeMap<String, Vec<Measurement>>>);

impl Baseline {
    pub fn from_report(json: &str) -> Result<Self, ImportError> {
        let report: Report = serde_json::from_str(json).map_err(ImportError::Json)?;
        if report.schema_version != 1 || report.catalog_version != 1 {
            return Err(ImportError::UnsupportedVersion {
                schema: report.schema_version,
                catalog: report.catalog_version,
            });
        }
        let mut baseline = Self::default();
        for record in report.records {
            let Some(candidate) = &record.candidate else {
                continue;
            };
            let source = report
                .input
                .sources
                .get(&record.source)
                .ok_or_else(|| ImportError::MissingSource(record.source.clone()))?;
            let Some(captured_at) = source.captured_at.as_ref().and_then(unix_seconds) else {
                continue;
            };
            let extracted = baseline
                .0
                .entry(candidate.model.clone())
                .or_default()
                .entry(candidate.effort.clone())
                .or_default();
            append(
                extracted,
                &report.input,
                source.endpoint,
                captured_at,
                &record,
            );
        }
        Ok(baseline)
    }

    pub fn measurements(&self, model: &str, effort: &str) -> &[Measurement] {
        self.0
            .get(model)
            .and_then(|efforts| efforts.get(effort))
            .map_or(&[], Vec::as_slice)
    }
}

#[derive(Deserialize)]
struct Report {
    schema_version: u32,
    catalog_version: u32,
    input: Capture,
    records: Vec<Record>,
}

#[derive(Deserialize)]
struct Capture {
    extract_version: String,
    mapping_version: String,
    sources: BTreeMap<String, Source>,
}

#[derive(Deserialize)]
struct Source {
    endpoint: Endpoint,
    captured_at: Option<Number>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Endpoint {
    Models,
    ModelsFree,
    ModelDetail,
    CodingAgents,
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Record {
    source: String,
    record_id: String,
    candidate: Option<Pair>,
    performance_bucket_date: Option<String>,
    metrics: BTreeMap<String, Observed>,
}

#[derive(Deserialize)]
struct Pair {
    model: String,
    effort: String,
}

#[derive(Deserialize)]
struct Observed {
    value: Option<Number>,
    state: String,
    unit: String,
    direction: String,
}

impl Record {
    fn value(&self, field: &str, unit: &str, direction: &str) -> Option<f64> {
        let metric = self.metrics.get(field)?;
        if metric.state != "measured" || metric.unit != unit || metric.direction != direction {
            return None;
        }
        metric
            .value
            .as_ref()?
            .as_f64()
            .filter(|v| v.is_finite() && *v >= 0.0)
    }
}

fn append(
    extracted: &mut Vec<Measurement>,
    capture: &Capture,
    endpoint: Endpoint,
    captured_at: u64,
    record: &Record,
) {
    use Metric::*;
    use TaskClass::*;

    let mut add = |metric, value, observed_at, fields: &[&str]| {
        extracted.push(Measurement {
            metric,
            value,
            observed_at,
            provenance: Provenance {
                source: record.source.clone(),
                extract_version: capture.extract_version.clone(),
                mapping_version: capture.mapping_version.clone(),
                record_id: record.record_id.clone(),
                captured_at,
                fields: fields.iter().map(|field| (*field).to_owned()).collect(),
            },
        });
    };

    match endpoint {
        Endpoint::Models | Endpoint::ModelsFree | Endpoint::ModelDetail => {
            let indices = [
                (General, "intelligence"),
                (Coding, "coding"),
                (Agentic, "agentic"),
                (Finance, "finance_and_accounting"),
                (Operations, "strategy_and_ops"),
                (Legal, "legal"),
                (Medical, "healthcare_and_medical"),
                (Engineering, "engineering"),
                (Economics, "economics"),
                (Multilingual, "multilingual"),
            ];
            for (class, index) in indices {
                let field = format!("/evaluations/artificial_analysis_{index}_index");
                if let Some(value) = record.value(&field, "index_points", "higher") {
                    add(QualityIndex { class }, value, captured_at, &[&field]);
                }
            }

            let field = "/artificial_analysis_intelligence_index_cost/cost_per_task/total_cost";
            if let Some(value) = record.value(field, "usd_per_task", "lower") {
                add(BenchmarkCostUsd, value, captured_at, &[field]);
            }

            const PRICE: &str = "usd_per_million_tokens";
            let blended = "/pricing/price_1m_blended_3_to_1";
            let input = "/pricing/price_1m_input_tokens";
            let output = "/pricing/price_1m_output_tokens";
            if let Some(value) = record.value(blended, PRICE, "lower") {
                add(BlendedPriceUsdPerMillion, value, captured_at, &[blended]);
            } else if let (Some(in_rate), Some(out_rate)) = (
                record.value(input, PRICE, "lower"),
                record.value(output, PRICE, "lower"),
            ) {
                add(
                    BlendedPriceUsdPerMillion,
                    0.75 * in_rate + 0.25 * out_rate,
                    captured_at,
                    &[input, output],
                );
            }

            if let Some(observed_at) = performance_time(record, captured_at) {
                for (metric, field, unit, direction) in [
                    (
                        TaskSeconds,
                        "/performance_v3/time_per_task_seconds",
                        "seconds",
                        "lower",
                    ),
                    (
                        FirstAnswerTokenSeconds,
                        "/performance_v3/mean_time_to_first_answer_token_seconds",
                        "seconds",
                        "lower",
                    ),
                    (
                        FirstTokenSeconds,
                        "/performance_v3/mean_time_to_first_token_seconds",
                        "seconds",
                        "lower",
                    ),
                    (
                        OutputTokensPerSecond,
                        "/performance_v3/mean_output_tokens_per_second",
                        "output_tokens_per_second",
                        "higher",
                    ),
                ] {
                    if let Some(value) = record.value(field, unit, direction) {
                        add(metric, value, observed_at, &[field]);
                    }
                }
            }
        }
        Endpoint::CodingAgents => {
            for (metric, field, unit, direction) in [
                (
                    QualityIndex { class: CodingAgent },
                    "/coding_agent_index",
                    "index_points",
                    "higher",
                ),
                (
                    CodingAgentCostUsd,
                    "/cost_per_task",
                    "usd_per_task",
                    "lower",
                ),
                (
                    CodingAgentTaskSeconds,
                    "/time_per_task_seconds",
                    "seconds",
                    "lower",
                ),
            ] {
                if let Some(value) = record.value(field, unit, direction) {
                    add(metric, value, captured_at, &[field]);
                }
            }
        }
        Endpoint::Other => {}
    }
}

fn unix_seconds(number: &Number) -> Option<u64> {
    number.as_u64().or_else(|| {
        let seconds = number.as_f64()?;
        (0.0..(u64::MAX as f64))
            .contains(&seconds)
            .then_some(seconds.floor() as u64)
    })
}

fn performance_time(record: &Record, captured_at: u64) -> Option<u64> {
    let Some(date) = &record.performance_bucket_date else {
        return Some(captured_at);
    };
    let seconds = NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .ok()
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .map(|midnight| midnight.and_utc().timestamp())
        .or_else(|| {
            DateTime::parse_from_rfc3339(date)
                .ok()
                .map(|time| time.timestamp())
        })?;
    let timestamp = u64::try_from(seconds).ok()?;
    (timestamp <= captured_at).then_some(timestamp)
}
