use crate::local::Resources;
use route_plan::harness_usage::LocalPaths;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
const GIB: u64 = 1 << 30;
use std::time::{SystemTime, UNIX_EPOCH};
use tempfile::TempDir;

const SOL: &str = "gpt-6.2-sol";
const ROOT: &str = ".local/state/task-model-router";
const STATE: &str = ".local/state/harness-switch";

fn save(path: &Path, data: impl AsRef<[u8]>, mode: u32) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

struct Host {
    home: TempDir,
    at: u64,
    cache: Value,
    authority: Value,
    resources: Resources,
}
impl Host {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let base = home.path();
        let root = base.join(ROOT);
        fs::create_dir_all(root.join("ledger")).unwrap();
        for path in [&root, &root.join("ledger")] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        save(&root.join("identity.key"), [42; 32], 0o600);
        let mut report: Value =
            serde_json::from_str(include_str!("../../route-plan/fixtures/report.json")).unwrap();
        report["input"]["sources"]["page"]["captured_at"] = json!(at - 60);
        report["records"][0]["candidate"] = json!({"model":SOL,"effort":"high"});
        save(&root.join("report.json"), report.to_string(), 0o600);
        save(
            &base.join("approved"),
            json!([{"model":SOL,"efforts":["low","high"]}]).to_string(),
            0o600,
        );
        save(
            &base.join(".config/harness-switch/config.toml"),
            include_str!("../../route-plan/fixtures/config.toml"),
            0o600,
        );
        let bin = base.join(".local/bin");
        save(&bin.join("harness-switch"), "exit 88", 0o600);

        let wrapper = bin.join("harness-switch-codex");
        symlink("harness-switch", &wrapper).unwrap();
        let provider = json!({"driver":"codex","enabled":true,
            "config":{"binaryPath":wrapper,"customModels":[]}});
        save(
            &base.join(".t3/userdata/settings.json"),
            json!({"providerInstances":{"codex-auto":provider}}).to_string(),
            0o600,
        );
        let t3 = base.join(".t3/userdata");
        fs::create_dir(t3.join("pending-worktree-setup")).unwrap();
        rusqlite::Connection::open(t3.join("statev2.sqlite")).unwrap()
            .execute_batch("CREATE TABLE orchestration_v2_projection_provider_turns(status TEXT);
            INSERT INTO orchestration_v2_projection_provider_turns VALUES ('running'),('completed');").unwrap();
        let live = json!({"providers":[{"driverKind":"codex","providerInstanceId":"codex-auto","canRunChildTask":true,
            "models":[{"id":SOL,"options":[{"id":"reasoningEffort","values":["low","medium","high"]},{"id":"serviceTier","values":["default","priority"]}]}]}]});
        save(
            &base.join("ops/bin/t3_official.py"),
            format!(
                "import json\ndef call(tool,args):\n assert tool=='orchestrator_capabilities' and args=={{'search':'gpt-6.'}}\n return json.loads('{live}')\n"
            ),
            0o600,
        );
        let cache = json!({"as_of":at*1_000_000,"updated_at":at,
            "windows":{"primary":{"used":0.2,"minutes":10080,"observed_at":at-40,"resets_at":at+50000}},
            "models":{"known":{(SOL):"Sol"},"ask_again_at":at+3456,
            "codex_rows":[{"model":SOL,"supportedReasoningEfforts":[{"reasoningEffort":"high"},"low"]}]}});
        let fixture: Value =
            serde_json::from_str(include_str!("../../route-plan/fixtures/inventory.json")).unwrap();
        let authority = json!({"accounts":fixture["pools"][0]["accounts"],
            "observed_at":at-25,"ceiling":10,"external_in_flight":2,"external_reserved":1});
        let h = Self {
            home,
            at,
            cache,
            authority,
            resources: Resources {
                home_free: 170 * GIB,
                memory_available: 8 * GIB,
                t3_headroom: 4 * GIB,
                cpus: 4,
                load: 2.0,
            },
        };
        h.slot("b", &h.cache);
        h.slot("a", &h.cache);
        h
    }

