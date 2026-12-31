use super::*;
use router_dispatch_state::{Capacity, Offer, Pool, Window, WindowUsage};

impl Host {
    fn dispatch(
        &self,
        request: &Request,
        n: u8,
        destination: &Destination,
        brief: &[u8],
        admit: impl FnOnce() -> Result<Admission>,
    ) -> Result<ResultOfLaunch> {
        self.dispatch_checked(request, n, destination, brief, || {
            Ok((admit()?, |_: &Target| Ok(())))
        })
    }
}

fn staging(script: &str) -> (tempfile::TempDir, Host, Request, Destination, Offer) {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join(".local/state/task-model-router");
    fs::create_dir_all(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(path.join("t3.enabled"), "mcp:project").unwrap();
    let dir = tmp.path().join(".t3/userdata");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("settings.json"), "{}").unwrap();
    rusqlite::Connection::open(dir.join("statev2.sqlite")).unwrap()
        .execute_batch("CREATE TABLE projection_projects(project_id,default_model_selection_json,deleted_at,archived_at);
        INSERT INTO projection_projects VALUES('mcp:project',NULL,NULL,NULL);").unwrap();
    let program = tmp.path().join(".local/bin/t3");
    fs::create_dir_all(program.parent().unwrap()).unwrap();
    fs::write(
        &program,
        format!(
            "#!/bin/sh\nset -eu\ncat >/dev/null\nprintf x >> '{}'\n{script}\n",
            path.join("calls").display()
        ),
    )
    .unwrap();
    fs::set_permissions(program, fs::Permissions::from_mode(0o700)).unwrap();
    let host = Host::open(tmp.path().to_owned()).unwrap();
    let request = Request {
        id: "job".into(),
        consumer: Consumer::T3,
        task_class: "coding".into(),
        required_capabilities: vec![],
        pin: None,
        session_id: None,
        ttl_seconds: 60,
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let offer = Offer {
        target: Target {
            provider: Provider::Codex,
            model: "example".into(),
            effort: "high".into(),
        },
        capacity: Capacity {
            pool: Pool::Codex,
            source_id: "account".into(),
            ceiling: 1,
            available: true,
            observed_at: now,
            max_age_seconds: 120,
            required_windows: vec!["weekly".into()],
            windows: vec![Window {
                name: "weekly".into(),
                observed_at: now,
                reset_at: now + 600,
                usage: WindowUsage::Percent { used_bps: 500 },
            }],
        },
        policy_version: "p1".into(),
        evidence_version: "e1".into(),
        reasons: vec!["quality".into()],
    };
    (
        tmp,
        host,
        request,
        Destination::T3 {
            project: "mcp:project".into(),
        },
        offer,
    )
}

#[test]
fn the_only_launch_survives_lost_replies_and_disabled_routing() {
    for (script, accepted) in [
        ("echo '{\"threadId\":\"mcp:launch:example\"}'", true),
        (
            r#"echo '{"threadId":"mcp:launch:example","runId":"run:thread:mcp%3Alaunch%3Aexample:ordinal:1"}'"#,
            true,
        ),
        ("echo '{' ", false),
        ("exit 1", false),
    ] {
        let (tmp, host, r, d, offer) = staging(script);
        let run = |h: &Host| {
            h.dispatch(&r, 1, &d, b"private input", || {
                h.store
                    .admit(&r, 1, std::slice::from_ref(&offer))
                    .map_err(|_| "admission")
            })
        };
        let result = run(&host);
        assert_eq!(
            matches!(result, Ok(ResultOfLaunch::Accepted(_))),
            accepted,
            "{result:?}"
        );
        let after = Host::open(tmp.path().to_owned()).unwrap();
        assert!(matches!(run(&after), Ok(ResultOfLaunch::Existing(_))));
        assert!(
            after
                .dispatch(&r, 1, &d, b"different brief", || after
                    .store
                    .admit(&r, 1, std::slice::from_ref(&offer))
                    .map_err(|_| "admission"))
                .is_err()
        );
        assert!(
            !String::from_utf8_lossy(
                &fs::read(host.root.join(format!("{}.started", key(&r.id, 1)))).unwrap()
            )
            .contains("private input")
        );
        let prior = after
            .store
            .inspect("job")
            .unwrap()
            .unwrap()
            .attempts
            .remove(0);
        assert!(
            after
                .dispatch(&r, 1, &d, b"private input", || Ok(Admission::Created(
                    prior
                )))
                .is_err()
        );
        fs::rename(host.root.join("t3.enabled"), host.root.join("t3.disabled")).unwrap();
        assert!(
            after
                .dispatch(&r, 1, &d, b"test", || panic!("disabled"))
                .is_err()
        );
        assert_eq!(fs::read(host.root.join("calls")).unwrap(), b"x");
        assert_eq!(after.store.unresolved().unwrap().len(), 1);
        assert!(
            !fs::read_to_string(host.ledger().join("dispatch.json"))
                .unwrap()
                .contains("private input")
        );
    }
}

#[test]
fn withdrawal_during_admission_never_launches_and_frees_the_reservation() {
    let (_tmp, host, mut r, d, offer) = staging("exit 1");
    r.session_id = Some("old".into());
    assert!(
        host.dispatch(&r, 1, &d, b"test", || panic!("continuation"))
            .is_err()
    );
    r.session_id = None;
    let result = host.dispatch(&r, 1, &d, b"test", || {
        let admission = host.store.admit(&r, 1, &[offer]).unwrap();
        fs::rename(host.root.join("t3.enabled"), host.root.join("t3.disabled")).unwrap();
        Ok(admission)
    });
    assert!(result.is_err());
    assert!(host.store.unresolved().unwrap().is_empty());
    assert!(!host.root.join("calls").exists());
    let a = host
        .store
        .inspect("job")
        .unwrap()
        .unwrap()
        .attempts
        .remove(0);
    assert_eq!(
        a.decision.unwrap().observation,
        Some(Event::ConfirmedNoStart)
    );
}

#[test]
fn github_holds_block_before_reserving() {
    let (_tmp, host, mut request, _, _) = staging("exit 1");
    request.consumer = Consumer::Github;
    let task = Destination::Github {
        repo: "TogetherWeOwn/test".into(),
        public_approved: true,
        revision: "a".repeat(40),
        checks: vec!["cargo test".into()],
    };
    fs::write(host.root.join("github.enabled"), "TogetherWeOwn/test").unwrap();
    let check = || host.dispatch(&request, 1, &task, b"example", || panic!("queue is held"));
    assert!(check().is_err());
    let state = host.home.join("ops/gh-codex-gateway/state");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("passes-on"), "").unwrap();
    fs::write(state.join("queue-hold.json"), r#"{"until":4102444800}"#).unwrap();
    assert!(check().is_err());
    fs::write(state.join("queue-hold.json"), "{}").unwrap();
    assert!(check().is_err());
    fs::write(state.join("queue-hold.json"), r#"{"until":1}"#).unwrap();
    fs::write(state.join("passes-stopped"), "").unwrap();
    assert!(check().is_err());
}

#[test]
fn an_override_added_after_admission_stops_the_process() {
    let (_tmp, host, r, d, offer) = staging("exit 1");
    let result = host.dispatch(&r, 1, &d, b"test", || {
        let admission = host.store.admit(&r, 1, &[offer]).unwrap();
        fs::write(
            host.home.join(".t3/userdata/settings.json"),
            r#"{"fallbackModelSelection":{"model":"alternate"}}"#,
        )
        .unwrap();
        Ok(admission)
    });
    assert!(result.is_err());
    assert!(!host.root.join("calls").exists());
    assert!(host.store.unresolved().unwrap().is_empty());
}

#[test]
fn the_claim_fences_retries_without_holding_the_control_lock_during_launcher_io() {
    let (_tmp, host, r, d, offer) = staging("echo '{\"threadId\":\"mcp:example\"}'");
    let script = host.home.join(".local/bin/t3");
    fs::write(&script,format!("#!/bin/sh\nset -eu\ncat >/dev/null\nflock -n '{}' true\necho '{{\"threadId\":\"mcp:example\"}}'\n",host.root.join("launcher.lock").display())).unwrap();
    let result = host.dispatch(&r, 1, &d, b"job", || {
        host.store.admit(&r, 1, &[offer]).map_err(|_| "admission")
    });
    assert!(matches!(result, Ok(ResultOfLaunch::Accepted(_))));
    assert_eq!(host.store.unresolved().unwrap().len(), 1);
}

#[test]
fn status_refresh_observes_only_a_live_rotation_and_keeps_paths_separate() {
    let (_tmp, host, _, _, _) = staging("exit 1");
    let script = host.home.join(".local/bin/harness-switch");
    let path = host.root.join("observations");
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let report = serde_json::json!({"version":1,"clis":[{"cli":"codex","accounts":[{
        "account":"a","home":"path","disabled":false,"disabled_since":null,
        "rank":1,"signed_out_since":null,"blocked_until":null,
        "options":{"cordon":false,"ends_at":null},
        "windows":[{"used_percent":10.0,"rolled_over":false}]
    }]}]});
    let stub = |v: &Value| {
        let log = host.root.join("calls");
        fs::write(&script,format!("#!/bin/sh\nset -eu\n[ \"$*\" = 'status codex --json' ]\necho \"${{HARNESS_SWITCH_STATE_DIR:-standard}}\" >> '{}'\necho '{}'\n",log.display(),v)).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    };
    stub(&report);
    let status = host.observe_codex().unwrap();
    assert_eq!(status["accounts"], 1);
    let expected = format!("standard\n{}\nstandard\n", path.display());
    assert_eq!(
        fs::read_to_string(host.root.join("calls")).unwrap(),
        expected
    );
    let mut held = report;
    held["clis"][0]["accounts"][0]["disabled"] = Value::Bool(true);
    stub(&held);
    assert!(host.observe_codex().is_err());
    host.pause().unwrap();
    assert!(host.observe_codex().is_err());
    assert_eq!(
        fs::read_to_string(host.root.join("calls")).unwrap(),
        expected + "standard\n"
    );
}

#[test]
fn operator_pause_interrupts_delayed_admission_before_spawn() {
    let (_tmp, host, req, dest, offer) = staging("exit 1");
    let (begin, wait) = std::sync::mpsc::channel();
    let (done, pause) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let operator = Host::open(host.home.clone()).unwrap();
        scope.spawn(move || {
            wait.recv().unwrap();
            let _ = done.send(operator.pause());
        });
        let result = host.dispatch(&req, 1, &dest, b"job", || {
            begin.send(()).unwrap();
            pause
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap()?;
            host.store.admit(&req, 1, &[offer]).map_err(|_| "admission")
        });
        assert!(matches!(result, Err("routing paused")));
    });
    assert!(!host.root.join("calls").exists());
    assert!(host.store.unresolved().unwrap().is_empty());
    assert!(Host::open(host.home.clone()).unwrap().check(&dest).is_err());
}

#[test]
fn recovered_identity_and_reply_must_agree_in_either_order_across_restart() {
    for projection_first in [false, true] {
        for (thread, run, compatible) in [
            ("t", Some("run-one"), true),
            ("t", None, true),
            ("other", None, false),
            ("t", Some("run-two"), false),
        ] {
            let (_tmp, host, _, _, _) = staging("exit 1");
            let reply = Receipt::T3 {
                thread_id: thread.into(),
                run_id: run.map(String::from),
            };
            let proof = Receipt::T3 {
                thread_id: "t".into(),
                run_id: Some("run-one".into()),
            };
            let issue = |host: &Host, projection| {
                let _guard = host.guard().unwrap();
                if projection {
                    host.commit_receipt("test", &proof, ReceiptSource::Projection)
                } else {
                    host.commit_receipt("test", &reply, ReceiptSource::Launcher)
                }
            };
            issue(&host, projection_first).unwrap();
            let reopened = Host::open(host.home.clone()).unwrap();
            for _ in 0..2 {
                assert_eq!(issue(&reopened, !projection_first).is_ok(), compatible);
                assert_eq!(host.root.join("routing.hold").exists(), !compatible);
            }
            for (file, expected) in [("test.verified", proof), ("test.json", reply)] {
                assert_eq!(
                    operation::read::<Receipt>(host.root.join(file)).unwrap(),
                    expected
                );
            }
        }
    }
}
