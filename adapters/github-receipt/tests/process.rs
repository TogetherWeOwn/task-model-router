use github_receipt::{ClosureAuthority, ClosureIdentity, Error, InspectionRequest, Reader};
use router_dispatch_state::{Admission, Event, Outcome, Store};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const ID: &str = "synthetic-change";
const REPO: &str = "TogetherWeOwn/synthetic-change";
const ORDER: &str = "route-5590ef8751fba23bc895b08e87cff7ee11edd9ba";
const JID: &str = "job-route-5590ef8751fba23bc895b0-a1-b9e36d25bc76";
const REV: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const CONTROL: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
// Generated with Python json.dumps(sort_keys=True, separators=(",", ":")).
const ORDER_DIGEST: &str = "2781d489542c4b1be99b705f2f6d2b7e7472c0a68e7a121cbb1253a0c7989eb9";
const PROMPT: &str = "Synthetic brief with café, 雪, and 🎵.\nAcceptance checks\ncargo test\nSynthetic instructions.";
const PROMPT_DIGEST: &str = "d8cb213d087b61487012c58aced5bba86a63048fe903ee86d71c5e9c145ec11b";
const BRIEF_DIGEST: &str = "6d79c92d729ad96fbd0b747ea22b25c5912b658db76fdd80e021b166af380758";