    fn slot(&self, name: &str, data: &Value) {
        save(
            &self.home.path().join(format!("{STATE}/codex/{name}.json")),
            data.to_string(),
            0o600,
        );
    }

    fn sample(&self, capacity: bool) -> crate::Result<crate::Refresh> {
        let base = self.home.path();
        let authority = base.join("counts");
        if capacity {
            save(&authority, self.authority.to_string(), 0o600);
        }
        let paths = LocalPaths {
            config_file: base.join(".config/harness-switch/config.toml"),
            data_dir: base.join("data"),
            state_dir: base.join(STATE),
            codex_home: base.join("codex"),
            claude_home: base.join("claude"),
            antigravity_home: base.join("other"),
        };
        crate::capture(
            base,
            &paths,
            &base.join("approved"),
            capacity.then_some(authority.as_path()),
            |_| Ok(self.resources),
        )
    }

    fn check(&self, out: &str, capacity: bool, status: &str) -> (Value, Value) {
        let result = self.sample(capacity).unwrap();
        result.write_shadow(&self.home.path().join(out)).unwrap();
        assert_eq!(
            result.audit["preview"]["deferral"].is_null(),
            status == "preview"
        );
        let dir = self.home.path().join(out);
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        let load = |name: &str| -> Value {
            let path = dir.join(name);
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
        };
        (load("t3.inventory.json"), load("catalog.json"))
    }
}

#[test]
fn keeps_exact_evidence_order_and_independent_caps() {
    let h = Host::new();
    h.slot("orphan", &json!({"invalid":true}));
    let (inv, audit) = h.check("first", true, "preview");
    let pool = &inv["pools"][0];
    assert_eq!(pool["ceiling"], 4);
    assert_eq!(pool["external_in_flight"], 2);
    assert_eq!(pool["external_reserved"], 1);
    assert_eq!(pool["observed_at"], h.at - 25);
    assert_eq!(inv["pairs"][0]["evidence"], json!([]));
    assert_eq!(
        inv["pairs"][1]["evidence"],
        json!([{"source":"page","record_id":"benchmark-a"}])
    );
    assert_eq!(inv["pairs"][1]["effort_order"], 2);
    assert_eq!(audit["catalog"]["serviceTier"], "default");
    assert!(
        h.sample(true)
            .unwrap()
            .write_shadow(&h.home.path().join("first"))
            .is_err()
    );
    assert!(
        h.sample(true)
            .unwrap()
            .write_shadow(&h.home.path().join(ROOT).join("shadow"))
            .is_err()
    );
    assert!(!h.home.path().join(ROOT).join("shadow").exists());
    let (single, _) = h.check("second", false, "preview");
    assert_eq!(single["pools"][0]["ceiling"], 1);
}

#[test]
fn missing_refused_and_partial_efforts_never_borrow_another_slots_allowance() {
    let h = Host::new();
    let mut b = h.cache.clone();
    b["models"]["codex_rows"][0]["supportedReasoningEfforts"] = json!(["low"]);
    h.slot("b", &b);
    let (inv, _) = h.check("partial", true, "preview");
    assert_eq!(inv["pairs"].as_array().unwrap().len(), 1);
    assert_eq!(inv["pairs"][0]["effort"], "low");
    for (field, val) in [
        ("refused", json!({(SOL):h.at})),
        ("known", json!({})),
        ("unlisted", json!(true)),
        ("ask_again_at", json!(h.at - 1)),
        ("codex_rows", json!([])),
    ] {
        let mut b = h.cache.clone();
        b["models"][field] = val;
        h.slot("b", &b);
        let (inv, audit) = h.check(field, true, "deferred");
        assert_eq!(inv["pairs"], json!([]));
        assert_eq!(
            audit["catalog"]["pairs"][0]["excluded_slots"]
                .as_object()
                .unwrap()
                .len(),
            1
        );
    }
}

