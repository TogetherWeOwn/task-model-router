use router_inventory::{Result, refresh};
use serde_json::json;
use std::{path::Path, process::ExitCode};

const HELP: &str = "router-inventory refresh APPROVED NEW_SHADOW_DIR [CODEX_CAPACITY]";

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 1 && args[0] == "--help" {
        println!("{HELP}");
        return Ok(());
    }
    if !(3..=4).contains(&args.len()) || args[0] != "refresh" {
        return Err(HELP);
    }
    let result = refresh(Path::new(&args[1]), args.get(3).map(Path::new))?;
    result.write_shadow(Path::new(&args[2]))?;
    let deferred = !result.audit["preview"]["deferral"].is_null();
    println!(
        "{}",
        json!({"status":if deferred {"deferred"}else{"preview"},"gaps":result.audit["gaps"]})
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
