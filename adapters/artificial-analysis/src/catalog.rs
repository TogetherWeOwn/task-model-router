use crate::{Kind, Metric, Result, State};
use serde::Serialize;
use serde_json::{Number, Value};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Direction {
    Higher,
    Lower,
    Contextual,
}

use Direction::{Contextual, Higher, Lower};

struct Family {
    prefix: &'static str,
    unit: &'static str,
    range: Range,
    direction: Direction,
    weight_group: &'static str,
    fields: &'static [&'static str],
}

#[derive(Clone, Copy)]
enum Range {
    Signed,
    Nonnegative,
    Count,
    UnitInterval,
    Hundred,
    SignedHundred,
}

const MODEL: &[Family] = &[
    Family {
        prefix: "/evaluations",
        unit: "index_points",
        range: Range::Signed,
        direction: Higher,
        weight_group: "quality_composite",
        fields: &[
            "artificial_analysis_intelligence_index",
            "artificial_analysis_coding_index",
            "artificial_analysis_agentic_index",
            "artificial_analysis_finance_and_accounting_index",
            "artificial_analysis_strategy_and_ops_index",
            "artificial_analysis_legal_index",
            "artificial_analysis_healthcare_and_medical_index",
            "artificial_analysis_engineering_index",
            "artificial_analysis_economics_index",
            "artificial_analysis_multilingual_index",
        ],
    },
    Family {
        prefix: "/evaluations",
        unit: "index_points",
        range: Range::SignedHundred,
        direction: Higher,
        weight_group: "quality_composite",
        fields: &["aa_omniscience_index"],
    },
    Family {
        prefix: "/evaluations",
        unit: "fraction",
        range: Range::UnitInterval,
        direction: Higher,
        weight_group: "quality_component",
        fields: &[
            "tau2_telecom",
            "tau_banking",
            "terminalbench_hard",
            "terminalbench_v2_1",
            "terminalbench_v4_0",
            "terminalbench_v4_1",
            "terminalbench_science",
            "automationbench_aa",
            "gdp_pdf",
            "scicode",
            "aa_lcr",
            "aa_omniscience_accuracy",
            "aa_omniscience_non_hallucination_rate",
            "ifbench",
            "hle",
            "gpqa_diamond",
            "critpt",
            "critpt_v2",
            "critpt_v2_hard",
            "hle_diamond",
            "frontiercode_v1_1",
            "frontiercode_v2_0",
            "frontierphysics",
            "gdpval_aa_normalized",
            "mmmu_pro",
        ],
    },
    Family {
        prefix: "/evaluations",
        unit: "elo",
        range: Range::Signed,
        direction: Higher,
        weight_group: "quality_component",
        fields: &["aa_briefcase_elo", "gdpval_aa_elo", "code2video_aa_elo"],
    },
    Family {
        prefix: "/performance",
        unit: "output_tokens_per_second",
        range: Range::Nonnegative,
        direction: Higher,
        weight_group: "latency",
        fields: &["median_output_tokens_per_second"],
    },
    Family {
        prefix: "/performance",
        unit: "seconds",
        range: Range::Nonnegative,
        direction: Lower,
        weight_group: "latency",
        fields: &[
            "median_time_to_first_token_seconds",
            "median_time_to_first_answer_token_seconds",
            "median_end_to_end_response_time_seconds",
        ],
    },
    Family {
        prefix: "/pricing",
        unit: "usd_per_million_tokens",
        range: Range::Nonnegative,
        direction: Lower,
        weight_group: "cost",
        fields: &[
            "price_1m_blended_3_to_1",
            "price_1m_blended_7_to_2_to_1",
            "price_1m_input_tokens",
            "price_1m_output_tokens",
            "price_1m_cache_hit_tokens",
            "price_1m_cache_write_tokens",
        ],
    },
    Family {
        prefix: "/artificial_analysis_intelligence_index_cost/cost_per_task",
        unit: "usd_per_task",
        range: Range::Nonnegative,
        direction: Lower,
        weight_group: "cost",
        fields: &["total_cost", "input_cost", "reasoning_cost", "answer_cost"],
    },
    Family {
        prefix: "/artificial_analysis_intelligence_index_cost",
        unit: "usd",
        range: Range::Nonnegative,
        direction: Contextual,
        weight_group: "context",
        fields: &["total_cost", "input_cost", "reasoning_cost", "answer_cost"],
    },
    Family {
        prefix: "/artificial_analysis_intelligence_index_token_counts",
        unit: "tokens",
        range: Range::Count,
        direction: Contextual,
        weight_group: "context",
        fields: &[
            "input_tokens",
            "output_tokens",
            "answer_tokens",
            "reasoning_tokens",
        ],
    },
    Family {
        prefix: "",
        unit: "tokens",
        range: Range::Count,
        direction: Contextual,
        weight_group: "context",
        fields: &["context_window_tokens"],
    },
];