#[test]
fn signed_out_slot_stays_in_roster_and_cannot_mask_stale_active_usage() {
    let h = Host::new();
    let mut b = h.cache.clone();
    b["models"]["known"] = json!({});
    b["signed_out_at"] = json!(h.at - 123);
    h.slot("b", &b);
    let sample = h.sample(true).unwrap();
    let (inv, audit) = (sample.json, sample.audit);
    assert_eq!(inv["pools"][0]["accounts"].as_array().unwrap().len(), 2);
    assert_eq!(audit["catalog"]["pairs"][0]["excluded_slots"], json!({}));
    assert_eq!(audit["catalog"]["pairs"][0]["verified_on_rotation"], true);
    assert_eq!(inv["pairs"].as_array().unwrap().len(), 2);
    assert_eq!(inv["pools"][0]["ceiling"], 4);
    let mut a = h.cache.clone();
    a["windows"]["primary"]["observed_at"] = json!(h.at - 900);
    h.slot("a", &a);
    let (_, audit) = h.check("stale", true, "deferred");
    assert!(
        audit["gaps"]
            .as_array()
            .unwrap()
            .contains(&json!("account_or_window_unavailable"))
    );
}

#[test]
fn rejects_stale_partial_and_unproven_weekly_windows() {
    let h = Host::new();
    for (name, reading) in [
        ("old", json!(h.at - 610)),
        ("future", json!(h.at + 99)),
        ("legacy", Value::Null),
    ] {
        let mut a = h.cache.clone();
        a["windows"]["primary"]["observed_at"] = reading;
        h.slot("a", &a);
        let (inv, _) = h.check(name, true, "deferred");
        assert_eq!(inv["pools"][0]["ceiling"], 0);
    }
    let mut a = h.cache.clone();
    a["windows"]["primary"]["minutes"] = json!(300);
    a["windows"]["primary"]["resets_at"] = json!(h.at + 1000);
    h.slot("a", &a);
    h.check("short", true, "deferred");
    a["windows"]["secondary"] = h.cache["windows"]["primary"].clone();
    a["windows"]["secondary"]["observed_at"] = json!(h.at - 700);
    h.slot("a", &a);
    h.check("partial", true, "deferred");
}

#[test]
fn binds_authority_to_roster_and_counts_live_remote_runs_once() {
    let mut h = Host::new();
    for (id, end, expiry) in [
        ("active", Value::Null, h.at + 120),
        ("expired", Value::Null, h.at),
        ("ended", json!(h.at - 2), h.at + 120),
    ] {
        save(
            &h.home
                .path()
                .join(format!("{STATE}/codex-sessions/runs/{id}.json")),
            json!({"run_id":id,"ended_at":end,"expires_at":expiry}).to_string(),
            0o600,
        );
    }
    let (inv, audit) = h.check("known", true, "deferred");
    assert_eq!(inv["pools"][0]["external_in_flight"], 2);
    let (single, _) = h.check("no-operator", false, "deferred");
    assert_eq!(single["pools"][0]["external_in_flight"], 1);
    assert_eq!(audit["active_remote_runs"], 1);
    h.authority["external_in_flight"] = json!(0);
    h.check("undercount", true, "deferred");
    h.authority["external_in_flight"] = json!(2);
    h.authority["accounts"][1] = h.authority["accounts"][0].clone();
    h.check("swapped", true, "deferred");
}

#[test]
fn interrupted_journal_blocks_without_recovery() {
    let h = Host::new();
    let journal = h.home.path().join(ROOT).join("ledger/dispatch.json");
    let bytes = br#"{"pending":{"Release":"unknown"},"records":{}}"#;
    save(&journal, bytes, 0o600);
    let (_, audit) = h.check("pending", true, "deferred");
    assert!(
        audit["gaps"]
            .as_array()
            .unwrap()
            .contains(&json!("reconcile_router_work"))
    );
    assert_eq!(fs::read(journal).unwrap(), bytes);
}

