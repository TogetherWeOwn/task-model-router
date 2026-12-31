mod observations;

use crate::{MAX_AGE, Result, WEEK, catalog::Live};
use route_plan::{
    Record,
    harness_usage::{
        self as usage, AccountState, AssessmentState, Harness, LocalPaths, Pool, Snapshot,
    },
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| "invalid clock")
}

pub fn read(path: &Path, private: bool) -> Result<Vec<u8>> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "input unavailable")?;
    let meta = file.metadata().map_err(|_| "metadata unavailable")?;
    if !meta.is_file() || private && meta.mode() & 0o077 != 0 {
        return Err("unsafe input");
    }
    let mut bytes = Vec::new();
    const MAX: u64 = 64 * 1024 * 1024;
    file.take(MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "read failed")?;
    if bytes.len() as u64 > MAX {
        return Err("oversized input");
    }
    Ok(bytes)
}

pub fn check_paths(root: &Path) -> Result<()> {
    for path in [root, &root.join("ledger")] {
        let meta = path
            .symlink_metadata()
            .map_err(|_| "missing installation")?;
        if !meta.is_dir() || meta.mode() & 0o077 != 0 {
            return Err("private installation required");
        }
    }
    Ok(())
}

pub fn outside(root: &Path, output: &Path) -> Result<()> {
    let parent = output
        .parent()
        .and_then(|p| p.canonicalize().ok())
        .ok_or("need absolute output path")?;
    if parent.starts_with(root.canonicalize().map_err(|_| "invalid installation")?) {
        return Err("shadow must be outside installation");
    }
    Ok(())
}

// Store::unresolved can recover and write a journal. Hold the same directory
// lock shared and inspect only the evidence needed to rule out overlapping work.
pub fn clear(dir: &Path) -> Result<bool> {
    #[derive(Deserialize)]
    struct Journal {
        records: BTreeMap<String, Record>,
        pending: Value,
    }
    let lock = File::open(dir).map_err(|_| "ledger unavailable")?;
    lock.try_lock_shared().map_err(|_| "ledger busy")?;
    let path = dir.join("dispatch.json");
    let ledger = dir
        .join("reservations/ledger")
        .try_exists()
        .map_err(|_| "ledger unreadable")?;
    if !path.try_exists().map_err(|_| "journal unavailable")? {
        return Ok(!ledger);
    }
    let journal: Journal =
        serde_json::from_slice(&read(&path, false)?).map_err(|_| "invalid journal")?;
    Ok(journal.pending.is_null()
        && journal.records.iter().all(|(id, r)| {
            *id == r.request.id
                && !r.attempts.is_empty()
                && r.attempts
                    .iter()
                    .all(|a| a.decision.is_none() || ledger && a.resolved_at.is_some())
        }))
}

fn query<T: DeserializeOwned>(cmd: &mut Command) -> Result<T> {
    let out = cmd
        .env_remove("T3_OFFICIAL_URL")
        .env_remove("T3_OFFICIAL_TOKEN")
        .env("no_proxy", "*")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .map_err(|_| "local T3 query failed")?;
    if !out.status.success() {
        return Err("local T3 observation unavailable");
    }
    serde_json::from_slice(&out.stdout).map_err(|_| "invalid T3 response")
}

/// Local identity retained only in memory. Never serialize provider settings
/// into a decision, log or inventory export.
#[derive(PartialEq)]
pub struct ProviderBinding {
    instance: Value,
    wrapper: (u64, u64, i64, i64),
}

impl ProviderBinding {
    pub fn check(&self, home: &Path) -> Result<()> {
        if *self != binding(home)? {
            return Err("T3 provider changed during launch");
        }
        Ok(())
    }
}

