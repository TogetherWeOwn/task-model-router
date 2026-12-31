use super::{Host, ROOT, SOL, STATE, save};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

impl Host {
    fn observe(&self, name: &str, data: &Value) -> PathBuf {
        let dir = self.home.path().join(ROOT).join("observations");
        let path = dir.join("codex").join(format!("{name}.json"));
        save(&path, data.to_string(), 0o600);
        for p in [dir.as_path(), path.parent().unwrap()] {
            fs::set_permissions(p, fs::Permissions::from_mode(0o700)).unwrap();
        }
        path
    }

    fn legacy(&self) -> (Value, Value) {
        let mut live = self.cache.clone();
        live["signed_in_at"] = json!(self.at - 1200);
        live["windows"]["primary"]
            .as_object_mut()
            .unwrap()
            .remove("observed_at");
        live["models"].as_object_mut().unwrap().remove("codex_rows");
        live["models"]["unlisted"] = json!(true);
        self.slot("a", &live);

        let mut extra = self.cache.clone();
        extra["signed_in_at"] = json!(self.at - 1000);
        extra["models"]["codex_rows"][0]["id"] = json!(SOL);
        extra["windows"]["primary"]["used"] = json!(0.375);
        self.observe("b", &extra);
        (live, extra)
    }

    fn admitted(&self) -> bool {
        let r = self.sample(false).unwrap();
        r.audit["preview"]["deferral"].is_null()
    }
}

#[test]
fn legacy_uses_the_whole_dated_reading_and_rechecks_it() {
    let h = Host::new();
    let (live, mut extra) = h.legacy();
    assert!(!h.admitted());
    h.observe("a", &extra);
    let sample = h.sample(false).unwrap();
    assert!(sample.audit["preview"]["deferral"].is_null());
    let slots = sample.audit["slots"].as_object().unwrap();
    let (id, _) = slots
        .iter()
        .find(|(_, s)| s["supplemented"] == true)
        .unwrap();
    let status = sample
        .snapshot
        .statuses
        .iter()
        .find(|s| s.account_id == *id)
        .unwrap();
    assert_eq!(status.windows[0].observed_at, Some(h.at - 40));
    assert_eq!(status.windows[0].remaining_fraction, 0.625);
    assert_eq!(status.shared.remaining_fraction, Some(0.625));
    assert_eq!(status.cache_as_of_us, live["as_of"].as_u64());
    let stable = h.sample(false).unwrap();
    crate::validate_rotation(&sample.snapshot, &stable.snapshot).unwrap();
    extra["windows"]["primary"]["used"] = json!(0.96);
    extra["windows"]["primary"]["observed_at"] = json!(h.at - 2);
    let path = h.observe("a", &extra);
    let changed = h.sample(false).unwrap();
    assert!(crate::validate_rotation(&sample.snapshot, &changed.snapshot).is_err());
    assert_eq!(changed.json["pools"][0]["ceiling"], 0);
    save(&path, b"{", 0o600);
    let partial = h.sample(false).unwrap();
    assert!(crate::validate_rotation(&sample.snapshot, &partial.snapshot).is_err());
    assert_eq!(partial.json["pools"][0]["ceiling"], 0);
    assert_eq!(fs::read(path).unwrap(), b"{");
    let original = h.home.path().join(STATE).join("codex/a.json");
    assert_eq!(fs::read_to_string(original).unwrap(), live.to_string());
}

#[test]
fn rejects_stale_conflicting_or_unverifiable_observations() {
    let h = Host::new();
    let (_, extra) = h.legacy();
    for (field, value) in [
        ("/as_of", json!((h.at - 620) * 1_000_000)),
        ("/signed_in_at", json!(h.at - 40)),
        ("/signed_in_at", Value::Null),
        ("/windows/primary/observed_at", json!(h.at - 601)),
        ("/windows/primary/observed_at", json!(h.at + 15)),
        ("/windows/primary/observed_at", Value::Null),
        ("/windows/primary/resets_at", json!(0)),
        ("/windows/primary/resets_at", json!(h.at + 50001)),
        ("/windows/primary/resets_at", Value::Null),
        ("/windows/primary/minutes", json!(43200)),
        ("/windows/primary/used", json!(0.1)),
        ("/windows", json!({"secondary":extra["windows"]["primary"]})),
        ("/models/known", json!({"other":"Sol"})),
        ("/models/ask_again_at", json!(h.at + 500)),
        ("/models/ask_again_at", json!(h.at + 2600)),
        ("/models/codex_rows/0/id", json!("other")),
        ("/models/codex_rows/0/supportedReasoningEfforts", json!([])),
    ] {
        let mut bad = extra.clone();
        *bad.pointer_mut(field).unwrap() = value;
        h.observe("a", &bad);
        assert!(!h.admitted(), "{field}");
    }
    let mut held = extra;
    held["blocked_until"] = json!(h.at + 10_000);
    h.observe("a", &held);
    assert!(!h.admitted());
}

#[test]
fn cannot_lift_live_restrictions_or_rejoin_a_signed_out_slot() {
    let h = Host::new();
    let (live, extra) = h.legacy();
    h.observe("a", &extra);
    for (field, value) in [
        ("blocked_until", json!(h.at + 600)),
        ("disabled_by_user", json!(true)),
        ("as_of", json!((h.at - 601) * 1_000_000)),
        ("signed_in_at", json!(h.at - 40)),
        ("unsure_since", json!((h.at - 10) * 1_000_000)),
    ] {
        let mut held = live.clone();
        held[field] = value;
        h.slot("a", &held);
        assert!(!h.admitted(), "{field}");
    }
    let mut refused = live.clone();
    refused["models"]["refused"] = json!({(SOL):h.at});
    h.slot("a", &refused);
    assert!(!h.admitted());
    let mut out = live;
    out["signed_out_at"] = json!(h.at - 20);
    h.slot("a", &out);
    let sample = h.sample(false).unwrap();
    assert_eq!(sample.audit["rotating_slots"], 1);
    assert!(
        sample.audit["slots"]
            .as_object()
            .unwrap()
            .values()
            .all(|s| s["supplemented"] == false)
    );
    assert!(sample.audit["preview"]["deferral"].is_null());
}

