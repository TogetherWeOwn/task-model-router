use super::*;
use route_plan::{
    Input, Inventory, Router, Snapshot, Task,
    harness_usage::{LocalPaths, collect},
};
use rusqlite::{Connection, OpenFlags};
use serde::de::DeserializeOwned;
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub task: Task,
    pub destination: Destination,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    fallback_model_selection: Option<Value>,
    #[serde(default)]
    project_settings_overrides: BTreeMap<String, ProjectOptions>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectOptions {
    default_model_selection: Option<Value>,
    fallback_model_selection: Option<Value>,
}

pub(super) fn read<T: DeserializeOwned>(path: PathBuf) -> Result<T> {
    serde_json::from_reader(File::open(path).map_err(|_| "missing operator input")?)
        .map_err(|_| "invalid operator input")
}

fn sqlite(path: PathBuf) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "T3 state unavailable")?;
    db.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA query_only = ON;")
        .map_err(|_| "T3 projection unsupported")?;
    Ok(db)
}

struct Inputs {
    inventory_path: PathBuf,
    inventory_bytes: Vec<u8>,
    plan: Input,
    usage: Snapshot,
    report: String,
    gaps: Option<Value>,
}

impl Host {
    fn t3_dir(&self) -> PathBuf {
        self.home.join(".t3/userdata")
    }

    pub(super) fn guard_overrides(&self, project: &str) -> Result<()> {
        let dir = self.t3_dir();
        let settings: Settings = read(dir.join("settings.json"))?;
        let project_override = settings
            .project_settings_overrides
            .get(project)
            .is_some_and(|p| {
                p.default_model_selection.is_some() || p.fallback_model_selection.is_some()
            });
        if project_override || settings.fallback_model_selection.is_some() {
            return Err("preserve T3 project override or fallback");
        }
        let db = sqlite(dir.join("statev2.sqlite"))?;
        let free: bool = db
            .query_row(
                "SELECT default_model_selection_json IS NULL FROM projection_projects
            WHERE project_id=?1 AND deleted_at IS NULL AND archived_at IS NULL",
                [project],
                |row| row.get(0),
            )
            .map_err(|_| "unknown or inactive T3 project")?;
        if !free {
            return Err("preserve T3 project selection");
        }
        Ok(())
    }

    fn inputs(&self, task: Task, destination: &Destination) -> Result<Inputs> {
        if task.request.session_id.is_some() || task.request.consumer != destination.consumer() {
            return Err("preserve existing session or destination");
        }
        let inventory_path = self.root.join(match destination {
            Destination::T3 { project } => {
                self.guard_overrides(project)?;
                "t3.inventory.json"
            }
            Destination::Github {
                public_approved: true,
                ..
            } => "github.inventory.json",
            _ => return Err("no public assignment approval"),
        });
        let inventory_bytes = fs::read(&inventory_path).map_err(|_| "missing inventory")?;
        if matches!(destination, Destination::T3 { .. })
            && serde_json::from_slice::<Value>(&inventory_bytes)
                .is_ok_and(|v| v == json!({"source":"installed"}))
        {
            let capture = router_inventory::refresh(&self.root.join("approved.json"), None)?;
            return Ok(Inputs {
                inventory_path,
                inventory_bytes,
                plan: Input {
                    task,
                    inventory: capture.inventory,
                },
                usage: capture.snapshot,
                report: capture.report,
                gaps: Some(capture.audit["gaps"].clone()),
            });
        }
        let inventory: Inventory =
            serde_json::from_slice(&inventory_bytes).map_err(|_| "invalid inventory")?;
        let report = fs::read_to_string(self.root.join("report.json"))
            .map_err(|_| "benchmark evidence unavailable")?;
        let usage = self.capture(inventory.max_capacity_age_seconds)?;
        Ok(Inputs {
            inventory_path,
            inventory_bytes,
            plan: Input { task, inventory },
            usage,
            report,
            gaps: None,
        })
    }