fn binding(home: &Path) -> Result<ProviderBinding> {
    let settings: Value =
        serde_json::from_slice(&read(&home.join(".t3/userdata/settings.json"), false)?)
            .map_err(|_| "invalid T3 provider settings")?;
    let p = &settings["providerInstances"]["codex-auto"];
    let binary = home.join(".local/bin/harness-switch-codex");
    if p["enabled"] != true
        || p["driver"] != "codex"
        || p["config"]["binaryPath"].as_str() != binary.to_str()
        || !p["config"]["customModels"]
            .as_array()
            .is_some_and(Vec::is_empty)
        || binary.canonicalize().map_err(|_| "missing wrapper")?
            != home
                .join(".local/bin/harness-switch")
                .canonicalize()
                .map_err(|_| "missing wrapper")?
    {
        return Err("unverified Codex provider");
    }
    let metadata = binary.metadata().map_err(|_| "missing wrapper")?;
    if !metadata.is_file() {
        return Err("invalid wrapper");
    }
    Ok(ProviderBinding {
        instance: p.clone(),
        wrapper: (
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        ),
    })
}

pub fn catalog(home: &Path) -> Result<(Live, ProviderBinding)> {
    let provider = binding(home)?;
    // Use the installed read-only T3 client. No login, re-probe, or provider request.
    const FETCH: &str = r#"
import json, sys
sys.path.insert(0, sys.argv[1])
import t3_official
print(json.dumps(t3_official.call("orchestrator_capabilities", {"search": "gpt-6."})))
"#;
    let catalog = query(
        Command::new("/usr/bin/python3")
            .args(["-I", "-B", "-c", FETCH])
            .arg(home.join("ops/bin")),
    )?;
    provider.check(home)?;
    Ok((catalog, provider))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capacity {
    accounts: Vec<String>,
    pub observed_at: u64,
    ceiling: u64,
    pub external_in_flight: u64,
    pub external_reserved: u64,
}
impl Capacity {
    pub fn current(&self, accounts: &[&str], remote: u64, now: u64) -> bool {
        now.checked_sub(self.observed_at)
            .is_some_and(|age| age <= MAX_AGE)
            && self.accounts.len() == accounts.len()
            && accounts
                .iter()
                .all(|id| self.accounts.iter().any(|a| a == id))
            && remote <= self.external_in_flight
    }

    pub fn capped(&self, room: u64) -> u64 {
        // route-plan subtracts provider counts once. Cap its *free* units by local room.
        self.ceiling.min(
            self.external_in_flight
                .saturating_add(self.external_reserved)
                .saturating_add(room),
        )
    }
}

pub fn remote(state: &Path, at: u64) -> Result<u64> {
    #[derive(Deserialize)]
    struct Run {
        run_id: String,
        expires_at: u64,
        ended_at: Value,
    }
    let dir = state.join("codex-sessions/runs");
    let mut active = 0;
    if !dir.try_exists().map_err(|_| "cannot inspect runs")? {
        return Ok(0);
    }
    for entry in fs::read_dir(dir).map_err(|_| "cannot inspect runs")? {
        let path = entry.map_err(|_| "invalid run entry")?.path();
        if path.extension().is_none_or(|s| s != "json")
            || path
                .file_name()
                .unwrap()
                .as_encoded_bytes()
                .starts_with(b".")
        {
            continue;
        }
        let run: Run =
            serde_json::from_slice(&read(&path, false)?).map_err(|_| "invalid remote run")?;
        if path.file_stem().and_then(|s| s.to_str()) != Some(&run.run_id)
            || !(run.ended_at.is_null() || run.ended_at.as_u64().is_some_and(|end| end <= at))
        {
            return Err("inconsistent remote run");
        }
        if run.ended_at.is_null() && at < run.expires_at {
            active += 1;
        }
    }
    Ok(active)
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(default)]
struct Models {
    known: Option<BTreeMap<String, String>>,
    unlisted: bool,
    ask_again_at: u64,
    refused: BTreeMap<String, u64>,
    codex_rows: Vec<Value>,
}

fn effort_name(value: &Value) -> Option<&str> {
    value
        .as_str()
        .or_else(|| value["reasoningEffort"].as_str())
        .or_else(|| value["effort"].as_str())
}

#[derive(Default, Deserialize)]
struct Metadata {
    #[serde(default)]
    models: Models,
    signed_in_at: Option<u64>,
    unsure_since: Option<u64>,
}

impl Metadata {
    // A successful harness-switch listing lasts one hour. Failed refreshes
    // can retain old rows with a new retry time.
    fn current(&self, at: u64) -> bool {
        !self.models.unlisted
            && self.models.ask_again_at > at + MAX_AGE
            && self.models.ask_again_at <= at + 3600
            && self
                .signed_in_at
                .is_none_or(|t| t < self.models.ask_again_at.saturating_sub(3600))
    }
}

#[derive(Serialize, PartialEq)]
pub struct Slot {
    state: AccountState,
    supplemented: bool,
    windows: BTreeMap<String, usage::WindowState>,
    pub gaps: BTreeSet<&'static str>,
    pub rotating: bool,
    #[serde(skip)]
    models: Models,
    #[serde(skip)]
    current: bool,
}

impl Slot {
    pub fn exclusion(&self, model: &str, effort: &str) -> Option<&'static str> {
        let models = &self.models;
        if !self.rotating {
            return None;
        }
        if models.refused.contains_key(model) {
            return Some("refused_model");
        }
        let Some(known) = &models.known else {
            return Some("unknown_models");
        };
        if !self.current || known.is_empty() {
            return Some("unverified_catalog");
        }
        if !known.contains_key(model) {
            // Access::Lacks requires ruling out the wrapper's case-insensitive
            // IDs, display names, and effort-suffixed aliases as well.
            let alias = known.iter().any(|(id, name)| {
                let lower = id.to_ascii_lowercase();
                lower == model
                    || name.eq_ignore_ascii_case(model)
                    || lower
                        .strip_prefix(model)
                        .is_some_and(|s| matches!(s, "-low" | "-medium" | "-high" | "-xhigh"))
            });
            let listed: Option<BTreeSet<_>> = models
                .codex_rows
                .iter()
                .map(|r| {
                    r["model"]
                        .as_str()
                        .filter(|id| !id.is_empty() && r["id"] == *id)
                })
                .collect();
            let consistent = listed.is_some_and(|ids| {
                ids.len() == models.codex_rows.len()
                    && ids.iter().copied().eq(known.keys().map(String::as_str))
            });
            if alias || !consistent || !models.refused.is_empty() {
                return Some("ambiguous_catalog");
            }
            return Some("missing_model");
        }
        let mut rows = models.codex_rows.iter().filter(|row| row["model"] == model);
        let Some(row) = rows.next() else {
            return Some("missing_effort_list");
        };
        if rows.next().is_some()
            || row["id"].as_str().is_some_and(|id| id != model)
            || row["hidden"] == true
            || !(row["defaultServiceTier"].is_null() || row["defaultServiceTier"] == "default")
            || !row["supportedReasoningEfforts"]
                .as_array()
                .is_some_and(|items| items.iter().any(|v| effort_name(v) == Some(effort)))
        {
            return Some("unsupported_effort");
        }
        None
    }
}

