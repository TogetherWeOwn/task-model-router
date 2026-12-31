use rusqlite::{Connection, OpenFlags, params};
use serde::Serialize;
use serde_json::Value;
use std::path::Path;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    ModelConfirmed,
    Unconfirmed,
    Mismatch,
}

#[derive(Debug, Serialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Serialize)]
pub struct Evidence {
    pub provider: String,
    pub launch_model: String,
    pub launch_effort: Option<String>,
    pub observed_model: Option<String>,
    pub observed_effort: Option<String>,
    pub status: String,
    pub usage: Option<Usage>,
    pub verdict: Verdict,
}

impl Evidence {
    pub fn compare(&self, instance: &str, model: &str, effort: &str) -> Verdict {
        if self.provider != instance
            || self.launch_model != model
            || self.launch_effort.as_deref().is_some_and(|e| e != effort)
            || self.observed_effort.as_deref().is_some_and(|e| e != effort)
            || self.verdict == Verdict::Mismatch
        {
            Verdict::Mismatch
        } else if self.launch_effort.is_none() {
            Verdict::Unconfirmed
        } else {
            self.verdict
        }
    }
}

type Result<T> = std::result::Result<T, &'static str>;

fn open(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| "cannot open the evidence database read-only")?;
    db.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA query_only = ON;")
        .map_err(|_| "cannot configure the evidence reader")?;
    Ok(db)
}

fn token(value: &Value) -> Result<String> {
    value
        .as_str()
        .filter(|s| {
            (1..=128).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
        .map(String::from)
        .ok_or("invalid evidence field")
}

fn selection(data: &Value) -> Result<(String, String, Option<String>)> {
    let provider = token(&data["instanceId"])?;
    let option = match provider.as_str() {
        "codex" | "codex-auto" => "reasoningEffort",
        "claudeAgent" | "claude-auto" => "effort",
        "antigravity" => "thought_level",
        _ => return Err("unsupported T3 instance"),
    };
    let mut effort = None;
    if let Some(options) = data.get("options").filter(|o| !o.is_null()) {
        for entry in options.as_array().ok_or("unexpected model options")? {
            if entry["id"] == option && effort.replace(token(&entry["value"])?).is_some() {
                return Err("duplicate effort");
            }
        }
    }
    Ok((provider, token(&data["model"])?, effort))
}

const T3: &str = "
    SELECT r.status, r.provider_instance_id, json_extract(r.payload_json, '$.modelSelection'),
           a.thread_id, a.provider_instance_id, a.status, p.thread_id, p.status,
           COALESCE(julianday(p.completed_at) >= julianday(p.started_at), 0),
           json_extract(p.payload_json, '$.model'),
           json_extract(p.payload_json, '$.turnTokenUsage'), a.attempt_id, p.run_attempt_id
    FROM orchestration_v2_projection_runs r
    LEFT JOIN orchestration_v2_projection_run_attempts a ON a.run_id=r.run_id
    LEFT JOIN orchestration_v2_projection_provider_turns p ON p.run_attempt_id=a.attempt_id
    WHERE r.thread_id=?1 AND r.run_id=?2 LIMIT 2";

pub fn t3(path: &Path, thread: &str, run: &str) -> Result<Evidence> {
    let db = open(path)?;
    let mut query = db.prepare(T3).map_err(|_| "unsupported T3 schema")?;
    let mut rows = query
        .query(params![thread, run])
        .map_err(|_| "T3 query failed")?;
    let invalid = |_| "invalid T3 projection";
    let row = rows.next().map_err(invalid)?.ok_or("unknown T3 run")?;
    let field = |i: usize| row.get::<_, Option<String>>(i).map_err(invalid);
    let status = field(0)?.ok_or("missing run status")?;
    let selection_json = field(2)?.ok_or("missing run selection")?;
    let (provider, launch_model, launch_effort) =
        selection(&serde_json::from_str(&selection_json).map_err(|_| "invalid selection")?)?;
    if field(1)?.as_deref() != Some(&provider)
        || (field(11)?.is_some()
            && (field(3)?.as_deref() != Some(thread) || field(4)?.as_deref() != Some(&provider)))
        || (field(12)?.is_some() && field(6)?.as_deref() != Some(thread))
    {
        return Err("conflicting T3 identities");
    }
    let complete = status == "completed"
        && field(5)?.as_deref() == Some("completed")
        && field(7)?.as_deref() == Some("completed")
        && row.get::<_, bool>(8).map_err(invalid)?;
    let observed_model = field(9)?.map(|s| token(&Value::String(s))).transpose()?;
    let data: Value = serde_json::from_str(field(10)?.as_deref().unwrap_or("null"))
        .map_err(|_| "invalid turn usage")?;
    if rows.next().map_err(invalid)?.is_some() {
        return Err("multiple attempts or turns require reconciliation");
    }
    let models = data["models"].as_array();
    let usage = match (data["inputTokens"].as_u64(), data["outputTokens"].as_u64()) {
        (Some(input_tokens), Some(output_tokens))
            if data["usageStatus"] == "complete" && data["usageScope"] == "main_agent" =>
        {
            Some(Usage {
                input_tokens,
                output_tokens,
            })
        }
        _ => None,
    };
    let verdict = if observed_model.as_ref().is_some_and(|m| m != &launch_model)
        || models.is_some_and(|ms| ms.iter().any(|m| m != &launch_model))
    {
        Verdict::Mismatch
    } else if complete
        && observed_model.is_some()
        && models.is_some_and(|ms| ms.len() == 1)
        && usage.as_ref().is_some_and(|u| u.output_tokens > 0)
    {
        Verdict::ModelConfirmed
    } else {
        Verdict::Unconfirmed
    };
    Ok(Evidence {
        provider,
        launch_model,
        launch_effort,
        observed_model,
        observed_effort: None,
        status: token(&Value::String(status))?,
        usage,
        verdict,
    })
}

const GITHUB: &str = "
    SELECT json_extract(CAST(job AS TEXT), '$.harness', '$.model', '$.reasoning_effort', '$.state')
    FROM attempts WHERE id=?1 AND json_extract(CAST(job AS TEXT), '$.job_identity')=?1
        AND json_extract(CAST(job AS TEXT), '$.task')=?2
        AND 1=(SELECT count(*) FROM (SELECT 1 FROM attempts
            WHERE json_extract(CAST(job AS TEXT), '$.task')=?2 LIMIT 2))";

pub fn github(path: &Path, task: &str, attempt: &str) -> Result<Evidence> {
    let db = open(path)?;
    let data: String = db
        .query_row(GITHUB, params![attempt, task], |r| r.get(0))
        .map_err(|_| "unknown or ambiguous GitHub attempt or unsupported schema")?;
    let data: Value = serde_json::from_str(&data).map_err(|_| "invalid GitHub projection")?;
    Ok(Evidence {
        provider: token(&data[0])?,
        launch_model: token(&data[1])?,
        launch_effort: Some(token(&data[2])?),
        status: token(&data[3])?,
        observed_model: None,
        observed_effort: None,
        usage: None,
        verdict: Verdict::Unconfirmed,
    })
}
