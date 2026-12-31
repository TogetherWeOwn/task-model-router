use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

fn invoke(root: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_harness-usage"))
        .env("HARNESS_SWITCH_CONFIG", root.join("config.toml"))
        .env("HARNESS_SWITCH_DATA_DIR", root.join("data"))
        .env("HARNESS_SWITCH_STATE_DIR", root.join("state"))
        .arg(root.join("key"))
        .arg("600")
        .output()
        .unwrap()
}

#[test]
fn cli_reads_the_active_roster_and_emits_only_the_versioned_contract() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    fs::create_dir_all(root.join("state/antigravity")).unwrap();
    fs::create_dir_all(root.join("data/accounts/claude/private-managed")).unwrap();
    fs::write(root.join("key"), [91; 32]).unwrap();
    fs::set_permissions(root.join("key"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(
        root.join("config.toml"),
        r#"
[api]
management_key = "sensitive-api-field"
[codex]
default_account = false
[claude]
default_account = false
[claude.accounts.private-managed]
ends_at = 2020-01-02T03:04:05+05:30
[antigravity]
homes = ["/nonexistent/private-login-home"]
[antigravity.accounts.private-login-home]
cordon = true
"#,
    )
    .unwrap();
    fs::write(
        root.join("state/antigravity/private-login-home.json"),
        include_bytes!("fixtures/antigravity.json"),
    )
    .unwrap();
    fs::write(root.join("state/antigravity/orphan.json"), "invalid json").unwrap();

    let result = invoke(root);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.stderr.is_empty());
    assert_eq!(result.stdout.last(), Some(&b'\n'));
    let contract: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(contract["schema_version"], 1);
    assert_eq!(contract["max_age_seconds"], 600);
    assert!(contract["capture_started_at_us"].as_u64() <= contract["captured_at_us"].as_u64());
    let statuses = contract["statuses"].as_array().unwrap();
    assert_eq!(statuses.len(), 3);
    assert_eq!(statuses[0]["pool"], "claude_code");
    assert_eq!(statuses[0]["account_state"], "ended");
    assert_eq!(statuses[1]["pool"], "antigravity_gemini");
    assert_eq!(statuses[1]["account_state"], "cordoned");
    assert_eq!(statuses[2]["pool"], "antigravity_third_party");
    assert_eq!(statuses[1]["account_id"], statuses[2]["account_id"]);
    assert_eq!(statuses[1]["windows"][0]["state"], "expired");
    assert_eq!(statuses[2]["windows"][0]["state"], "stale");
    let stdout = String::from_utf8(result.stdout).unwrap();
    assert!(!stdout.contains("private-"));
    assert!(!stdout.contains("sensitive-api-field"));

    // A selected cache path may never follow a link to another file.
    fs::rename(
        root.join("state/antigravity/private-login-home.json"),
        root.join("outside-cache"),
    )
    .unwrap();
    symlink(
        root.join("outside-cache"),
        root.join("state/antigravity/private-login-home.json"),
    )
    .unwrap();
    let result = invoke(root);
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stdout.is_empty());
    assert_eq!(
        result.stderr,
        b"harness-usage: could not read local harness-switch metadata\n"
    );
}

#[test]
fn cli_accepts_default_roster_with_whitespace_only_toml() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("key"), [91; 32]).unwrap();
    fs::set_permissions(root.join("key"), fs::Permissions::from_mode(0o600)).unwrap();

    let mut reports = Vec::new();
    for config in ["# defaults\n", "\t \n", ""] {
        fs::write(root.join("config.toml"), config).unwrap();
        let result = invoke(root);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        reports.push(report["statuses"].clone());
    }
    assert_eq!(reports[0].as_array().unwrap().len(), 4);
    assert!(reports.iter().all(|report| report == &reports[0]));
}

#[test]
fn cli_rejects_configuration_the_wrapper_cannot_use() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("key"), [91; 32]).unwrap();
    fs::set_permissions(root.join("key"), fs::Permissions::from_mode(0o600)).unwrap();

    for config in [
        "[codex]\nsticky_seconds = 'bad'\n",
        "[codex]\nsticky_seconds = -1\n",
        "[codex]\nnew_session_max_used = 1.01\n",
        "[codex]\nstrategy = 'unknown'\n",
        "[codex]\nunrecognized = true\n",
        "[codex.accounts.default]\npriority = false\n",
        "[api]\nmanagement_key_file = true\n",
    ] {
        fs::write(root.join("config.toml"), config).unwrap();
        let result = invoke(root);
        assert_eq!(result.status.code(), Some(1), "{config:?}");
        assert!(result.stdout.is_empty());
        assert_eq!(
            result.stderr,
            b"harness-usage: invalid harness-switch configuration\n"
        );
    }
}
