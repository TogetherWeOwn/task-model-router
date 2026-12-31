use launch_proof::{Evidence, Verdict};
use router_dispatch_state::{
    Actual, Admission, Attempt, Consumer, Event, Outcome, Provider, Request, Store, Target, Usage,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "consumer", rename_all = "snake_case", deny_unknown_fields)]
pub enum Destination {
    T3 {
        project: String,
    },
    Github {
        repo: String,
        revision: String,
        public_approved: bool,
        checks: Vec<String>,
    },
}

impl Destination {
    fn consumer(&self) -> Consumer {
        match self {
            Self::T3 { .. } => Consumer::T3,
            Self::Github { .. } => Consumer::Github,
        }
    }
}

#[derive(Debug)]
pub struct Launch {
    pub program: &'static str,
    pub args: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "consumer", rename_all = "snake_case", deny_unknown_fields)]
pub enum Receipt {
    T3 {
        thread_id: String,
        run_id: Option<String>,
    },
    Github {
        order_id: String,
    },
}

fn code(s: &str) -> bool {
    (1..=255).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Claim {
    destination: Destination,
    brief_sha256: String,
}

fn brief_digest(brief: &str) -> String {
    format!("{:x}", Sha256::digest(brief.trim().as_bytes()))
}

fn instance(p: Provider) -> (&'static str, &'static str) {
    match p {
        Provider::Codex => ("codex-auto", "reasoningEffort"),
        Provider::Claude => ("claude-auto", "effort"),
        Provider::Antigravity => ("antigravity", "thought_level"),
    }
}

fn key(id: &str, n: u8) -> String {
    format!(
        "route-{:.40}",
        format!("{:x}", Sha256::digest(format!("{id}/{n}")))
    )
}

pub fn build(destination: &Destination, id: &str, n: u8, target: &Target) -> Result<Launch> {
    if n == 0 || !code(id) || !code(&target.model) || !code(&target.effort) {
        return Err("invalid launch identity");
    }
    let label = key(id, n);
    let mut args = Vec::<String>::new();
    let mut push = |items: &[&str]| args.extend(items.iter().copied().map(String::from));
    let program = match destination {
        Destination::T3 { project } => {
            if !code(project) {
                return Err("invalid T3 project");
            }
            let (provider, option) = instance(target.provider);
            push(&[
                "thread",
                "start",
                "--json",
                "--title",
                &label,
                "--worktree",
                "origin/main",
                "--branch",
                &format!("router/{label}"),
                "--provider",
                provider,
                "--model",
                &target.model,
                "--option",
                &format!("{option}={}", target.effort),
            ]);
            if target.provider == Provider::Codex {
                push(&["--option", "serviceTier=default"])
            }
            push(&[project, "-"]);
            "t3"
        }
        Destination::Github {
            repo,
            revision,
            public_approved,
            checks,
        } => {
            if !public_approved
                || !repo.strip_prefix("TogetherWeOwn/").is_some_and(code)
                || revision.len() != 40
                || !revision.bytes().all(|c| c.is_ascii_hexdigit())
                || checks.is_empty()
                || checks.iter().any(|c| {
                    c.trim().is_empty() || c.contains(['\n', '\r', '\0']) || c.starts_with('-')
                })
            {
                return Err("ineligible public change");
            }
            let harness = match target.provider {
                Provider::Codex => "codex",
                Provider::Claude => "claude",
                Provider::Antigravity => return Err("unsupported GitHub program"),
            };
            push(&[
                "submit",
                "--target",
                "github",
                "--public",
                "--mode",
                "patch",
                "--id",
                &label,
                "--repo",
                repo,
                "--revision",
                revision,
                "--title",
                &label,
                "--brief-file",
                "/dev/stdin",
                "--origin",
                "task-model-router",
                "--read-by-script",
                "--harness",
                harness,
                "--model",
                &target.model,
                "--effort",
                &target.effort,
            ]);
            for check in checks {
                push(&["--check", check])
            }
            "engineering-task"
        }
    };
    Ok(Launch { program, args })
}

fn parse_reply(
    destination: &Destination,
    target: &Target,
    label: &str,
    bytes: &[u8],
) -> Result<Receipt> {
    let data: Value = serde_json::from_slice(bytes).map_err(|_| "ambiguous launcher reply")?;
    match destination {
        Destination::T3 { .. } => {
            let thread = data
                .get("threadId")
                .or_else(|| data.get("id"))
                .and_then(Value::as_str)
                .filter(|s| code(s))
                .ok_or("missing T3 identity")?;
            let run = match &data["runId"] {
                Value::Null => None,
                Value::String(s) if s.len() <= 255 && code(&s.replace("%3A", ":")) => {
                    Some(s.clone())
                }
                _ => return Err("invalid T3 run"),
            };
            Ok(Receipt::T3 {
                thread_id: thread.into(),
                run_id: run,
            })
        }
        Destination::Github { repo, revision, .. } => {
            let harness = match target.provider {
                Provider::Codex => "codex",
                Provider::Claude => "claude",
                _ => return Err("unsupported GitHub program"),
            };
            if data["target"] != "github"
                || data["id"] != label
                || data["repo"] != *repo
                || data["revision"] != *revision
                || data["harness"] != harness
                || data["model"] != target.model
                || data["effort"] != target.effort
            {
                return Err("conflicting GitHub receipt");
            }
            Ok(Receipt::Github {
                order_id: label.into(),
            })
        }
    }
}

fn remote_id(receipt: &Receipt) -> String {
    let (source, id) = match receipt {
        Receipt::T3 { thread_id, .. } => ("t3", thread_id),
        Receipt::Github { order_id } => ("github", order_id),
    };
    format!("{source}-{:x}", Sha256::digest(id.as_bytes()))
}

pub fn observe(receipt: &Receipt, target: &Target, evidence: &Evidence) -> Result<Event> {
    if !matches!(receipt, Receipt::T3 { .. })
        || evidence.status != "completed"
        || evidence.compare(instance(target.provider).0, &target.model, &target.effort)
            != Verdict::ModelConfirmed
    {
        return Err("independent execution proof incomplete or inconsistent");
    }
    Ok(Event::Stopped {
        actual: Actual {
            run_id: remote_id(receipt),
            provider: Some(target.provider),
            model: evidence.observed_model.clone(),
            effort: evidence.observed_effort.clone(),
        },
        outcome: Outcome::Success,
        usage: evidence.usage.as_ref().map(|u| Usage {
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
        }),
    })
}

pub struct Host {
    root: PathBuf,
    home: PathBuf,
    store: Store,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultOfLaunch {
    Existing(Attempt),
    Deferred(Attempt),
    Accepted(Receipt),
}

impl Host {
    pub fn local() -> Result<Self> {
        let home = PathBuf::from(std::env::var_os("HOME").ok_or("missing home")?);
        if !home.is_absolute() {
            return Err("invalid home");
        }
        Self::open(home)
    }

    fn open(home: PathBuf) -> Result<Self> {
        let root = home.join(".local/state/task-model-router");
        let meta = fs::symlink_metadata(&root).map_err(|_| "router is not installed")?;
        if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
            return Err("private state required");
        }
        route_plan::Router::open(root.join("ledger"))
            .map_err(|_| "cannot initialize private ledger")?;
        let store = Store::open(root.join("ledger")).map_err(|_| "cannot open store")?;
        Ok(Self { home, root, store })
    }

    pub fn ledger(&self) -> PathBuf {
        self.root.join("ledger")
    }

    fn guard(&self) -> Result<File> {
        self.lock("launcher.lock")
    }

    fn lock(&self, name: &str) -> Result<File> {
        let lock = File::options()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(self.root.join(name))
            .map_err(|_| "cannot open lock")?;
        lock.lock().map_err(|_| "cannot acquire lock")?;
        Ok(lock)
    }

    fn pause_locked(&self, reason: &str) -> Result<()> {
        // Serialize only with the final decision to spawn. An operator
        // must be able to pause while inventory or admission is blocked.
        let _spawn = self.lock("spawn.lock")?;
        let mut file = match File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.root.join("routing.hold"))
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
            Err(_) => return Err("unable to persist routing hold"),
        };
        writeln!(file, "{reason}")
            .and_then(|_| file.sync_all())
            .and_then(|_| File::open(&self.root)?.sync_all())
            .map_err(|_| "unable to persist routing hold")
    }

    pub fn pause(&self) -> Result<()> {
        self.pause_locked("operator")
    }

    fn check(&self, destination: &Destination) -> Result<()> {
        self.check_scope(destination)?;
        if let Destination::T3 { project } = destination {
            self.guard_overrides(project, false)?;
        }
        Ok(())
    }

    fn check_scope(&self, destination: &Destination) -> Result<()> {
        match fs::symlink_metadata(self.root.join("routing.hold")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err("routing paused"),
        }
        let (file, scope) = match destination {
            Destination::T3 { project } => ("t3.enabled", project),
            Destination::Github { repo, .. } => ("github.enabled", repo),
        };
        let enabled = fs::read_to_string(self.root.join(file)).map_err(|_| "routing disabled")?;
        if enabled.trim() != scope || scope.is_empty() {
            return Err("outside approved scope");
        }
        if matches!(destination, Destination::Github { .. }) {
            let state = self.home.join("ops/gh-codex-gateway/state");
            let forbidden = |path: PathBuf| path.try_exists().unwrap_or(true);
            if !state.join("passes-on").is_file()
                || forbidden(state.join("passes-stopped"))
                || forbidden(
                    self.home
                        .join(".config/systemd/user/gh-codex-queue.service.d/never.conf"),
                )
            {
                return Err("GitHub program dispatch disabled");
            }
            match fs::read(state.join("queue-hold.json")) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Ok(bytes) => {
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_err(|_| "clock unavailable")?
                        .as_secs_f64();
                    if !serde_json::from_slice::<Value>(&bytes)
                        .ok()
                        .and_then(|v| v["until"].as_f64())
                        .is_some_and(|t| t <= now)
                    {
                        return Err("GitHub queue held");
                    }
                }
                Err(_) => return Err("unknown queue state"),
            }
        }
        Ok(())
    }

    fn dispatch_checked<V: FnOnce(&Target) -> Result<()>>(
        &self,
        request: &Request,
        n: u8,
        destination: &Destination,
        brief: &[u8],
        admit: impl FnOnce() -> Result<(Admission, V)>,
    ) -> Result<ResultOfLaunch> {
        if request.session_id.is_some()
            || request.consumer != destination.consumer()
            || brief.is_empty()
            || brief.len() > 1024 * 1024
            || std::str::from_utf8(brief).is_err()
            || brief.iter().all(u8::is_ascii_whitespace)
        {
            return Err("only new assignments with matching destinations may dispatch");
        }
        let _lock = self.guard()?;
        self.check(destination)?;
        let label = key(&request.id, n);
        let marker_path = self.root.join(format!("{label}.started"));
        let digest = brief_digest(std::str::from_utf8(brief).map_err(|_| "invalid brief")?);
        let (admission, verify) = admit()?;
        let created = match admission {
            Admission::Existing(a) => {
                if marker_path.try_exists().map_err(|_| "unreadable claim")? {
                    let claim: Claim = operation::read(marker_path)?;
                    if &claim.destination != destination || claim.brief_sha256 != digest {
                        return Err("assignment was claimed for a different destination or brief");
                    }
                }
                return Ok(ResultOfLaunch::Existing(a));
            }
            Admission::Deferred(a) => return Ok(ResultOfLaunch::Deferred(a)),
            Admission::Created(a) => a,
        };
        let record = self
            .store
            .inspect(&request.id)
            .map_err(|_| "unreadable reservation")?
            .ok_or("missing reservation")?;
        if &record.request != request
            || created.number != n
            || record.attempts.last() != Some(&created)
        {
            return Err("conflicting reservation");
        }
        let decision = created.decision.as_ref().ok_or("missing selection")?;
        let path = self.root.join(format!("{label}.json"));
        if decision.observation.is_some() || path.try_exists().unwrap_or(true) {
            return Err("launch already observed");
        }
        let marker = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(marker_path)
            .map_err(|_| "launch already claimed or storage unavailable")?;
        serde_json::to_writer(
            &marker,
            &serde_json::json!({
                "destination": destination, "brief_sha256": digest
            }),
        )
        .map_err(|_| "launch claim not written")?;
        marker
            .sync_all()
            .and_then(|_| File::open(&self.root)?.sync_all())
            .map_err(|_| "launch claim not durable")?;
        let before_start = || {
            let spec = build(destination, &request.id, n, &decision.offer.target)?;
            // The project lookup can wait behind a writer. Finish that
            // wait before reading the final quotas, scope and holds.
            self.check(destination)?;
            // Wait out any existing operator action *before* validating
            // capacity. Keep pause available during the slow reads, then
            // refuse a new contention instead of waiting on stale data.
            let spawn = self.lock("spawn.lock")?;
            spawn.unlock().map_err(|_| "cannot release spawn lock")?;
            self.check_scope(destination)?;
            verify(&decision.offer.target)?;
            spawn.try_lock().map_err(|_| "spawn control busy")?;
            if let Destination::T3 { project } = destination {
                self.guard_overrides(project, true)?;
            }
            self.check_scope(destination)?;
            if SystemTime::now() >= route_plan::launch_before(decision) {
                return Err("reservation expired");
            }
            Command::new(self.home.join(".local/bin").join(spec.program))
                .args(spec.args)
                .env_remove("NEW_WORK_PLACE_CLAIM")
                .env_remove("NEW_WORK_PLACE_CLAIMED")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| "could not start launcher")
        };
        let mut child = match before_start() {
            Ok(c) => c,
            Err(e) => {
                self.store
                    .reconcile(&request.id, n, Event::ConfirmedNoStart)
                    .map_err(|_| "reconcile no-start")?;
                return Err(e);
            }
        };
        // The durable claim now owns this attempt. A stalled transport
        // must not prevent a pause, inspection or recovery.
        drop(_lock);
        let mut input = child.stdin.take().ok_or("missing input pipe")?;
        let (wrote, result) = std::thread::scope(|scope| {
            let write = scope.spawn(move || input.write_all(brief));
            let out = child.wait_with_output();
            let status = write.join().map_err(|_| "uncertain launch")?;
            Ok::<_, &'static str>((status, out.map_err(|_| "uncertain launch")?))
        })?;
        if wrote.is_err() || !result.status.success() {
            return Err("uncertain launch");
        }
        let receipt = parse_reply(destination, &decision.offer.target, &label, &result.stdout)?;
        // A recovery may have independently identified the first run
        // while the command was in flight. Serialize both publication paths.
        let _reply = self.guard()?;
        self.commit_receipt(&label, &receipt, ReceiptSource::Launcher)?;
        Ok(ResultOfLaunch::Accepted(receipt))
    }
}

#[cfg(test)]
mod tests;

mod receipt;
use receipt::ReceiptSource;
mod observer;
mod operation;
pub use operation::Assignment;
