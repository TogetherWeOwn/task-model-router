mod catalog;
mod host;
mod local;
#[cfg(test)]
mod tests;

pub use host::ProviderBinding;
use host::{Capacity, now, read};
use route_plan::{
    Input, Request, Task,
    dispatch_state::Consumer,
    harness_usage::{self as usage, Pool},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub type Result<T> = std::result::Result<T, &'static str>;
const MAX_AGE: u64 = 600;
const WEEK: u64 = 7 * 86400;
fn write(path: &Path, value: &Value) -> Result<()> {
    let mut file = File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| "cannot create private output")?;
    file.write_all(&serde_json::to_vec(value).map_err(|_| "invalid output")?)
        .and_then(|_| file.sync_all())
        .map_err(|_| "cannot save private output")
}

/// Private, single-capture inputs. Only the dispatcher can grant launch authority.
pub struct Refresh {
    pub provider: ProviderBinding,
    pub inventory: route_plan::Inventory,
    pub snapshot: route_plan::Snapshot,
    pub report: String,
    pub audit: Value,
    json: Value,
    root: PathBuf,
}

impl Refresh {
    pub fn write_shadow(&self, output: &Path) -> Result<()> {
        host::outside(&self.root, output)?;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(output)
            .map_err(|_| "need a new shadow directory")?;
        write(&output.join("catalog.json"), &self.audit)?;
        write(&output.join("t3.inventory.json"), &self.json)
    }
}

/// Read the installed operator evidence and current T3 state. No file writes.
pub fn refresh(approved: &Path, capacity: Option<&Path>) -> Result<Refresh> {
    let home = std::env::home_dir()
        .filter(|p| p.is_absolute())
        .ok_or("missing home")?;
    let paths = usage::LocalPaths::from_env().map_err(|_| "missing usage paths")?;
    capture(&home, &paths, approved, capacity, local::resources)
}

fn capture(
    home: &Path,
    paths: &usage::LocalPaths,
    approved: &Path,
    capacity: Option<&Path>,
    resources: impl FnOnce(&Path) -> Result<local::Resources>,
) -> Result<Refresh> {
    let root = home.join(".local/state/task-model-router");
    host::check_paths(&root)?;
    let approved =
        serde_json::from_slice(&read(approved, true)?).map_err(|_| "invalid approved catalog")?;
    let capacity: Option<Capacity> = capacity
        .map(|p| serde_json::from_slice(&read(p, true)?).map_err(|_| "invalid capacity authority"))
        .transpose()?;
    let key: [u8; 32] = read(&root.join("identity.key"), true)?
        .try_into()
        .map_err(|_| "invalid key")?;
    let report =
        String::from_utf8(read(&root.join("report.json"), true)?).map_err(|_| "invalid report")?;

    let mut gaps = BTreeSet::new();
    let ledger = root.join("ledger");
    let clear_before = host::clear(&ledger)?;
    let start = now()?;
    let (live, provider) = host::catalog(home)?;
    let local = resources(home).and_then(|r| local::observe(home, r)).ok();
    let remote = host::remote(&paths.state_dir, start)?;
    let (snapshot, slots) = host::capture(paths, &key, &root)?;
    let reconciled = clear_before && host::clear(&ledger)?;
    if !reconciled {
        gaps.insert("reconcile_router_work");
    }
    let sampled = now()?;
    let accounts: Vec<_> = snapshot
        .statuses
        .iter()
        .filter(|s| s.pool == Pool::Codex)
        .map(|s| s.account_id.as_str())
        .collect();
    if accounts.is_empty() {
        return Err("no configured Codex roster");
    }
    let (pairs, catalog) = catalog::bind(approved, live, &slots, &report, sampled)?;
    if pairs.is_empty() {
        gaps.insert("no_verified_pair");
    }
    for slot in slots.values() {
        gaps.extend(slot.gaps.iter().copied());
    }
    match &local {
        None => {
            gaps.insert("local_status_unavailable");
        }
        Some(l) => gaps.extend(l.gap()),
    }
    if remote > 0 {
        gaps.insert("remote_work_active");
    }
    let authority = match capacity {
        Some(a) if !a.current(&accounts, remote, sampled) => {
            gaps.insert("invalid_codex_capacity");
            None
        }
        other => other,
    };
    let mut pools = Vec::new();
    for (pool, name) in [
        (Pool::Codex, "codex"),
        (Pool::ClaudeCode, "claude"),
        (Pool::AntigravityGemini, "antigravity_gemini"),
        (Pool::AntigravityThirdParty, "antigravity_third_party"),
    ] {
        let roster: Vec<_> = snapshot
            .statuses
            .iter()
            .filter(|s| s.pool == pool)
            .collect();
        if roster.is_empty() {
            continue;
        }
        let mut row = json!({"pool":name,"accounts":roster.iter().map(|s|&s.account_id).collect::<Vec<_>>(),
            "observed_at":start,"ceiling":0,"external_in_flight":0,"external_reserved":0,
            "required_windows":[],"required_families":[]});
        if pool == Pool::Codex {
            let mut active = roster
                .iter()
                .filter(|s| s.account_state != usage::AccountState::SignedOut);
            if active.clone().next().is_some()
                && active.all(|s| s.windows.iter().any(|w| w.name == "secondary"))
            {
                row["required_windows"] = json!(["secondary"]);
            }
            if reconciled {
                row["external_in_flight"] = json!(remote);
                if let Some(a) = &authority {
                    row["observed_at"] = json!(a.observed_at.min(start));
                    row["external_in_flight"] = json!(a.external_in_flight);
                    row["external_reserved"] = json!(a.external_reserved);
                }
                // One router launch at a time. This is a local policy bound,
                // never a conversion of provider percentages into jobs.
                if gaps.is_empty() {
                    row["ceiling"] = json!(authority.as_ref().map_or(1, |a| a.capped(1)));
                }
            }
        }
        pools.push(row);
    }
    let inventory = json!({
        "consumer":"t3", "schema_version":1, "max_capacity_age_seconds":MAX_AGE,
        "max_evidence_age_seconds":WEEK, "mapping_version":catalog["mapping_version"],
        "pools":pools, "pairs":pairs
    });
    if inventory.to_string().len() > 1_048_576 {
        return Err("inventory exceeds route-plan input limit");
    }
    let input = Input {
        inventory: serde_json::from_value(inventory.clone()).map_err(|_| "invalid inventory")?,
        task: Task {
            attempt: 1,
            request: Request {
                id: "inventory-check".into(),
                session_id: None,
                consumer: Consumer::T3,
                task_class: "review".into(),
                required_capabilities: vec!["tools".into()],
                pin: None,
                ttl_seconds: 1,
            },
        },
    };
    let plan = route_plan::preview(&input, &snapshot, &report)
        .map_err(|_| "inventory validation failed")?;
    provider.check(home)?;
    let end = now()?;
    if sampled < start || end < sampled || end - start > MAX_AGE {
        return Err("capture expired");
    }

    let audit = json!({
        "schema_version":1, "checked_at":start, "catalog":catalog, "slots":slots, "gaps":gaps,
        "rotating_slots":slots.values().filter(|s|s.rotating).count(),
        "local":local, "active_remote_runs":remote, "preview":plan
    });
    Ok(Refresh {
        provider,
        inventory: input.inventory,
        snapshot,
        report,
        audit,
        json: inventory,
        root,
    })
}