struct Fixture {
    root: tempfile::TempDir,
    folder: PathBuf,
    db_path: PathBuf,
    store: Store,
    now: u64,
    request: Value,
    order: Value,
    round: Value,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let db_path = root.path().join("attempts.db");
        Connection::open(&db_path).unwrap().execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE attempts(id TEXT PRIMARY KEY, job BLOB NOT NULL, lease TEXT, grant BLOB);",
        ).unwrap();
        let folder = root.path().join("orders").join(ORDER);
        fs::create_dir_all(&folder).unwrap();
        let store = Store::open(root.path().join("ledger")).unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let assignment = serde_json::from_value(json!({
            "id": ID, "consumer": "github", "task_class": "patch",
            "required_capabilities": ["patch"], "ttl_seconds": 60,
        }))
        .unwrap();
        let offer = serde_json::from_value(json!({
            "target": {"provider": "codex", "model": "synthetic-model", "effort": "high"},
            "policy_version": "v1", "evidence_version": "v1", "reasons": ["eligible"],
            "capacity": {
                "pool": "codex", "source_id": "fixture", "ceiling": 1, "available": true,
                "observed_at": now, "max_age_seconds": 60, "required_windows": ["short"],
                "windows": [{
                    "name": "short", "observed_at": now, "reset_at": now + 60,
                    "usage": {"kind": "percent", "used_bps": 50},
                }],
            },
        }))
        .unwrap();
        let Admission::Created(attempt) = store.admit(&assignment, 1, &[offer]).unwrap() else {
            panic!("fixture could not reserve")
        };
        let decided = attempt
            .decided_at
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let task = format!("job-{ORDER}-r1");
        let order = json!({
            "id": ORDER, "repo": REPO, "revision": REV, "base": "main",
            "origin": "task-model-router", "title": ORDER, "target": "github", "mode": "patch",
            "public": true, "brief": "Synthetic brief with café, 雪, and 🎵.",
            "checks": ["cargo test"], "minutes": 60, "calls": 140, "rounds": 3,
            "save_only": false, "harness": "codex", "model": "synthetic-model", "effort": "high",
        });
        let round = json!({
            "key": task, "task": task, "kind": "order", "order_id": ORDER,
            "order_digest": ORDER_DIGEST, "repo": REPO, "revision": REV, "mode": "patch",
            "state": "queued", "attempts": 0, "verify_cmds": ["cargo test"],
            "max_requests": 140, "ttl_seconds": 3600, "prompt_hash": PROMPT_DIGEST, "harness": "codex",
            "model": "synthetic-model", "effort": "high",
        });
        let fixture = Self {
            root,
            folder,
            db_path,
            store,
            now: decided,
            order,
            round,
            request: json!({
                "receipt": {"consumer": "github", "order_id": ORDER},
                "attempt": 1,
                "change": {
                    "repo": REPO, "revision": REV, "checks": ["cargo test", "cargo test"],
                    "brief_sha256": BRIEF_DIGEST,
                },
            }),
        };
        fixture.write("request.json", &fixture.order);
        fixture.write(&format!("{task}.json"), &fixture.round);
        fs::write(fixture.folder.join(format!("{task}.txt")), PROMPT).unwrap();
        fixture.write(
            "current.json",
            &json!({
                "n": 1, "key": task, "phase": "submitted", "since": decided, "previous": null,
            }),
        );
        fs::write(fixture.folder.join("read-by-script"), b"").unwrap();
        fixture
    }

    fn write(&self, name: &str, data: &Value) {
        fs::write(self.folder.join(name), serde_json::to_vec(data).unwrap()).unwrap();
    }

    fn registry_row(bound: bool) -> Value {
        let task = format!("job-{ORDER}-r1");
        let mut row = json!({
            "job_identity": JID, "task": task, "repository": REPO, "repository_id": "900",
            "target_revision": REV,
            "mode": "patch", "attempt": 1, "ref": format!("refs/heads/gh-codex-agent/{JID}"),
            "sha": CONTROL, "run_attempt": "1", "state": "authorized", "harness": "codex",
            "model": "synthetic-model", "reasoning_effort": "high", "max_requests": 140,
            "ttl_seconds": 3600, "resume_from": null, "seed": null,
            "job_workflow_ref": format!("{REPO}/.github/workflows/codex-agent.yml@refs/heads/gh-codex-agent/{JID}"),
            "job_workflow_sha": CONTROL, "work": {
                "prompt": format!("Gateway instructions.\n{PROMPT}"),
                "trusted_verify_commands": ["cargo test"],
            },
        });
        if bound {
            row["state"] = json!("revoked");
            row["oidc_run_id"] = json!("910");
            row["oidc_run_attempt"] = json!("1");
            row["oidc_sha"] = json!(CONTROL);
        }
        row
    }

    fn set_row(&self, id: &str, row: &Value) {
        self.set_raw(id, &serde_json::to_vec(row).unwrap());
    }

    fn set_raw(&self, id: &str, row: &[u8]) {
        Connection::open(&self.db_path)
            .unwrap()
            .execute(
                "INSERT OR REPLACE INTO attempts(id, job, grant) VALUES(?1, ?2, X'0000')",
                params![id, row],
            )
            .unwrap();
    }

    fn completion(&self) -> Value {
        let branch = format!("gh-codex-agent/{JID}");
        json!({
            "observed_at": self.now, "matching_runs": 1, "jobs_in_attempt": 1,
            "run": {
                "repo": REPO, "repository_id": 900, "id": 910, "run_attempt": 1, "head_sha": CONTROL,
                "head_branch": branch, "event": "push",
                "workflow_path": ".github/workflows/codex-agent.yml",
                "status": "completed", "conclusion": "success",
            },
            "job": {
                "id": 920, "run_id": 910, "run_attempt": 1, "head_sha": CONTROL,
                "head_branch": branch, "name": "codex-agent", "status": "completed",
                "conclusion": "success", "started_at": self.now, "completed_at": self.now,
            },
            "verified_result": {"execution": Self::execution(), "revision": REV, "result": "patched"},
        })
    }

    fn execution() -> Value {
        json!({"attempt_id": JID, "run_id": 910, "job_id": 920, "run_attempt": 1, "control_sha": CONTROL})
    }

    fn with_completion(&self) -> Value {
        let mut request = self.request.clone();
        request["completion"] = self.completion();
        request
    }

    fn run_bytes(&self, bytes: &[u8]) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_github-receipt"))
            .arg(self.root.path())
            .arg(&self.db_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(bytes).unwrap();
        child.wait_with_output().unwrap()
    }

    fn run(&self, request: &Value) -> Output {
        self.run_bytes(
            &serde_json::to_vec(&json!({
                "record": self.store.inspect(ID).unwrap().unwrap(), "request": request,
            }))
            .unwrap(),
        )
    }

    fn report(&self, request: &Value) -> Value {
        let out = self.run(request);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.stderr.is_empty());
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn refuses(&self, request: &Value, error: Error) {
        let out = self.run(request);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert_eq!(
            String::from_utf8(out.stderr).unwrap().trim(),
            error.to_string()
        );
    }

    fn held(&self) {
        assert_eq!(self.store.unresolved().unwrap().len(), 1);
        assert!(
            self.store.inspect(ID).unwrap().unwrap().attempts[0]
                .decision
                .as_ref()
                .unwrap()
                .observation
                .is_none()
        );
    }
}

