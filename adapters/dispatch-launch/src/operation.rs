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

fn read<T: DeserializeOwned>(path: PathBuf) -> Result<T> {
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

    fn inputs(&self, a: Assignment) -> Result<(Destination, Input, Snapshot, String)> {
        if a.task.request.session_id.is_some()
            || a.task.request.consumer != a.destination.consumer()
        {
            return Err("preserve existing session or destination");
        }
        let file = match &a.destination {
            Destination::T3 { project } => {
                self.guard_overrides(project)?;
                "t3.inventory.json"
            }
            Destination::Github {
                public_approved: true,
                ..
            } => "github.inventory.json",
            _ => return Err("no public assignment approval"),
        };
        let inventory: Inventory = read(self.root.join(file))?;
        let report = fs::read_to_string(self.root.join("report.json"))
            .map_err(|_| "benchmark evidence unavailable")?;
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
        let usage = LocalPaths::from_env()
            .and_then(|paths| collect(&paths, &key, inventory.max_capacity_age_seconds))
            .map_err(|_| "usage capture unavailable")?;
        Ok((
            a.destination,
            Input {
                task: a.task,
                inventory,
            },
            usage,
            report,
        ))
    }

    pub fn preview(&self, assignment: Assignment) -> Result<Value> {
        let (_, input, usage, report) = self.inputs(assignment)?;
        let plan =
            route_plan::preview(&input, &usage, &report).map_err(|_| "invalid routing inputs")?;
        Ok(json!({"status":"preview","ranking":plan}))
    }

    pub fn launch(&self, assignment: Assignment, brief: &[u8]) -> Result<Value> {
        let (dest, input, usage, report) = self.inputs(assignment)?;
        let router = Router::open(self.ledger()).map_err(|_| "store unavailable")?;
        let request = &input.task.request;
        let n = input.task.attempt;
        let mut ranking = None;
        let result = self.dispatch(request, n, &dest, brief, || {
            let (admission, explanation) = router
                .admit(&input, &usage, &report)
                .map_err(|_| "inspect reservation before retry")?;
            if !matches!(admission, Admission::Existing(_)) {
                ranking = Some(explanation)
            }
            Ok(admission)
        })?;
        let (status, receipt) = match result {
            ResultOfLaunch::Existing(_) => ("existing", None),
            ResultOfLaunch::Deferred(_) => ("deferred", None),
            ResultOfLaunch::Accepted(r) => ("accepted", Some(r)),
        };
        Ok(
            json!({"status":status,"id":request.id,"attempt":n,"receipt":receipt,"ranking":ranking,"record":self.inspect(&request.id)?}),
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
        let receipt: Receipt = read(self.root.join(format!("{}.json", key(id, n))))?;
        let Receipt::T3 { thread_id, run_id } = &receipt else {
            return Err("not a T3 receipt");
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
        let first:String=db.query_row("SELECT CASE WHEN count(*)=1 THEN min(run_id) END FROM orchestration_v2_projection_runs WHERE thread_id=?1 AND ordinal=1",[thread_id],|row|row.get(0)).map_err(|_|"first T3 run unavailable")?;
        if run_id.as_ref().is_some_and(|id| id != &first) {
            self.pause_locked("run identity mismatch")?;
            return Err("mismatched T3 run");
        }
        let proof = launch_proof::t3(&path, thread_id, &first)?;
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
        Ok(json!({"proof":proof,"record":self.inspect(id)?}))
    }
}
