use github_receipt::{InspectionRequest, MAX_INPUT_BYTES, Reader};
use router_dispatch_state::Record;
use serde::Deserialize;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    record: Record,
    request: InspectionRequest,
}

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [order_root, attempts_db] = args.as_slice() else {
        return Err("usage: github-receipt ORDER_STATE_ROOT ATTEMPTS_DB".into());
    };
    let mut bytes = Vec::new();
    io::stdin()
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "input read failed")?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err("input too large".into());
    }
    let input: Input = serde_json::from_slice(&bytes).map_err(|_| "invalid inspection input")?;
    let report = Reader::new(Path::new(order_root), Path::new(attempts_db))
        .inspect(&input.record, &input.request)
        .map_err(|e| e.to_string())?;
    let mut output = serde_json::to_vec(&report).map_err(|_| "output encoding failed")?;
    output.push(b'\n');
    io::stdout()
        .write_all(&output)
        .map_err(|_| "output write failed".into())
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
