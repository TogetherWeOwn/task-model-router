use super::*;
use admission::{Observations, valid_id, validate};
use reservations::{Ledger, Reservation};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub struct Store(PathBuf);

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    observations: Observations,
    records: BTreeMap<String, Record>,
    pending: Option<Pending>,
}

#[derive(Deserialize, Serialize)]
enum Pending {
    Choose {
        id: String,
        number: u8,
        at: SystemTime,
    },
    Release(String),
}

struct Locked<'a> {
    path: &'a Path,
    directory: File,
    ledger: Ledger,
    journal: Journal,
}

fn key(id: &str, number: u8) -> String {
    format!("{id}.{number}")
}

fn identity(request: &Request) -> Result<String, Error> {
    serde_json::to_string(request).map_err(|_| Error::Corrupt)
}

impl Locked<'_> {
    fn save(&self) -> Result<(), Error> {
        let temp = self.path.join("dispatch.tmp");
        let mut file = File::create(&temp)?;
        file.write_all(&serde_json::to_vec(&self.journal).map_err(|_| Error::Corrupt)?)?;
        file.sync_all()?;
        fs::rename(temp, self.path.join("dispatch.json"))?;
        self.directory.sync_all()?;
        Ok(())
    }

    fn recover(&mut self) -> Result<(), Error> {
        match self.journal.pending.take() {
            None => return Ok(()),
            Some(Pending::Release(key)) => {
                self.ledger.release(&key)?;
            }
            Some(Pending::Choose { id, number, at }) => {
                let record = self.journal.records.get_mut(&id).ok_or(Error::Corrupt)?;
                let history = self
                    .ledger
                    .history(&key(&id, number), &identity(&record.request)?)?;
                let attempt = if let Some(history) = history {
                    let evidence = history.evidence.ok_or(Error::Corrupt)?;
                    let saved: Attempt =
                        serde_json::from_str(&evidence).map_err(|_| Error::Corrupt)?;
                    let decision = saved.decision.as_ref().ok_or(Error::Corrupt)?;
                    if saved.number != number
                        || decision.expires_at != history.expires_at
                        || decision.offer.capacity.key() != history.choice.bucket_id
                        || decision.offer.target.model != history.choice.candidate_id
                    {
                        return Err(Error::Corrupt);
                    }
                    saved
                } else {
                    Attempt {
                        skipped: vec![Block::Interrupted],
                        ..Attempt::new(number, at)
                    }
                };
                record.attempts.push(attempt);
            }
        }
        self.save()
    }
}

impl Attempt {
    fn new(number: u8, decided_at: SystemTime) -> Self {
        Self {
            number,
            decided_at,
            skipped: vec![],
            decision: None,
            started_at: None,
            resolved_at: None,
        }
    }

    fn retryable(&self) -> bool {
        self.decision
            .as_ref()
            .is_none_or(|d| d.observation == Some(Event::ConfirmedNoStart))
    }
}

impl Record {
    pub(crate) fn unresolved(&self) -> Option<&Decision> {
        self.attempts
            .last()
            .filter(|a| a.resolved_at.is_none())?
            .decision
            .as_ref()
    }
}

fn seconds(at: SystemTime) -> Result<u64, Error> {
    Ok(at
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::InvalidInput)?
        .as_secs())
}

fn merge_observation<T: Clone + Eq>(value: &mut Option<T>, prior: &Option<T>) -> Result<(), Error> {
    if value.is_none() {
        value.clone_from(prior);
    } else if prior.is_some() && value != prior {
        return Err(Error::Conflict);
    }
    Ok(())
}

