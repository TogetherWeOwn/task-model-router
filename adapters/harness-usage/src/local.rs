use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::NaiveDate;
use directories::ProjectDirs;
use serde::Deserialize;

use crate::{
    AccountCapture, CaptureTime, Error, Harness, INPUT_LIMIT, Snapshot, normalize, valid_account,
};

/// Linux locations used by harness-switch. Default homes are inspected for path identity only.
pub struct LocalPaths {
    pub config_file: PathBuf,
    pub data_dir: PathBuf,
    pub state_dir: PathBuf,
    pub codex_home: PathBuf,
    pub claude_home: PathBuf,
    pub antigravity_home: PathBuf,
}

impl LocalPaths {
    pub fn from_env() -> Result<Self, Error> {
        let home = env::home_dir().ok_or(Error::ReadFailed)?;
        let dirs = ProjectDirs::from("", "", "harness-switch").ok_or(Error::ReadFailed)?;
        let state_dir = dirs.state_dir().unwrap_or_else(|| dirs.data_local_dir());
        Ok(Self {
            config_file: env_path("HARNESS_SWITCH_CONFIG")
                .unwrap_or_else(|| dirs.config_dir().join("config.toml")),
            data_dir: env_path("HARNESS_SWITCH_DATA_DIR")
                .unwrap_or_else(|| dirs.data_dir().to_owned()),
            state_dir: env_path("HARNESS_SWITCH_STATE_DIR").unwrap_or_else(|| state_dir.to_owned()),
            codex_home: env_path("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
            claude_home: env_path("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude")),
            antigravity_home: home.join(".gemini/antigravity-cli"),
        })
    }

    fn home(&self, harness: Harness) -> &Path {
        match harness {
            Harness::Codex => &self.codex_home,
            Harness::Claude => &self.claude_home,
            Harness::Antigravity => &self.antigravity_home,
        }
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Config {
    #[serde(rename = "api")]
    _api: ApiSection,
    #[serde(flatten)]
    sections: BTreeMap<String, Section>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ApiSection {
    #[serde(rename = "listen")]
    _listen: Option<String>,
    #[serde(rename = "management_key")]
    _management_key: Option<String>,
    #[serde(rename = "management_key_file")]
    _management_key_file: Option<PathBuf>,
    #[serde(rename = "ui_path")]
    _ui_path: Option<PathBuf>,
}

// Match the wrapper's accepted config even for fields the roster does not use.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Section {
    homes: Option<Vec<PathBuf>>,
    default_account: Option<bool>,
    accounts: BTreeMap<String, AccountOptions>,
    sticky_seconds: Option<i64>,
    new_session_max_used: Option<f64>,
    #[serde(rename = "binary")]
    _binary: Option<PathBuf>,
    #[serde(rename = "strategy")]
    _strategy: Option<Strategy>,
    #[serde(rename = "storm_starts_per_minute")]
    _storm_starts_per_minute: Option<u32>,
    #[serde(rename = "prime_idle_windows")]
    _prime_idle_windows: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Strategy {
    DrainSoonest,
    MostHeadroom,
    FillFirst,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct AccountOptions {
    cordon: bool,
    ends_at: Option<toml::value::Datetime>,
    #[serde(rename = "priority")]
    _priority: Option<i64>,
}

#[derive(PartialEq, Eq)]
struct RosterEntry {
    harness: Harness,
    name: String,
    home: PathBuf,
    cordoned: bool,
    ends_at: Option<i64>,
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Error::ReadFailed),
    };
    read_regular(file).map(Some)
}

fn read_saved_config(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    const SAVE: Duration = Duration::from_millis(500);
    let deadline = Instant::now() + SAVE;
    loop {
        let contents = read_optional(path)?;
        let changing = match &contents {
            Some(contents) if contents.is_empty() => Some(path),
            None => path.parent(),
            _ => None,
        };
        let since_change =
            changing.and_then(|path| fs::metadata(path).ok()?.modified().ok()?.elapsed().ok());
        if since_change.is_none_or(|age| age >= SAVE) || Instant::now() >= deadline {
            return Ok(contents);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn read_regular(file: File) -> Result<Vec<u8>, Error> {
    let metadata = file.metadata().map_err(|_| Error::ReadFailed)?;
    if !metadata.is_file() || metadata.len() > INPUT_LIMIT as u64 {
        return Err(Error::ReadFailed);
    }
    let mut bytes = Vec::new();
    file.take(INPUT_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::ReadFailed)?;
    if bytes.len() > INPUT_LIMIT {
        return Err(Error::ReadFailed);
    }
    Ok(bytes)
}

fn read_dir(path: &Path) -> Result<Option<fs::ReadDir>, Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::read_dir(path).map(Some).map_err(|_| Error::ReadFailed),
        Ok(_) => Err(Error::ReadFailed),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Error::ReadFailed),
    }
}

fn end_timestamp(value: toml::value::Datetime) -> Result<i64, Error> {
    let date = value.date.ok_or(Error::InvalidConfig)?;
    let day = NaiveDate::from_ymd_opt(date.year.into(), date.month.into(), date.day.into())
        .ok_or(Error::InvalidConfig)?;
    let midnight = day.and_time(chrono::NaiveTime::MIN).and_utc().timestamp();
    let seconds = value.time.map_or(0, |time| {
        i64::from(time.hour) * 3600 + i64::from(time.minute) * 60 + i64::from(time.second)
    });
    let offset = match value.offset {
        Some(toml::value::Offset::Custom { minutes }) => i64::from(minutes) * 60,
        _ => 0,
    };
    Ok(midnight + seconds - offset)
}

fn named_home(home: &Path) -> Result<String, Error> {
    home.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| valid_account(name))
        .map(str::to_owned)
        .ok_or(Error::InvalidAccount)
}

fn roster(paths: &LocalPaths, config: &Config) -> Result<Vec<RosterEntry>, Error> {
    let mut roster = Vec::new();
    let defaults = Section::default();
    for harness in Harness::ALL {
        let section = config.sections.get(harness.name()).unwrap_or(&defaults);
        if section.sticky_seconds.is_some_and(|seconds| seconds < 0)
            || section
                .new_session_max_used
                .is_some_and(|usage| !(0.0..=1.0).contains(&usage))
        {
            return Err(Error::InvalidConfig);
        }
        let mut homes = Vec::new();
        if let Some(explicit) = &section.homes {
            for home in explicit {
                homes.push((named_home(home)?, home.clone()));
            }
        } else {
            if section.default_account.unwrap_or(true) {
                homes.push(("default".to_owned(), paths.home(harness).to_owned()));
            }
            let managed = paths.data_dir.join("accounts").join(harness.name());
            if let Some(entries) = read_dir(&managed)? {
                for entry in entries {
                    let entry = entry.map_err(|_| Error::ReadFailed)?;
                    if entry.file_type().map_err(|_| Error::ReadFailed)?.is_dir() {
                        homes.push((named_home(&entry.path())?, entry.path()));
                    }
                }
            }
        }

        let mut seen_names = BTreeSet::new();
        let mut seen_homes = BTreeSet::new();
        for (name, home) in homes {
            let home_key = fs::canonicalize(&home).unwrap_or(home);
            if !seen_names.insert(name.clone()) || !seen_homes.insert(home_key.clone()) {
                return Err(Error::DuplicateAccount);
            }
            let options = section.accounts.get(&name);
            roster.push(RosterEntry {
                harness,
                name,
                home: home_key,
                cordoned: options.is_some_and(|options| options.cordon),
                ends_at: options
                    .and_then(|options| options.ends_at)
                    .map(end_timestamp)
                    .transpose()?,
            });
        }
        if section
            .accounts
            .keys()
            .any(|name| !seen_names.contains(name))
        {
            return Err(Error::InvalidConfig);
        }
    }
    roster.sort_by(|a, b| (&a.harness, &a.name).cmp(&(&b.harness, &b.name)));
    Ok(roster)
}

fn now_us() -> Result<u64, Error> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::InvalidClock)?
        .as_micros()
        .try_into()
        .map_err(|_| Error::InvalidClock)
}