#[test]
fn distinguishes_order_registration_bound_run_and_execution() {
    let f = Fixture::new();
    assert_eq!(f.report(&f.request), json!({"stage": "ordered"}));
    f.set_row(JID, &Fixture::registry_row(false));
    assert_eq!(
        f.report(&f.request),
        json!({"stage": "registered", "attempt_id": JID})
    );
    f.refuses(&f.with_completion(), Error::Identity);
    f.set_row(JID, &Fixture::registry_row(true));
    assert_eq!(
        f.report(&f.request),
        json!({"stage": "bound", "attempt_id": JID, "run_id": 910})
    );

    let mut request = f.with_completion();
    let result = f.report(&request);
    assert_eq!(result["stage"], "completed");
    assert_eq!(result["execution"], Fixture::execution());
    assert_eq!(result["outcome"], "success");
    assert_eq!(result["accepted_result"], "patched");
    assert_eq!(result["settings"], "unconfirmed");
    assert_eq!(result["actual"]["model"], Value::Null);
    assert_eq!(result["actual"]["effort"], Value::Null);
    assert_eq!(result["usage"], Value::Null);

    request["completion"]["provider_execution"] = json!({
        "execution": Fixture::execution(), "provider": "codex", "model": "synthetic-model",
        "usage": {"input_tokens": 122, "output_tokens": 37},
    });
    let partial = f.report(&request);
    assert_eq!(partial["settings"], "unconfirmed");
    assert_eq!(partial["actual"]["model"], "synthetic-model");
    assert_eq!(partial["actual"]["effort"], Value::Null);
    assert_eq!(partial["usage"]["output_tokens"], 37);
    request["completion"]["provider_execution"]["effort"] = json!("high");
    assert_eq!(f.report(&request)["settings"], "confirmed");
    request["completion"]["provider_execution"]["effort"] = json!("medium");
    assert_eq!(f.report(&request)["settings"], "mismatch");
    f.held();
}

#[test]
fn refuses_partial_conflicting_and_replacement_order_records() {
    let f = Fixture::new();
    for (field, wrong, error) in [
        ("effort", json!("medium"), Error::Settings),
        ("revision", json!(CONTROL), Error::Order),
        ("public", json!(false), Error::Order),
        ("brief", json!("other work"), Error::Order),
        ("checks", json!([]), Error::Order),
    ] {
        let mut order = f.order.clone();
        order[field] = wrong;
        f.write("request.json", &order);
        f.refuses(&f.request, error);
    }
    f.write("request.json", &f.order);
    let mut wrong_receipt = f.request.clone();
    wrong_receipt["receipt"]["order_id"] = json!("route-0000");
    f.refuses(&wrong_receipt, Error::Receipt);

    let task_file = format!("job-{ORDER}-r1.json");
    let mut wrong_round = f.round.clone();
    wrong_round["order_digest"] = json!(BRIEF_DIGEST);
    f.write(&task_file, &wrong_round);
    f.refuses(&f.request, Error::Order);
    f.write(&task_file, &f.round);
    let prompt_file = f.folder.join(format!("job-{ORDER}-r1.txt"));
    fs::write(&prompt_file, "wrong brief").unwrap();
    f.refuses(&f.request, Error::Order);
    fs::write(prompt_file, PROMPT).unwrap();
    f.write("resume.json", &json!({}));
    f.refuses(&f.request, Error::Retry);
    fs::remove_file(f.folder.join("resume.json")).unwrap();
    f.write(&format!("job-{ORDER}-r2.json"), &json!({}));
    f.refuses(&f.request, Error::Retry);
    f.held();
}