#[test]
fn existing_assignment_stays_closed_after_lease_expiry_until_reconciled() {
    use route_plan::{
        Admission, Event, Input, Router,
        harness_usage::{LocalPaths, collect},
    };
    let h = Host::new();
    let base = h.home.path();
    let root = base.join(ROOT);
    let (inv, _) = h.check("initial", true, "preview");
    let router = Router::open(root.join("ledger")).unwrap();
    let snapshot = collect(
        &LocalPaths {
            config_file: base.join(".config/harness-switch/config.toml"),
            data_dir: base.join("data"),
            state_dir: base.join(STATE),
            codex_home: base.join("codex"),
            claude_home: base.join("claude"),
            antigravity_home: base.join("other"),
        },
        &[42; 32],
        600,
    )
    .unwrap();
    let input: Input = serde_json::from_value(json!({"inventory":inv,"task":{"attempt":1,
        "request":{"id":"fixture","consumer":"t3","task_class":"review","ttl_seconds":1,
        "required_capabilities":["tools"]}}}))
    .unwrap();
    let report = fs::read_to_string(root.join("report.json")).unwrap();
    let (Admission::Created(attempt), _) = router.admit(&input, &snapshot, &report).unwrap() else {
        panic!("expected a reservation")
    };
    let expiry = attempt.decision.unwrap().expires_at;
    std::thread::sleep(expiry.duration_since(SystemTime::now()).unwrap_or_default());
    let (cut, audit) = h.check("expired", true, "deferred");
    assert_eq!(cut["pools"][0]["ceiling"], 0);
    assert_eq!(cut["pools"][0]["external_in_flight"], 0);
    assert_eq!(cut["pools"][0]["external_reserved"], 0);
    assert!(
        audit["gaps"]
            .as_array()
            .unwrap()
            .contains(&json!("reconcile_router_work"))
    );
    router
        .reconcile("fixture", 1, Event::ConfirmedNoStart)
        .unwrap();
    h.check("reconciled", true, "preview");
}

#[test]
fn rejects_stale_capacity_and_missing_standard_tier() {
    let mut h = Host::new();
    for stamp in [h.at - 601, h.at + 120] {
        h.authority["observed_at"] = json!(stamp);
        h.check(&format!("stamp-{stamp}"), true, "deferred");
    }
    h.authority["observed_at"] = json!(h.at);
    let client = h.home.path().join("ops/bin/t3_official.py");
    let no_standard = fs::read_to_string(&client)
        .unwrap()
        .replace("\"default\",", "");
    save(&client, no_standard, 0o600);
    let (inv, _) = h.check("tier", true, "deferred");
    assert_eq!(inv["pairs"], json!([]));
}

#[test]
fn new_session_threshold_can_only_reduce_room() {
    let h = Host::new();
    let mut a = h.cache.clone();
    a["windows"]["primary"]["used"] = json!(0.95);
    h.slot("a", &a);
    let (_, audit) = h.check("threshold", true, "deferred");
    assert!(
        audit["gaps"]
            .as_array()
            .unwrap()
            .contains(&json!("new_session_limit"))
    );
}

#[test]
fn direct_resources_enforce_home_floor_load_and_memory() {
    let mut h = Host::new();
    h.check("at-limit", false, "preview");
    let ready = h.resources;
    for (name, resources) in [
        (
            "one-byte-short",
            Resources {
                home_free: 170 * GIB - 1,
                ..ready
            },
        ),
        (
            "host-low",
            Resources {
                memory_available: 8 * GIB - 1,
                ..ready
            },
        ),
        (
            "slice-low",
            Resources {
                t3_headroom: 4 * GIB - 1,
                ..ready
            },
        ),
        ("busy", Resources { load: 4., ..ready }),
        (
            "turn-limit",
            Resources {
                load: 0.,
                cpus: 1,
                ..ready
            },
        ),
    ] {
        h.resources = resources;
        let (inv, _) = h.check(name, true, "deferred");
        assert_eq!(inv["pools"][0]["ceiling"], 0);
    }
}