#[test]
fn complete_live_reading_wins_and_existing_efforts_cannot_be_widened() {
    let h = Host::new();
    let (_, mut extra) = h.legacy();
    extra["windows"]["primary"]["used"] = json!(0.98);
    extra["windows"]["primary"]["observed_at"] = json!(h.at - 1);
    h.observe("a", &extra);
    let mut live = h.cache.clone();
    live["signed_in_at"] = json!(h.at - 2000);
    live["models"]["codex_rows"][0]["id"] = json!(SOL);
    h.slot("a", &live);
    assert!(h.admitted());
    live["windows"]["primary"]["observed_at"] = Value::Null;
    h.slot("a", &live);
    extra["windows"]["primary"]["used"] = json!(0.4);
    h.observe("a", &extra);
    assert!(h.admitted());
    live["models"]["codex_rows"][0]["supportedReasoningEfforts"] = json!(["low"]);
    h.slot("a", &live);
    assert!(!h.admitted());
}

#[test]
fn private_exact_roster_required_even_after_a_successful_capture() {
    let h = Host::new();
    let (_, extra) = h.legacy();
    let path = h.observe("a", &extra);
    save(&path.with_extension("lock"), b"", 0o600);
    assert!(h.admitted());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!h.admitted());
    h.observe("a", &extra);
    let moved = path.with_extension("tmp");
    fs::rename(&path, &moved).unwrap();
    assert!(!h.admitted());
    let detached = h.home.path().join("detached");
    fs::rename(&moved, &detached).unwrap();
    symlink(&detached, &path).unwrap();
    assert!(!h.admitted());
    fs::rename(&path, h.home.path().join("broken")).unwrap();
    h.observe("a", &extra);
    assert!(h.admitted());
    h.observe("orphan", &extra);
    assert!(!h.admitted());
}

#[test]
fn status_directory_cannot_be_used_as_live_state() {
    let h = Host::new();
    let (_, extra) = h.legacy();
    h.observe("a", &extra);
    let home = h.home.path();
    fs::rename(home.join(STATE), home.join("original")).unwrap();
    symlink(home.join(ROOT).join("observations"), home.join(STATE)).unwrap();
    assert_eq!(
        h.sample(false).err(),
        Some("observation cache cannot be live state")
    );
}

#[test]
fn effort_only_join_respects_newer_live_use_and_checks_every_cycle() {
    let h = Host::new();
    let (mut live, mut extra) = h.legacy();
    live["windows"]["primary"]["observed_at"] = json!(h.at - 5);
    live["windows"]["primary"]["used"] = json!(0.5);
    let secondary = json!({"minutes":300,"resets_at":h.at+1200,"observed_at":h.at-10,"used":0.1});
    live["windows"]["secondary"] = secondary.clone();
    extra["windows"]["secondary"] = secondary;
    h.slot("a", &live);
    h.observe("a", &extra);
    let sample = h.sample(false).unwrap();
    assert!(sample.audit["preview"]["deferral"].is_null());
    let a = sample
        .snapshot
        .statuses
        .iter()
        .find(|s| s.windows.len() == 2)
        .unwrap();
    assert_eq!(a.windows[0].observed_at, Some(h.at - 5));
    assert_eq!(a.windows[0].remaining_fraction, 0.5);
    extra["windows"]["secondary"]
        .as_object_mut()
        .unwrap()
        .remove("resets_at");
    h.observe("a", &extra);
    assert!(!h.admitted());
    extra["windows"]
        .as_object_mut()
        .unwrap()
        .remove("secondary");
    h.observe("a", &extra);
    assert!(!h.admitted());
}

#[test]
fn legacy_window_never_substitutes_for_a_verified_sign_out() {
    let h = Host::new();
    let (mut out, _) = h.legacy();
    out["signed_out_at"] = json!(h.at - 20);
    out["as_of"] = json!((h.at - 30) * 1_000_000);
    out["updated_at"] = json!(h.at - 30);
    h.slot("a", &out);
    let sample = h.sample(false).unwrap();
    assert!(sample.audit["preview"]["deferral"].is_null());
    let signed_out = sample
        .snapshot
        .statuses
        .iter()
        .find(|slot| slot.account_state == route_plan::harness_usage::AccountState::SignedOut)
        .unwrap();
    assert_eq!(signed_out.cache_as_of_us, out["as_of"].as_u64());
    for (field, value) in [
        ("signed_out_at", json!(0)),
        ("signed_out_at", json!(h.at + 60)),
        ("signed_out_at", json!(h.at - 1210)),
        ("as_of", Value::Null),
        ("as_of", json!((h.at - 601) * 1_000_000)),
        ("unsure_since", json!(h.at * 1_000_000)),
        ("updated_at", json!(0)),
        ("updated_at", json!(h.at + 60)),
    ] {
        let mut bad = out.clone();
        bad[field] = value;
        h.slot("a", &bad);
        assert!(!h.admitted(), "{field}");
    }
    out["signed_out_at"] = Value::Null;
    h.slot("a", &out);
    assert!(!h.admitted());
}