impl Store {
    /// All participating dispatchers must share this private local directory.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, Error> {
        fs::create_dir_all(&root)?;
        Ok(Self(fs::canonicalize(root)?))
    }

    fn lock(&self) -> Result<Locked<'_>, Error> {
        let directory = File::open(&self.0)?;
        directory.lock()?;
        let path = self.0.join("reservations");
        let journal: Journal = match fs::read(self.0.join("dispatch.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| Error::Corrupt)?,
            Err(e)
                if e.kind() == io::ErrorKind::NotFound && !path.join("ledger").try_exists()? =>
            {
                Journal::default()
            }
            Err(e) => return Err(e.into()),
        };
        if !path.join("ledger").try_exists()?
            && journal
                .records
                .values()
                .any(|r| r.attempts.iter().any(|a| a.decision.is_some()))
        {
            return Err(Error::Corrupt);
        }
        let mut locked = Locked {
            directory,
            path: &self.0,
            ledger: Ledger::open(path)?,
            journal,
        };
        locked.recover()?;
        Ok(locked)
    }

    /// Start with number 1. Replay the same number on lost replies.
    /// Advance only after a deferral or a confirmed no-start.
    pub fn admit(
        &self,
        request: &Request,
        number: u8,
        offers: &[Offer],
    ) -> Result<Admission, Error> {
        validate(request, offers)?;
        if number == 0 {
            return Err(Error::InvalidInput);
        }
        if number > MAX_ATTEMPTS {
            return Err(Error::RetryLimit);
        }
        let mut locked = self.lock()?;
        let journal = &mut locked.journal;
        let id = &request.id;
        let record = journal.records.entry(id.clone()).or_insert_with(|| Record {
            request: request.clone(),
            attempts: vec![],
        });
        if record.request != *request {
            return Err(Error::Conflict);
        }
        let at = SystemTime::now();
        for offer in offers {
            journal.observations.observe(&offer.capacity, seconds(at)?);
        }
        if let Some(prior) = record.attempts.get(usize::from(number - 1)).cloned() {
            locked.save()?;
            return Ok(Admission::Existing(prior));
        }
        if record.attempts.len() != usize::from(number - 1)
            || record.attempts.last().is_some_and(|a| !a.retryable())
        {
            return Err(Error::Conflict);
        }
        journal.pending = Some(Pending::Choose {
            id: id.clone(),
            number,
            at,
        });
        locked.save()?;
        let mut attempt = Attempt::new(number, at);
        let journal = &mut locked.journal;
        let result = locked.ledger.choose_with_evidence(
            &key(id, number),
            &identity(request)?,
            request.ttl_seconds,
            |now, counts| {
                journal.observations.choose(
                    request,
                    offers,
                    &mut attempt,
                    &journal.records,
                    now,
                    counts,
                )
            },
        )?;
        let created = match result {
            Some((_, Reservation::Created(_))) => true,
            Some((_, Reservation::Existing(_))) => {
                locked.recover()?;
                let prior = locked.journal.records[id]
                    .attempts
                    .last()
                    .ok_or(Error::Corrupt)?;
                return Ok(Admission::Existing(prior.clone()));
            }
            None => false,
        };
        journal
            .records
            .get_mut(id)
            .ok_or(Error::Corrupt)?
            .attempts
            .push(attempt.clone());
        journal.pending = None;
        locked.save()?;
        if created {
            let decision = attempt.decision.as_ref().ok_or(Error::Corrupt)?;
            let now = SystemTime::now();
            if now >= decision.expires_at
                || decision.offer.capacity.check_time(seconds(now)?).is_err()
            {
                return Ok(Admission::Existing(attempt));
            }
            Ok(Admission::Created(attempt))
        } else {
            Ok(Admission::Deferred(attempt))
        }
    }

    /// Publish observations even if the ranker excluded every model in a pool.
    pub fn observe(&self, capacity: &Capacity) -> Result<(), Error> {
        if !capacity.valid() {
            return Err(Error::InvalidInput);
        }
        let mut locked = self.lock()?;
        let now = seconds(SystemTime::now())?;
        if capacity.observed_at > now || capacity.windows.iter().any(|w| w.observed_at > now) {
            return Err(Error::InvalidInput);
        }
        locked.journal.observations.observe(capacity, now);
        locked.save()
    }

    /// Find every uncertain or running assignment after a restart.
    pub fn unresolved(&self) -> Result<Vec<Record>, Error> {
        Ok(self
            .lock()?
            .journal
            .records
            .into_values()
            .filter(|r| r.unresolved().is_some())
            .collect())
    }

    /// Recover any interrupted write and read history without launch authority.
    pub fn inspect(&self, id: &str) -> Result<Option<Record>, Error> {
        if !valid_id(id) {
            return Err(Error::InvalidInput);
        }
        Ok(self.lock()?.journal.records.remove(id))
    }

    /// A terminal report certifies that work stopped or can never start.
    pub fn reconcile(&self, id: &str, number: u8, mut event: Event) -> Result<Attempt, Error> {
        if !valid_id(id) || number == 0 {
            return Err(Error::InvalidInput);
        }
        let mut locked = self.lock()?;
        let records = &mut locked.journal.records;
        let mut attempt = records
            .get(id)
            .and_then(|r| r.attempts.get(usize::from(number - 1)))
            .cloned()
            .ok_or(Error::Unknown)?;
        let decision = attempt.decision.as_mut().ok_or(Error::Conflict)?;
        if let Some(prior) = &decision.observation {
            if let (
                Event::Started(first) | Event::Stopped { actual: first, .. },
                Event::Stopped { actual, .. },
            ) = (prior, &mut event)
            {
                if first.run_id != actual.run_id {
                    return Err(Error::Conflict);
                }
                merge_observation(&mut actual.provider, &first.provider)?;
                merge_observation(&mut actual.model, &first.model)?;
                merge_observation(&mut actual.effort, &first.effort)?;
            }
            if prior == &event {
                return Ok(attempt);
            }
            if !matches!((prior, &event), (Event::Started(_), Event::Stopped { .. })) {
                return Err(Error::Conflict);
            }
        }
        let now = SystemTime::now();
        if let Event::Started(actual) | Event::Stopped { actual, .. } = &event {
            if !actual.valid() {
                return Err(Error::InvalidInput);
            }
            if records
                .iter()
                .filter(|(other, _)| other.as_str() != id)
                .flat_map(|(_, r)| &r.attempts)
                .filter_map(|a| a.decision.as_ref()?.observation.as_ref())
                .any(|e| {
                    matches!(e, Event::Started(a) | Event::Stopped{ actual: a, .. }
                    if a.run_id == actual.run_id)
                })
            {
                return Err(Error::Conflict);
            }
            decision.mismatches = decision.offer.target.mismatches(actual);
        }
        if matches!(event, Event::Started(_)) {
            attempt.started_at = Some(now);
        } else {
            attempt.resolved_at = Some(now);
            locked.journal.pending = Some(Pending::Release(key(id, number)));
        }
        if matches!(event, Event::Stopped { .. }) {
            locked
                .journal
                .observations
                .stopped(&decision.offer.capacity, seconds(now)?);
        }
        decision.observation = Some(event);
        let record = records.get_mut(id).ok_or(Error::Unknown)?;
        record.attempts[usize::from(number - 1)] = attempt.clone();
        locked.save()?;
        locked.recover()?;
        Ok(attempt)
    }
}
