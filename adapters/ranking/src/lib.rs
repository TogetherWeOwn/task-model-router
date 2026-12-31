//! Deterministic task routing over a caller-supplied snapshot.

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, MapAccess, Visitor},
};
use std::collections::{BTreeMap, BTreeSet};
use std::{fmt, marker::PhantomData};

pub mod artificial_analysis;
mod capacity;
mod ranking;

pub use ranking::{InvalidInput, rank};

pub const POLICY_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ChoiceKey {
    pub provider: String,
    pub model: String,
    pub effort: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskClass {
    General,
    #[serde(alias = "code")]
    Coding,
    #[serde(alias = "patch_review")]
    Review,
    #[serde(alias = "agent")]
    Agentic,
    CodingAgent,
    Finance,
    #[serde(alias = "ops")]
    Operations,
    Legal,
    #[serde(alias = "health")]
    Medical,
    Engineering,
    Economics,
    Multilingual,
    Quick,
    Triage,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Pin {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub class: TaskClass,
    #[serde(default)]
    pub required_capabilities: BTreeSet<String>,
    #[serde(default)]
    pub pin: Pin,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RankingInput {
    pub now: u64,
    pub max_capacity_age_seconds: u64,
    pub max_evidence_age_seconds: u64,
    pub task: Task,
    pub candidates: Vec<Candidate>,
    #[serde(deserialize_with = "unique_map")]
    pub pools: BTreeMap<String, Pool>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Candidate {
    pub key: ChoiceKey,
    pub capabilities: BTreeSet<String>,
    /// Availability of this exact pair in each pool. Pool IDs must identify the
    /// same account and quota bucket as the corresponding capacity observation.
    #[serde(deserialize_with = "unique_map")]
    pub pools: BTreeMap<String, Availability>,
    pub policy: Policy,
    /// Lower values represent cheaper effort levels according to the dispatcher catalog.
    pub effort_order: u16,
    #[serde(default)]
    pub evidence: Vec<Measurement>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Availability {
    Available,
    Unavailable { retry_at: Option<u64> },
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Policy {
    Allowed,
    Denied { rule: String },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Pool {
    pub observed_at: u64,
    pub concurrent: Concurrent,
    pub required_windows: BTreeSet<String>,
    #[serde(deserialize_with = "unique_map")]
    pub windows: BTreeMap<String, Window>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Concurrent {
    pub limit: u64,
    pub in_flight: u64,
    pub reserved: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Window {
    pub observed_at: u64,
    pub cycle: WindowCycle,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WindowCycle {
    Active {
        reset_at: u64,
        duration_seconds: u64,
        usage: WindowUsage,
    },
    /// A fresh usage observation whose provider reports no active cycle.
    VerifiedIdle { used_bps: u64 },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WindowUsage {
    Metered {
        limit: u64,
        used: u64,
        reserved: u64,
        units_per_assignment: u64,
    },
    Percent {
        used_bps: u64,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Metric {
    QualityIndex { class: TaskClass },
    BenchmarkCostUsd,
    BlendedPriceUsdPerMillion,
    TaskSeconds,
    FirstAnswerTokenSeconds,
    FirstTokenSeconds,
    OutputTokensPerSecond,
    CodingAgentCostUsd,
    CodingAgentTaskSeconds,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Measurement {
    pub metric: Metric,
    pub value: f64,
    pub observed_at: u64,
    pub provenance: Provenance,
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Provenance {
    pub source: String,
    pub extract_version: String,
    pub mapping_version: String,
    pub record_id: String,
    pub captured_at: u64,
    pub fields: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Ranking {
    pub policy_version: u32,
    pub choices: Vec<RankedChoice>,
    pub deferral: Option<Deferral>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RankedChoice {
    pub key: ChoiceKey,
    pub effort_order: u16,
    pub status: ChoiceStatus,
    pub pools: BTreeMap<String, PoolStatus>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ChoiceStatus {
    Eligible { pool: String, score: Box<Score> },
    Excluded { blockers: Vec<Blocker> },
    NoEligiblePool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PoolStatus {
    Eligible { capacity: CapacityScore },
    Excluded { blockers: Vec<Blocker> },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Deferral {
    EmptyInventory,
    PinNotFound,
    NoEligibleChoice,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Blocker {
    pub reason: Exclusion,
    pub retry: Retry,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Exclusion {
    PinMismatch,
    PolicyDenied {
        rule: String,
    },
    MissingCapabilities {
        capabilities: BTreeSet<String>,
    },
    NoApplicablePool,
    Unavailable,
    AvailabilityUnknown,
    CapacityUnknown {
        issue: CapacityIssue,
        window: Option<String>,
    },
    ConcurrentLimit {
        free_slots: u64,
    },
    WindowLimit {
        window: String,
        free_units: u64,
        required_units: u64,
    },
    WindowExhausted {
        window: String,
        used_bps: u64,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapacityIssue {
    MissingPool,
    MissingWindow,
    UnspecifiedWindows,
    Stale,
    Future,
    Reset,
    InvalidWindow,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Retry {
    RequestChange,
    PolicyChange,
    InventoryChange,
    AvailabilityRefresh { not_before: Option<u64> },
    CapacityRefresh { reset_at: Option<u64> },
    CapacityAvailable { reset_at: Option<u64> },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Score {
    pub total_bps: u16,
    pub quality: EvidenceScore,
    pub cost: EvidenceScore,
    pub latency: EvidenceScore,
    pub pacing: u16,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CapacityScore {
    pub pacing: u16,
    pub free_slots: u64,
    pub windows: BTreeMap<String, WindowScore>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct EvidenceScore {
    pub utility_bps: u16,
    pub measurement: Option<Measurement>,
    pub basis: EvidenceBasis,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceBasis {
    Direct,
    Proxy,
    NoUsableMeasurement,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WindowScore {
    pub free_units: Option<u64>,
    pub reset_at: Option<u64>,
    pub pace_delta_bps: Option<i32>,
}

fn unique_map<'de, D, V>(deserializer: D) -> Result<BTreeMap<String, V>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de>,
{
    struct Unique<V>(PhantomData<V>);

    impl<'de, V: Deserialize<'de>> Visitor<'de> for Unique<V> {
        type Value = BTreeMap<String, V>;

        fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            out.write_str("a map with distinct keys")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
            let mut entries = BTreeMap::new();
            while let Some((key, value)) = access.next_entry()? {
                if entries.insert(key, value).is_some() {
                    return Err(A::Error::custom("duplicate object key"));
                }
            }
            Ok(entries)
        }
    }

    deserializer.deserialize_map(Unique(PhantomData))
}