// Use the normalizer itself to match a cache filename to the configured opaque
// identity. Neither directory order nor the order of the status array is stable.
pub fn capture(
    paths: &LocalPaths,
    key: &[u8; 32],
    root: &Path,
) -> Result<(Snapshot, BTreeMap<String, Slot>)> {
    #[derive(Default, Deserialize)]
    struct Config {
        #[serde(default)]
        codex: Codex,
    }
    #[derive(Default, Deserialize)]
    struct Codex {
        new_session_max_used: Option<f64>,
    }
    // A status-only state override must never become the live authority.
    let live_dir = paths
        .state_dir
        .join("codex")
        .canonicalize()
        .map_err(|_| "missing Codex state")?;
    let private = root.canonicalize().map_err(|_| "missing installation")?;
    if live_dir.starts_with(private.join("observations")) {
        return Err("observation cache cannot be live state");
    }
    let config = read(&paths.config_file, false)?;
    let rules: Config = toml::from_str(std::str::from_utf8(&config).map_err(|_| "invalid config")?)
        .map_err(|_| "invalid config")?;
    let threshold = rules.codex.new_session_max_used.unwrap_or(0.95);
    let first = usage::collect(paths, key, MAX_AGE).map_err(|_| "usage capture failed")?;
    let mut caches = BTreeMap::new();
    let time = usage::CaptureTime {
        started_at_us: first.capture_started_at_us,
        finished_at_us: first.captured_at_us,
    };
    for entry in fs::read_dir(paths.state_dir.join("codex")).map_err(|_| "missing Codex state")? {
        let path = entry.map_err(|_| "invalid cache entry")?.path();
        if path.extension().is_none_or(|s| s != "json") {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("invalid slot")?;
        let account = usage::AccountCapture {
            harness: Harness::Codex,
            name,
            cordoned: false,
            ends_at: None,
            cache: None,
        };
        let identity = usage::normalize(&[account], time, MAX_AGE, key)
            .map_err(|_| "invalid slot identity")?;
        let id = &identity.statuses[0].account_id;
        if first
            .statuses
            .iter()
            .any(|s| s.pool == Pool::Codex && &s.account_id == id)
        {
            caches.insert(id.clone(), (path.clone(), read(&path, false)?));
        }
    }
    let observations = observations::read(root, &first, &caches);
    let mut snapshot = usage::collect(paths, key, MAX_AGE).map_err(|_| "usage recapture failed")?;
    if config != read(&paths.config_file, false)?
        || first
            .statuses
            .iter()
            .map(|s| &s.account_id)
            .ne(snapshot.statuses.iter().map(|s| &s.account_id))
    {
        return Err("roster changed");
    }
    let observations = observations.filter(|before| {
        crate::validate_rotation(&first, &snapshot).is_ok()
            && observations::read(root, &snapshot, &caches).as_ref() == Some(before)
    });
    let time = usage::CaptureTime {
        started_at_us: first.capture_started_at_us,
        finished_at_us: snapshot.captured_at_us,
    };
    let at = snapshot.captured_at_us / 1_000_000;
    let mut slots = BTreeMap::new();
    for s in snapshot
        .statuses
        .iter_mut()
        .filter(|s| s.pool == Pool::Codex)
    {
        let mut data: Metadata = match caches.get(&s.account_id) {
            Some((path, bytes)) if read(path, false)? == *bytes => {
                serde_json::from_slice(bytes).map_err(|_| "invalid slot metadata")?
            }
            None if s.account_state == AccountState::MissingCache => Metadata::default(),
            _ => return Err("slot changed during capture"),
        };
        let supplemented = observations
            .as_ref()
            .and_then(|o| o.get(&s.account_id))
            .is_some_and(|(name, bytes)| {
                observations::supplement(s, &mut data, name, bytes, time, key)
            });
        let rotating = s.account_state != AccountState::SignedOut;
        let mut gaps = BTreeSet::new();
        if rotating {
            if s.shared.state != AssessmentState::Ready {
                gaps.insert("account_or_window_unavailable");
            }
            let long = s.windows.iter().any(|w| {
                w.duration_seconds == Some(WEEK) || w.duration_seconds == Some(30 * 86400)
            });
            if !long {
                gaps.insert("missing_weekly_window");
            }
            if s.windows
                .iter()
                .any(|w| w.remaining_fraction <= 1.0 - threshold)
            {
                gaps.insert("new_session_limit");
            }
        }
        let current = data.current(at);
        let models = data.models;
        slots.insert(
            s.account_id.clone(),
            Slot {
                state: s.account_state,
                supplemented,
                windows: s
                    .windows
                    .iter()
                    .map(|w| (w.name.clone(), w.state))
                    .collect(),
                rotating,
                gaps,
                models,
                current,
            },
        );
    }
    Ok((snapshot, slots))
}
