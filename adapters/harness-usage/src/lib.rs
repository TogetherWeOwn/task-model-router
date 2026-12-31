use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use hmac::{Hmac, Mac};
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::Sha256;

mod local;
pub use local::{LocalPaths, collect};

const MICROS_PER_SECOND: u64 = 1_000_000;
pub(crate) const INPUT_LIMIT: usize = 1_048_576;
const FIVE_HOURS: u64 = 5 * 3600;
const WEEK: u64 = 7 * 24 * 3600;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Harness {
    Codex,
    Claude,
    Antigravity,
}

impl Harness {
    pub(crate) const ALL: [Self; 3] = [Self::Codex, Self::Claude, Self::Antigravity];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Antigravity => "antigravity",
        }
    }

    fn pools(self) -> &'static [Pool] {
        match self {
            Self::Codex => &[Pool::Codex],
            Self::Claude => &[Pool::ClaudeCode],
            Self::Antigravity => &[Pool::AntigravityGemini, Pool::AntigravityThirdParty],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Pool {
    Codex,
    ClaudeCode,
    AntigravityGemini,
    AntigravityThirdParty,
}

impl Pool {
    fn required(self) -> &'static [&'static str] {
        match self {
            Self::Codex => &["primary"],
            Self::ClaudeCode | Self::AntigravityGemini | Self::AntigravityThirdParty => {
                &["five_hour", "seven_day"]
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFamily {
    Fable,
    Haiku,
    Opus,
    Sonnet,
}

impl ModelFamily {
    const WINDOWS: [(&'static str, Self); 4] = [
        ("seven_day_fable", Self::Fable),
        ("seven_day_haiku", Self::Haiku),
        ("seven_day_opus", Self::Opus),
        ("seven_day_sonnet", Self::Sonnet),
    ];
}

/// Trusted roster entry and the corresponding harness-switch cache file, if present.
pub struct AccountCapture<'a> {
    pub harness: Harness,
    pub name: &'a str,
    pub cordoned: bool,
    pub ends_at: Option<i64>,
    pub cache: Option<&'a [u8]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureTime {
    pub started_at_us: u64,
    pub finished_at_us: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Snapshot {
    pub schema_version: u32,
    pub capture_started_at_us: u64,
    pub captured_at_us: u64,
    pub max_age_seconds: u64,
    pub statuses: Vec<PoolStatus>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PoolStatus {
    pub account_id: String,
    pub pool: Pool,
    pub account_state: AccountState,
    pub cache_as_of_us: Option<u64>,
    pub blocked_until: Option<u64>,
    pub windows: Vec<Window>,
    pub shared: Assessment,
    pub model_families: BTreeMap<ModelFamily, Assessment>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountState {
    Available,
    Blocked,
    Cordoned,
    Disabled,
    ProviderDisabled,
    Ended,
    SignedOut,
    Unpaid,
    MissingCache,
    Unverified,
    Future,
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowScope {
    Shared,
    Family(ModelFamily),
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Window {
    pub name: String,
    pub scope: WindowScope,
    pub duration_seconds: Option<u64>,
    pub reset_at: Option<u64>,
    pub observed_at: Option<u64>,
    pub observed_no_earlier_than: Option<u64>,
    pub remaining_fraction: f64,
    pub state: WindowState,
    pub delta_bps: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowState {
    Fresh,
    FreshIdle,
    Stale,
    Expired,
    Idle,
    UnknownDuration,
    ClockSkew,
    Unverified,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Assessment {
    pub state: AssessmentState,
    pub remaining_fraction: Option<f64>,
    pub limiting_delta_bps: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AssessmentState {
    Ready,
    AccountUnavailable,
    MissingWindow,
    UnusableWindow,
    Exhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidClock,
    InvalidAccount,
    DuplicateAccount,
    MissingAccounts,
    InvalidCache,
    DuplicateWindow,
    InvalidConfig,
    ReadFailed,
    ConfigChanged,
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::InvalidClock => "invalid capture time or age limit",
            Self::InvalidAccount => "invalid account roster entry",
            Self::DuplicateAccount => "duplicate configured account",
            Self::MissingAccounts => "no configured accounts",
            Self::InvalidCache => "invalid harness usage cache",
            Self::DuplicateWindow => "duplicate cached window",
            Self::InvalidConfig => "invalid harness-switch configuration",
            Self::ReadFailed => "could not read local harness-switch metadata",
            Self::ConfigChanged => "harness-switch roster changed during capture",
        })
    }
}

impl std::error::Error for Error {}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CachedAccount {
    #[serde(deserialize_with = "read_windows")]
    windows: Option<BTreeMap<String, CachedWindow>>,
    blocked_until: Option<u64>,
    blocked_until_3p: Option<u64>,
    disabled_at: Option<u64>,
    signed_out_at: Option<u64>,
    signed_in_at: Option<u64>,
    unsure_since: Option<u64>,
    as_of: Option<u64>,
    updated_at: u64,
    disabled_by_user: bool,
    unpaid: Option<CachedUnpaid>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CachedUnpaid {
    Entry {
        #[serde(rename = "wait")]
        _wait: i64,
        #[serde(rename = "until")]
        _until: i64,
    },
}

#[derive(Deserialize)]
struct CachedWindow {
    used: f64,
    resets_at: u64,
    minutes: Option<u64>,
    observed_at: Option<u64>,
}

const DUPLICATE_WINDOW: &str = "duplicate usage window key";

fn read_windows<'de, D>(de: D) -> Result<Option<BTreeMap<String, CachedWindow>>, D::Error>
where
    D: Deserializer<'de>,
{
    struct Windows;

    impl<'de> Visitor<'de> for Windows {
        type Value = Option<BTreeMap<String, CachedWindow>>;

        fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            out.write_str("an object of uniquely named windows")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut windows = BTreeMap::new();
            while let Some((name, window)) = map.next_entry()? {
                if windows.insert(name, window).is_some() {
                    return Err(serde::de::Error::custom(DUPLICATE_WINDOW));
                }
            }
            Ok(Some(windows))
        }
    }

    de.deserialize_map(Windows)
}

impl CachedAccount {
    fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > INPUT_LIMIT {
            return Err(Error::InvalidCache);
        }
        let cache: Self = serde_json::from_slice(bytes).map_err(|error| {
            if error.to_string().starts_with(DUPLICATE_WINDOW) {
                Error::DuplicateWindow
            } else {
                Error::InvalidCache
            }
        })?;
        let windows = cache.windows.as_ref().ok_or(Error::InvalidCache)?;
        if windows.iter().any(|(name, window)| {
            name.trim().is_empty()
                || !(0.0..=1.0).contains(&window.used)
                || (window.resets_at == 0 && window.used != 0.0)
                || window
                    .minutes
                    .is_some_and(|minutes| minutes == 0 || minutes.checked_mul(60).is_none())
        }) {
            return Err(Error::InvalidCache);
        }
        Ok(cache)
    }
}

pub(crate) fn valid_account(name: &str) -> bool {
    !name.is_empty()
        && !matches!(name, "." | "..")
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
}

fn opaque_id(key: &[u8; 32], kind: &str, harness: Harness, name: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts a 32-byte key");
    mac.update(b"harness-usage/v1\0");
    mac.update(kind.as_bytes());
    mac.update(b"\0");
    mac.update(harness.name().as_bytes());
    mac.update(b"\0");
    mac.update(name.as_bytes());
    format!("{:x}", mac.finalize().into_bytes())
}

struct Age {
    at_us: u64,
    oldest_us: u64,
}

/// Evaluate all captured accounts at capture completion. The age limit is inclusive.
pub fn normalize(
    accounts: &[AccountCapture<'_>],
    capture: CaptureTime,
    max_age_seconds: u64,
    key: &[u8; 32],
) -> Result<Snapshot, Error> {
    let max_age_us = max_age_seconds
        .checked_mul(MICROS_PER_SECOND)
        .ok_or(Error::InvalidClock)?;
    let age = Age {
        at_us: capture.finished_at_us,
        oldest_us: capture.finished_at_us.saturating_sub(max_age_us),
    };
    if capture.started_at_us == 0
        || capture.started_at_us > age.at_us
        || capture.started_at_us < age.oldest_us
    {
        return Err(Error::InvalidClock);
    }
    if accounts.is_empty() {
        return Err(Error::MissingAccounts);
    }
    let mut seen = BTreeSet::new();
    let mut statuses = Vec::new();
    for account in accounts {
        if !valid_account(account.name) {
            return Err(Error::InvalidAccount);
        }
        if !seen.insert((account.harness, account.name)) {
            return Err(Error::DuplicateAccount);
        }
        let account_id = opaque_id(key, "account", account.harness, account.name);
        let cache = account.cache.map(CachedAccount::parse).transpose()?;
        for &pool in account.harness.pools() {
            statuses.push(build_status(
                account,
                &account_id,
                pool,
                cache.as_ref(),
                &age,
                key,
            ));
        }
    }
    statuses.sort_by(|a, b| (&a.pool, &a.account_id).cmp(&(&b.pool, &b.account_id)));
    Ok(Snapshot {
        schema_version: 1,
        capture_started_at_us: capture.started_at_us,
        captured_at_us: capture.finished_at_us,
        max_age_seconds,
        statuses,
    })
}

fn build_status(
    account: &AccountCapture<'_>,
    account_id: &str,
    pool: Pool,
    cache: Option<&CachedAccount>,
    age: &Age,
    key: &[u8; 32],
) -> PoolStatus {
    let now = age.at_us / MICROS_PER_SECOND;
    let blocked_until = cache
        .and_then(|cache| match pool {
            Pool::AntigravityThirdParty => cache.blocked_until_3p,
            _ => cache.blocked_until,
        })
        .filter(|&until| until > now);
    let account_state = account_state(account, cache, age, blocked_until.is_some());
    let windows = cache
        .and_then(|cache| cache.windows.as_ref().map(|windows| (cache, windows)))
        .into_iter()
        .flat_map(|(cache, windows)| {
            windows.iter().filter_map(move |(name, window)| {
                let name = match (pool, name.strip_suffix("_3p")) {
                    (Pool::AntigravityThirdParty, Some(base)) => base,
                    (Pool::AntigravityGemini, Some(_)) => return None,
                    (Pool::AntigravityThirdParty, None) => return None,
                    (_, _) => name,
                };
                Some(build_window(
                    pool,
                    account.harness,
                    cache,
                    name,
                    window,
                    age,
                    key,
                ))
            })
        })
        .collect();
    let mut status = PoolStatus {
        pool,
        account_id: account_id.to_owned(),
        account_state,
        cache_as_of_us: cache.and_then(|cache| cache.as_of),
        blocked_until,
        windows,
        shared: Assessment {
            state: AssessmentState::AccountUnavailable,
            remaining_fraction: None,
            limiting_delta_bps: None,
        },
        model_families: BTreeMap::new(),
    };
    status.shared = status.assess(None, &[]);
    if pool == Pool::ClaudeCode {
        for (_, family) in ModelFamily::WINDOWS {
            status
                .model_families
                .insert(family, status.assess(Some(family), &[]));
        }
    }
    status
}

fn account_state(
    account: &AccountCapture<'_>,
    cache: Option<&CachedAccount>,
    age: &Age,
    blocked: bool,
) -> AccountState {
    if account.cordoned {
        return AccountState::Cordoned;
    }
    let now = age.at_us / MICROS_PER_SECOND;
    if account
        .ends_at
        .is_some_and(|end| end <= 0 || end as u64 <= now)
    {
        return AccountState::Ended;
    }
    let Some(cache) = cache else {
        return AccountState::MissingCache;
    };
    if cache.disabled_by_user {
        return AccountState::Disabled;
    }
    if cache.disabled_at.is_some() {
        return AccountState::ProviderDisabled;
    }
    if let Some(out) = cache.signed_out_at {
        // The wrapper retains the previous usage windows at sign-out.
        // Validate the sign-out record itself before excluding a Codex slot.
        if account.harness == Harness::Codex {
            let Some(stamp) = cache.as_of else {
                return AccountState::Unverified;
            };
            if stamp > age.at_us || cache.updated_at > now || out > now {
                return AccountState::Future;
            }
            // The last usage check can precede the sign-out. Keep its
            // original age as the deadline and never credit its allowance.
            if out == 0
                || cache.updated_at == 0
                || cache.signed_in_at > Some(out)
                || cache.unsure_since >= Some(stamp)
            {
                return AccountState::Unverified;
            }
            if stamp < age.oldest_us {
                return AccountState::Stale;
            }
        }
        return AccountState::SignedOut;
    }
    if cache.unpaid.is_some() {
        return AccountState::Unpaid;
    }
    if blocked {
        return AccountState::Blocked;
    }
    let Some(as_of) = cache.as_of.filter(|&as_of| as_of > 0) else {
        return AccountState::Unverified;
    };
    if as_of > age.at_us || cache.updated_at > now || cache.signed_in_at > Some(now) {
        return AccountState::Future;
    }
    if cache.updated_at == 0 || cache.unsure_since >= Some(as_of) {
        return AccountState::Unverified;
    }
    if as_of < age.oldest_us {
        return AccountState::Stale;
    }
    AccountState::Available
}

fn build_window(
    pool: Pool,
    harness: Harness,
    cache: &CachedAccount,
    name: &str,
    window: &CachedWindow,
    age: &Age,
    key: &[u8; 32],
) -> Window {
    let (scope, known_duration) = match (pool, name) {
        (Pool::Codex, "primary" | "secondary") => (WindowScope::Shared, None),
        (Pool::ClaudeCode | Pool::AntigravityGemini | Pool::AntigravityThirdParty, "five_hour") => {
            (WindowScope::Shared, Some(FIVE_HOURS))
        }
        (Pool::ClaudeCode | Pool::AntigravityGemini | Pool::AntigravityThirdParty, "seven_day") => {
            (WindowScope::Shared, Some(WEEK))
        }
        (Pool::ClaudeCode, name) => ModelFamily::WINDOWS
            .iter()
            .find(|(window_name, _)| *window_name == name)
            .map_or((WindowScope::Unknown, None), |(_, family)| {
                (WindowScope::Family(*family), Some(WEEK))
            }),
        _ => (WindowScope::Unknown, None),
    };
    let duration = window
        .minutes
        .map(|minutes| minutes * 60)
        .or(known_duration);
    let reset_at = (window.resets_at != 0).then_some(window.resets_at);
    let start = reset_at
        .zip(duration)
        .and_then(|(reset, duration)| reset.checked_sub(duration));
    let state = window_state(cache, reset_at, duration, start, window.observed_at, age);
    let delta_bps = match (state, start, duration) {
        (WindowState::Fresh, Some(start), Some(duration)) => {
            let elapsed_us = age.at_us - start * MICROS_PER_SECOND;
            let target = u128::from(elapsed_us) * 10_000
                / (u128::from(duration) * u128::from(MICROS_PER_SECOND));
            let used = (window.used * 10_000.0).round() as i32;
            Some(used - target as i32)
        }
        _ => None,
    };
    Window {
        name: match scope {
            WindowScope::Unknown => format!("opaque-{}", opaque_id(key, "window", harness, name)),
            _ => name.to_owned(),
        },
        scope,
        duration_seconds: duration,
        reset_at,
        observed_at: window.observed_at,
        observed_no_earlier_than: window.observed_at.or(start),
        remaining_fraction: 1.0 - window.used,
        state,
        delta_bps,
    }
}

fn window_state(
    cache: &CachedAccount,
    reset: Option<u64>,
    duration: Option<u64>,
    start: Option<u64>,
    observed_at: Option<u64>,
    age: &Age,
) -> WindowState {
    if let Some(reset) = reset {
        if observed_at.is_some_and(|observed| observed >= reset) {
            return WindowState::ClockSkew;
        }
        if reset <= age.at_us / MICROS_PER_SECOND {
            return WindowState::Expired;
        }
        if duration.is_none() {
            return WindowState::UnknownDuration;
        }
        if start.is_none() || observed_at.is_some_and(|observed| Some(observed) < start) {
            return WindowState::ClockSkew;
        }
    } else if observed_at.is_none() {
        return WindowState::Idle;
    }
    let lower_bound = observed_at.or(start);
    let Some(observed_us) = lower_bound
        .filter(|&second| second > 0)
        .and_then(|second| second.checked_mul(MICROS_PER_SECOND))
    else {
        return WindowState::ClockSkew;
    };
    let Some(as_of) = cache.as_of.filter(|&as_of| as_of > 0) else {
        return WindowState::Unverified;
    };
    if observed_us > age.at_us
        || as_of > age.at_us
        || (observed_at.is_none() && observed_us > as_of)
    {
        return WindowState::ClockSkew;
    }
    if cache.updated_at == 0
        || cache.unsure_since >= Some(as_of.min(observed_us))
        || cache.signed_in_at >= lower_bound
    {
        return WindowState::Unverified;
    }
    if observed_us < age.oldest_us {
        return WindowState::Stale;
    }
    if reset.is_some() {
        WindowState::Fresh
    } else {
        WindowState::FreshIdle
    }
}

impl PoolStatus {
    /// Assess this capture for shared windows and the specified Claude family.
    /// Additional required windows must apply to the requested family.
    pub fn assess(&self, family: Option<ModelFamily>, additional_required: &[&str]) -> Assessment {
        let applies = |window: &&Window| match window.scope {
            WindowScope::Shared | WindowScope::Unknown => true,
            WindowScope::Family(scoped) => family == Some(scoped),
        };
        let applicable = || self.windows.iter().filter(applies);
        let missing = self
            .pool
            .required()
            .iter()
            .chain(additional_required)
            .any(|name| !applicable().any(|window| window.name == *name));
        let unusable = applicable().any(|window| {
            !matches!(window.state, WindowState::Fresh | WindowState::FreshIdle)
                || window.scope == WindowScope::Unknown
        });
        let (remaining_fraction, limiting_delta_bps) = if missing || unusable {
            (None, None)
        } else {
            (
                applicable()
                    .map(|window| window.remaining_fraction)
                    .reduce(f64::min),
                applicable().filter_map(|window| window.delta_bps).max(),
            )
        };
        let state = if self.account_state != AccountState::Available {
            AssessmentState::AccountUnavailable
        } else if missing {
            AssessmentState::MissingWindow
        } else if unusable {
            AssessmentState::UnusableWindow
        } else if remaining_fraction == Some(0.0) {
            AssessmentState::Exhausted
        } else {
            AssessmentState::Ready
        };
        Assessment {
            state,
            remaining_fraction,
            limiting_delta_bps,
        }
    }
}