const PERFORMANCE: &[Family] = &[
    Family {
        prefix: "",
        unit: "seconds",
        range: Range::Nonnegative,
        direction: Lower,
        weight_group: "latency",
        fields: &[
            "mean_time_to_first_token_seconds",
            "mean_time_to_first_answer_token_seconds",
            "time_per_task_seconds",
        ],
    },
    Family {
        prefix: "",
        unit: "output_tokens_per_second",
        range: Range::Nonnegative,
        direction: Higher,
        weight_group: "latency",
        fields: &["mean_output_tokens_per_second"],
    },
    Family {
        prefix: "",
        unit: "fraction",
        range: Range::UnitInterval,
        direction: Lower,
        weight_group: "reliability",
        fields: &["endpoint_error_rate"],
    },
];

const AGENT: &[Family] = &[
    Family {
        prefix: "",
        unit: "index_points",
        range: Range::Hundred,
        direction: Higher,
        weight_group: "quality_composite",
        fields: &["coding_agent_index"],
    },
    Family {
        prefix: "",
        unit: "usd_per_task",
        range: Range::Nonnegative,
        direction: Lower,
        weight_group: "cost",
        fields: &["cost_per_task"],
    },
    Family {
        prefix: "",
        unit: "seconds",
        range: Range::Nonnegative,
        direction: Lower,
        weight_group: "latency",
        fields: &["time_per_task_seconds"],
    },
    Family {
        prefix: "",
        unit: "tokens_per_task",
        range: Range::Nonnegative,
        direction: Contextual,
        weight_group: "context",
        fields: &[
            "input_tokens_per_task",
            "output_tokens_per_task",
            "cache_read_tokens_per_task",
            "total_tokens_per_task",
        ],
    },
    Family {
        prefix: "",
        unit: "fraction",
        range: Range::UnitInterval,
        direction: Contextual,
        weight_group: "context",
        fields: &["cache_hit_rate"],
    },
];

const ARENA: &[Family] = &[
    Family {
        prefix: "",
        unit: "elo",
        range: Range::Signed,
        direction: Higher,
        weight_group: "quality_component",
        fields: &["elo"],
    },
    Family {
        prefix: "",
        unit: "elo",
        range: Range::Nonnegative,
        direction: Contextual,
        weight_group: "context",
        fields: &["ci_95"],
    },
];

const SPEECH_TO_SPEECH: &[Family] = &[Family {
    prefix: "",
    unit: "fraction",
    range: Range::UnitInterval,
    direction: Higher,
    weight_group: "quality_component",
    fields: &["bba_score", "fdb_score", "tau_voice_score"],
}];

const SPEECH_TO_TEXT: &[Family] = &[
    Family {
        prefix: "",
        unit: "word_error_ratio",
        range: Range::Nonnegative,
        direction: Lower,
        weight_group: "quality_composite",
        fields: &["aa_wer_index"],
    },
    Family {
        prefix: "",
        unit: "word_error_ratio",
        range: Range::Nonnegative,
        direction: Lower,
        weight_group: "quality_component",
        fields: &[
            "aa_agenttalk",
            "voxpopuli_cleaned_aa",
            "earnings_22_cleaned_aa",
        ],
    },
];