/// Read the wrapper's configured roster and atomic per-account cache files.
/// Collection needs no CLI subprocess, credentials or provider requests.
pub fn collect(
    paths: &LocalPaths,
    key: &[u8; 32],
    max_age_seconds: u64,
) -> Result<Snapshot, Error> {
    let started_at_us = now_us()?;
    let config_file = read_saved_config(&paths.config_file)?;
    let config = match &config_file {
        Some(contents) => {
            let utf8 = std::str::from_utf8(contents).map_err(|_| Error::InvalidConfig)?;
            toml::from_str(utf8).map_err(|_| Error::InvalidConfig)?
        }
        None => Config::default(),
    };

    let entries = roster(paths, &config)?;
    for harness in Harness::ALL {
        let dir = paths.state_dir.join(harness.name());
        if entries.iter().any(|entry| entry.harness == harness) {
            drop(read_dir(&dir)?);
        }
    }
    let caches: Vec<_> = entries
        .iter()
        .map(|entry| {
            let path = paths
                .state_dir
                .join(entry.harness.name())
                .join(format!("{}.json", entry.name));
            read_optional(&path)
        })
        .collect::<Result<_, _>>()?;

    if entries != roster(paths, &config)? || config_file != read_optional(&paths.config_file)? {
        return Err(Error::ConfigChanged);
    }
    let finished_at_us = now_us()?;
    let captures: Vec<_> = entries
        .iter()
        .zip(&caches)
        .map(|(entry, cache)| AccountCapture {
            harness: entry.harness,
            name: &entry.name,
            cordoned: entry.cordoned,
            ends_at: entry.ends_at,
            cache: cache.as_deref(),
        })
        .collect();
    normalize(
        &captures,
        CaptureTime {
            started_at_us,
            finished_at_us,
        },
        max_age_seconds,
        key,
    )
}
