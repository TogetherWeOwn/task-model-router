use serde_json::Value;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn local_collection_and_recovery_only_authorize_one_start() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 5;
    let write = |path: &str, text: &str| {
        let shifted = [
            1780000060, 1780000050, 1780000040, 1780010000, 1780400000, 1780200000,
        ]
        .into_iter()
        .fold(text.to_string(), |s, n| {
            s.replace(&n.to_string(), &(now + n - 1780000060).to_string())
        });
        fs::write(root.join(path), shifted).unwrap();
    };
    fs::create_dir_all(root.join("state/codex")).unwrap();
    fs::create_dir_all(root.join("state/claude")).unwrap();
    fs::write(root.join("key"), [42; 32]).unwrap();
    fs::set_permissions(root.join("key"), fs::Permissions::from_mode(0o600)).unwrap();
    write("config", include_str!("../fixtures/config.toml"));
    write("inventory", include_str!("../fixtures/inventory.json"));
    write("state/codex/a.json", include_str!("../fixtures/codex.json"));
    write("state/codex/b.json", include_str!("../fixtures/codex.json"));
    write(
        "state/claude/a.json",
        include_str!("../fixtures/claude.json"),
    );
    write("report", include_str!("../fixtures/report.json"));
    let invoke = |args: &[&str], input: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_route-plan"))
            .args(args)
            .current_dir(root)
            .env("HARNESS_SWITCH_CONFIG", root.join("config"))
            .env("HARNESS_SWITCH_DATA_DIR", root.join("data"))
            .env("HARNESS_SWITCH_STATE_DIR", root.join("state"))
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
    };
    let run = |args: &[&str], input: &str| -> Value {
        let output = invoke(args, input);
        assert!(output.status.success(), "{:?}", output.stderr);
        assert!(output.stderr.is_empty());
        let text = String::from_utf8(output.stdout).unwrap();
        for secret in [
            "account_id",
            "benchmark-a",
            "source_id",
            "private-session",
            "used_bps",
            "private-run",
            "windows",
        ] {
            assert!(!text.contains(secret));
        }
        serde_json::from_str(&text).unwrap()
    };
    let task = include_str!("../fixtures/task.json").replace(
        "\"consumer\"",
        "\"session_id\":\"private-session\",\"consumer\"",
    );
    let preview = ["preview", "inventory", "report", "key"];
    let args = ["admit", "history", "inventory", "report", "key"];
    assert_eq!(run(&preview, &task)["status"], "preview");
    assert!(!root.join("history").exists());
    let bad = invoke(&args, "{\"private\":42}");
    assert!(!bad.status.success() && bad.stdout.is_empty());
    assert!(!String::from_utf8(bad.stderr).unwrap().contains("private"));
    let created = run(&args, &task);
    assert_eq!(created["status"], "created");
    let replay = run(&args, &task);
    assert_eq!(replay["status"], "existing");
    assert_eq!(created["attempt"], replay["attempt"]);
    assert_eq!(
        run(&["inspect", "history", "review-42"], "")["record"]["attempts"][0],
        created["attempt"]
    );
    assert_eq!(
        run(&["recover", "history"], "")["records"][0]["id"],
        "review-42"
    );
    let reconcile = ["reconcile", "history", "review-42", "1"];
    let started = run(
        &reconcile,
        r#"{"started":{"run_id":"private-run","model":"kite"}}"#,
    );
    assert_eq!(started["attempt"]["decision"]["state"], "started");
    let stopped = run(
        &reconcile,
        r#"{"stopped":{"actual":{"run_id":"private-run"},"outcome":"success"}}"#,
    );
    assert_eq!(stopped["attempt"]["decision"]["state"], "stopped");
    assert_eq!(
        run(&["recover", "history"], "")["records"],
        serde_json::json!([])
    );
}