#[test]
fn refuses_wrong_registry_settings_partial_oidc_and_multiple_attempts() {
    let f = Fixture::new();
    for (field, wrong, error) in [
        ("model", json!("fallback-model"), Error::Settings),
        ("reasoning_effort", json!("medium"), Error::Settings),
        ("target_revision", json!(CONTROL), Error::Identity),
        ("job_identity", json!("other"), Error::Identity),
        ("oidc_sha", json!(REV), Error::Identity),
        ("oidc_run_attempt", Value::Null, Error::Identity),
        ("attempt", json!(true), Error::Identity),
        ("resume_from", json!("older-run"), Error::Retry),
        (
            "work",
            json!({
                "prompt": PROMPT, "trusted_verify_commands": ["another approval check"],
            }),
            Error::Identity,
        ),
        (
            "work",
            json!({
                "prompt": "another assignment", "trusted_verify_commands": ["cargo test"],
            }),
            Error::Identity,
        ),
    ] {
        let mut row = Fixture::registry_row(true);
        row[field] = wrong;
        f.set_row(JID, &row);
        f.refuses(&f.request, error);
    }
    let raw = serde_json::to_string(&Fixture::registry_row(true)).unwrap();
    let duplicate = format!("{{\"model\":\"different\",{}", &raw[1..]);
    f.set_raw(JID, duplicate.as_bytes());
    f.refuses(&f.request, Error::Identity);

    let first = Fixture::registry_row(true);
    f.set_row(JID, &first);
    let mut different_order = first.clone();
    different_order["task"] = json!("job-other-order-r1");
    f.set_row("other-attempt", &different_order);
    f.refuses(&f.request, Error::Identity);
    different_order["oidc_run_id"] = json!("911");
    f.set_row("other-attempt", &different_order);

    let mut second = first;
    second["task"] = json!(format!("job-{ORDER}-r2"));
    f.set_row("later-round", &second);
    f.refuses(&f.request, Error::Retry);
    f.held();
}

#[test]
fn refuses_unbound_early_and_rerun_actions_evidence() {
    let f = Fixture::new();
    f.set_row(JID, &Fixture::registry_row(true));
    for (pointer, value, error) in [
        ("/run/run_attempt", json!(2), Error::Retry),
        ("/matching_runs", json!(2), Error::Retry),
        ("/jobs_in_attempt", json!(2), Error::Identity),
        ("/job/id", json!(0), Error::Identity),
        ("/run/repository_id", json!(901), Error::Identity),
        ("/job/run_id", json!(911), Error::Identity),
        ("/job/head_sha", json!(REV), Error::Identity),
        ("/run/status", json!("in_progress"), Error::Completion),
        ("/job/status", json!("in_progress"), Error::Completion),
        ("/job/conclusion", json!("cancelled"), Error::Completion),
        ("/job/completed_at", json!(f.now + 30), Error::Completion),
        (
            "/verified_result/execution/job_id",
            json!(921),
            Error::Completion,
        ),
    ] {
        let mut request = f.with_completion();
        *request["completion"].pointer_mut(pointer).unwrap() = value;
        f.refuses(&request, error);
    }
    let mut request = f.with_completion();
    request["completion"]["provider_execution"] = json!({
        "execution": Fixture::execution(), "provider": "codex", "effort": "high",
    });
    request["completion"]["provider_execution"]["execution"]["run_id"] = json!(911);
    f.refuses(&request, Error::Identity);

    request = f.with_completion();
    request["completion"]["verified_result"]["result"] = json!("no_change");
    assert_eq!(f.report(&request)["accepted_result"], "no_change");
    request["completion"]["verified_result"] = Value::Null;
    assert_eq!(f.report(&request)["outcome"], Value::Null);
    request["completion"]["run"]["conclusion"] = json!("timed_out");
    request["completion"]["job"]["conclusion"] = json!("timed_out");
    assert_eq!(f.report(&request)["outcome"], "timed_out");
    f.held();
}

#[test]
fn rejects_partial_process_input_and_suppresses_untrusted_diagnostics() {
    let f = Fixture::new();
    for input in [b"".as_slice(), b"{\"private-payload\":true}", b"{}{}"] {
        let out = f.run_bytes(input);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert_eq!(out.stderr, b"invalid inspection input\n");
    }
    let mut partial = f.request.clone();
    partial["receipt"] = json!({"consumer": "github"});
    let out = f.run(&partial);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert_eq!(out.stderr, b"invalid inspection input\n");
}

struct Authority<F>(F);
impl<F: Fn(&ClosureIdentity<'_>) -> bool> ClosureAuthority for Authority<F> {
    fn confirms_closed(&self, identity: &ClosureIdentity<'_>) -> bool {
        (self.0)(identity)
    }
}

