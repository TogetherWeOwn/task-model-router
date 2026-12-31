mod catalog;
mod host;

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
use std::path::Path;
use std::process::ExitCode;

type Result<T> = std::result::Result<T, &'static str>;
const MAX_AGE: u64 = 600;
const WEEK: u64 = 7 * 86400;
const HELP: &str = "router-inventory refresh APPROVED NEW_SHADOW_DIR [CODEX_CAPACITY]";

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

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--help" {
        println!("{HELP}");
        return Ok(());
    }
    if !(3..=4).contains(&args.len()) || args[0] != "refresh" {
        return Err(HELP);
    }
    let home = std::env::home_dir()
        .filter(|p| p.is_absolute())
        .ok_or("missing home")?;
    let root = home.join(".local/state/task-model-router");
    let output = Path::new(&args[2]);
    host::check_paths(&root, output)?;
    let approved = serde_json::from_slice(&read(Path::new(&args[1]), true)?)
        .map_err(|_| "invalid approved catalog")?;
    let capacity: Option<Capacity> = args
        .get(3)
        .map(|p| {
            serde_json::from_slice(&read(Path::new(p), true)?)
                .map_err(|_| "invalid capacity authority")
        })
        .transpose()?;
    let key: [u8; 32] = read(&root.join("identity.key"), true)?
        .try_into()
        .map_err(|_| "invalid key")?;
    let report =
        String::from_utf8(read(&root.join("report.json"), true)?).map_err(|_| "invalid report")?;
    let paths = usage::LocalPaths::from_env().map_err(|_| "missing usage paths")?;
    let mut gaps = BTreeSet::new();
    let ledger = root.join("ledger");
    let clear_before = host::clear(&ledger)?;
    let start = now()?;
    let live = host::catalog(&home)?;
    let local = host::local(&home).ok();
    if !host::has_new_work(&home) {
        gaps.insert("new_work_unavailable");
    }
    let remote = host::remote(&paths.state_dir, start)?;
    let (snapshot, slots) = host::capture(&paths, &key)?;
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
    let room = local.as_ref().map_or(0, host::Local::room);
    if local.is_none() {
        gaps.insert("local_status_unavailable");
    } else if room == 0 {
        gaps.insert("local_admission_closed");
    }
    let authority = capacity.filter(|a| a.current(&accounts, remote, sampled));
    if authority.is_none() {
        gaps.insert("missing_or_invalid_codex_capacity");
    }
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
            if roster
                .iter()
                .any(|s| s.windows.iter().any(|w| w.name == "secondary"))
            {
                row["required_windows"] = json!(["secondary"]);
            }
            if let Some(a) = authority.as_ref().filter(|_| reconciled) {
                row["observed_at"] = json!(a.observed_at.min(start));
                row["external_in_flight"] = json!(a.external_in_flight);
                row["external_reserved"] = json!(a.external_reserved);
                if gaps.is_empty() {
                    row["ceiling"] = json!(a.capped(room));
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
    let end = now()?;
    if sampled < start || end < sampled || end - start > MAX_AGE {
        return Err("capture expired");
    }
    let deferred = plan.deferral.is_some();
    let audit = json!({
        "schema_version":1, "checked_at":start, "catalog":catalog, "slots":slots, "gaps":gaps,
        "rotating_slots":slots.values().filter(|s|s.rotating).count(),
        "local":local, "active_remote_runs":remote, "preview":plan
    });
    fs::DirBuilder::new()
        .mode(0o700)
        .create(output)
        .map_err(|_| "need a new shadow directory")?;
    write(&output.join("catalog.json"), &audit)?;
    write(&output.join("t3.inventory.json"), &inventory)?;
    println!(
        "{}",
        json!({"status":if deferred {"deferred"}else{"preview"},"gaps":gaps})
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
