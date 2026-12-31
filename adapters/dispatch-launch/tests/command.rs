use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn booked_settings_reach_the_process_and_only_a_matching_completed_run_releases_capacity() {
    run_assignment(None);
}

#[test]
fn quota_or_ceiling_cut_while_waiting_for_the_ledger_prevents_launch() {
    run_assignment(Some("quota"));
    run_assignment(Some("ceiling"));
}

#[test]
fn withdrawal_during_project_lookup_prevents_launch() {
    for case in ["late-quota", "late-ceiling", "late-scope", "late-hold"] {
        run_assignment(Some(case));
    }
}

#[test]
fn waiting_for_an_operator_action_cannot_extend_a_stale_grant() {
    run_assignment(Some("spawn-quota"));
    run_assignment(Some("spawn-ceiling"));
}

fn run_assignment(cut: Option<&str>) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let root = home.join(".local/state/task-model-router");
    for path in [
        "state/codex",
        "state/claude",
        ".local/bin",
        ".t3/userdata",
        ".local/state/task-model-router",
    ] {
        fs::create_dir_all(home.join(path)).unwrap();
    }
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 5;
    let shift = |file: &str| {
        [
            1780000060u64,
            1780000050,
            1780000040,
            1780010000,
            1780400000,
            1780200000,
        ]
        .into_iter()
        .fold(file.to_owned(), |s, t| {
            s.replace(&t.to_string(), &(now + t - 1780000060).to_string())
        })
    };
    fs::write(
        home.join("config"),
        include_str!("../../route-plan/fixtures/config.toml"),
    )
    .unwrap();
    for path in ["state/codex/a.json", "state/codex/b.json"] {
        fs::write(
            home.join(path),
            shift(include_str!("../../route-plan/fixtures/codex.json")),
        )
        .unwrap();
    }
    fs::write(
        home.join("state/claude/a.json"),
        shift(include_str!("../../route-plan/fixtures/claude.json")),
    )
    .unwrap();
    fs::write(root.join("identity.key"), [42; 32]).unwrap();
    fs::set_permissions(root.join("identity.key"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(
        root.join("report.json"),
        shift(include_str!("../../route-plan/fixtures/report.json")),
    )
    .unwrap();
    fs::write(
        root.join("t3.inventory.json"),
        shift(include_str!("../../route-plan/fixtures/inventory.json")),
    )
    .unwrap();
    let task: Value =
        serde_json::from_str(include_str!("../../route-plan/fixtures/task.json")).unwrap();
    let assignment = json!({"task":task,"destination":{"consumer":"t3","project":"mcp:project"}});
    fs::write(home.join("task"), assignment.to_string()).unwrap();
    let cli = home.join(".local/bin/t3");
    fs::write(
        &cli,
        r#"#!/bin/sh
set -eu
cat >/dev/null
printf '%s\n' "$@" >> "$HOME/args"
printf '%s\n' '{"threadId":"mcp:thread","runId":"run:one"}'
"#,
    )
    .unwrap();
    fs::set_permissions(cli, fs::Permissions::from_mode(0o700)).unwrap();
    let settings = home.join(".t3/userdata/settings.json");
    fs::write(&settings, "{}").unwrap();
    let db = Connection::open(home.join(".t3/userdata/statev2.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE projection_projects(project_id,default_model_selection_json,deleted_at,archived_at);
        INSERT INTO projection_projects VALUES('mcp:project',NULL,NULL,NULL);
        CREATE TABLE orchestration_v2_projection_threads(thread_id,project_id,created_at,payload_json);
        CREATE TABLE orchestration_v2_projection_messages(message_id,thread_id,run_id,role,payload_json);
        CREATE TABLE orchestration_v2_projection_runs(run_id,thread_id,ordinal,status,payload_json,provider_instance_id);
        CREATE TABLE orchestration_v2_projection_run_attempts(run_id,attempt_id,thread_id,status,provider_instance_id);
        CREATE TABLE orchestration_v2_projection_provider_turns(run_attempt_id,thread_id,status,started_at,completed_at,payload_json);").unwrap();
    let start = |args: &[&str]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_task-model-router"))
            .args(args)
            .current_dir(home)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home)
            .env("HARNESS_SWITCH_CONFIG", home.join("config"))
            .env("HARNESS_SWITCH_DATA_DIR", home.join("data"))
            .env("HARNESS_SWITCH_STATE_DIR", home.join("state"))
            .stdin(if args.first() == Some(&"dispatch") {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(mut input) = child.stdin.take() {
            input.write_all(b"private-input").unwrap();
        }
        child
    };
    let call = |args: &[&str], ok: bool| {
        let out = start(args).wait_with_output().unwrap();
        assert_eq!(
            out.status.success(),
            ok,
            "{:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!String::from_utf8_lossy(&out.stdout).contains("private-input"));
        if ok {
            serde_json::from_slice::<Value>(&out.stdout).unwrap()
        } else {
            assert!(out.stdout.is_empty());
            Value::Null
        }
    };
    let dispatch = ["dispatch", "task"];
    let mut oversize = assignment.to_string();
    oversize.push_str(&" ".repeat(1_048_576));
    oversize.push_str("false");
    fs::write(home.join("oversize"), oversize).unwrap();
    call(&["preview", "oversize"], false);
    assert_eq!(call(&["preview", "task"], true)["status"], "preview");
    call(&dispatch, false);
    fs::write(root.join("t3.enabled"), "mcp:project").unwrap();
    fs::write(&settings,r#"{"projectSettingsOverrides":{"mcp:project":{"defaultModelSelection":{"model":"user"}}}}"#).unwrap();
    call(&dispatch, false);
    fs::write(&settings, "{}").unwrap();
    assert!(!home.join("args").exists());
    if let Some(kind) = cut {
        let lock = fs::File::options()
            .create(true)
            .append(true)
            .open(root.join(if kind.starts_with("spawn-") {
                "spawn.lock"
            } else {
                "ledger/route.lock"
            }))
            .unwrap();
        lock.lock().unwrap();
        let mut pending = start(&dispatch);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        // The parent holds the precise barrier file until the child has
        // opened it. An unrelated wait in the loader or in SQLite does
        // not establish that the launcher reached this boundary.
        let barrier = lock.metadata().unwrap();
        let descriptors = format!("/proc/{}/fd", pending.id());
        while !fs::read_dir(&descriptors).unwrap().flatten().any(|entry| {
            fs::metadata(entry.path())
                .is_ok_and(|m| m.dev() == barrier.dev() && m.ino() == barrier.ino())
        }) {
            assert!(
                pending.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline,
                "dispatch did not reach {kind} barrier"
            );
            std::thread::yield_now();
        }
        let delayed = kind.starts_with("late-");
        if delayed {
            db.execute_batch("BEGIN EXCLUSIVE").unwrap();
            lock.unlock().unwrap();
            while !fs::read_dir(&root).unwrap().any(|entry| {
                entry
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "started")
            }) {
                assert!(
                    pending.try_wait().unwrap().is_none() && std::time::Instant::now() < deadline,
                    "dispatch did not publish its claim for {kind}"
                );
                std::thread::yield_now();
            }
            assert!(!home.join("args").exists());
        }
        let (file, contents) = match kind {
            "late-scope" => (root.join("t3.enabled"), "other".to_string()),
            "late-hold" => (root.join("routing.hold"), "manual".to_string()),
            _ => {
                let quota = kind.ends_with("quota");
                let file = if quota {
                    home.join("state/codex/b.json")
                } else {
                    root.join("t3.inventory.json")
                };
                let mut changed: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
                if quota {
                    changed["windows"]["secondary"]["used"] = json!(1.0);
                } else {
                    changed["pools"][0]["ceiling"] = json!(0);
                }
                (file, changed.to_string())
            }
        };
        let next = file.with_extension("next");
        fs::write(&next, contents).unwrap();
        fs::rename(&next, &file).unwrap();
        if delayed {
            db.execute_batch("COMMIT").unwrap();
        } else {
            lock.unlock().unwrap();
        }
        let out = pending.wait_with_output().unwrap();
        assert!(!out.status.success(), "unexpected success for {kind}");
        assert!(!home.join("args").exists());
        assert_eq!(
            call(&["inspect", "review-42"], true)["attempts"][0]["decision"]["observation"],
            "confirmed_no_start"
        );
        return;
    }
    let result = call(&dispatch, true);
    assert_eq!(result["status"], "accepted", "{result}");
    let target = &result["record"]["attempts"][0]["decision"]["target"];
    assert_eq!(target["model"], "kite");
    assert_eq!(target["effort"], "xhigh");
    assert_eq!(call(&dispatch, true)["status"], "existing");
    let args = fs::read_to_string(home.join("args")).unwrap();
    assert!(args.contains("--model\nkite\n--option\nreasoningEffort=xhigh\n"));
    assert_eq!(args.matches("--model\n").count(), 1);
    assert_eq!(call(&["pause"], true)["status"], "paused");
    assert_eq!(call(&["pause"], true)["status"], "paused");
    assert!(root.join("t3.enabled").exists());
    call(&dispatch, false);
    let resolve = ["reconcile-t3", "review-42", "1"];
    call(&resolve, false);
    db.execute("INSERT INTO orchestration_v2_projection_runs VALUES ('run:one','mcp:thread',1,'completed',?,'codex-auto')",
        [json!({"userMessageId":"user-1","modelSelection":{"instanceId":"codex-auto","model":"kite","options":[{"id":"reasoningEffort","value":"xhigh"},{"id":"serviceTier","value":"default"}]}}).to_string()]).unwrap();
    db.execute_batch("INSERT INTO orchestration_v2_projection_run_attempts VALUES ('run:one','a','mcp:thread','completed','codex-auto')").unwrap();
    call(&resolve, false);
    db.execute("INSERT INTO orchestration_v2_projection_provider_turns VALUES ('a','mcp:thread','completed',1,2,?)",
        [json!({"model":"kite","turnTokenUsage":{"models":["kite"],"usageStatus":"complete","usageScope":"main_agent","inputTokens":20,"outputTokens":6}}).to_string()]).unwrap();
    // A matching run ID alone does not establish which work was executed.
    call(&resolve, false);
    let branch = args
        .lines()
        .find(|line| line.starts_with("router/route-"))
        .unwrap();
    db.execute("INSERT INTO orchestration_v2_projection_threads VALUES ('mcp:thread','mcp:project',datetime('now'),?)",
        [json!({"branch":branch}).to_string()]).unwrap();
    db.execute("INSERT INTO orchestration_v2_projection_messages VALUES ('user-1','mcp:thread','run:one','user',?)",
        [json!({"text":"unrelated work"}).to_string()]).unwrap();
    call(&resolve, false);
    db.execute(
        "UPDATE orchestration_v2_projection_messages SET payload_json=?",
        [json!({"text":"private-input"}).to_string()],
    )
    .unwrap();
    call(&["inspect-github", "review-42", "1"], false);
    for tier in ["priority", "unexpected"] {
        db.execute("UPDATE orchestration_v2_projection_runs SET payload_json=json_set(payload_json,'$.modelSelection.options[1].value',?)",[tier]).unwrap();
        call(&resolve, false);
        assert!(call(&["inspect", "review-42"], true)["attempts"][0]["resolved_at"].is_null());
    }
    db.execute_batch("UPDATE orchestration_v2_projection_runs SET payload_json=json_set(payload_json,'$.modelSelection.options[1].value','default')").unwrap();
    let observed = call(&resolve, true);
    let receipt = root.join(format!("{}.json", branch.strip_prefix("router/").unwrap()));
    fs::rename(&receipt, receipt.with_extension("lost")).unwrap();
    assert_eq!(call(&resolve, true), observed);
    let recovered: Value =
        serde_json::from_slice(&fs::read(receipt.with_extension("verified")).unwrap()).unwrap();
    assert_eq!(recovered, observed["receipt"]);
    assert_eq!(observed["proof"]["verdict"], "model_confirmed");
    assert!(observed["proof"]["observed_effort"].is_null());
    assert_eq!(call(&resolve, true), observed);
    assert_eq!(
        call(&["inspect", "review-42"], true)["attempts"][0]["decision"]["observation"]["stopped"]
            ["usage"]["output_tokens"],
        6
    );
    assert_eq!(fs::read_to_string(home.join("args")).unwrap(), args);
}