#[test]
fn setup_or_unknown_turns_block_a_new_place() {
    let h = Host::new();
    let dir = h.home.path().join(".t3/userdata");
    let setup = dir.join("pending-worktree-setup");
    let (_, audit) = h.check("idle", false, "preview");
    assert_eq!(audit["local"]["running_turns"], 1);
    save(&setup.join("marker"), "", 0o600);
    let (_, audit) = h.check("setup", false, "deferred");
    assert_eq!(audit["gaps"], json!(["pending_worktree_setup"]));
    fs::rename(setup.join("marker"), dir.join("done")).unwrap();
    fs::rename(dir.join("statev2.sqlite"), dir.join("held")).unwrap();
    let (_, audit) = h.check("unknown", false, "deferred");
    assert_eq!(audit["gaps"], json!(["local_status_unavailable"]));
    assert!(!dir.join("statev2.sqlite").exists());
}

#[test]
fn never_redates_a_stale_or_future_measurement() {
    let h = Host::new();
    let path = h.home.path().join(ROOT).join("report.json");
    let mut report: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for stamp in [h.at - 8 * 86400, h.at + 120] {
        report["input"]["sources"]["page"]["captured_at"] = json!(stamp);
        save(&path, report.to_string(), 0o600);
        let (inv, _) = h.check(&format!("report-{stamp}"), true, "preview");
        assert_eq!(inv["pairs"][1]["evidence"], json!([]));
    }
}

#[test]
fn returning_slot_must_prove_support_again_even_with_a_new_account_reading() {
    let h = Host::new();
    let mut slot = h.cache.clone();
    slot["signed_out_at"] = json!(h.at - 100);
    h.slot("b", &slot);
    let sample = h.sample(true).unwrap();
    let (before, old) = (sample.json, sample.audit);
    assert_eq!(old["rotating_slots"], 1);
    slot["signed_out_at"] = Value::Null;
    slot["signed_in_at"] = json!(h.at - 60);
    h.slot("b", &slot);
    let (after, live) = h.check("returned", true, "deferred");
    assert_eq!(live["rotating_slots"], 2);
    assert_eq!(
        before["pools"][0]["accounts"],
        after["pools"][0]["accounts"]
    );
    assert_eq!(live["catalog"]["pairs"][0]["verified_on_rotation"], false);
    assert_eq!(after["pairs"], json!([]));
}

fn lacks(h: &Host) -> Value {
    let mut slot = h.cache.clone();
    slot["models"]["known"] = json!({"different":"Different"});
    slot["models"]["codex_rows"] = json!([{"id":"different","model":"different"}]);
    slot["windows"]["primary"]["minutes"] = json!(43200);
    slot
}

#[test]
fn known_lacking_slot_keeps_its_monthly_usage_and_requires_a_positive_match() {
    let h = Host::new();
    let mut b = lacks(&h);
    h.slot("b", &b);
    let (inv, audit) = h.check("supported", false, "preview");
    assert_eq!(inv["pools"][0]["accounts"].as_array().unwrap().len(), 2);
    assert_eq!(audit["catalog"]["pairs"][0]["supporting_slots"], 1);
    assert_eq!(audit["rotating_slots"], 2);
    h.slot("a", &b);
    let (empty, _) = h.check("no-match", false, "deferred");
    assert_eq!(empty["pairs"], json!([]));
    h.slot("a", &h.cache);
    b["windows"]["primary"]["observed_at"] = json!(h.at - 800);
    h.slot("b", &b);
    let (inv, _) = h.check("stale-month", false, "deferred");
    assert_eq!(inv["pools"][0]["ceiling"], 0);
}

#[test]
fn stale_alias_refused_unknown_and_ambiguous_are_never_proof_of_absence() {
    let h = Host::new();
    for (field, val) in [
        ("known", json!({"something":SOL})),
        ("known", json!({"GPT-6.2-SOL-high":"suffix"})),
        ("known", Value::Null),
        ("codex_rows", json!([{"id":"other","model":"other"}])),
        ("codex_rows", json!([{"model":SOL}])),
        ("codex_rows", json!([])),
        ("refused", json!({(SOL):h.at-4000})),
        ("ask_again_at", json!(h.at - 1)),
        ("unlisted", json!(true)),
    ] {
        let mut b = lacks(&h);
        b["models"][field] = val;
        h.slot("b", &b);
        let sample = h.sample(false).unwrap();
        assert!(sample.inventory.pairs.is_empty(), "{field}");
    }
}

