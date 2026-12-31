use router_ranking::{
    Metric, TaskClass,
    artificial_analysis::{Baseline, ImportError},
};
use serde_json::{Value, json};

fn measure(value: f64, unit: &str, direction: &str) -> Value {
    json!({ "value": value, "state": "measured", "unit": unit, "direction": direction })
}

fn report(records: Vec<Value>) -> Value {
    json!({
        "schema_version": 1,
        "catalog_version": 1,
        "input": {
            "extract_version": "fixture",
            "mapping_version": "reviewed-pairs",
            "sources": {
                "models": { "endpoint": "models", "captured_at": 1767312000.25, "response": {} },
                "detail": { "endpoint": "model_detail", "captured_at": 1767312000, "response": {} },
                "agent": { "endpoint": "coding_agents", "captured_at": 1767312000, "response": {} },
                "media": { "endpoint": "text_to_image", "captured_at": 1767312000, "response": {} },
                "undated": { "endpoint": "models", "captured_at": null, "response": {} }
            }
        },
        "records": records
    })
}

fn mapped(source: &str, effort: &str, metrics: Value) -> Value {
    json!({
        "source": source, "record_id": format!("{source}-sample"), "pointer": "/data/0",
        "candidate": { "model": "sable", "effort": effort },
        "performance_bucket_date": null, "metrics": metrics
    })
}

#[test]
fn consumes_headline_indices_market_rates_and_measured_performance() {
    let mut language = mapped(
        "models",
        "low",
        json!({
            "/evaluations/artificial_analysis_engineering_index": measure(0.0, "index_points", "higher"),
            "/evaluations/artificial_analysis_coding_index": {"value": null, "state": "null", "unit": "index_points", "direction": "higher"},
            "/evaluations/gdpval_aa_elo": measure(1600.0, "elo", "higher"),
            "/pricing/price_1m_input_tokens": measure(1.0, "usd_per_million_tokens", "lower"),
            "/pricing/price_1m_output_tokens": measure(5.0, "usd_per_million_tokens", "lower"),
            "/performance_v3/mean_time_to_first_answer_token_seconds": measure(0.25, "seconds", "lower"),
            "/performance_v3/mean_time_to_first_token_seconds": measure(0.15, "seconds", "lower"),
            "/performance_v3/mean_output_tokens_per_second": measure(30.0, "output_tokens_per_second", "higher"),
            "/performance_v3/workloads/1k/mean_time_to_first_token_seconds": measure(0.01, "seconds", "lower"),
            "/performance/median_time_to_first_token_seconds": measure(100.0, "seconds", "lower")
        }),
    );
    language["performance_bucket_date"] = json!("2026-01-01");
    let detail = mapped(
        "detail",
        "high",
        json!({
            "/pricing/price_1m_blended_3_to_1": measure(6.0, "usd_per_million_tokens", "lower"),
            "/artificial_analysis_intelligence_index_cost/cost_per_task/total_cost": measure(0.5, "usd_per_task", "lower")
        }),
    );
    let baseline = Baseline::from_report(&report(vec![language, detail]).to_string()).unwrap();
    let low = baseline.measurements("sable", "low");
    assert_eq!(low.len(), 5);
    assert_eq!(
        low[0].metric,
        Metric::QualityIndex {
            class: TaskClass::Engineering
        }
    );
    assert_eq!(low[0].value, 0.0);
    assert_eq!(low[0].observed_at, 1_767_312_000);
    assert_eq!(low[1].metric, Metric::BlendedPriceUsdPerMillion);
    assert_eq!(low[1].value, 2.0);
    assert_eq!(
        low[1].provenance.fields,
        [
            "/pricing/price_1m_input_tokens",
            "/pricing/price_1m_output_tokens",
        ]
    );
    assert_eq!(low[2].metric, Metric::FirstAnswerTokenSeconds);
    assert_eq!(low[2].observed_at, 1_767_225_600);
    assert_eq!(low[2].provenance.captured_at, 1_767_312_000);
    assert_eq!(low[2].provenance.mapping_version, "reviewed-pairs");
    assert_eq!(low[3].metric, Metric::FirstTokenSeconds);
    assert_eq!(low[4].metric, Metric::OutputTokensPerSecond);
    assert!(baseline.measurements("sable", "medium").is_empty());

    let high = baseline.measurements("sable", "high");
    assert_eq!(high.len(), 2);
    assert_eq!(high[0].metric, Metric::BenchmarkCostUsd);
    assert_eq!(high[0].value, 0.5);
    assert_eq!(high[1].value, 6.0);
}

#[test]
fn keeps_coding_agent_scope_and_leaves_uncertain_rows_unmeasured() {
    let agent = mapped(
        "agent",
        "high",
        json!({
            "/coding_agent_index": measure(45.0, "index_points", "higher"),
            "/cost_per_task": measure(1.50, "usd_per_task", "lower"),
            "/time_per_task_seconds": measure(30.0, "seconds", "lower"),
            "/evaluations/artificial_analysis_coding_index": measure(99.0, "index_points", "higher")
        }),
    );
    let mut unverified = mapped(
        "models",
        "low",
        json!({
            "/evaluations/artificial_analysis_intelligence_index": measure(70.0, "fraction", "higher"),
            "/performance_v3/mean_time_to_first_token_seconds": measure(1.0, "seconds", "lower")
        }),
    );
    unverified["performance_bucket_date"] = json!("bad-date");
    let undated = mapped(
        "undated",
        "low",
        json!({
            "/evaluations/artificial_analysis_intelligence_index": measure(70.0, "index_points", "higher")
        }),
    );
    let media = mapped(
        "media",
        "low",
        json!({
            "/elo": measure(1200.0, "elo", "higher")
        }),
    );
    let mut unmapped = mapped(
        "detail",
        "low",
        json!({
            "/evaluations/artificial_analysis_intelligence_index": measure(40.0, "index_points", "higher")
        }),
    );
    unmapped["candidate"] = Value::Null;
    let baseline = Baseline::from_report(
        &report(vec![agent, unverified, undated, media, unmapped]).to_string(),
    )
    .unwrap();
    assert!(baseline.measurements("sable", "low").is_empty());
    assert_eq!(
        baseline
            .measurements("sable", "high")
            .iter()
            .map(|m| m.metric)
            .collect::<Vec<_>>(),
        [
            Metric::QualityIndex {
                class: TaskClass::CodingAgent
            },
            Metric::CodingAgentCostUsd,
            Metric::CodingAgentTaskSeconds,
        ]
    );
}

