//! Join trusted executor inventory and local quota evidence for a single host.
//! Only a new Admission::Created grants launch authority. See README.md.

mod capacity;

pub use capacity::{Family, Issue};
use capacity::{project, provider, scope};
pub use dispatch_state::{self, Admission, Event, Pool, Record, Request, Target};
use dispatch_state::{Attempt, Offer, Provider, Store};
pub use harness_usage::{self, Snapshot};
use router_ranking::{
    self as rank, ChoiceStatus, EvidenceBasis, Exclusion, PoolStatus, artificial_analysis::Baseline,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{DirBuilder, File};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub task: Task,
    pub inventory: Inventory,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub request: Request,
    pub attempt: u8,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    pub consumer: dispatch_state::Consumer,
    pub schema_version: u32,
    pub max_capacity_age_seconds: u64,
    pub max_evidence_age_seconds: u64,
    pub mapping_version: String,
    pub pools: Vec<Authority>,
    pub pairs: Vec<Pair>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Authority {
    pub pool: Pool,
    pub accounts: Vec<String>,
    pub observed_at: u64,
    pub ceiling: u64,
    pub external_in_flight: u64,
    pub external_reserved: u64,
    pub required_windows: Vec<String>,
    pub required_families: Vec<Family>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pair {
    pub pool: Pool,
    pub family: Option<Family>,
    pub model: String,
    pub effort: String,
    pub effort_order: u16,
    pub capabilities: BTreeSet<String>,
    pub evidence: Vec<EvidenceRef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceRef {
    pub source: String,
    pub record_id: String,
}

#[derive(Debug)]
pub enum Error {
    InvalidInput,
    InvalidReport,
    State(dispatch_state::Error),
    Lock,
}

impl From<dispatch_state::Error> for Error {
    fn from(e: dispatch_state::Error) -> Self {
        Self::State(e)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(match self {
            Self::InvalidInput => "invalid router input",
            Self::InvalidReport => "invalid evidence report",
            Self::State(_) => "dispatch transaction failed",
            Self::Lock => "router lock unavailable",
        })
    }
}
impl std::error::Error for Error {}

#[derive(Debug, Serialize)]
pub struct Explanation {
    pub policy_version: u32,
    pub evidence_version: String,
    pub deferral: Option<rank::Deferral>,
    pub choices: Vec<Choice>,
}

#[derive(Debug, Serialize)]
pub struct Choice {
    pub target: Target,
    pub pool: Pool,
    pub issue: Option<Issue>,
    pub score_bps: Option<u16>,
    pub basis: Option<Basis>,
    pub blockers: Vec<Reason>,
}

#[derive(Debug, Serialize)]
pub struct Basis {
    pub quality: EvidenceBasis,
    pub cost: EvidenceBasis,
    pub latency: EvidenceBasis,
}

#[derive(Debug, Serialize)]
pub struct Reason {
    pub reason: &'static str,
    pub retry: &'static str,
}

fn reason(block: &rank::Blocker) -> Reason {
    use rank::{CapacityIssue, Retry};
    let reason = match &block.reason {
        Exclusion::PinMismatch => "pin_mismatch",
        Exclusion::PolicyDenied { .. } => "policy_denied",
        Exclusion::MissingCapabilities { .. } => "missing_capabilities",
        Exclusion::NoApplicablePool => "no_applicable_pool",
        Exclusion::Unavailable => "unavailable",
        Exclusion::AvailabilityUnknown => "unknown_availability",
        Exclusion::CapacityUnknown { issue, .. } => match issue {
            CapacityIssue::Stale => "stale",
            CapacityIssue::Future => "future",
            CapacityIssue::Reset => "reset",
            CapacityIssue::MissingWindow => "missing_window",
            _ => "unknown_capacity",
        },
        Exclusion::ConcurrentLimit { .. } => "concurrent_limit",
        Exclusion::WindowLimit { .. } => "window_limit",
        Exclusion::WindowExhausted { .. } => "window_exhausted",
    };
    let retry = match block.retry {
        Retry::RequestChange => "request_change",
        Retry::PolicyChange => "policy_change",
        Retry::InventoryChange => "inventory_change",
        Retry::AvailabilityRefresh { .. } => "availability_refresh",
        Retry::CapacityRefresh { .. } => "capacity_refresh",
        Retry::CapacityAvailable { .. } => "capacity_available",
    };
    Reason { reason, retry }
}

fn provider_name(p: Provider) -> String {
    match p {
        Provider::Codex => "codex",
        Provider::Claude => "claude",
        Provider::Antigravity => "antigravity",
    }
    .into()
}

fn token(s: &str, max: usize) -> bool {
    (1..=max).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}

fn task(task: &Task) -> Result<rank::Task, Error> {
    let r = &task.request;
    let valid_id = |s: &str| token(s, 255) && !matches!(s, "." | "..");
    let required_capabilities: BTreeSet<_> = r.required_capabilities.iter().cloned().collect();
    let pin = r
        .pin
        .as_ref()
        .map(|p| rank::Pin {
            provider: p.provider.map(provider_name),
            model: p.model.clone(),
            effort: p.effort.clone(),
        })
        .unwrap_or_default();
    if !valid_id(&r.id)
        || r.session_id.as_deref().is_some_and(|s| !valid_id(s))
        || !(1..=dispatch_state::MAX_ATTEMPTS).contains(&task.attempt)
        || !(1..=3600).contains(&r.ttl_seconds)
        || (r.pin.is_some() && pin == rank::Pin::default())
        || pin.model.as_ref().is_some_and(|s| !token(s, 128))
        || pin.effort.as_ref().is_some_and(|s| !token(s, 32))
        || required_capabilities.len() != r.required_capabilities.len()
        || required_capabilities.len() > 16
        || required_capabilities.iter().any(|s| !token(s, 64))
    {
        return Err(Error::InvalidInput);
    }
    let class = rank::TaskClass::deserialize(serde_json::Value::String(r.task_class.clone()))
        .map_err(|_| Error::InvalidInput)?;
    Ok(rank::Task {
        class,
        required_capabilities,
        pin,
    })
}

struct Evidence {
    baseline: Baseline,
    version: String,
}

impl Evidence {
    fn parse(report: &str) -> Result<Self, Error> {
        Ok(Self {
            baseline: Baseline::from_report(report).map_err(|_| Error::InvalidReport)?,
            version: format!("{:x}", Sha256::digest(report.as_bytes())),
        })
    }
}

struct Plan {
    explanation: Explanation,
    offers: Vec<Offer>,
    observations: Vec<dispatch_state::Capacity>,
}

fn build(
    input: &Input,
    snapshot: &Snapshot,
    evidence: Evidence,
    pending: &[Record],
) -> Result<Plan, Error> {
    let inv = &input.inventory;
    let task = task(&input.task)?;
    if inv.consumer != input.task.request.consumer
        || inv.schema_version != 1
        || snapshot.schema_version != 1
        || inv.pairs.len() > 64
        || inv.max_capacity_age_seconds != snapshot.max_age_seconds
        || inv.mapping_version.is_empty()
    {
        return Err(Error::InvalidInput);
    }
    let Evidence {
        baseline,
        version: evidence_version,
    } = evidence;
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::InvalidInput)?;
    let now = at.as_secs();
    if u128::from(snapshot.captured_at_us) > at.as_micros()
        || snapshot.capture_started_at_us == 0
        || snapshot.capture_started_at_us > snapshot.captured_at_us
    {
        return Err(Error::InvalidInput);
    }
    let views = project(inv, snapshot, pending, now)?;
    let mut candidates = vec![];
    let mut pairs = BTreeMap::new();
    let mut models = BTreeMap::new();
    for row in &inv.pairs {
        let id = scope(row.pool, row.family)?;
        let view = views.get(&id).ok_or(Error::InvalidInput)?;
        if !token(&row.model, 128)
            || !token(&row.effort, 32)
            || row.capabilities.iter().any(|s| !token(s, 64))
        {
            return Err(Error::InvalidInput);
        }
        let key = rank::ChoiceKey {
            provider: provider_name(provider(row.pool)),
            model: row.model.clone(),
            effort: row.effort.clone(),
        };
        if models
            .insert((key.provider.clone(), &row.model), (row.pool, row.family))
            .is_some_and(|prior| prior != (row.pool, row.family))
        {
            return Err(Error::InvalidInput);
        }
        let links: BTreeSet<_> = row
            .evidence
            .iter()
            .map(|r| (r.source.as_str(), r.record_id.as_str()))
            .collect();
        let for_agent = |(source, record): (&str, &str)| {
            baseline.coding_agent_measurements(&row.model, &row.effort, source, record)
        };
        let mut agents = links
            .iter()
            .copied()
            .map(for_agent)
            .filter(|m| !m.is_empty());
        let exact = match (agents.next(), agents.next()) {
            (Some(one), None) => one,
            _ => &[],
        };
        let evidence = baseline
            .measurements(&row.model, &row.effort)
            .iter()
            .filter(|m| {
                let p = &m.provenance;
                let id = (p.source.as_str(), p.record_id.as_str());
                links.contains(&id) && for_agent(id).is_empty()
            })
            .chain(exact)
            .filter(|m| m.provenance.mapping_version == inv.mapping_version)
            .cloned()
            .collect();
        let availability = if view.issue.is_none() {
            rank::Availability::Available
        } else {
            rank::Availability::Unavailable { retry_at: None }
        };
        pairs.insert(key.clone(), view);
        candidates.push(rank::Candidate {
            key,
            effort_order: row.effort_order,
            capabilities: row.capabilities.clone(),
            policy: rank::Policy::Allowed,
            pools: BTreeMap::from([(id, availability)]),
            evidence,
        });
    }
    let ranking = rank::rank(&rank::RankingInput {
        now,
        task,
        max_capacity_age_seconds: inv.max_capacity_age_seconds,
        max_evidence_age_seconds: inv.max_evidence_age_seconds,
        candidates,
        pools: views
            .iter()
            .map(|(k, v)| (k.clone(), v.ranked.clone()))
            .collect(),
    })
    .map_err(|_| Error::InvalidInput)?;
    let mut offers = vec![];
    let mut choices = vec![];
    for row in ranking.choices {
        let view = pairs[&row.key];
        let pool = view.capacity.pool;
        let mut choice = Choice {
            target: Target {
                provider: provider(pool),
                model: row.key.model,
                effort: row.key.effort,
            },
            pool,
            issue: view.issue,
            score_bps: None,
            basis: None,
            blockers: vec![],
        };
        match row.status {
            ChoiceStatus::Eligible { score, .. } => {
                choice.score_bps = Some(score.total_bps);
                choice.basis = Some(Basis {
                    quality: score.quality.basis,
                    cost: score.cost.basis,
                    latency: score.latency.basis,
                });
                offers.push(Offer {
                    target: choice.target.clone(),
                    capacity: view.capacity.clone(),
                    policy_version: ranking.policy_version.to_string(),
                    evidence_version: evidence_version.clone(),
                    reasons: vec![
                        "allowlisted".into(),
                        "rotation_ready".into(),
                        format!("rank_{}", offers.len() + 1),
                        format!("score_{}", score.total_bps),
                    ],
                });
            }
            ChoiceStatus::Excluded { blockers } => {
                choice.blockers.extend(blockers.iter().map(reason))
            }
            ChoiceStatus::NoEligiblePool => {
                for status in row.pools.values() {
                    if let PoolStatus::Excluded { blockers } = status {
                        choice.blockers.extend(blockers.iter().map(reason));
                    }
                }
            }
        }
        choices.push(choice);
    }
    Ok(Plan {
        explanation: Explanation {
            policy_version: ranking.policy_version,
            evidence_version,
            deferral: ranking.deferral,
            choices,
        },
        offers,
        observations: views.into_values().map(|v| v.capacity).collect(),
    })
}

/// Read-only snapshot. Does not check reservations or grant launch authority.
pub fn preview(input: &Input, snapshot: &Snapshot, report: &str) -> Result<Explanation, Error> {
    Ok(build(input, snapshot, Evidence::parse(report)?, &[])?.explanation)
}

/// Exclusive start deadline for the reserved observation, distinct from
/// the lease deadline for stopping work. This grants no launch authority.
pub fn launch_before(decision: &dispatch_state::Decision) -> SystemTime {
    let c = &decision.offer.capacity;
    let stale_at = |at: u64| at.saturating_add(c.max_age_seconds).saturating_add(1);
    let oldest = c
        .oldest_sign_out()
        .map_or(c.observed_at, |at| at.min(c.observed_at));
    let cutoff = c.windows.iter().fold(stale_at(oldest), |at, w| {
        at.min(w.reset_at).min(stale_at(w.observed_at))
    });
    UNIX_EPOCH
        .checked_add(Duration::from_secs(cutoff))
        .map_or(decision.expires_at, |time| time.min(decision.expires_at))
}

pub struct Router {
    root: PathBuf,
    store: Store,
}

impl Router {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, Error> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)
            .map_err(|_| Error::Lock)?;
        let metadata = root.as_ref().symlink_metadata().map_err(|_| Error::Lock)?;
        if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(Error::Lock);
        }
        let store = Store::open(&root)?;
        let root = root.as_ref().canonicalize().map_err(|_| Error::Lock)?;
        Ok(Self { root, store })
    }

    /// Keep a separate lock across the shared count and the store commit.
    /// Each call opens its own file description, including concurrent threads.
    pub fn admit(
        &self,
        input: &Input,
        snapshot: &Snapshot,
        report: &str,
    ) -> Result<(Admission, Explanation), Error> {
        let evidence = Evidence::parse(report)?;
        let guard = File::options()
            .create(true)
            .append(true)
            .open(self.root.join("route.lock"))
            .map_err(|_| Error::Lock)?;
        guard.lock().map_err(|_| Error::Lock)?;
        let pending = self.store.unresolved()?;
        let plan = build(input, snapshot, evidence, &pending)?;
        for c in &plan.observations {
            self.store.observe(c)?;
        }
        let result = self
            .store
            .admit(&input.task.request, input.task.attempt, &plan.offers)?;
        let result = match result {
            Admission::Created(a)
                if a.decision
                    .as_ref()
                    .is_none_or(|d| SystemTime::now() >= launch_before(d)) =>
            {
                Admission::Existing(a)
            }
            other => other,
        };
        Ok((result, plan.explanation))
    }

    pub fn inspect(&self, id: &str) -> Result<Option<Record>, Error> {
        Ok(self.store.inspect(id)?)
    }

    pub fn unresolved(&self) -> Result<Vec<Record>, Error> {
        Ok(self.store.unresolved()?)
    }

    pub fn reconcile(&self, id: &str, attempt: u8, event: Event) -> Result<Attempt, Error> {
        Ok(self.store.reconcile(id, attempt, event)?)
    }
}
