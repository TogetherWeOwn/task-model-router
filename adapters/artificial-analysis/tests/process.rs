use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Output, Stdio};

const EXTRACT: &str = include_str!("../fixtures/extract.json");

fn run(input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_artificial-analysis-import"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn report(result: &Output) -> Value {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn exports_exact_values_provenance_and_coverage() {
    let result = run(EXTRACT);
    let output = report(&result);
    assert_eq!(result.stdout, run(EXTRACT).stdout);
    assert_eq!(
        output["input"],
        serde_json::from_str::<Value>(EXTRACT).unwrap()
    );
    assert_eq!(
        output["input"]["sources"]["page"]["captured_at"].to_string(),
        "1780000000.123456789"
    );
    let rows = output["records"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    let page = &rows[2];
    let detail = &rows[1];
    let agent = &rows[0];
    assert_eq!(page["candidate"], json!({"model":"kite","effort":"xhigh"}));
    assert_eq!(detail["candidate"], page["candidate"]);
    assert_eq!(agent["candidate"]["effort"], "high");
    assert_eq!(rows[3]["candidate"], Value::Null);
    assert_eq!(page["pointer"], "/data/0");
    assert_eq!(page["performance_bucket_date"], "2026-05-01");
    assert_eq!(
        page["numeric_fields_without_definition"],
        json!(["/evaluations/experimental~1with~0punctuation/0/trial"])
    );
    assert_eq!(
        detail["numeric_fields_without_definition"],
        json!(["/providers/0/pricing/price_1m_input_tokens"])
    );
    let metrics = &page["metrics"];
    assert_eq!(
        metrics["/evaluations/gpqa_diamond"]["value"].to_string(),
        "0.580000000000000000001"
    );
    assert_eq!(metrics["/evaluations/ifbench"]["state"], "null");
    assert_eq!(metrics["/evaluations/ifbench"]["value"], Value::Null);
    assert_eq!(metrics["/evaluations/scicode"]["state"], "absent");
    assert_eq!(
        metrics["/pricing/price_1m_input_tokens"],
        json!({"value":0,"state":"measured","unit":"usd_per_million_tokens","direction":"lower","weight_group":"cost"})
    );
    assert_eq!(
        metrics["/performance_v3/mean_output_tokens_per_second"]["direction"],
        "higher"
    );
    assert_eq!(
        metrics["/performance_v3/workloads/10k/mean_time_to_first_token_seconds"]["unit"],
        "seconds"
    );
}

#[test]
fn rejects_ambiguous_mappings_and_malformed_evidence_without_output() {
    let original: Value = serde_json::from_str(EXTRACT).unwrap();
    for invalid in [
        EXTRACT.replace("\"tier\": \"pro\"", "\"tier\": \"pro\", \"tier\": \"free\""),
        EXTRACT.replace("\"gpqa_diamond\": 0.58}", "\"gpqa_diamond\": \"0.58\"}"),
        EXTRACT.replace("\"is_router\": false", "\"is_router\": true"),
        EXTRACT.replace(
            "\"record_id\":\"benchmark-a\"",
            "\"record_id\":\"wrong-id\"",
        ),
        EXTRACT.replace("\"id\": \"unmapped\"", "\"id\": \"benchmark-a\""),
        format!("{EXTRACT}{{}}"),
        {
            let mut input = original.clone();
            input["mappings"]
                .as_array_mut()
                .unwrap()
                .push(original["mappings"][0].clone());
            input.to_string()
        },
    ] {
        let result = run(&invalid);
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert!(!result.stderr.is_empty());
    }
}

#[test]
fn imports_cache_timestamp_and_media_without_guessing_dates_or_efforts() {
    let directory = std::env::temp_dir().join(format!("aa-import-test-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    for (name, body) in [
        (
            "mapping",
            r#"{"extract_version":"test","mapping_version":"map","mappings":[{"kind":"model","record_id":"kite-id","candidate":{"model":"kite","effort":"max"}}]}"#,
        ),
        (
            "aa",
            r#"{"tier":"free","fetched":1780000000.123456789,"data":[{"id":"kite-id","slug":"kite","name":"Kite (Max)"}]}"#,
        ),
        ("aa-attempt", r#"{"at":1780111111.7}"#),
        (
            "aa-speech-to-text",
            r#"{"data":[{"id":"stt","aa_wer_index":0.07}]}"#,
        ),
        (
            "aa-speech-to-speech",
            r#"{"data":[{"id":"sts","bba_score":0.85,"fdb_score":null,"tau_voice_score":0.61}]}"#,
        ),
        (
            "aa-music-with-vocals",
            r#"{"data":[{"id":"music","elo":1245,"ci_95":24}]}"#,
        ),
    ] {
        std::fs::write(directory.join(format!("{name}.json")), body).unwrap();
    }
    let result = Command::new(env!("CARGO_BIN_EXE_artificial-analysis-import"))
        .arg("--cache")
        .arg(&directory)
        .arg(directory.join("mapping.json"))
        .output()
        .unwrap();
    std::fs::remove_dir_all(&directory).unwrap();
    let output = report(&result);
    let sources = output["input"]["sources"].as_object().unwrap();
    assert_eq!(sources.len(), 4);
    assert_eq!(
        sources["aa"]["captured_at"].to_string(),
        "1780000000.123456789"
    );
    assert_eq!(sources["aa-speech-to-text"]["captured_at"], Value::Null);
    let rows = output["records"].as_array().unwrap();
    assert_eq!(rows[0]["candidate"]["effort"], "max");
    assert_eq!(rows[1]["candidate"], Value::Null);
    assert_eq!(rows[1]["metrics"]["/elo"]["unit"], "elo");
    assert_eq!(rows[1]["metrics"]["/ci_95"]["direction"], "contextual");
    assert_eq!(rows[2]["metrics"]["/fdb_score"]["state"], "null");
    assert_eq!(rows[3]["metrics"]["/aa_wer_index"]["direction"], "lower");
}

#[test]
fn shared_coding_agent_results_remain_available_without_candidate_credit() {
    for case in [
        "fallback_label",
        "fallback_name",
        "variant",
        "variant_parent",
        "missing_variant",
        "mismatched_effort",
    ] {
        let mut input: Value = serde_json::from_str(EXTRACT).unwrap();
        let row = &mut input["sources"]["agent"]["response"]["data"][0];
        match case {
            "fallback_label" => row["model_label"] = json!("Kite (High, Default Fallback)"),
            "fallback_name" => row["model"]["name"] = json!("Kite (High, default fallback)"),
            "variant" => row["variant_of"] = json!("another-config"),
            "variant_parent" => {
                input["sources"]["second-agent-page"] = json!({
                    "endpoint":"coding_agents", "captured_at":null,
                    "response":{"data":[{"id":"variant-b","variant_of":"agent-a","coding_agent_index":50}]}
                });
            }
            "missing_variant" => {
                row.as_object_mut().unwrap().remove("variant_of");
            }
            "mismatched_effort" => row["model"]["effort"] = json!("low"),
            _ => unreachable!(),
        }
        let output = report(&run(&input.to_string()));
        assert_eq!(output["records"][0]["candidate"], Value::Null, "{case}");
        assert_eq!(
            output["records"][0]["metrics"]["/coding_agent_index"]["value"], 50,
            "{case}"
        );
        assert_eq!(output["input"], input, "{case}");
    }
}

#[test]
fn rejects_malformed_metric_shapes_and_values() {
    for value in ["100.00000000000000000001", "-1e-500"] {
        let input = EXTRACT.replace(
            "\"coding_agent_index\": 50",
            &format!("\"coding_agent_index\": {}", value),
        );
        assert_rejected(&input);
    }
    let mut input: Value = serde_json::from_str(EXTRACT).unwrap();
    input["sources"]["stt"] = json!({
        "endpoint":"speech_to_text", "captured_at":null,
        "response":{"data":[{"id":"stt","aa_wer_index":-0.1}]}
    });
    assert_rejected(&input.to_string());
    input["sources"]["stt"]["response"]["data"][0]["aa_wer_index"] = json!(1.25);
    assert_eq!(
        report(&run(&input.to_string()))["records"][4]["metrics"]["/aa_wer_index"]["value"],
        json!(1.25)
    );
    input["sources"]["page"]["response"]["data"][0]["pricing"] = json!(["1"]);
    assert_rejected(&input.to_string());
}

#[test]
fn accepts_calendar_dates_and_rejects_malformed_bucket_dates() {
    for date in [
        json!("2026-02-29"),
        json!("2026-11-31"),
        json!("2026-5-01"),
        json!("2026-05-01T00:00:00Z"),
        json!(20260501),
    ] {
        let mut input: Value = serde_json::from_str(EXTRACT).unwrap();
        input["sources"]["page"]["response"]["data"][0]["performance_v3"]["bucket_date"] = date;
        assert_rejected(&input.to_string());
    }
    let leap_day = EXTRACT.replace("2026-05-01", "2024-02-29");
    assert_eq!(
        report(&run(&leap_day))["records"][2]["performance_bucket_date"],
        "2024-02-29"
    );
}

fn assert_rejected(input: &str) {
    let result = run(input);
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stdout.is_empty());
    assert!(!result.stderr.is_empty());
}

#[test]
fn rejects_negative_token_prices() {
    assert_rejected(&EXTRACT.replace(
        "\"price_1m_input_tokens\": 0",
        "\"price_1m_input_tokens\": -1e-500",
    ));
}

#[test]
fn rejects_cache_hit_rate_above_one() {
    assert_rejected(&EXTRACT.replace(
        "\"coding_agent_index\": 50",
        "\"coding_agent_index\": 50, \"cache_hit_rate\": 1.000000000000000001",
    ));
}

#[test]
fn rejects_wrong_workload_container_type() {
    let mut input: Value = serde_json::from_str(EXTRACT).unwrap();
    input["sources"]["page"]["response"]["data"][0]["performance_v3"]["workloads"] = json!([]);
    assert_rejected(&input.to_string());
}

#[test]
fn validates_each_numeric_domain_and_preserves_vendor_units() {
    let mut input: Value = serde_json::from_str(EXTRACT).unwrap();
    let row = &mut input["sources"]["page"]["response"]["data"][0];
    row["evaluations"]["aa_omniscience_index"] = json!(-10);
    row["context_window_tokens"] = serde_json::from_str("1.2e3").unwrap();
    row["performance_v3"]["workloads"]["multi_turn"] = Value::Null;
    row["performance_v3"]["workloads"]["future_workload"] = json!({"future_stat":2});
    let good = input.to_string();
    let output = report(&run(&good));
    let metrics = &output["records"][2]["metrics"];
    assert_eq!(metrics["/evaluations/aa_omniscience_index"]["value"], -10);
    assert_eq!(
        metrics["/context_window_tokens"]["value"].to_string(),
        "1.2e+3"
    );
    assert_eq!(
        metrics["/performance_v3/workloads/multi_turn/mean_output_tokens_per_second"]["state"],
        "absent"
    );
    assert_eq!(
        output["records"][2]["numeric_fields_without_definition"],
        json!([
            "/evaluations/experimental~1with~0punctuation/0/trial",
            "/performance_v3/workloads/future_workload/future_stat"
        ])
    );
    for (field, invalid) in [
        (
            "\"aa_omniscience_index\":-10",
            "\"aa_omniscience_index\":-101",
        ),
        (
            "\"context_window_tokens\":1.2e+3",
            "\"context_window_tokens\":0.1",
        ),
        (
            "\"mean_time_to_first_token_seconds\":2",
            "\"mean_time_to_first_token_seconds\":-2",
        ),
        (
            "\"mean_output_tokens_per_second\":0",
            "\"mean_output_tokens_per_second\":-3",
        ),
        ("\"multi_turn\":null", "\"multi_turn\":false"),
        ("\"ifbench\":null", "\"ifbench\":1.01"),
    ] {
        let changed = good.replace(field, invalid);
        assert_ne!(changed, good, "{field}");
        assert_rejected(&changed);
    }
}