#[test]
fn rejects_an_unknown_contract_or_a_dangling_mapped_source() {
    let mut unsupported = report(vec![]);
    unsupported["catalog_version"] = json!(2);
    assert!(matches!(
        Baseline::from_report(&unsupported.to_string()),
        Err(ImportError::UnsupportedVersion {
            schema: 1,
            catalog: 2
        })
    ));
    let missing = report(vec![mapped("absent", "low", json!({}))]);
    assert!(matches!(
        Baseline::from_report(&missing.to_string()),
        Err(ImportError::MissingSource(_))
    ));
}

#[test]
fn ambiguous_agent_configurations_do_not_enter_unscoped_evidence() {
    let latency = mapped(
        "agent",
        "high",
        json!({
            "/coding_agent_index": measure(45.0, "index_points", "higher"),
            "/time_per_task_seconds": measure(30.0, "seconds", "lower")
        }),
    );
    let mut cost = mapped(
        "agent",
        "high",
        json!({
            "/cost_per_task": measure(1.0, "usd_per_task", "lower")
        }),
    );
    cost["record_id"] = json!("different-agent");
    let language = mapped(
        "models",
        "high",
        json!({
            "/evaluations/artificial_analysis_intelligence_index": measure(60.0, "index_points", "higher"),
        }),
    );
    let baseline =
        Baseline::from_report(&report(vec![latency, cost, language]).to_string()).unwrap();
    let common = baseline.measurements("sable", "high");
    assert_eq!(common.len(), 1);
    assert_eq!(
        common[0].metric,
        Metric::QualityIndex {
            class: TaskClass::General
        }
    );
    let setup_a = baseline.coding_agent_measurements("sable", "high", "agent", "agent-sample");
    let setup_b = baseline.coding_agent_measurements("sable", "high", "agent", "different-agent");
    assert!(
        setup_a
            .iter()
            .any(|m| m.metric == Metric::CodingAgentTaskSeconds)
    );
    assert!(
        setup_a
            .iter()
            .all(|m| m.metric != Metric::CodingAgentCostUsd)
    );
    assert_eq!(setup_b.len(), 1);
    assert_eq!(setup_b[0].metric, Metric::CodingAgentCostUsd);
    assert!(
        baseline
            .coding_agent_measurements("sable", "low", "agent", "agent-sample")
            .is_empty()
    );
    assert!(
        baseline
            .coding_agent_measurements("sable", "high", "models", "agent-sample")
            .is_empty()
    );
}

#[test]
fn rejects_conflicting_pair_bindings_and_duplicate_source_records() {
    let language = mapped("models", "low", json!({}));
    let duplicate = report(vec![language.clone(), language.clone()]);
    assert!(matches!(
        Baseline::from_report(&duplicate.to_string()),
        Err(ImportError::DuplicateRecord { .. })
    ));

    let mut conflicting = mapped("detail", "high", json!({}));
    conflicting["record_id"] = language["record_id"].clone();
    assert!(matches!(
        Baseline::from_report(&report(vec![language, conflicting]).to_string()),
        Err(ImportError::ConflictingMapping { .. })
    ));
}

#[test]
fn recaptures_and_undated_agent_records_require_explicit_scope() {
    let agent = mapped(
        "agent",
        "high",
        json!({
            "/time_per_task_seconds": measure(9.0, "seconds", "lower")
        }),
    );
    let mut second = agent.clone();
    second["source"] = json!("agent-two");
    let mut input = report(vec![agent, second]);
    input["input"]["sources"]["agent-two"] = json!({
        "endpoint": "coding_agents", "captured_at": null, "response": {}
    });
    let baseline = Baseline::from_report(&input.to_string()).unwrap();
    assert!(baseline.measurements("sable", "high").is_empty());
    assert_eq!(
        baseline
            .coding_agent_measurements("sable", "high", "agent", "agent-sample")
            .len(),
        1
    );
    assert!(
        baseline
            .coding_agent_measurements("sable", "high", "agent-two", "agent-sample")
            .is_empty()
    );
}

#[test]
fn conflicting_metric_keys_are_rejected_even_if_valid_values_follow() {
    let field = "/evaluations/artificial_analysis_intelligence_index";
    let language = mapped(
        "models",
        "high",
        json!({
            field: measure(85.0, "index_points", "higher")
        }),
    );
    let input = report(vec![language]).to_string();
    assert_eq!(
        Baseline::from_report(&input)
            .unwrap()
            .measurements("sable", "high")[0]
            .value,
        85.0
    );
    let key = format!(r#""{field}":"#);
    let duplicate = format!(r#"{key}{},{key}"#, measure(0.0, "index_points", "higher"));
    assert!(matches!(
        Baseline::from_report(&input.replacen(&key, &duplicate, 1)),
        Err(ImportError::Json(_))
    ));
}
