use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::process::ExitCode;

use harness_usage::{LocalPaths, collect};

const USAGE: &str = "Usage: harness-usage KEY_FILE MAX_AGE_SECONDS";

fn read_key(path: &Path) -> Result<[u8; 32], &'static str> {
    const MESSAGE: &str = "identity key must be a private regular file containing 32 raw bytes";
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| MESSAGE)?;
    let metadata = file.metadata().map_err(|_| MESSAGE)?;
    if !metadata.is_file() || metadata.mode() & 0o077 != 0 || metadata.len() != 32 {
        return Err(MESSAGE);
    }
    let mut key = [0; 32];
    file.read_exact(&mut key).map_err(|_| MESSAGE)?;
    if file.read(&mut [0]).map_err(|_| MESSAGE)? != 0 {
        return Err(MESSAGE);
    }
    Ok(key)
}

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args == [OsStr::new("--help")] {
        println!("{USAGE}");
        return Ok(());
    }
    let [key_file, max_age] = args.as_slice() else {
        return Err(USAGE.to_owned());
    };
    let max_age = max_age
        .to_str()
        .filter(|value| value.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or("invalid maximum age")?;
    let key = read_key(Path::new(key_file))?;
    let paths = LocalPaths::from_env().map_err(|error| error.to_string())?;
    let snapshot = collect(&paths, &key, max_age).map_err(|error| error.to_string())?;
    let mut json = serde_json::to_vec(&snapshot).map_err(|_| "could not encode usage snapshot")?;
    json.push(b'\n');
    io::stdout()
        .lock()
        .write_all(&json)
        .map_err(|_| "could not write usage snapshot".to_owned())
}

fn main() -> ExitCode {
    if let Err(message) = run() {
        eprintln!("harness-usage: {message}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
