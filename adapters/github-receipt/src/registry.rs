use crate::{Error, ExpectedChange, Result, digest, hex, order::Order};
use launch_proof::Verdict;
use rusqlite::{Connection, OpenFlags, params};
use std::path::Path;

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Registration {
    pub(crate) id: String,
    pub(crate) sha: String,
    pub(crate) run: Option<u64>,
    pub(crate) repository_id: u64,
    state: String,
    harness: String,
    model: String,
    effort: String,
}

const SELECT: &str = "
    WITH jobs AS (
        SELECT id, CAST(job AS TEXT) AS data FROM attempts
    )
    SELECT id, data ->> '$.job_identity', data ->> '$.task', data ->> '$.repository',
           data ->> '$.target_revision', data ->> '$.mode', data ->> '$.attempt',
           data ->> '$.ref', data ->> '$.sha', data ->> '$.run_attempt',
           data ->> '$.state', data ->> '$.harness', data ->> '$.model',
           data ->> '$.reasoning_effort', data ->> '$.oidc_run_id',
           data ->> '$.oidc_run_attempt', data ->> '$.oidc_sha',
           data ->> '$.max_requests', data ->> '$.ttl_seconds',
           (data ->> '$.resume_from' IS NOT NULL OR data ->> '$.successor' IS NOT NULL
            OR data ->> '$.fresh' IS NOT NULL OR data ->> '$.probe' IS NOT NULL
            OR data ->> '$.verification_of' IS NOT NULL OR data ->> '$.seed' IS NOT NULL),
           data ->> '$.job_workflow_ref', data ->> '$.job_workflow_sha',
           json_type(data, '$.attempt'), json_type(data, '$.max_requests'),
           json_type(data, '$.ttl_seconds'),
           (SELECT count(*) != count(DISTINCT key) FROM json_each(data)),
           (SELECT count(*) != count(DISTINCT key) FROM json_each(data, '$.work')),
           data -> '$.work.trusted_verify_commands',
           (substr(data ->> '$.work.prompt', -length(?3)) = ?3),
           data ->> '$.repository_id',
           (data ->> '$.oidc_run_id' IS NOT NULL AND EXISTS (
               SELECT 1 FROM jobs AS other
               WHERE other.id != jobs.id
                 AND other.data ->> '$.repository_id' = jobs.data ->> '$.repository_id'
                 AND other.data ->> '$.oidc_run_id' = jobs.data ->> '$.oidc_run_id'
           ))
    FROM jobs
    WHERE substr(data ->> '$.task', 1, length(?1)) = ?1 OR id = ?2
          OR (substr(id, 1, length(?4)) = ?4 AND json_type(data, '$.task') IS NOT 'text')
    LIMIT 2";

fn identity(expected: &ExpectedChange, task: &str) -> String {
    let identity = format!("{}|{}|{task}|1", expected.repo, expected.revision);
    format!("{}-a1-{}", &task[..32], &digest(identity.as_bytes())[..12])
}

pub(crate) fn load(
    db_path: &Path,
    order: &Order,
    expected: &ExpectedChange,
) -> Result<Option<Registration>> {
    let id = identity(expected, &order.task);
    let prefix = order.task.strip_suffix('1').ok_or(Error::Order)?;
    let db = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| Error::Registry)?;
    let invalid = |_| Error::Registry;
    db.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA query_only = ON;")
        .map_err(invalid)?;
    let mut query = db.prepare(SELECT).map_err(invalid)?;
    let mut rows = query
        .query(params![prefix, id, order.prompt, &id[..33]])
        .map_err(invalid)?;
    let Some(row) = rows.next().map_err(invalid)? else {
        return Ok(None);
    };
    let get = |i| row.get::<_, String>(i).map_err(invalid);
    let same_identity = get(0)? == id
        && get(1)? == id
        && get(2)? == order.task
        && get(3)? == expected.repo
        && get(4)? == expected.revision
        && get(5)? == "patch"
        && row.get::<_, i64>(6).map_err(invalid)? == 1
        && get(7)? == format!("refs/heads/gh-codex-agent/{id}")
        && get(9)? == "1"
        && u64::try_from(row.get::<_, i64>(17).map_err(invalid)?).ok() == Some(order.calls)
        && u64::try_from(row.get::<_, i64>(18).map_err(invalid)?).ok() == Some(order.ttl_seconds)
        && get(20)?
            == format!(
                "{}/.github/workflows/codex-agent.yml@refs/heads/gh-codex-agent/{id}",
                expected.repo
            )
        && get(22)? == "integer"
        && get(23)? == "integer"
        && get(24)? == "integer"
        && !row.get::<_, bool>(25).map_err(invalid)?
        && !row.get::<_, bool>(26).map_err(invalid)?;
    let checks: Vec<String> = serde_json::from_str(&get(27)?).map_err(|_| Error::Registry)?;
    let work_matches = checks == order.checks && row.get::<_, bool>(28).map_err(invalid)?;
    let sha = get(8)?;
    let workflow_sha = get(21)?;
    let repository_id = positive_id(&get(29)?)?;
    let state = get(10)?;
    let harness = get(11)?;
    let model = get(12)?;
    let effort = get(13)?;
    let run_id: Option<String> = row.get(14).map_err(invalid)?;
    let run_attempt: Option<String> = row.get(15).map_err(invalid)?;
    let oidc_sha: Option<String> = row.get(16).map_err(invalid)?;
    let retry: bool = row.get(19).map_err(invalid)?;
    let run_reused: bool = row.get(30).map_err(invalid)?;
    if rows.next().map_err(invalid)?.is_some() || retry || state == "fenced" {
        return Err(Error::Retry);
    }
    if !same_identity || !work_matches || run_reused || !hex(&sha, 40) || workflow_sha != sha {
        return Err(Error::Identity);
    }
    let run = match (
        state.as_str(),
        run_id.as_deref(),
        run_attempt.as_deref(),
        oidc_sha,
    ) {
        ("authorized", None, None, None) => None,
        ("active" | "revoked", Some(run), Some("1"), Some(claim_sha)) if claim_sha == sha => {
            Some(positive_id(run)?)
        }
        _ => return Err(Error::Identity),
    };
    Ok(Some(Registration {
        id,
        sha,
        run,
        repository_id,
        state,
        harness,
        model,
        effort,
    }))
}

fn positive_id(text: &str) -> Result<u64> {
    let number: u64 = text.parse().map_err(|_| Error::Identity)?;
    if number == 0 || number.to_string() != text {
        return Err(Error::Identity);
    }
    Ok(number)
}

impl Registration {
    pub(crate) fn verify(
        &self,
        db: &Path,
        order: &Order,
        harness: &str,
        model: &str,
        effort: &str,
    ) -> Result<()> {
        let evidence =
            launch_proof::github(db, &order.task, &self.id).map_err(|_| Error::Registry)?;
        if evidence.provider != self.harness
            || evidence.launch_model != self.model
            || evidence.launch_effort.as_ref() != Some(&self.effort)
            || evidence.status != self.state
        {
            return Err(Error::Changed);
        }
        if evidence.compare(harness, model, effort) == Verdict::Mismatch {
            return Err(Error::Settings);
        }
        // This API reports registration only. Reject an incompatible future
        // change to its meaning until there is an explicit integration.
        if evidence.verdict != Verdict::Unconfirmed
            || evidence.observed_model.is_some()
            || evidence.observed_effort.is_some()
            || evidence.usage.is_some()
        {
            return Err(Error::Registry);
        }
        Ok(())
    }
}