#[test]
fn requires_permanent_closure_and_reconciles_exactly_once() {
    let f = Fixture::new();
    f.set_row(JID, &Fixture::registry_row(true));
    let reader = Reader::new(f.root.path(), &f.db_path);
    let no_completion = serde_json::from_value(f.request.clone()).unwrap();
    let should_not_consult = Authority(|_: &ClosureIdentity<'_>| panic!("missing completion"));
    assert_eq!(
        reader.reconcile_closed(&f.store, ID, &no_completion, &should_not_consult),
        Err(Error::Completion)
    );
    let request: InspectionRequest = serde_json::from_value(f.with_completion()).unwrap();
    let deny = Authority(|_: &ClosureIdentity<'_>| false);
    assert_eq!(
        reader.reconcile_closed(&f.store, ID, &request, &deny),
        Err(Error::Closure)
    );
    f.held();

    let allow = Authority(|c: &ClosureIdentity<'_>| {
        c.order_id == ORDER
            && c.order_digest == ORDER_DIGEST
            && c.repo == REPO
            && c.revision == REV
            && c.execution.run_id == 910
            && c.execution.job_id == 920
    });
    let stopped = reader
        .reconcile_closed(&f.store, ID, &request, &allow)
        .unwrap();
    assert!(matches!(
        &stopped.decision.as_ref().unwrap().observation,
        Some(Event::Stopped { actual, outcome: Outcome::Success, usage: None })
        if actual.provider.is_none() && actual.model.is_none() && actual.effort.is_none()
    ));
    assert!(f.store.unresolved().unwrap().is_empty());
    assert_eq!(
        reader.reconcile_closed(&f.store, ID, &request, &allow),
        Ok(stopped)
    );
}

#[test]
fn fails_closed_when_an_attempt_appears_across_the_closure_boundary() {
    let f = Fixture::new();
    f.set_row(JID, &Fixture::registry_row(true));
    let reader = Reader::new(f.root.path(), &f.db_path);
    let request = serde_json::from_value(f.with_completion()).unwrap();
    let stale_authority = Authority(|_: &ClosureIdentity<'_>| {
        let mut later = Fixture::registry_row(false);
        later["task"] = json!(format!("job-{ORDER}-r2"));
        f.set_row("late-registry-row", &later);
        true
    });
    assert_eq!(
        reader.reconcile_closed(&f.store, ID, &request, &stale_authority),
        Err(Error::Retry)
    );
    f.held();
}

#[test]
fn delayed_registration_and_interrupted_reader_leave_the_reservation_held() {
    let f = Fixture::new();
    let mut writer = Connection::open(&f.db_path).unwrap();
    let transaction = writer.transaction().unwrap();
    let data = serde_json::to_vec(&Fixture::registry_row(false)).unwrap();
    transaction
        .execute(
            "INSERT INTO attempts(id, job) VALUES(?1, ?2)",
            params![JID, data],
        )
        .unwrap();
    assert_eq!(f.report(&f.request), json!({"stage": "ordered"}));
    transaction.commit().unwrap();

    let mut reader = Command::new(env!("CARGO_BIN_EXE_github-receipt"))
        .arg(f.root.path())
        .arg(&f.db_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Keep stdin open so the reader cannot consume a complete request.
    reader.stdin.as_mut().unwrap().write_all(b"{").unwrap();
    reader.kill().unwrap();
    let interrupted = reader.wait_with_output().unwrap();
    assert!(!interrupted.status.success());
    assert!(interrupted.stdout.is_empty());
    assert_eq!(f.report(&f.request)["stage"], "registered");
    f.held();
}

#[test]
fn preserves_the_existing_registration_proof_and_rejects_later_rounds() {
    let f = Fixture::new();
    f.set_row(JID, &Fixture::registry_row(true));
    let task = format!("job-{ORDER}-r1");
    let registered = launch_proof::github(&f.db_path, &task, JID).unwrap();
    assert_eq!(registered.verdict, launch_proof::Verdict::Unconfirmed);
    assert_eq!(f.report(&f.request)["stage"], "bound");
    let mut later = Fixture::registry_row(false);
    later["task"] = json!(format!("job-{ORDER}-r2"));
    f.set_row("later-round", &later);
    // The existing reader deliberately looks at only the requested round.
    let registered = launch_proof::github(&f.db_path, &task, JID).unwrap();
    assert_eq!(registered.verdict, launch_proof::Verdict::Unconfirmed);
    f.refuses(&f.with_completion(), Error::Retry);
    f.held();
}
