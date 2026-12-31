use router_dispatch_state::{
    Actual, Attempt, Consumer, Event, Outcome, Provider, Record, Store, Usage,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

mod order;
mod registry;

pub const MAX_INPUT_BYTES: u64 = order::MAX_JSON;
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Receipt,
    Reservation,
    Order,
    Settings,
    Registry,
    Identity,
    Retry,
    Changed,
    Completion,
    Closure,
    Store,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Receipt => "invalid GitHub receipt or expected change",
            Self::Reservation => "missing or inapplicable reservation",
            Self::Order => "unverified engineering order",
            Self::Settings => "registered or ordered settings differ from the reservation",
            Self::Registry => "unreadable or incompatible GitHub attempt registry",
            Self::Identity => "incomplete or conflicting GitHub identity",
            Self::Retry => "replacement, retry, or additional order round requires reconciliation",
            Self::Changed => "evidence changed during reconciliation",
            Self::Completion => "missing or inconsistent independent completion evidence",
            Self::Closure => "authoritative order closure required",
            Self::Store => "dispatch state could not accept reconciliation",
        })
    }
}

impl std::error::Error for Error {}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn token(value: &str, max: usize) -> bool {
    (1..=max).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

#[derive(Debug, Deserialize)]
#[serde(tag = "consumer", rename_all = "snake_case", deny_unknown_fields)]
pub enum Receipt {
    Github { order_id: String },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedChange {
    pub repo: String,
    pub revision: String,
    pub checks: Vec<String>,
    pub brief_sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectionRequest {
    pub receipt: Receipt,
    pub attempt: u8,
    pub change: ExpectedChange,
    pub completion: Option<Completion>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionId {
    pub attempt_id: String,
    pub run_id: u64,
    pub run_attempt: u64,
    pub job_id: u64,
    pub control_sha: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Conclusion {
    Success,
    Failure,
    Cancelled,
    TimedOut,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionsRun {
    pub repo: String,
    pub repository_id: u64,
    pub id: u64,
    pub run_attempt: u64,
    pub head_sha: String,
    pub head_branch: String,
    pub event: String,
    pub workflow_path: String,
    pub status: String,
    pub conclusion: Conclusion,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionsJob {
    pub id: u64,
    pub run_id: u64,
    pub run_attempt: u64,
    pub head_sha: String,
    pub head_branch: String,
    pub name: String,
    pub status: String,
    pub conclusion: Conclusion,
    pub started_at: u64,
    pub completed_at: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AcceptedResult {
    Patched,
    NoChange,
}

/// Project only a result that passed the gateway's corresponding checks.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedResult {
    pub execution: ExecutionId,
    pub revision: String,
    pub result: AcceptedResult,
}

/// A trusted collector attests to one completed, unretried official program
/// execution. It supplies settings and usage only when independently observed.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderExecution {
    pub execution: ExecutionId,
    pub provider: Provider,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub usage: Option<Usage>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Completion {
    pub observed_at: u64,
    pub matching_runs: u64,
    pub jobs_in_attempt: u64,
    pub run: ActionsRun,
    pub job: ActionsJob,
    pub verified_result: Option<VerifiedResult>,
    pub provider_execution: Option<ProviderExecution>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActualSettings {
    Unconfirmed,
    Confirmed,
    Mismatch,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum Report {
    Ordered,
    Registered {
        attempt_id: String,
    },
    Bound {
        attempt_id: String,
        run_id: u64,
    },
    Completed {
        execution: ExecutionId,
        settings: ActualSettings,
        actual: Actual,
        outcome: Option<Outcome>,
        accepted_result: Option<AcceptedResult>,
        usage: Option<Usage>,
    },
}

/// The queue owner must prove this exact execution was the sole launch and
/// permanently prevent further registrations, reruns, resumes and rounds for
/// this exact order. A momentary hold or a snapshot of a terminal cursor
/// cannot satisfy this contract.
pub trait ClosureAuthority {
    fn confirms_closed(&self, order: &ClosureIdentity<'_>) -> bool;
}

#[derive(Debug)]
pub struct ClosureIdentity<'a> {
    pub order_id: &'a str,
    pub order_digest: &'a str,
    pub repo: &'a str,
    pub revision: &'a str,
    pub execution: &'a ExecutionId,
}

pub struct Reader<'a> {
    order_root: &'a Path,
    attempts_db: &'a Path,
}

#[derive(Eq, PartialEq)]
struct Snapshot {
    order: order::Order,
    registration: Option<registry::Registration>,
    report: Report,
}

impl<'a> Reader<'a> {
    pub fn new(order_root: &'a Path, attempts_db: &'a Path) -> Self {
        Self {
            order_root,
            attempts_db,
        }
    }

    /// Validate observational evidence. None of the reports grants launch or
    /// release authority, including `Completed`.
    pub fn inspect(&self, record: &Record, request: &InspectionRequest) -> Result<Report> {
        Ok(self.snapshot(record, request)?.report)
    }

    /// Release only after the authoritative order owner certifies permanent
    /// closure. Recheck the evidence after the closure check and let the Store
    /// serialize terminal updates and reject conflicting observations.
    pub fn reconcile_closed(
        &self,
        store: &Store,
        assignment: &str,
        request: &InspectionRequest,
        authority: &impl ClosureAuthority,
    ) -> Result<Attempt> {
        let read_record = || {
            store
                .inspect(assignment)
                .map_err(|_| Error::Store)?
                .ok_or(Error::Reservation)
        };
        let record = read_record()?;
        let snapshot = self.snapshot(&record, request)?;
        let Report::Completed {
            ref execution,
            ref actual,
            outcome: Some(outcome),
            ref usage,
            ..
        } = snapshot.report
        else {
            return Err(Error::Completion);
        };
        let Receipt::Github { order_id } = &request.receipt;
        let change = &request.change;
        if !authority.confirms_closed(&ClosureIdentity {
            order_id,
            order_digest: &snapshot.order.digest,
            repo: &change.repo,
            revision: &change.revision,
            execution,
        }) {
            return Err(Error::Closure);
        }
        let current = read_record()?;
        if current != record || self.snapshot(&current, request)? != snapshot {
            return Err(Error::Changed);
        }
        store
            .reconcile(
                assignment,
                request.attempt,
                Event::Stopped {
                    actual: actual.clone(),
                    outcome,
                    usage: usage.clone(),
                },
            )
            .map_err(|_| Error::Store)
    }

    fn snapshot(&self, record: &Record, request: &InspectionRequest) -> Result<Snapshot> {
        let Receipt::Github { order_id } = &request.receipt;
        let n = request.attempt;
        let id = &record.request.id;
        let change = &request.change;
        if !token(id, 255)
            || order_id != &format!("route-{}", &digest(format!("{id}/{n}").as_bytes())[..40])
            || !change
                .repo
                .strip_prefix("TogetherWeOwn/")
                .is_some_and(|name| token(name, 100))
            || !hex(&change.revision, 40)
            || !hex(&change.brief_sha256, 64)
        {
            return Err(Error::Receipt);
        }
        if record.request.consumer != Consumer::Github || record.request.session_id.is_some() {
            return Err(Error::Reservation);
        }
        if !(1..=router_dispatch_state::MAX_ATTEMPTS).contains(&n)
            || record.attempts.len() != usize::from(n)
        {
            return Err(Error::Retry);
        }
        let attempt = record
            .attempts
            .last()
            .filter(|a| a.number == n)
            .ok_or(Error::Reservation)?;
        let decision = attempt.decision.as_ref().ok_or(Error::Reservation)?;
        if decision.observation == Some(Event::ConfirmedNoStart) {
            return Err(Error::Reservation);
        }
        let target = &decision.offer.target;
        let harness = match target.provider {
            Provider::Codex => "codex",
            Provider::Claude => "claude",
            Provider::Antigravity => return Err(Error::Settings),
        };
        if !token(&target.model, 128) || !token(&target.effort, 32) {
            return Err(Error::Settings);
        }

        let load = || {
            order::load(
                self.order_root,
                order_id,
                change,
                harness,
                &target.model,
                &target.effort,
            )
        };
        let order = load()?;
        let registration = registry::load(self.attempts_db, &order, change)?;
        if let Some(registration) = &registration {
            registration.verify(
                self.attempts_db,
                &order,
                harness,
                &target.model,
                &target.effort,
            )?;
        }
        if load()? != order || registry::load(self.attempts_db, &order, change)? != registration {
            return Err(Error::Changed);
        }

        let report = match (&registration, &request.completion) {
            (None, None) => Report::Ordered,
            (Some(a), None) => match a.run {
                None => Report::Registered {
                    attempt_id: a.id.clone(),
                },
                Some(run_id) => Report::Bound {
                    attempt_id: a.id.clone(),
                    run_id,
                },
            },
            (Some(a), Some(completion)) => {
                completion.verify(a, attempt.decided_at, change, target)?
            }
            (None, Some(_)) => return Err(Error::Identity),
        };
        Ok(Snapshot {
            order,
            registration,
            report,
        })
    }
}

impl Completion {
    fn verify(
        &self,
        registration: &registry::Registration,
        decided_at: SystemTime,
        change: &ExpectedChange,
        target: &router_dispatch_state::Target,
    ) -> Result<Report> {
        let r = &self.run;
        let j = &self.job;
        if r.run_attempt != 1 || j.run_attempt != 1 || self.matching_runs > 1 {
            return Err(Error::Retry);
        }
        if self.matching_runs != 1
            || self.jobs_in_attempt != 1
            || registration.run != Some(r.id)
            || j.id == 0
            || j.run_id != r.id
            || r.repo != change.repo
            || r.repository_id != registration.repository_id
            || r.head_sha != registration.sha
            || j.head_sha != r.head_sha
            || r.head_branch != format!("gh-codex-agent/{}", registration.id)
            || j.head_branch != r.head_branch
            || r.event != "push"
            || r.workflow_path != ".github/workflows/codex-agent.yml"
            || j.name != "codex-agent"
        {
            return Err(Error::Identity);
        }
        let seconds = |time: SystemTime| {
            time.duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .map_err(|_| Error::Completion)
        };
        if r.status != "completed"
            || j.status != "completed"
            || r.conclusion != j.conclusion
            || j.started_at < seconds(decided_at)?
            || j.started_at > j.completed_at
            || j.completed_at > self.observed_at
            || self.observed_at > seconds(SystemTime::now())?
        {
            return Err(Error::Completion);
        }
        let execution = ExecutionId {
            attempt_id: registration.id.clone(),
            run_id: r.id,
            run_attempt: r.run_attempt,
            job_id: j.id,
            control_sha: r.head_sha.clone(),
        };
        if self.verified_result.as_ref().is_some_and(|p| {
            p.execution != execution
                || p.revision != change.revision
                || r.conclusion != Conclusion::Success
        }) {
            return Err(Error::Completion);
        }
        let outcome = match r.conclusion {
            Conclusion::Success => self.verified_result.as_ref().map(|_| Outcome::Success),
            Conclusion::Failure => Some(Outcome::Failure),
            Conclusion::Cancelled => Some(Outcome::Cancelled),
            Conclusion::TimedOut => Some(Outcome::TimedOut),
        };
        let mut actual = Actual {
            run_id: format!(
                "github-{}",
                digest(format!("{}/{}/{}", r.repo, r.id, j.id).as_bytes())
            ),
            provider: None,
            model: None,
            effort: None,
        };
        let mut settings = ActualSettings::Unconfirmed;
        let mut usage = None;
        if let Some(p) = &self.provider_execution {
            if p.execution != execution
                || p.model.as_ref().is_some_and(|m| !token(m, 128))
                || p.effort.as_ref().is_some_and(|e| !token(e, 32))
            {
                return Err(Error::Identity);
            }
            actual.provider = Some(p.provider);
            actual.model.clone_from(&p.model);
            actual.effort.clone_from(&p.effort);
            usage.clone_from(&p.usage);
            if p.provider != target.provider
                || p.model.as_ref().is_some_and(|m| m != &target.model)
                || p.effort.as_ref().is_some_and(|e| e != &target.effort)
            {
                settings = ActualSettings::Mismatch;
            } else if p.model.is_some() && p.effort.is_some() {
                settings = ActualSettings::Confirmed;
            }
        }
        Ok(Report::Completed {
            execution,
            settings,
            actual,
            outcome,
            accepted_result: self.verified_result.as_ref().map(|r| r.result),
            usage,
        })
    }
}