/// Check the reserved pair immediately before starting the process. The
/// caller holds the launch lock and the reservation is already in its journal.
pub fn verify_launch(
    approved: &Path,
    reserved: &route_plan::Snapshot,
    model: &str,
    effort: &str,
) -> Result<()> {
    let home = std::env::home_dir()
        .filter(|h| h.is_absolute())
        .ok_or("missing home")?;
    let paths = usage::LocalPaths::from_env().map_err(|_| "missing usage paths")?;
    let root = home.join(".local/state/task-model-router");
    // Lookup can wait behind a writer. Read local authority after it finishes.
    let (live, provider) = host::catalog(&home)?;
    let key: [u8; 32] = read(&root.join("identity.key"), true)?
        .try_into()
        .map_err(|_| "invalid key")?;
    let approved_bytes = read(approved, true)?;
    let approved_pairs =
        serde_json::from_slice(&approved_bytes).map_err(|_| "invalid approved catalog")?;
    let report =
        String::from_utf8(read(&root.join("report.json"), true)?).map_err(|_| "invalid report")?;
    let (fresh, slots) = host::capture(&paths, &key, &root)?;
    validate_rotation(reserved, &fresh)?;
    let (pairs, _) = catalog::bind(approved_pairs, live, &slots, &report, now()?)?;
    // Binding may parse a large baseline. Do not retain an earlier
    // grant across that work or a blocked T3 resource lookup.
    if local::observe(&home, local::resources(&home)?)?
        .gap()
        .is_some()
    {
        return Err("launch capacity or pair changed");
    }
    let (latest, current_slots) = host::capture(&paths, &key, &root)?;
    validate_rotation(reserved, &latest)?;
    if current_slots != slots
        || slots.values().any(|slot| !slot.gaps.is_empty())
        || !pairs
            .iter()
            .any(|pair| pair["model"] == model && pair["effort"] == effort)
        || host::remote(&paths.state_dir, now()?)? > 0
        || read(approved, true)? != approved_bytes
    {
        return Err("launch capacity or pair changed");
    }
    provider.check(&home)
}

fn validate_rotation(before: &route_plan::Snapshot, after: &route_plan::Snapshot) -> Result<()> {
    let rotation = |s: &route_plan::Snapshot| {
        s.statuses
            .iter()
            .filter(|x| x.pool == Pool::Codex)
            .cloned()
            .map(|mut x| {
                // The pace changes with wall time even when the reading is identical.
                x.shared.limiting_delta_bps = None;
                for family in x.model_families.values_mut() {
                    family.limiting_delta_bps = None;
                }
                for window in &mut x.windows {
                    window.delta_bps = None;
                }
                x
            })
            .collect::<Vec<_>>()
    };
    let a = rotation(before);
    let b = rotation(after);
    if a.is_empty() || a != b || before.captured_at_us > after.capture_started_at_us {
        return Err("Codex usage changed after reservation");
    }
    Ok(())
}