pub(crate) fn metrics(kind: Kind, row: &Value) -> Result<BTreeMap<String, Metric>> {
    let mut metrics = BTreeMap::new();
    match kind {
        Kind::Model => {
            add(&mut metrics, row, "", MODEL)?;
            add(&mut metrics, row, "/performance_v3", PERFORMANCE)?;
            let path = "/performance_v3/workloads";
            match metric_value(row, path)? {
                None | Some(Value::Null) => {}
                Some(Value::Object(workloads)) => {
                    for workload in ["1k", "10k", "100k", "multi_turn"] {
                        if workloads.contains_key(workload) {
                            add(
                                &mut metrics,
                                row,
                                &format!("{path}/{workload}"),
                                PERFORMANCE,
                            )?;
                        }
                    }
                }
                Some(_) => return Err(format!("expected object or null at {path}")),
            }
        }
        Kind::CodingAgent => add(&mut metrics, row, "", AGENT)?,
        Kind::SpeechToSpeech => add(&mut metrics, row, "", SPEECH_TO_SPEECH)?,
        Kind::SpeechToText => add(&mut metrics, row, "", SPEECH_TO_TEXT)?,
        Kind::TextToImage
        | Kind::ImageEditing
        | Kind::TextToVideo
        | Kind::ImageToVideo
        | Kind::TextToVideoAudio
        | Kind::ImageToVideoAudio
        | Kind::TextToSpeech
        | Kind::MusicInstrumental
        | Kind::MusicWithVocals => add(&mut metrics, row, "", ARENA)?,
    }
    Ok(metrics)
}

fn add(
    metrics: &mut BTreeMap<String, Metric>,
    row: &Value,
    parent: &str,
    families: &[Family],
) -> Result<()> {
    for family in families {
        for field in family.fields {
            let path = format!("{parent}{}/{field}", family.prefix);
            let (value, state) = match metric_value(row, &path)? {
                Some(Value::Number(number)) => {
                    family.range.validate(&path, number)?;
                    (Some(number.clone()), State::Measured)
                }
                Some(Value::Null) => (None, State::Null),
                None => (None, State::Absent),
                Some(_) => return Err(format!("expected numeric value or null at {path}")),
            };
            metrics.insert(
                path,
                Metric {
                    value,
                    state,
                    unit: family.unit,
                    direction: family.direction,
                    weight_group: family.weight_group,
                },
            );
        }
    }
    Ok(())
}

fn metric_value<'a>(row: &'a Value, path: &str) -> Result<Option<&'a Value>> {
    let mut value = row;
    for key in path.trim_start_matches('/').split('/') {
        match value {
            Value::Null => return Ok(None),
            Value::Object(object) => match object.get(key) {
                Some(child) => value = child,
                None => return Ok(None),
            },
            _ => return Err(format!("expected object or null in metric path {path}")),
        }
    }
    Ok(Some(value))
}

impl Range {
    fn validate(self, path: &str, number: &Number) -> Result<()> {
        if matches!(self, Self::Signed) {
            return Ok(());
        }
        let text = number.as_str();
        let unsigned = text.strip_prefix('-').unwrap_or(text);
        let (mantissa, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let digits = format!("{whole}{fraction}");
        let significant = digits.trim_start_matches('0');
        if significant.is_empty() {
            return Ok(());
        }
        if text.starts_with('-') && !matches!(self, Self::SignedHundred) {
            return Err(format!("expected a nonnegative value at {path}"));
        }
        if matches!(self, Self::Nonnegative) {
            return Ok(());
        }

        let exponent = exponent.parse::<i64>().unwrap_or_else(|_| {
            if exponent.starts_with('-') {
                i64::MIN
            } else {
                i64::MAX
            }
        });
        let places = (whole.len() as i64 - (digits.len() - significant.len()) as i64)
            .saturating_add(exponent);
        let significant = significant.trim_end_matches('0');
        match self {
            Self::Count if places < significant.len() as i64 => {
                Err(format!("expected a whole token count at {path}"))
            }
            Self::UnitInterval if exceeds_power_of_ten(places, significant, 1) => {
                Err(format!("expected a fraction at most 1 at {path}"))
            }
            Self::Hundred | Self::SignedHundred if exceeds_power_of_ten(places, significant, 3) => {
                Err(format!("expected an index magnitude at most 100 at {path}"))
            }
            _ => Ok(()),
        }
    }
}

fn exceeds_power_of_ten(places: i64, significant: &str, bound_places: i64) -> bool {
    places > bound_places || (places == bound_places && significant != "1")
}
