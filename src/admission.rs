//! Offline capacity for one ledger with two independent model pools.
//!
//! Supply the latest authoritative observations on every call. Window
//! reserves must exclude this ledger's leases. All writers must use the
//! same model mapping, ledger directory and quota source. A projected
//! snapshot is advisory. Start work only after admission returns Created.

use crate::contract::{Effort, Evidence, Outcome, Snapshot};
use crate::selection::select;
use capacity::{Bucket, Capacity, Status, normalize};
use reservations::{Choice, Error, Ledger, Reservation, ReservedCount};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, PartialEq, Eq)]
pub struct Admission {
    pub id: String,
    pub model: String,
    pub effort: Effort,
    pub bucket: Bucket,
    pub reservation: Reservation,
}

pub struct Quotas<'a> {
    pub statuses: &'a [Status<'a>],
    pub gemini_windows: &'a [&'a str],
    pub third_party_windows: &'a [&'a str],
    pub max_age_seconds: u64,
}

pub fn ledger_id(bucket: Bucket) -> &'static str {
    match bucket {
        Bucket::Gemini => "gemini",
        Bucket::ThirdParty => "third-party",
    }
}

fn seconds(now: SystemTime) -> Result<u64, Error> {
    now.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| Error::InvalidInput)
}

impl Quotas<'_> {
    fn capacity(&self, bucket: Bucket, now: u64) -> Result<Capacity, capacity::Error> {
        let required = match bucket {
            Bucket::Gemini => self.gemini_windows,
            Bucket::ThirdParty => self.third_party_windows,
        };
        normalize(bucket, self.statuses, required, now, self.max_age_seconds)
    }

    /// Apply current capacity to a validated assignment template before
    /// v1 selection. Omit unknown and overcommitted models. If this removes
    /// an explicit choice, fail closed instead of silently unpinning it.
    /// The caller supplies current task evidence and the model-to-pool map.
    pub fn project(
        &self,
        ledger: &Ledger,
        template: Snapshot,
        bucket_for_model: impl Fn(&str) -> Option<Bucket>,
    ) -> Result<Snapshot, Error> {
        let counts = ledger.snapshot()?;
        let now = seconds(SystemTime::now())?;
        self.project_at(template, bucket_for_model, &counts, now)
    }

    fn project_at(
        &self,
        mut template: Snapshot,
        bucket_for_model: impl Fn(&str) -> Option<Bucket>,
        counts: &[ReservedCount],
        now: u64,
    ) -> Result<Snapshot, Error> {
        let view = |bucket| {
            let mut capacity = self.capacity(bucket, now).ok()?;
            let active = counts
                .iter()
                .find(|row| row.bucket_id == ledger_id(bucket))
                .map_or(0, |row| row.reserved_capacity);
            // Compare before adding so even an overcommit beyond u64::MAX
            // stays local to this pool and cannot wrap into free capacity.
            if active > capacity.remaining_capacity - capacity.reserved_capacity {
                return None;
            }
            capacity.reserved_capacity += active;
            Some(capacity)
        };
        let gemini = view(Bucket::Gemini);
        let third_party = view(Bucket::ThirdParty);
        template.candidates.retain(|_, candidate| {
            let capacity = match bucket_for_model(&candidate.model) {
                Some(Bucket::Gemini) => gemini,
                Some(Bucket::ThirdParty) => third_party,
                None => None,
            };
            let Some(capacity) = capacity else {
                return false;
            };
            candidate.available = capacity.available;
            candidate.remaining_capacity = capacity.remaining_capacity;
            candidate.reserved_capacity = capacity.reserved_capacity;
            true
        });
        if template
            .explicit_selection
            .as_ref()
            .is_some_and(|id| !template.candidates.contains_key(id))
        {
            return Err(Error::InvalidInput);
        }
        Ok(template)
    }

    /// Return None on deferral. Only Created authorizes a new start.
    /// Retry with the identical snapshot bytes, mapping and TTL. Quota
    /// observations can change without altering a committed assignment.
    pub fn choose_and_reserve(
        &self,
        ledger: &Ledger,
        assignment: &str,
        input: &str,
        bucket_for_model: impl Fn(&str) -> Option<Bucket>,
        ttl_seconds: u64,
    ) -> Result<Option<Admission>, Error> {
        let template = Snapshot::parse(input).map_err(|_| Error::InvalidInput)?;
        let mut pools = BTreeMap::new();
        for candidate in template.candidates.values() {
            pools
                .entry(candidate.model.as_str())
                .or_insert_with(|| bucket_for_model(&candidate.model));
        }
        // Sorted distinct models are fixed by the input. The prefix records
        // their resolved mappings without invoking caller code under lock.
        let mut request = format!("v1 {ttl_seconds}");
        for pool in pools.values() {
            request.push(' ');
            request.push_str(pool.map_or("unknown", ledger_id));
        }
        request.push('\n');
        request.push_str(input);

        let result = ledger.choose_with(assignment, &request, ttl_seconds, |now, counts| {
            let now = seconds(now)?;
            let elapsed = now
                .checked_sub(template.timestamp)
                .filter(|age| *age <= self.max_age_seconds)
                .ok_or(Error::InvalidInput)?;
            let mut projected =
                self.project_at(template.clone(), |model| pools[model], counts, now)?;
            projected.timestamp = now;
            for candidate in projected.candidates.values_mut() {
                if let Evidence::Observed { age_seconds, .. } = &mut candidate.evidence {
                    // Parsed ages are at most the original timestamp.
                    *age_seconds += elapsed;
                }
            }
            let Outcome::Selected { id, model, .. } = select(&projected).outcome else {
                return Ok(None);
            };
            let bucket = pools[model.as_str()].ok_or(Error::InvalidInput)?;
            let capacity = self
                .capacity(bucket, now)
                .map_err(|_| Error::InvalidInput)?;
            Ok(Some(Choice {
                bucket_id: ledger_id(bucket).into(),
                candidate_id: id,
                ceiling: capacity.remaining_capacity - capacity.reserved_capacity,
            }))
        })?;
        let Some((choice, reservation)) = result else {
            return Ok(None);
        };
        let candidate = template
            .candidates
            .get(&choice.candidate_id)
            .ok_or(Error::Corrupt)?;
        let bucket = pools[candidate.model.as_str()]
            .filter(|&pool| ledger_id(pool) == choice.bucket_id)
            .ok_or(Error::Corrupt)?;
        Ok(Some(Admission {
            id: choice.candidate_id,
            model: candidate.model.clone(),
            effort: candidate.effort,
            bucket,
            reservation,
        }))
    }

    /// Admit an already selected assignment. The ledger compares live
    /// leases against the ceiling after external holds, once under lock.
    pub fn admit(
        &self,
        ledger: &Ledger,
        assignment: &str,
        bucket: Bucket,
        ttl_seconds: u64,
    ) -> Result<Reservation, Error> {
        let limit = |now| {
            let capacity = self
                .capacity(bucket, seconds(now)?)
                .map_err(|_| Error::InvalidInput)?;
            if !capacity.available {
                return Err(Error::InvalidInput);
            }
            Ok(capacity.remaining_capacity - capacity.reserved_capacity)
        };
        ledger.reserve_with(assignment, [(ledger_id(bucket), limit)], ttl_seconds)
    }
}
