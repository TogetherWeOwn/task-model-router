mod encode;
mod quotas;

use reservations::{Error, Ledger, Reservation};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Command;
use std::time::UNIX_EPOCH;
use task_model_router::admission::{AdmissionRequest, Quotas, ledger_id};
use task_model_router::contract::{Outcome, Snapshot};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn publish(dir: &Path, name: &str, data: &str) -> Result<()> {
    let tmp = dir.join(format!("{name}.tmp"));
    let mut file = File::create(&tmp)?;
    file.write_all(data.as_bytes())?;
    file.sync_all()?;
    fs::rename(tmp, dir.join(name))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

struct Request<'a> {
    root: &'a Path,
    id: &'a str,
    attempt: &'a str,
    ttl: u64,
    input: &'a str,
}

fn record(root: &Path, id: &str, dir: &Path, attempt: &str) -> Result<()> {
    let recorder = std::env::current_exe()?.with_file_name("outcomes");
    let status = Command::new(recorder)
        .arg("record")
        .arg(root.join("outcomes"))
        .args([id, attempt])
        .arg(dir.join("snapshot.json"))
        .arg(dir.join("decision.json"))
        .status()?;
    if !status.success() {
        return Err("record failed".into());
    }
    Ok(())
}

fn restore_selection(
    ledger: &Ledger,
    dir: &Path,
    id: &str,
    original: &str,
    identity: &str,
) -> Result<()> {
    let history = ledger
        .history(id, identity)
        .map_err(|e| format!("{e:?}"))?
        .ok_or("missing selection")?;
    let data = history.evidence.ok_or("missing decision evidence")?;
    let mut lines = data.split_inclusive('\n');
    let (Some(attempt), Some(snapshot), Some(output), None) =
        (lines.next(), lines.next(), lines.next(), lines.next())
    else {
        return Err("invalid decision evidence".into());
    };
    let view = Snapshot::parse(snapshot)?;
    let saved = view.parse_decision(output)?;
    if attempt.strip_suffix('\n') != Some(original)
        || !matches!(saved.outcome, Outcome::Selected { id, .. } if id == history.choice.candidate_id)
    {
        return Err("decision evidence conflict".into());
    }

    for (name, contents) in [("snapshot.json", snapshot), ("decision.json", output)] {
        let path = dir.join(name);
        if path.try_exists()? {
            if fs::read_to_string(path)? != contents {
                return Err("published document differs from ledger".into());
            }
        } else {
            publish(dir, name, contents)?;
        }
    }
    Ok(())
}

fn recover(root: &Path, id: &str, attempt: &str) -> Result<()> {
    let lock = File::open(root)?;
    lock.lock()?;
    let dir = root.join("requests").join(id);
    let data = fs::read_to_string(dir.join("request"))?;
    let (original, identity) = data.split_once('\n').ok_or("invalid stored request")?;
    if attempt != original {
        return Err("expected original attempt".into());
    }
    let ledger = Ledger::open(root.join("ledger")).map_err(|e| format!("{e:?}"))?;
    restore_selection(&ledger, &dir, id, original, identity)?;
    record(root, id, &dir, original)
}

