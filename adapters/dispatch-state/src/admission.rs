use super::*;
use reservations::{Choice, ReservedCount};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, UNIX_EPOCH};

pub(crate) fn valid_id(s: &str) -> bool {
    token(s, 255) && !matches!(s, "." | "..")
}

fn token(s: &str, max: usize) -> bool {
    (1..=max).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
}

fn codes(values: &[String]) -> bool {
    values.len() <= 16
        && values.iter().all(|s| token(s, 64))
        && values.iter().collect::<BTreeSet<_>>().len() == values.len()
}

impl Pin {
    fn valid(&self) -> bool {
        (self.provider.is_some() || self.model.is_some() || self.effort.is_some())
            && self.model.as_ref().is_none_or(|m| token(m, 128))
            && self.effort.as_ref().is_none_or(|e| token(e, 32))
    }

    fn matches(&self, target: &Target) -> bool {
        self.provider.is_none_or(|p| p == target.provider)
            && self.model.as_ref().is_none_or(|m| m == &target.model)
            && self.effort.as_ref().is_none_or(|e| e == &target.effort)
    }
}

impl Target {
    pub(crate) fn valid(&self) -> bool {
        token(&self.model, 128) && token(&self.effort, 32)
    }

    pub(crate) fn mismatches(&self, actual: &Actual) -> Vec<Mismatch> {
        [
            (
                actual.provider.is_some_and(|p| p != self.provider),
                Mismatch::Provider,
            ),
            (
                actual.model.as_ref().is_some_and(|m| m != &self.model),
                Mismatch::Model,
            ),
            (
                actual.effort.as_ref().is_some_and(|e| e != &self.effort),
                Mismatch::Effort,
            ),
        ]
        .into_iter()
        .filter_map(|(differs, field)| differs.then_some(field))
        .collect()
    }
}

impl Actual {
    pub(crate) fn valid(&self) -> bool {
        valid_id(&self.run_id)
            && self.model.as_ref().is_none_or(|m| token(m, 128))
            && self.effort.as_ref().is_none_or(|e| token(e, 32))
    }
}

impl Pool {
    fn provider(self) -> Provider {
        match self {
            Self::Codex => Provider::Codex,
            Self::Claude => Provider::Claude,
            Self::AntigravityGemini | Self::AntigravityThirdParty => Provider::Antigravity,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::AntigravityGemini => "antigravity-gemini",
            Self::AntigravityThirdParty => "antigravity-third-party",
        }
    }
}

impl Capacity {
    pub(crate) fn valid(&self) -> bool {
        let mut names = BTreeSet::new();
        valid_id(&self.source_id)
            && codes(&self.required_windows)
            && self.windows.len() <= 16
            && self.windows.iter().all(|w| {
                token(&w.name, 64)
                    && names.insert(&w.name)
                    && w.usage.valid()
                    && w.observed_at < w.reset_at
            })
    }

    pub(crate) fn key(&self) -> String {
        format!("{}.{}", self.pool.key(), self.source_id)
    }
}

impl WindowUsage {
    fn valid(self) -> bool {
        match self {
            Self::Percent { used_bps } => used_bps <= 10_000,
            Self::Metered {
                units_per_assignment,
                ..
            } => units_per_assignment > 0,
        }
    }

    fn slots(self) -> u64 {
        match self {
            Self::Percent { used_bps: 10_000 } => 0,
            Self::Percent { .. } => u64::MAX,
            Self::Metered {
                limit,
                used,
                reserved,
                units_per_assignment,
            } => limit.saturating_sub(used).saturating_sub(reserved) / units_per_assignment,
        }
    }

    fn merge(&mut self, next: Self, newer: bool) {
        use WindowUsage::*;
        match (self, next) {
            (Percent { used_bps }, Percent { used_bps: value }) => {
                *used_bps = (*used_bps).max(value)
            }
            (
                Metered {
                    limit,
                    used,
                    reserved,
                    units_per_assignment,
                },
                Metered {
                    limit: cap,
                    used: spent,
                    reserved: held,
                    units_per_assignment: cost,
                },
            ) => {
                *limit = if newer { cap } else { (*limit).min(cap) };
                *used = (*used).max(spent);
                *reserved = if newer { held } else { (*reserved).max(held) };
                *units_per_assignment = if newer {
                    cost
                } else {
                    (*units_per_assignment).max(cost)
                };
            }
            (prior, _) => *prior = Percent { used_bps: 10_000 },
        }
    }
}

