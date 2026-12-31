use dispatch_launch::{Assignment, Host};
use std::fs::File;
use std::io::{self, Read, Write};
use std::process::ExitCode;

fn run() -> Result<(), &'static str> {
    let args = std::env::args_os()
        .skip(1)
        .map(|s| s.into_string().map_err(|_| "invalid argument"))
        .collect::<Result<Vec<_>, _>>()?;
    let host = Host::local()?;
    let result = match args.as_slice() {
        [mode, path] if mode == "preview" || mode == "dispatch" => {
            let mut input = Vec::new();
            File::open(path)
                .map_err(|_| "missing assignment")?
                .take(1_048_577)
                .read_to_end(&mut input)
                .map_err(|_| "unreadable assignment")?;
            if input.len() > 1_048_576 {
                return Err("assignment too large");
            }
            let assignment: Assignment =
                serde_json::from_slice(&input).map_err(|_| "invalid assignment")?;
            if mode == "preview" {
                host.preview(assignment)?
            } else {
                let mut brief = Vec::new();
                io::stdin()
                    .lock()
                    .take(1024 * 1024 + 1)
                    .read_to_end(&mut brief)
                    .map_err(|_| "missing brief")?;
                host.launch(assignment, &brief)?
            }
        }
        [mode] if mode == "observe-codex" => host.observe_codex()?,
        [mode] if mode == "pause" => {
            host.pause()?;
            serde_json::json!({"status":"paused"})
        }
        [mode, id] if mode == "inspect" => host.inspect(id)?,
        [mode, id, attempt] if mode == "inspect-github" => {
            host.inspect_github(id, attempt.parse().map_err(|_| "invalid attempt")?)?
        }
        [mode, id, attempt] if mode == "reconcile-t3" => {
            host.reconcile_t3(id, attempt.parse().map_err(|_| "invalid attempt")?)?
        }
        _ => {
            return Err(
                "usage: task-model-router preview ASSIGNMENT | dispatch ASSIGNMENT < brief | inspect ID | reconcile-t3 ID ATTEMPT | inspect-github ID ATTEMPT | observe-codex | pause",
            );
        }
    };
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &result).map_err(|_| "write failed")?;
    writeln!(out).map_err(|_| "write failed")
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