impl Request<'_> {
    fn admit(&self, quotas: &Quotas, admission: &AdmissionRequest) -> Result<String> {
        let identity = admission.identity();
        let dir = self.root.join("requests").join(self.id);
        fs::create_dir_all(&dir)?;
        // Serialize the original attempt and publication across cooperating writers.
        let lock = File::open(self.root)?;
        lock.lock()?;
        let ledger = Ledger::open(self.root.join("ledger")).map_err(|e| format!("{e:?}"))?;
        let lookup = || {
            Quotas {
                statuses: &[],
                ..*quotas
            }
            .choose_with_evidence(&ledger, self.id, admission, |_, _| None)
        };
        let request = dir.join("request");
        let decision = dir.join("decision.json");
        let original = if request.try_exists()? {
            let data = fs::read_to_string(&request)?;
            let (attempt, saved) = data.split_once('\n').ok_or("invalid stored request")?;
            if saved != identity {
                return Err("assignment request conflict".into());
            }
            attempt.to_owned()
        } else {
            publish(&dir, "request", &format!("{}\n{identity}", self.attempt))?;
            self.attempt.to_owned()
        };

        let mut created = false;
        if !decision.try_exists()? {
            let mut deferred = None;
            let result =
                quotas.choose_with_evidence(&ledger, self.id, admission, |view, decision| {
                    let snapshot = encode::snapshot(view);
                    let output = encode::decision(decision);
                    if decision.outcome == Outcome::Deferred {
                        deferred = Some((snapshot, output));
                        None
                    } else {
                        // Both encoders emit one newline-terminated JSON document.
                        Some(format!("{original}\n{snapshot}{output}"))
                    }
                });
            match result {
                Ok(Some(a)) => created = matches!(a.reservation, Reservation::Created(_)),
                Ok(None) | Err(Error::Finished) => {}
                Err(Error::InvalidInput) => {
                    fs::remove_file(request)?;
                    return Err("invalid admission input".into());
                }
                Err(e) => return Err(format!("{e:?}").into()),
            }
            if let Some((snapshot, output)) = deferred {
                publish(&dir, "snapshot.json", &snapshot)?;
                publish(&dir, "decision.json", &output)?;
            } else {
                restore_selection(&ledger, &dir, self.id, &original, identity)?;
            }
        }

        // Complete the original publication even if recovery used a new attempt.
        record(self.root, self.id, &dir, &original)?;
        let view = Snapshot::parse(&fs::read_to_string(dir.join("snapshot.json"))?)?;
        let saved = view.parse_decision(&fs::read_to_string(decision)?)?;
        if self.attempt != original {
            if saved.outcome != Outcome::Deferred && !matches!(lookup(), Ok(Some(_))) {
                return Err("lease no longer active".into());
            }
            record(self.root, self.id, &dir, self.attempt)?;
        }
        let Outcome::Selected { id, model, effort } = saved.outcome else {
            return Ok(r#"{"status":"deferred"}"#.into());
        };
        // Recheck after blocking on publication. Only the creating process
        // can report created, and only while its original lease remains live.
        let Some(a) = lookup().map_err(|e| format!("{e:?}"))? else {
            return Err("no live lease".into());
        };
        let Reservation::Existing(lease) = a.reservation else {
            unreachable!()
        };
        if a.id != id || a.model != model || a.effort != effort {
            return Err("record differs from lease".into());
        }
        let deadline = lease.expires_at.duration_since(UNIX_EPOCH)?;
        let status = if created { "created" } else { "existing" };
        Ok(format!(
            r#"{{"status":"{status}","id":"{id}","model":"{model}","effort":"{}","pool":"{}","expires_at":{},"nanos":{}}}"#,
            encode::effort(effort),
            ledger_id(a.bucket),
            deadline.as_secs(),
            deadline.subsec_nanos()
        ))
    }
}

fn main() -> Result<()> {
    let args = std::env::args_os()
        .skip(1)
        .map(|s| s.into_string().map_err(|_| "invalid argument"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let [cmd, root, id, attempt, rest @ ..] = args.as_slice() else {
        return Err(
            "usage: assignment-record admit ROOT ID ATTEMPT TTL MAX_AGE QUOTAS < input.json or assignment-record recover ROOT ID ATTEMPT"
                .into(),
        );
    };
    if root.is_empty() || root.contains(['\t', '\n', '\r']) {
        return Err("invalid command or path".into());
    }
    for name in [id, attempt] {
        if matches!(name.as_str(), "" | "." | "..")
            || name.len() > 255
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        {
            return Err("invalid ID".into());
        }
    }
    let (ttl, max_age, path) = match (cmd.as_str(), rest) {
        ("recover", []) => return recover(Path::new(root), id, attempt),
        ("admit", [ttl, max_age, path]) => (ttl, max_age, path),
        _ => return Err("invalid command or arguments".into()),
    };
    let mut input = String::new();
    io::stdin().take(1_048_577).read_to_string(&mut input)?;
    if input.len() > 1_048_576 {
        return Err("snapshot exceeds 1 MiB".into());
    }
    let request = Request {
        root: Path::new(root),
        id,
        attempt,
        ttl: ttl.parse()?,
        input: &input,
    };
    if !(1..=reservations::MAX_LEASE_SECONDS).contains(&request.ttl) {
        return Err("invalid TTL".into());
    }
    let result = quotas::admit(&request, &fs::read_to_string(path)?, max_age.parse()?)?;
    writeln!(io::stdout(), "{result}")?;
    Ok(())
}
