use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::process::Command;

fn run(db: &Connection, consumer: &str, owner: &str, key: &str) -> Option<Value> {
    let output = Command::new(env!("CARGO_BIN_EXE_launch-proof"))
        .args([consumer, db.path().unwrap(), owner, key])
        .output()
        .unwrap();
    for stream in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(stream).contains("private-value"));
    }
    if !output.status.success() {
        assert!(output.stdout.is_empty());
        return None;
    }
    Some(serde_json::from_slice(&output.stdout).unwrap())
}

fn t3(db: &Connection) {
    db.execute_batch("
        CREATE TABLE orchestration_v2_projection_runs(run_id, thread_id, status, payload_json, provider_instance_id);
        CREATE TABLE orchestration_v2_projection_run_attempts(run_id, attempt_id, thread_id, status, provider_instance_id);
        CREATE TABLE orchestration_v2_projection_provider_turns(run_attempt_id, thread_id, status, started_at, completed_at, payload_json);
        INSERT INTO orchestration_v2_projection_run_attempts VALUES ('r','a','t','completed','codex-auto');").unwrap();
    let data = json!({"prompt":"private-value", "modelSelection":{"instanceId":"codex-auto",
        "model":"expected","options":[{"id":"reasoningEffort","value":"high"}]}});
    db.execute(
        "INSERT INTO orchestration_v2_projection_runs VALUES ('r','t','completed',?,'codex-auto')",
        [data.to_string()],
    )
    .unwrap();
}

#[test]
fn the_requested_model_is_not_proof_of_a_turn() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db = Connection::open(tmp.path()).unwrap();
    t3(&db);
    assert_eq!(run(&db, "t3", "t", "r").unwrap()["verdict"], "unconfirmed");
    db.execute("INSERT INTO orchestration_v2_projection_provider_turns VALUES ('a','t','completed',1,2,'{}')", []).unwrap();
    assert_eq!(run(&db, "t3", "t", "r").unwrap()["verdict"], "unconfirmed");
    assert!(run(&db, "t3", "other", "r").is_none());
    for (model, expected) in [("actual", "mismatch"), ("expected", "model_confirmed")] {
        let turn = json!({"model":model, "turnTokenUsage":{"models":[model],
            "usageStatus":"complete","usageScope":"main_agent","inputTokens":17,"outputTokens":5}});
        db.execute(
            "UPDATE orchestration_v2_projection_provider_turns SET payload_json=?",
            [turn.to_string()],
        )
        .unwrap();
        let receipt = run(&db, "t3", "t", "r").unwrap();
        assert_eq!(receipt["verdict"], expected);
        assert_eq!(receipt["observed_model"], model);
        assert_eq!(receipt["launch_effort"], "high");
        assert!(receipt["observed_effort"].is_null());
        assert_eq!(receipt["usage"]["input_tokens"], 17);
    }
    db.execute("UPDATE orchestration_v2_projection_provider_turns SET payload_json=json_set(payload_json, '$.turnTokenUsage.models[0]', 'other')", []).unwrap();
    assert_eq!(run(&db, "t3", "t", "r").unwrap()["verdict"], "mismatch");
    db.execute(
        "UPDATE orchestration_v2_projection_provider_turns SET thread_id='other'",
        [],
    )
    .unwrap();
    assert!(run(&db, "t3", "t", "r").is_none());
}

#[test]
fn a_retry_needs_reconciliation_even_if_the_last_turn_succeeded() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db = Connection::open(tmp.path()).unwrap();
    t3(&db);
    db.execute("INSERT INTO orchestration_v2_projection_run_attempts VALUES ('r','b','t','completed','codex-auto')", []).unwrap();
    assert!(run(&db, "t3", "t", "r").is_none());
}