    fn capture(&self, age: u64) -> Result<Snapshot> {
        let key = self.root.join("identity.key");
        let meta = key
            .symlink_metadata()
            .map_err(|_| "identity key unavailable")?;
        if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 || meta.len() != 32 {
            return Err("invalid identity key");
        }
        let key: [u8; 32] = fs::read(key)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or("identity key unavailable")?;
        LocalPaths::from_env()
            .and_then(|paths| collect(&paths, &key, age))
            .map_err(|_| "usage capture unavailable")
    }

    fn verify_inputs(&self, inputs: &Inputs, target: &Target) -> Result<()> {
        if inputs.gaps.is_some() {
            router_inventory::verify_launch(
                &self.root.join("approved.json"),
                &inputs.usage,
                &target.model,
                &target.effort,
            )?;
        } else {
            let next = self.capture(inputs.usage.max_age_seconds)?;
            if next.capture_started_at_us < inputs.usage.captured_at_us
                || !same_rotation(&inputs.usage, &next)
            {
                return Err("usage changed after reservation");
            }
        }
        if fs::read(&inputs.inventory_path).map_err(|_| "inventory unavailable")?
            != inputs.inventory_bytes
            || fs::read_to_string(self.root.join("report.json"))
                .map_err(|_| "report unavailable")?
                != inputs.report
        {
            return Err("routing authority changed after reservation");
        }
        Ok(())
    }

    pub fn preview(&self, assignment: Assignment) -> Result<Value> {
        let inputs = self.inputs(assignment.task, &assignment.destination)?;
        let plan = route_plan::preview(&inputs.plan, &inputs.usage, &inputs.report)
            .map_err(|_| "invalid routing inputs")?;
        Ok(json!({"status":"preview","ranking":plan,"gaps":inputs.gaps}))
    }

    pub fn launch(&self, assignment: Assignment, brief: &[u8]) -> Result<Value> {
        let Assignment { task, destination } = assignment;
        let router = Router::open(self.ledger()).map_err(|_| "store unavailable")?;
        let request = &task.request.clone();
        let n = task.attempt;
        let mut ranking = None;
        let mut gaps = None;
        let result = self.dispatch(request, n, &destination, brief, || {
            // Capture after acquiring the launcher lock. Another assignment
            // may have started while this client waited.
            if let Destination::T3 { project } = &destination
                && self
                    .root
                    .join("observe.enabled")
                    .try_exists()
                    .map_err(|_| "unknown observation scope")?
                && read::<Value>(self.root.join("t3.inventory.json"))?
                    == json!({"source":"installed"})
                && !self
                    .store
                    .inspect(&request.id)
                    .map_err(|_| "cannot inspect store")?
                    .is_some_and(|r| r.attempts.iter().any(|a| a.number == n))
            {
                if fs::read_to_string(self.root.join("observe.enabled"))
                    .map_err(|_| "invalid observation scope")?
                    .trim()
                    != project
                {
                    return Err("unapproved observation scope");
                }
                self.observe_locked()?;
            }
            let inputs = self.inputs(task, &destination)?;
            gaps = inputs.gaps.clone();
            let (admission, explanation) = router
                .admit(&inputs.plan, &inputs.usage, &inputs.report)
                .map_err(|_| "inspect reservation before retry")?;
            if !matches!(admission, Admission::Existing(_)) {
                ranking = Some(explanation)
            }
            if let Admission::Created(ref attempt) = admission {
                let target = &attempt
                    .decision
                    .as_ref()
                    .ok_or("missing decision")?
                    .offer
                    .target;
                if let Err(e) = self.verify_inputs(&inputs, target) {
                    self.store
                        .reconcile(&request.id, n, Event::ConfirmedNoStart)
                        .map_err(|_| "reconcile no-start")?;
                    return Err(e);
                }
            }
            Ok(admission)
        })?;
        let (status, receipt) = match result {
            ResultOfLaunch::Existing(_) => ("existing", None),
            ResultOfLaunch::Deferred(_) => ("deferred", None),
            ResultOfLaunch::Accepted(r) => ("accepted", Some(r)),
        };
        Ok(
            json!({"status":status,"id":request.id,"attempt":n,"receipt":receipt,"ranking":ranking,"gaps":gaps,"record":self.inspect(&request.id)?}),
        )
    }

