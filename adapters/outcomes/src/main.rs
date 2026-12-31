use std::env;
use std::error::Error;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use task_model_router::contract::{Outcome, Snapshot};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn id(value: &str) -> Result<&str> {
    if matches!(value, "" | "." | "..")
        || value.len() > 255
        || !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
    {
        return Err("invalid assignment or attempt ID".into());
    }
    Ok(value)
}

fn validate(input: &str, output: &str) -> Result<Outcome> {
    let snapshot = Snapshot::parse(input).map_err(|_| "invalid v1 snapshot")?;
    let decision = snapshot
        .parse_decision(output)
        .map_err(|_| "invalid baseline decision")?;
    Ok(decision.outcome)
}

fn record(root: &Path, assignment: &str, attempt: &str, input: &str, output: &str) -> Result<()> {
    let input = fs::read_to_string(input)?;
    let output = fs::read_to_string(output)?;
    validate(&input, &output)?;

    let (root, _lock) = lock_store(root, true)?;
    let dir = root.join("assignments").join(assignment);
    if dir.try_exists()? {
        if fs::read_to_string(dir.join("snapshot.json"))? != input
            || fs::read_to_string(dir.join("decision.json"))? != output
        {
            return Err("assignment already has different documents".into());
        }
        fs::create_dir_all(dir.join("attempts").join(attempt))?;
    } else {
        // A retry rewrites only its own unpublished pair.
        let stage = root.join("pending").join(assignment).join(attempt);
        fs::create_dir_all(stage.join("attempts").join(attempt))?;
        fs::write(stage.join("snapshot.json"), input)?;
        fs::write(stage.join("decision.json"), output)?;
        fs::rename(stage, dir)?;
    }
    Ok(())
}

enum State {
    Deferred,
    Pending,
    Final(String),
}

fn state(dir: &Path) -> Result<State> {
    let choice = validate(
        &fs::read_to_string(dir.join("snapshot.json"))?,
        &fs::read_to_string(dir.join("decision.json"))?,
    )?;
    let path = dir.join("result");
    if !path.try_exists()? {
        return Ok(match choice {
            Outcome::Deferred => State::Deferred,
            Outcome::Selected { .. } => State::Pending,
        });
    }
    if choice == Outcome::Deferred {
        return Err("unexpected result for deferred assignment".into());
    }
    let record = fs::read_to_string(path)?;
    match record.split_once('\t') {
        Some((attempt, result @ ("success" | "failure")))
            if dir.join("attempts").join(id(attempt)?).is_dir() =>
        {
            Ok(State::Final(result.to_owned()))
        }
        _ => Err("invalid stored outcome".into()),
    }
}

fn attempt_state(dir: &Path, attempt: &str) -> Result<State> {
    if !dir.join("attempts").join(attempt).is_dir() {
        return Err("unknown assignment or attempt".into());
    }
    state(dir)
}

fn finish(dir: &Path, attempt: &str, result: &str) -> Result<()> {
    if !matches!(result, "success" | "failure" | "incomplete") {
        return Err("expected success, failure or incomplete".into());
    }
    match attempt_state(dir, attempt)? {
        State::Deferred => Err("deferred decision cannot have a result".into()),
        State::Final(previous) if previous == result || result == "incomplete" => Ok(()),
        State::Final(_) => Err("conflicting final result".into()),
        State::Pending if result == "incomplete" => {
            fs::create_dir_all(dir.join("attempts").join(attempt).join("incomplete"))?;
            Ok(())
        }
        State::Pending => {
            let temp = dir.join("result.tmp");
            fs::write(&temp, format!("{attempt}\t{result}"))?;
            fs::rename(temp, dir.join("result"))?;
            Ok(())
        }
    }
}

fn status(dir: &Path, attempt: &str) -> Result<String> {
    let incomplete = dir.join("attempts").join(attempt).join("incomplete");
    Ok(match attempt_state(dir, attempt)? {
        State::Deferred => "deferred".into(),
        State::Final(result) => result,
        State::Pending if incomplete.try_exists()? => "incomplete".into(),
        State::Pending => "missing".into(),
    })
}

fn export(assignments: &Path) -> Result<String> {
    let mut rows = String::new();
    let mut entries = fs::read_dir(assignments)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        id(entry.file_name().to_str().ok_or("invalid assignment ID")?)?;
        let dir = entry.path();
        write!(
            rows,
            "{}\t{}",
            dir.join("snapshot.json").display(),
            dir.join("decision.json").display()
        )?;
        if let State::Final(result) = state(&dir)? {
            rows.push('\t');
            rows.push_str(&result);
        }
        rows.push('\n');
    }
    Ok(rows)
}

fn lock_store(root: &Path, create: bool) -> Result<(PathBuf, File)> {
    if create {
        fs::create_dir_all(root)?;
    }
    let root = fs::canonicalize(root)?;
    if root
        .to_str()
        .ok_or("non-UTF8 directory")?
        .contains(['\t', '\n', '\r'])
    {
        return Err("directory cannot appear in replay TSV".into());
    }
    // Hold one OS lock across check and publication, including a consistent export.
    let lock = File::options()
        .write(true)
        .truncate(false)
        .create(create)
        .open(root.join(".lock"))?;
    lock.lock()?;
    if create {
        fs::create_dir_all(root.join("assignments"))?;
    }
    Ok((root, lock))
}

fn lock_assignment(root: &Path, assignment: &str, attempt: &str) -> Result<(PathBuf, File)> {
    let assignment = id(assignment)?;
    id(attempt)?;
    let (root, lock) = lock_store(root, false)?;
    Ok((root.join("assignments").join(assignment), lock))
}

fn main() -> Result<()> {
    let args = env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| "arguments must be UTF-8"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let [command, root, rest @ ..] = args.as_slice() else {
        return Err("expected record, finish, status or export followed by DIR".into());
    };
    let root = Path::new(root);
    match (command.as_str(), rest) {
        ("record", [assignment, attempt, input, output]) => {
            record(root, id(assignment)?, id(attempt)?, input, output)
        }
        ("finish", [assignment, attempt, result]) => {
            let (dir, _lock) = lock_assignment(root, assignment, attempt)?;
            finish(&dir, attempt, result)
        }
        ("status", [assignment, attempt]) => {
            let (dir, lock) = lock_assignment(root, assignment, attempt)?;
            let value = status(&dir, attempt)?;
            drop(lock);
            writeln!(io::stdout(), "{value}")?;
            Ok(())
        }
        ("export", []) => {
            let (root, lock) = lock_store(root, true)?;
            let rows = export(&root.join("assignments"))?;
            drop(lock);
            io::stdout().write_all(rows.as_bytes())?;
            Ok(())
        }
        _ => Err("invalid outcomes command or arguments".into()),
    }
}
