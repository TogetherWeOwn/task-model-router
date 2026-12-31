use route_plan::dispatch_state::{Attempt, Record};
use route_plan::harness_usage::{LocalPaths, collect};
use route_plan::{Admission, Event, Input, Inventory, Router, Task, preview};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::ExitCode;

const HELP: &str = "route-plan preview INVENTORY REPORT KEY < task.json
route-plan admit ROOT INVENTORY REPORT KEY < task.json
route-plan inspect ROOT ID
route-plan recover ROOT
route-plan reconcile ROOT ID ATTEMPT < event.json";

type Result<T> = std::result::Result<T, &'static str>;

fn document<T: DeserializeOwned>(source: impl Read) -> Result<T> {
    let mut bytes = vec![];
    source
        .take(1_048_577)
        .read_to_end(&mut bytes)
        .map_err(|_| "read failed")?;
    if bytes.len() > 1_048_576 {
        return Err("document too large");
    }
    serde_json::from_slice(&bytes).map_err(|_| "invalid document")
}

fn load(inventory: &str, report: &str, key: &str) -> Result<(Input, String, route_plan::Snapshot)> {
    let task: Task = document(io::stdin().lock())?;
    let inventory: Inventory =
        document(File::open(inventory).map_err(|_| "inventory unavailable")?)?;
    let report = fs::read_to_string(report).map_err(|_| "report unavailable")?;
    let metadata = fs::symlink_metadata(key).map_err(|_| "key unavailable")?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 || metadata.len() != 32 {
        return Err("expected private 32-byte key");
    }
    let key: [u8; 32] = fs::read(key)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or("invalid key")?;
    let snapshot = LocalPaths::from_env()
        .and_then(|p| collect(&p, &key, inventory.max_capacity_age_seconds))
        .map_err(|_| "local usage unavailable")?;
    Ok((Input { task, inventory }, report, snapshot))
}

fn attempt(a: &Attempt) -> Value {
    let decision = a.decision.as_ref().map(|d| {
        let state = match d.observation {
            None => "uncertain",
            Some(Event::Started(_)) => "started",
            Some(Event::Stopped { .. }) => "stopped",
            Some(Event::ConfirmedNoStart) => "confirmed_no_start",
        };
        json!({
            "target": d.offer.target, "pool": d.offer.capacity.pool,
            "policy_version": d.offer.policy_version, "evidence_version": d.offer.evidence_version,
            "reasons": d.offer.reasons, "expires_at": d.expires_at,
            "launch_before": route_plan::launch_before(d),
            "state": state, "mismatches": d.mismatches
        })
    });
    json!({"number": a.number, "decided_at": a.decided_at, "skipped": a.skipped, "decision": decision})
}

fn record(r: &Record) -> Value {
    json!({"id": r.request.id, "attempts": r.attempts.iter().map(attempt).collect::<Vec<_>>()})
}

fn run(args: &[String]) -> Result<Value> {
    let open = |root: &str| Router::open(root).map_err(|_| "store unavailable");
    match args {
        [cmd, inv, report, key] if cmd == "preview" || cmd == "explain" => {
            let (input, report, usage) = load(inv, report, key)?;
            let explanation = preview(&input, &usage, &report).map_err(|_| "preview failed")?;
            Ok(json!({"status":"preview", "explanation": explanation}))
        }
        [cmd, root, inv, report, key] if cmd == "admit" => {
            let (input, report, usage) = load(inv, report, key)?;
            let (result, explanation) = open(root)?
                .admit(&input, &usage, &report)
                .map_err(|_| "admission failed, inspect the assignment")?;
            let (status, a, explanation) = match result {
                Admission::Created(a) => ("created", a, Some(explanation)),
                Admission::Existing(a) => ("existing", a, None),
                Admission::Deferred(a) => ("deferred", a, Some(explanation)),
            };
            Ok(
                json!({"status":status,"id":input.task.request.id,"attempt":attempt(&a),"explanation":explanation}),
            )
        }
        [cmd, root, id] if cmd == "inspect" => {
            let saved = open(root)?.inspect(id).map_err(|_| "inspection failed")?;
            Ok(json!({"status":"inspection", "record":saved.as_ref().map(record)}))
        }
        [cmd, root] if cmd == "recover" => {
            let pending = open(root)?.unresolved().map_err(|_| "recovery failed")?;
            Ok(
                json!({"status":"recovery","records":pending.iter().map(record).collect::<Vec<_>>()}),
            )
        }
        [cmd, root, id, n] if cmd == "reconcile" => {
            let event: Event = document(io::stdin().lock())?;
            let a = open(root)?
                .reconcile(id, n.parse().map_err(|_| "invalid attempt")?, event)
                .map_err(|_| "reconciliation failed")?;
            Ok(json!({"status":"reconciled","id":id,"attempt":attempt(&a)}))
        }
        _ => Err(HELP),
    }
}

fn main() -> ExitCode {
    let Ok(args) = std::env::args_os()
        .skip(1)
        .map(|s| s.into_string())
        .collect::<std::result::Result<Vec<_>, _>>()
    else {
        eprintln!("route-plan: expected UTF-8 arguments");
        return ExitCode::FAILURE;
    };
    if args == ["--help"] {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    match run(&args) {
        Ok(value) if writeln!(io::stdout().lock(), "{value}").is_ok() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("route-plan: {message}");
            ExitCode::FAILURE
        }
    }
}
