//! Single-host dispatch for ranked offers. See the package README for the
//! launch, reconciliation and storage contracts.

use serde::{Deserialize, Serialize};
use std::time::SystemTime;

mod admission;
mod rotation;
mod store;
pub use store::Store;

pub const MAX_ATTEMPTS: u8 = 3;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Consumer {
    T3,
    Github,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Codex,
    Claude,
    Antigravity,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Pool {
    Codex,
    Claude,
    AntigravityGemini,
    AntigravityThirdParty,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub provider: Provider,
    pub model: String,
    pub effort: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub provider: Option<Provider>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: String,
    pub consumer: Consumer,
    pub task_class: String,
    pub required_capabilities: Vec<String>,
    pub pin: Option<Pin>,
    pub session_id: Option<String>,
    pub ttl_seconds: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub name: String,
    pub observed_at: u64,
    pub reset_at: u64,
    pub usage: WindowUsage,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WindowUsage {
    Percent {
        used_bps: u16,
    },
    Metered {
        limit: u64,
        used: u64,
        reserved: u64,
        units_per_assignment: u64,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Capacity {
    pub pool: Pool,
    pub source_id: String,
    pub ceiling: u64,
    pub available: bool,
    pub observed_at: u64,
    pub max_age_seconds: u64,
    pub required_windows: Vec<String>,
    pub windows: Vec<Window>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub target: Target,
    pub capacity: Capacity,
    pub policy_version: String,
    pub evidence_version: String,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Actual {
    pub run_id: String,
    /// Only independently observed values belong here. Leave unknown fields unset.
    pub provider: Option<Provider>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Success,
    Failure,
    Cancelled,
    TimedOut,
}

/// Report only independent observations. A timeout waiting for the
/// launcher is uncertain until the host proves the run cannot start.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    ConfirmedNoStart,
    Started(Actual),
    Stopped {
        actual: Actual,
        outcome: Outcome,
        usage: Option<Usage>,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mismatch {
    Provider,
    Model,
    Effort,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Block {
    Pin,
    MissingWindow,
    Stale,
    Future,
    Reset,
    Rollback,
    Unavailable,
    Exhausted,
    Full,
    ReconcileMismatch,
    NoOffers,
    Interrupted,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub offer: Offer,
    pub expires_at: SystemTime,
    pub observation: Option<Event>,
    pub mismatches: Vec<Mismatch>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    pub number: u8,
    pub decided_at: SystemTime,
    pub skipped: Vec<Block>,
    /// None means deferred. A decision without an observation is uncertain.
    pub decision: Option<Decision>,
    pub started_at: Option<SystemTime>,
    pub resolved_at: Option<SystemTime>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub request: Request,
    pub attempts: Vec<Attempt>,
}

/// Only Created authorizes one launch before its deadline. Never persist
/// and replay this result. The stored Attempt carries no launch authority.
#[derive(Debug, Eq, PartialEq)]
pub enum Admission {
    Created(Attempt),
    Existing(Attempt),
    Deferred(Attempt),
}

#[derive(Debug)]
pub enum Error {
    InvalidInput,
    Conflict,
    Unknown,
    RetryLimit,
    Corrupt,
    Ledger(reservations::Error),
    Io(std::io::Error),
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}
impl From<reservations::Error> for Error {
    fn from(error: reservations::Error) -> Self {
        Self::Ledger(error)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput => f.write_str("invalid dispatch input"),
            Self::Conflict => f.write_str("conflicting dispatch record or transition"),
            Self::Unknown => f.write_str("unknown assignment or attempt"),
            Self::RetryLimit => f.write_str("attempt limit reached"),
            Self::Corrupt => f.write_str("invalid dispatch history"),
            Self::Ledger(error) => write!(f, "reservation failed ({error:?})"),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {}
