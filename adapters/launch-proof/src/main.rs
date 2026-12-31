use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

fn run() -> Result<(), &'static str> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [source, path, owner, key] = args.as_slice() else {
        return Err("usage: launch-proof t3 DB THREAD RUN | launch-proof github DB TASK ATTEMPT");
    };
    let read = match source.to_str().ok_or("invalid source")? {
        "t3" => launch_proof::t3,
        "github" => launch_proof::github,
        _ => return Err("unknown source"),
    };
    let data = read(
        Path::new(path),
        owner.to_str().ok_or("invalid owner")?,
        key.to_str().ok_or("invalid key")?,
    )?;
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &data).map_err(|_| "write failed")?;
    writeln!(out).map_err(|_| "write failed")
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