#[test]
fn registered_attempts_are_not_provider_acknowledgements() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db = Connection::open(tmp.path()).unwrap();
    db.execute("CREATE TABLE attempts(id, job BLOB, grant BLOB)", [])
        .unwrap();
    let data = json!({"job_identity":"attempt","task":"task","model":"small","harness":"codex",
        "state":"revoked","reasoning_effort":"medium","inherited_calls":7,"requests_used":8,"work":"private-value"});
    db.execute(
        "INSERT INTO attempts VALUES ('attempt',?,?)",
        params![data.to_string().into_bytes(), "private-value"],
    )
    .unwrap();
    let receipt = run(&db, "github", "task", "attempt").unwrap();
    assert_eq!(receipt["verdict"], "unconfirmed");
    assert_eq!(receipt["launch_effort"], "medium");
    assert_eq!(receipt["launch_model"], "small");
    assert!(receipt["observed_model"].is_null());
    assert!(run(&db, "github", "other", "attempt").is_none());
    assert!(run(&db, "github", "task", "invalid").is_none());
}

#[test]
fn compare_the_recorded_launch_to_the_independent_reservation() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db = Connection::open(tmp.path()).unwrap();
    t3(&db);
    db.execute("INSERT INTO orchestration_v2_projection_provider_turns VALUES ('a','t','completed',1,2,?)",
      [json!({"model":"expected","turnTokenUsage":{"models":["expected"],"usageStatus":"complete",
      "usageScope":"main_agent","inputTokens":17,"outputTokens":5}}).to_string()]).unwrap();
    let proof = launch_proof::t3(tmp.path(), "t", "r").unwrap();
    for (provider, model, effort) in [
        ("other", "expected", "high"),
        ("codex-auto", "other", "high"),
        ("codex-auto", "expected", "low"),
    ] {
        assert_eq!(
            proof.compare(provider, model, effort),
            launch_proof::Verdict::Mismatch
        );
    }
    assert_eq!(
        proof.compare("codex-auto", "expected", "high"),
        launch_proof::Verdict::ModelConfirmed
    );
    db.execute(
        "UPDATE orchestration_v2_projection_provider_turns SET completed_at=0",
        [],
    )
    .unwrap();
    assert_eq!(run(&db, "t3", "t", "r").unwrap()["verdict"], "unconfirmed");
    db.execute(
        "UPDATE orchestration_v2_projection_provider_turns SET completed_at=3,thread_id=NULL",
        [],
    )
    .unwrap();
    assert!(run(&db, "t3", "t", "r").is_none());
}

#[test]
fn absent_database_is_never_created() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing");
    assert!(launch_proof::t3(&missing, "t", "r").is_err());
    assert!(launch_proof::github(&missing, "t", "r").is_err());
    assert!(!missing.exists());
}

#[test]
fn github_retries_never_look_like_a_lone_registration() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let db = Connection::open(tmp.path()).unwrap();
    db.execute("CREATE TABLE attempts(id, job BLOB)", [])
        .unwrap();
    for (task, attempt) in [("t", "a"), ("elsewhere", "z"), ("t", "b")] {
        let row = json!({"job_identity":attempt,"task":task,"model":"model","harness":"codex","reasoning_effort":"low","state":"pending"});
        db.execute(
            "INSERT INTO attempts VALUES (?,?)",
            params![attempt, row.to_string().into_bytes()],
        )
        .unwrap();
    }
    assert!(run(&db, "github", "elsewhere", "z").is_some());
    for id in ["a", "b"] {
        assert!(run(&db, "github", "t", id).is_none())
    }
}

#[cfg(unix)]
#[test]
fn non_utf8_operating_system_strings_do_not_reach_diagnostics() {
    use std::os::unix::ffi::OsStrExt;
    let marker = std::ffi::OsStr::from_bytes(b"private-value-\xff");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(marker);
    let db = Connection::open(&path).unwrap();
    t3(&db);
    let binary = env!("CARGO_BIN_EXE_launch-proof");
    let ok = Command::new(binary)
        .arg("t3")
        .arg(&path)
        .args(["t", "r"])
        .output()
        .unwrap();
    assert!(ok.status.success());
    assert!(ok.stderr.is_empty());
    for position in [0, 2, 3] {
        let mut args = [
            std::ffi::OsStr::new("t3"),
            path.as_os_str(),
            "t".as_ref(),
            "r".as_ref(),
        ];
        args[position] = marker;
        let output = Command::new(binary).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("private-value"));
    }
}