    pub fn inspect(&self, id: &str) -> Result<Value> {
        let record = self
            .store
            .inspect(id)
            .map_err(|_| "cannot inspect store")?
            .ok_or("unknown assignment")?;
        let attempts=record.attempts.iter().map(|a|{
            let decision=a.decision.as_ref().map(|d|json!({
                "target":d.offer.target,"pool":d.offer.capacity.pool,"policy_version":d.offer.policy_version,
                "evidence_version":d.offer.evidence_version,"reasons":d.offer.reasons,"expires_at":d.expires_at,
                "observation":d.observation,"mismatches":d.mismatches
            }));
            json!({"attempt":a.number,"decided_at":a.decided_at,"resolved_at":a.resolved_at,
                "skipped":a.skipped,"decision":decision})
        }).collect::<Vec<_>>();
        Ok(
            json!({"id":id,"consumer":record.request.consumer,"pin":record.request.pin,"attempts":attempts}),
        )
    }

    pub fn reconcile_t3(&self, id: &str, n: u8) -> Result<Value> {
        let _guard = self.guard()?;
        let label = key(id, n);
        let claim: Claim = read(self.root.join(format!("{label}.started")))?;
        let Destination::T3 { project } = claim.destination else {
            return Err("not a T3 claim");
        };
        let row = self
            .store
            .inspect(id)
            .map_err(|_| "cannot inspect store")?
            .ok_or("unknown assignment")?;
        if row.request.consumer != Consumer::T3 {
            return Err("wrong consumer");
        }
        let target = &row
            .attempts
            .iter()
            .find(|a| a.number == n)
            .and_then(|a| a.decision.as_ref())
            .ok_or("missing decision")?
            .offer
            .target;
        let path = self.t3_dir().join("statev2.sqlite");
        let db = sqlite(path.clone())?;
        // A crash after thread creation may leave only the durable claim. Join
        // the first run to its original message before crediting any usage.
        let branch = format!("router/{label}");
        let mut query = db
            .prepare(
                "SELECT t.thread_id, r.run_id, json_extract(m.payload_json,'$.text'), r.payload_json
            FROM orchestration_v2_projection_threads AS t
            JOIN orchestration_v2_projection_runs AS r ON t.thread_id=r.thread_id AND r.ordinal=1
            JOIN orchestration_v2_projection_messages AS m ON m.thread_id=t.thread_id
                AND m.run_id=r.run_id AND m.role='user'
                AND m.message_id=json_extract(r.payload_json,'$.userMessageId')
            WHERE t.project_id=?1 AND json_extract(t.payload_json,'$.branch')=?2
                AND unixepoch(t.created_at)>=?3 LIMIT 2",
            )
            .map_err(|_| "missing T3 launch projection")?;
        let started = row
            .attempts
            .iter()
            .find(|a| a.number == n)
            .ok_or("missing attempt")?
            .decided_at
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "invalid decision time")?
            .as_secs();
        let started = i64::try_from(started).map_err(|_| "invalid decision time")?;
        let mut matches = query
            .query(rusqlite::params![project, branch, started])
            .map_err(|_| "invalid projection")?;
        let found = matches
            .next()
            .map_err(|_| "invalid thread")?
            .ok_or("first T3 run unavailable")?;
        let thread_id: String = found.get(0).map_err(|_| "missing thread")?;
        let first: String = found.get(1).map_err(|_| "missing run")?;
        let message: String = found.get(2).map_err(|_| "missing message")?;
        let launch: String = found.get(3).map_err(|_| "missing launch options")?;
        if target.provider == Provider::Codex && !default_tier(&launch) {
            self.pause_locked("unconfirmed Codex service tier")?;
            return Err("Codex service tier missing or changed");
        }
        if matches.next().map_err(|_| "invalid thread")?.is_some()
            || brief_digest(&message) != claim.brief_sha256
        {
            self.pause_locked("ambiguous T3 assignment")?;
            return Err("ambiguous T3 assignment");
        }
        let receipt_path = self.root.join(format!("{label}.json"));
        if receipt_path
            .try_exists()
            .map_err(|_| "unreadable receipt")?
        {
            let receipt: Receipt = read(receipt_path)?;
            if !matches!(receipt,Receipt::T3 { thread_id: ref id,ref run_id } if id==&thread_id && run_id.as_ref().is_none_or(|r| r==&first))
            {
                self.pause_locked("run identity mismatch")?;
                return Err("mismatched T3 run");
            }
        }
        let proof = launch_proof::t3(&path, &thread_id, &first)?;
        let receipt = Receipt::T3 {
            thread_id,
            run_id: Some(first),
        };
        if proof.compare(instance(target.provider).0, &target.model, &target.effort)
            == Verdict::Mismatch
        {
            self.pause_locked("model selection mismatch")?;
            return Err("selection mismatch, routing paused");
        }
        let event = observe(&receipt, target, &proof)?;
        self.store
            .reconcile(id, n, event)
            .map_err(|_| "conflicting evidence")?;
        Ok(json!({"receipt":receipt,"proof":proof,"record":self.inspect(id)?}))
    }

    pub fn inspect_github(&self, id: &str, n: u8) -> Result<Value> {
        use github_receipt::{ExpectedChange, InspectionRequest, Reader};
        let _guard = self.guard()?;
        let label = key(id, n);
        let claim: Claim = read(self.root.join(format!("{label}.started")))?;
        let Destination::Github {
            repo,
            revision,
            checks,
            public_approved: true,
        } = claim.destination
        else {
            return Err("not an approved GitHub claim");
        };
        let row = self
            .store
            .inspect(id)
            .map_err(|_| "cannot inspect store")?
            .ok_or("unknown assignment")?;
        let path = self.root.join(format!("{label}.json"));
        if path.try_exists().map_err(|_| "unreadable receipt")? {
            let receipt: Receipt = read(path)?;
            if !matches!(receipt, Receipt::Github{order_id} if order_id==label) {
                return Err("GitHub receipt mismatch");
            }
        }
        let request = InspectionRequest {
            receipt: github_receipt::Receipt::Github { order_id: label },
            attempt: n,
            change: ExpectedChange {
                repo,
                revision,
                checks,
                brief_sha256: claim.brief_sha256,
            },
            completion: None,
        };
        let root = self.home.join("ops/gh-codex-gateway/state");
        let proof = Reader::new(&root, &root.join("attempts.db"))
            .inspect(&row, &request)
            .map_err(|_| "GitHub order unconfirmed or conflicting")?;
        Ok(json!({"proof":proof,"record":self.inspect(id)?}))
    }
}

fn default_tier(payload: &str) -> bool {
    let Ok(data) = serde_json::from_str::<Value>(payload) else {
        return false;
    };
    let Some(options) = data["modelSelection"]["options"].as_array() else {
        return false;
    };
    let mut tiers = options.iter().filter(|o| o["id"] == "serviceTier");
    tiers.next().is_some_and(|o| o["value"] == "default") && tiers.next().is_none()
}

fn same_rotation(first: &Snapshot, second: &Snapshot) -> bool {
    let comparable = |s: &Snapshot| {
        let mut states = s.statuses.clone();
        for status in &mut states {
            status.shared.limiting_delta_bps = None;
            for family in status.model_families.values_mut() {
                family.limiting_delta_bps = None;
            }
            for window in &mut status.windows {
                window.delta_bps = None;
            }
        }
        states
    };
    comparable(first) == comparable(second)
}
