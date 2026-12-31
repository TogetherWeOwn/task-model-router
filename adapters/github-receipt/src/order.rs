use crate::{Error, ExpectedChange, Result, digest, hex, token};
use serde::Deserialize;
use serde_json::Value;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

pub(crate) const MAX_JSON: u64 = 8 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: String,
    repo: String,
    revision: String,
    base: String,
    origin: String,
    title: String,
    target: String,
    mode: String,
    public: bool,
    brief: String,
    checks: Vec<String>,
    minutes: u64,
    calls: u64,
    rounds: u64,
    save_only: bool,
    harness: String,
    model: String,
    effort: String,
}

#[derive(Deserialize)]
struct Cursor {
    n: u64,
    key: String,
    phase: String,
    since: u64,
    previous: Option<Value>,
    #[serde(flatten)]
    extra: serde_json::Map<String, Value>,
}

#[derive(Deserialize)]
struct Round {
    key: String,
    task: String,
    kind: String,
    order_id: String,
    order_digest: String,
    repo: String,
    revision: String,
    mode: String,
    state: String,
    attempts: u64,
    verify_cmds: Vec<String>,
    max_requests: u64,
    ttl_seconds: u64,
    prompt_hash: String,
    harness: String,
    model: String,
    effort: String,
}

#[derive(Eq, PartialEq)]
pub(crate) struct Order {
    pub(crate) digest: String,
    pub(crate) task: String,
    pub(crate) calls: u64,
    pub(crate) ttl_seconds: u64,
    pub(crate) checks: Vec<String>,
    pub(crate) prompt: String,
    cursor: Vec<u8>,
    round: Vec<u8>,
}

// The gateway signs no value here. It hashes sorted, compact, ASCII JSON to
// bind the round to the whole request, including the brief and checks.
pub(crate) fn gateway_digest(json: &[u8]) -> Result<String> {
    let value: std::collections::BTreeMap<String, Value> =
        serde_json::from_slice(json).map_err(|_| Error::Order)?;
    let compact = serde_json::to_string(&value).map_err(|_| Error::Order)?;
    let mut ascii = String::new();
    for c in compact.chars() {
        if c < '\u{7f}' {
            ascii.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                write!(ascii, "\\u{unit:04x}").map_err(|_| Error::Order)?;
            }
        }
    }
    Ok(digest(ascii.as_bytes()))
}

fn read(directory: &Path, name: &str) -> Result<Vec<u8>> {
    let path = directory.join(name);
    let meta = fs::symlink_metadata(&path).map_err(|_| Error::Order)?;
    if !meta.is_file() || meta.len() > MAX_JSON {
        return Err(Error::Order);
    }
    let file = File::open(path).map_err(|_| Error::Order)?;
    let mut bytes = Vec::new();
    file.take(MAX_JSON + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Order)?;
    if bytes.len() as u64 > MAX_JSON {
        return Err(Error::Order);
    }
    Ok(bytes)
}

pub(crate) fn load(
    root: &Path,
    id: &str,
    expected: &ExpectedChange,
    harness: &str,
    model: &str,
    effort: &str,
) -> Result<Order> {
    let directory = root.join("orders").join(id);
    if !fs::symlink_metadata(&directory).is_ok_and(|m| m.is_dir()) {
        return Err(Error::Order);
    }
    let original = read(&directory, "request.json")?;
    let o: Request = serde_json::from_slice(&original).map_err(|_| Error::Order)?;
    if o.harness != harness || o.model != model || o.effort != effort {
        return Err(Error::Settings);
    }

    let mut checks = Vec::new();
    for check in &expected.checks {
        if !checks.contains(check) {
            checks.push(check.clone());
        }
    }
    if o.id != id
        || o.title != id
        || o.repo != expected.repo
        || o.revision != expected.revision
        || o.target != "github"
        || o.mode != "patch"
        || o.origin != "task-model-router"
        || !o.public
        || o.save_only
        || o.rounds == 0
        || !(10..=360).contains(&o.minutes)
        || o.calls == 0
        || o.base.is_empty()
        || o.brief.trim().is_empty()
        || digest(o.brief.as_bytes()) != expected.brief_sha256
        || o.checks != checks
        || checks.is_empty()
        || checks.iter().any(|c| {
            c.is_empty() || c.trim() != c || c.starts_with('-') || c.contains(['\n', '\r', '\0'])
        })
    {
        return Err(Error::Order);
    }

    let prefix = format!("job-{id}-r");
    let task = format!("{prefix}1");
    let cursor = read(&directory, "current.json")?;
    let c: Cursor = serde_json::from_slice(&cursor).map_err(|_| Error::Order)?;
    if c.n != 1
        || c.key != task
        || c.previous.is_some()
        || [
            "base_refresh",
            "feedback_digest",
            "continuation",
            "reopened",
        ]
        .iter()
        .any(|k| c.extra.contains_key(*k))
    {
        return Err(Error::Retry);
    }
    if c.since == 0
        || !matches!(
            c.phase.as_str(),
            "submitted" | "held" | "review-patch" | "review-pr" | "review-pr-feedback" | "closed"
        )
    {
        return Err(Error::Order);
    }
    // A replacement may be staged before its cursor becomes visible.
    for entry in fs::read_dir(&directory).map_err(|_| Error::Order)? {
        let name = entry.map_err(|_| Error::Order)?.file_name();
        let name = name.to_str().ok_or(Error::Order)?;
        if matches!(name, "resume.json" | "retry.json")
            || name.starts_with("feedback-")
            || name.strip_prefix(&prefix).is_some_and(|tail| {
                let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
                digits > 0 && &tail[..digits] != "1"
            })
        {
            return Err(Error::Retry);
        }
    }

    let round = read(&directory, &format!("{task}.json"))?;
    let r: Round = serde_json::from_slice(&round).map_err(|_| Error::Order)?;
    let digest = gateway_digest(&original)?;
    if r.harness != harness || r.model != model || r.effort != effort {
        return Err(Error::Settings);
    }
    if r.key != task
        || r.task != task
        || r.kind != "order"
        || r.order_id != id
        || r.order_digest != digest
        || !hex(&r.order_digest, 64)
        || r.repo != o.repo
        || r.revision != o.revision
        || r.mode != o.mode
        || r.state != "queued"
        || r.attempts != 0
        || r.verify_cmds != o.checks
        || r.max_requests != o.calls
        || r.ttl_seconds != o.minutes * 60
        || !token(&r.task, 80)
    {
        return Err(Error::Order);
    }
    let prompt =
        String::from_utf8(read(&directory, &format!("{task}.txt"))?).map_err(|_| Error::Order)?;
    let prefix = format!("{}\nAcceptance checks\n{}\n", o.brief, o.checks.join("\n"));
    if r.prompt_hash != crate::digest(prompt.as_bytes()) || !prompt.starts_with(&prefix) {
        return Err(Error::Order);
    }
    let marker = directory.join("read-by-script");
    if !fs::symlink_metadata(marker).is_ok_and(|m| m.is_file()) {
        return Err(Error::Order);
    }
    Ok(Order {
        digest,
        task,
        calls: o.calls,
        ttl_seconds: o.minutes * 60,
        checks: o.checks,
        prompt,
        cursor,
        round,
    })
}