#[test]
fn operator_ceiling_can_only_restrict_the_serial_policy() {
    let mut h = Host::new();
    h.authority["ceiling"] = json!(3);
    h.check("no-room", true, "deferred");
    h.check("one", false, "preview");
}

#[test]
fn signed_out_only_and_disabled_peers_do_not_grant_admission() {
    let h = Host::new();
    let mut b = h.cache.clone();
    b["signed_out_at"] = json!(h.at - 10);
    h.slot("b", &b);
    h.slot("a", &b);
    let sample = h.sample(false).unwrap();
    assert!(sample.inventory.pairs.is_empty());
    assert_eq!(sample.audit["rotating_slots"], 0);
    h.slot("a", &h.cache);
    let mut disabled = h.cache.clone();
    disabled["disabled_by_user"] = json!(true);
    h.slot("b", &disabled);
    let (inv, audit) = h.check("disabled", false, "deferred");
    assert_eq!(inv["pools"][0]["ceiling"], 0);
    assert_eq!(audit["rotating_slots"], 2);
}

#[test]
fn second_of_login_does_not_establish_monthly_freshness() {
    let h = Host::new();
    let mut b = lacks(&h);
    b["signed_in_at"] = json!(h.at - 40);
    b["models"]["ask_again_at"] = json!(h.at + 3590);
    h.slot("b", &b);
    let (cut, audit) = h.check("simultaneous", false, "deferred");
    assert_eq!(audit["catalog"]["pairs"][0]["verified_on_rotation"], true);
    assert_eq!(cut["pools"][0]["ceiling"], 0);
    b["windows"]["primary"]["observed_at"] = json!(h.at - 39);
    h.slot("b", &b);
    h.check("later", false, "preview");
}

#[test]
fn recheck_preserves_quota_authority_across_elapsed_time_and_account_changes() {
    let h = Host::new();
    let before = h.sample(false).unwrap().snapshot;
    let mut after = before.clone();
    after.capture_started_at_us = before.captured_at_us + 1;
    after.captured_at_us = after.capture_started_at_us;
    let idx = after
        .statuses
        .iter()
        .position(|s| s.pool == route_plan::harness_usage::Pool::Codex)
        .unwrap();
    after.statuses[idx].shared.limiting_delta_bps = Some(12);
    after.statuses[idx].windows[0].delta_bps = Some(12);
    crate::validate_rotation(&before, &after).unwrap();
    let mut changed = after.clone();
    changed.statuses[idx].windows[0].remaining_fraction = 0.0;
    assert!(crate::validate_rotation(&before, &changed).is_err());
    let mut changed = after.clone();
    changed.statuses[idx].account_state = route_plan::harness_usage::AccountState::SignedOut;
    assert!(crate::validate_rotation(&before, &changed).is_err());
    after.statuses.remove(idx);
    assert!(crate::validate_rotation(&before, &after).is_err());
}

mod observations;

#[test]
fn does_not_use_catalog_after_provider_changes_during_lookup() {
    for action in [
        "p['enabled'] = False",
        "p['driver'] = 'another'",
        "p['config']['binaryPath'] = 'elsewhere'",
        "p['config']['customModels'] = ['unverified']",
        "p['config']['otherOption'] = 'changed'",
        "(base/'.local/bin/harness-switch').write_text('different program')",
    ] {
        let h = Host::new();
        let client = h.home.path().join("ops/bin/t3_official.py");
        let mutate = format!(
            r#"
 from pathlib import Path
 base = Path(__file__).parents[2]
 file = base/'.t3/userdata/settings.json'
 settings = json.loads(file.read_text())
 p = settings['providerInstances']['codex-auto']
 {action}
 file.write_text(json.dumps(settings))
 return json.loads"#
        );
        let script = fs::read_to_string(&client)
            .unwrap()
            .replace(" return json.loads", &mutate);
        save(&client, script, 0o600);
        assert!(
            matches!(
                h.sample(false).err(),
                Some("unverified Codex provider" | "T3 provider changed during launch")
            ),
            "{action}"
        );
    }
}