pub(crate) fn validate(request: &Request, offers: &[Offer]) -> Result<(), Error> {
    if !valid_id(&request.id)
        || !token(&request.task_class, 64)
        || !codes(&request.required_capabilities)
        || request.session_id.as_ref().is_some_and(|s| !valid_id(s))
        || request.pin.as_ref().is_some_and(|p| !p.valid())
        || !(1..=reservations::MAX_LEASE_SECONDS).contains(&request.ttl_seconds)
        || offers.len() > 64
    {
        return Err(Error::InvalidInput);
    }
    let mut pools = BTreeMap::new();
    for offer in offers {
        let c = &offer.capacity;
        if !c.valid()
            || !offer.target.valid()
            || offer.target.provider != c.pool.provider()
            || !token(&offer.policy_version, 64)
            || !token(&offer.evidence_version, 64)
            || offer.reasons.is_empty()
            || !codes(&offer.reasons)
            || pools.insert(c.key(), c).is_some_and(|prior| prior != c)
        {
            return Err(Error::InvalidInput);
        }
    }
    Ok(())
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Observations {
    latest: BTreeMap<String, Capacity>,
    refresh_after: BTreeMap<String, u64>,
}

impl Observations {
    pub(crate) fn stopped(&mut self, capacity: &Capacity, at: u64) {
        self.refresh_after
            .entry(capacity.key())
            .and_modify(|previous| *previous = (*previous).max(at))
            .or_insert(at);
    }

    pub(crate) fn observe(&mut self, c: &Capacity, now: u64) {
        if c.observed_at > now {
            return;
        }
        let prior = self.latest.entry(c.key()).or_insert_with(|| Capacity {
            windows: vec![],
            ..c.clone()
        });
        if c.observed_at > prior.observed_at {
            prior.observed_at = c.observed_at;
            prior.ceiling = c.ceiling;
            prior.available = c.available;
            prior.max_age_seconds = c.max_age_seconds;
        } else if c.observed_at == prior.observed_at {
            prior.ceiling = prior.ceiling.min(c.ceiling);
            prior.available &= c.available;
            prior.max_age_seconds = prior.max_age_seconds.min(c.max_age_seconds);
        }
        for name in &c.required_windows {
            if !prior.required_windows.contains(name) {
                prior.required_windows.push(name.clone());
            }
        }
        for w in c.windows.iter().filter(|w| w.observed_at <= now) {
            let Some(old) = prior.windows.iter_mut().find(|old| old.name == w.name) else {
                prior.windows.push(w.clone());
                continue;
            };
            if w.observed_at < old.observed_at {
                continue;
            }
            if w.observed_at >= old.reset_at {
                *old = w.clone();
            } else {
                old.usage.merge(w.usage, w.observed_at > old.observed_at);
                old.observed_at = w.observed_at;
                old.reset_at = old.reset_at.max(w.reset_at);
            }
        }
    }

    fn check(&self, c: &Capacity, now: u64) -> Result<u64, Block> {
        let fresh = |at| {
            let age = now.checked_sub(at).ok_or(Block::Future)?;
            if age > c.max_age_seconds {
                return Err(Block::Stale);
            }
            Ok(())
        };
        fresh(c.observed_at)?;
        if c.required_windows.is_empty()
            || c.required_windows
                .iter()
                .any(|name| !c.windows.iter().any(|w| &w.name == name))
        {
            return Err(Block::MissingWindow);
        }
        let stopped = self.refresh_after.get(&c.key());
        for w in &c.windows {
            fresh(w.observed_at)?;
            if matches!(w.usage, WindowUsage::Metered { .. })
                && stopped.is_some_and(|at| w.observed_at <= *at)
            {
                return Err(Block::Stale);
            }
            if w.reset_at <= now {
                return Err(Block::Reset);
            }
        }
        let prior = self.latest.get(&c.key()).ok_or(Block::Future)?;
        if prior.observed_at != c.observed_at
            || prior.ceiling != c.ceiling
            || prior.available != c.available
            || prior.max_age_seconds != c.max_age_seconds
            || prior
                .required_windows
                .iter()
                .any(|name| !c.required_windows.contains(name))
            || prior.windows.len() != c.windows.len()
            || prior.windows.iter().any(|w| !c.windows.contains(w))
        {
            return Err(Block::Rollback);
        }
        if !c.available {
            return Err(Block::Unavailable);
        }
        let slots = c
            .windows
            .iter()
            .map(|w| w.usage.slots())
            .min()
            .ok_or(Block::MissingWindow)?;
        if slots == 0 {
            return Err(Block::Exhausted);
        }
        Ok(slots.min(c.ceiling))
    }

    pub(crate) fn choose(
        &self,
        request: &Request,
        offers: &[Offer],
        attempt: &mut Attempt,
        records: &BTreeMap<String, Record>,
        now: SystemTime,
        counts: &[ReservedCount],
    ) -> Result<Option<(Choice, Option<String>)>, reservations::Error> {
        let seconds = now
            .duration_since(UNIX_EPOCH)
            .map_err(|_| reservations::Error::InvalidInput)?
            .as_secs();
        attempt.decided_at = now;
        let mut unresolved = BTreeMap::new();
        for record in records.values() {
            if let Some(decision) = record.unresolved() {
                if !decision.mismatches.is_empty() {
                    attempt.skipped.push(Block::ReconcileMismatch);
                    return Ok(None);
                }
                *unresolved
                    .entry(decision.offer.capacity.key())
                    .or_insert(0_u64) += 1;
            }
        }
        if offers.is_empty() {
            attempt.skipped.push(Block::NoOffers);
        }
        for offer in offers {
            let c = &offer.capacity;
            let pool = c.key();
            let live = counts
                .iter()
                .find(|r| r.bucket_id == pool)
                .map_or(0, |r| r.reserved_capacity);
            let outstanding = unresolved.get(&pool).copied().unwrap_or_default();
            if request
                .pin
                .as_ref()
                .is_some_and(|p| !p.matches(&offer.target))
            {
                attempt.skipped.push(Block::Pin);
                continue;
            }
            let ceiling = match self.check(c, seconds) {
                Ok(ceiling) => ceiling,
                Err(block) => {
                    attempt.skipped.push(block);
                    continue;
                }
            };
            if live.max(outstanding) >= ceiling {
                attempt.skipped.push(Block::Full);
            } else {
                attempt.decision = Some(Decision {
                    offer: offer.clone(),
                    expires_at: now + Duration::from_secs(request.ttl_seconds),
                    observation: None,
                    mismatches: vec![],
                });
                let choice = Choice {
                    bucket_id: pool,
                    candidate_id: offer.target.model.clone(),
                    ceiling,
                };
                let evidence =
                    serde_json::to_string(attempt).map_err(|_| reservations::Error::Corrupt)?;
                return Ok(Some((choice, Some(evidence))));
            }
        }
        Ok(None)
    }
}
