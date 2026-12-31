use super::*;
use crate::rotation::SignOut;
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
    distinct(values) && values.iter().all(|s| token(s, 64))
}

fn distinct(values: &[String]) -> bool {
    values.len() <= 16 && values.iter().collect::<BTreeSet<_>>().len() == values.len()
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

const CLAUDE_FAMILIES: [&str; 4] = ["opus", "sonnet", "haiku", "fable"];

fn window_family(name: &str) -> Option<&str> {
    let family = name.rsplit('.').next()?.strip_prefix("seven_day_")?;
    CLAUDE_FAMILIES.contains(&family).then_some(family)
}

fn applies(family: Option<&str>, name: &str) -> bool {
    family.is_none_or(|f| window_family(name).is_none_or(|w| w == f))
}

impl Capacity {
    fn rotation_family(&self) -> Option<&str> {
        (self.pool == Pool::Claude)
            .then_some(self.source_id.as_str())?
            .strip_prefix("rotation.claude.")
    }

    fn family(&self) -> Option<&str> {
        if self.pool != Pool::Claude {
            return None;
        }
        self.rotation_family()
            .or_else(|| {
                self.required_windows
                    .iter()
                    .find_map(|name| window_family(name))
            })
            .or_else(|| self.windows.iter().find_map(|w| window_family(&w.name)))
    }

    fn applies(&self, name: &str) -> bool {
        applies(self.family(), name) && !self.excludes_slot(name)
    }

    pub(crate) fn valid(&self) -> bool {
        let mut names = BTreeSet::new();
        valid_id(&self.source_id)
            && self
                .rotation_family()
                .is_none_or(|f| CLAUDE_FAMILIES.contains(&f))
            && distinct(&self.required_windows)
            && self.valid_sign_outs()
            && self
                .required_windows
                .iter()
                .all(|s| token(s, 64) || SignOut::parse(s).is_some())
            && self.required_windows.iter().all(|name| self.applies(name))
            && self.windows.len() <= 16
            && self.windows.iter().all(|w| {
                token(&w.name, 64)
                    && names.insert(&w.name)
                    && self.applies(&w.name)
                    && w.usage.valid()
                    && w.observed_at < w.reset_at
            })
    }

    pub(crate) fn check_time(&self, now: u64) -> Result<(), Block> {
        let fresh = |at| {
            let age = now.checked_sub(at).ok_or(Block::Future)?;
            if age > self.max_age_seconds {
                return Err(Block::Stale);
            }
            Ok(())
        };
        fresh(self.observed_at)?;
        if self.future_sign_out(now) {
            return Err(Block::Future);
        }
        if let Some(at) = self.oldest_sign_out() {
            fresh(at)?;
        }
        for w in &self.windows {
            fresh(w.observed_at)?;
            if w.reset_at <= now {
                return Err(Block::Reset);
            }
        }
        Ok(())
    }

    pub(crate) fn key(&self) -> String {
        let source = if self.rotation_family().is_some() {
            "rotation.claude"
        } else {
            &self.source_id
        };
        format!("{}.{}", self.pool.key(), source)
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

    fn check(self, held: u64) -> Result<(), Block> {
        match self {
            Self::Percent { used_bps: 10_000 } => Err(Block::Exhausted),
            Self::Percent { .. } => Ok(()),
            Self::Metered {
                limit,
                used,
                reserved,
                units_per_assignment,
            } => {
                let free = limit.saturating_sub(used).saturating_sub(reserved);
                if free < units_per_assignment {
                    Err(Block::Exhausted)
                } else if free - units_per_assignment < held {
                    Err(Block::Full)
                } else {
                    Ok(())
                }
            }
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
            || pools
                .insert((c.key(), c.family()), c)
                .is_some_and(|prior| prior != c)
        {
            return Err(Error::InvalidInput);
        }
    }
    Ok(())
}

#[derive(Default)]
struct AccountUsage<'a> {
    active: Vec<&'a Capacity>,
    stops: Vec<(&'a Capacity, u64)>,
    uncertain_stop: Option<u64>,
}

impl AccountUsage<'_> {
    fn check_stop_freshness(&self, window: &Window) -> Result<(), Block> {
        if self
            .uncertain_stop
            .is_some_and(|at| window.observed_at <= at)
            || self
                .stops
                .iter()
                .any(|(scope, at)| window.observed_at <= *at && scope.applies(&window.name))
        {
            return Err(Block::Stale);
        }
        Ok(())
    }

    fn held_units(&self, window: &Window) -> Result<u64, Block> {
        let mut held = 0_u64;
        for capacity in &self.active {
            if !capacity.applies(&window.name) {
                continue;
            }
            let original = capacity.windows.iter().find(|w| w.name == window.name);
            let Some(WindowUsage::Metered {
                units_per_assignment,
                ..
            }) = original.map(|w| w.usage)
            else {
                return Err(Block::Full);
            };
            held = held.saturating_add(units_per_assignment);
        }
        Ok(held)
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Account {
    observed_at: u64,
    ceiling: u64,
    max_age_seconds: u64,
    unavailable: BTreeSet<String>,
    required: BTreeSet<String>,
    windows: BTreeMap<String, Window>,
    #[serde(default, rename = "stopped", skip_serializing)]
    _legacy_window_stops: BTreeMap<String, u64>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Observations {
    latest: BTreeMap<String, Account>,
}

impl Observations {
    pub(crate) fn observe(&mut self, c: &Capacity, now: u64) {
        if c.observed_at > now || c.future_sign_out(now) {
            return;
        }
        let prior = self.latest.entry(c.key()).or_insert_with(|| Account {
            ceiling: c.ceiling,
            max_age_seconds: c.max_age_seconds,
            ..Account::default()
        });
        if c.observed_at > prior.observed_at {
            prior.observed_at = c.observed_at;
            prior.ceiling = c.ceiling;
            prior.max_age_seconds = c.max_age_seconds;
            prior.unavailable.clear();
        }
        let current = c.observed_at == prior.observed_at;
        if current {
            prior.ceiling = prior.ceiling.min(c.ceiling);
            prior.max_age_seconds = prior.max_age_seconds.min(c.max_age_seconds);
            if !c.available {
                prior
                    .unavailable
                    .insert(c.family().unwrap_or_default().into());
            }
            c.remember_requirements(&mut prior.required, &prior.windows, now);
        }
        for w in c.windows.iter().filter(|w| w.observed_at <= now) {
            let Some(old) = prior.windows.get_mut(&w.name) else {
                if current {
                    prior.windows.insert(w.name.clone(), w.clone());
                }
                continue;
            };
            if w.observed_at < old.observed_at {
                continue;
            }
            if w.observed_at >= old.reset_at {
                *old = w.clone();
            } else if old.reset_at > now {
                let newer = w.observed_at > old.observed_at;
                old.usage.merge(w.usage, newer);
                if newer {
                    old.observed_at = w.observed_at;
                    old.reset_at = old.reset_at.max(w.reset_at);
                }
            }
        }
    }

    fn check(&self, c: &Capacity, now: u64, usage: &AccountUsage) -> Result<(), Block> {
        c.check_time(now)?;
        if c.required_windows
            .iter()
            .all(|s| SignOut::parse(s).is_some())
            || c.required_windows.iter().any(|name| {
                SignOut::parse(name).is_none() && !c.windows.iter().any(|w| &w.name == name)
            })
        {
            return Err(Block::MissingWindow);
        }
        let prior = self.latest.get(&c.key()).ok_or(Block::Future)?;
        if prior.observed_at != c.observed_at
            || !c.sign_outs_current(&prior.required, &prior.windows)
            || prior.ceiling != c.ceiling
            || prior.max_age_seconds != c.max_age_seconds
            || (c.available
                && (prior.unavailable.contains("")
                    || prior.unavailable.contains(c.family().unwrap_or_default())))
            || prior
                .required
                .iter()
                .any(|name| match SignOut::parse(name) {
                    Some(out) => !out.satisfied(c),
                    None => c.applies(name) && !c.required_windows.contains(name),
                })
            || prior
                .windows
                .values()
                .any(|w| c.applies(&w.name) && !c.windows.contains(w))
            || c.windows
                .iter()
                .any(|w| !prior.windows.contains_key(&w.name))
        {
            return Err(Block::Rollback);
        }
        if !c.available {
            return Err(Block::Unavailable);
        }
        for w in &c.windows {
            usage.check_stop_freshness(w)?;
            let held = match w.usage {
                WindowUsage::Metered { .. } => usage.held_units(w)?,
                WindowUsage::Percent { .. } => 0,
            };
            w.usage.check(held)?;
        }
        Ok(())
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
        let mut usage = BTreeMap::new();
        let mut uncertain_stops = BTreeMap::<Option<Provider>, u64>::new();
        for record in records.values() {
            let Some(previous) = record.attempts.last() else {
                continue;
            };
            let Some(decision) = &previous.decision else {
                continue;
            };
            let capacity = &decision.offer.capacity;
            let account = usage
                .entry(capacity.key())
                .or_insert_with(AccountUsage::default);
            match &decision.observation {
                Some(Event::ConfirmedNoStart) => {}
                Some(Event::Stopped { actual, .. }) => {
                    let at = previous
                        .resolved_at
                        .ok_or(reservations::Error::Corrupt)?
                        .duration_since(UNIX_EPOCH)
                        .map_err(|_| reservations::Error::Corrupt)?
                        .as_secs();
                    account.stops.push((capacity, at));
                    let target = &decision.offer.target;
                    if actual.provider != Some(target.provider)
                        || actual.model.as_ref() != Some(&target.model)
                    {
                        let last = uncertain_stops.entry(actual.provider).or_default();
                        *last = (*last).max(at);
                    }
                }
                None | Some(Event::Started(_)) => {
                    if !decision.mismatches.is_empty() {
                        attempt.skipped.push(Block::ReconcileMismatch);
                        return Ok(None);
                    }
                    account.active.push(capacity);
                }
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
            if request
                .pin
                .as_ref()
                .is_some_and(|p| !p.matches(&offer.target))
            {
                attempt.skipped.push(Block::Pin);
                continue;
            }
            let account = usage.entry(pool.clone()).or_default();
            for (provider, &at) in &uncertain_stops {
                if provider.is_none_or(|p| p == offer.target.provider) {
                    account.uncertain_stop = account.uncertain_stop.max(Some(at));
                }
            }
            if let Err(block) = self.check(c, seconds, account) {
                attempt.skipped.push(block);
                continue;
            }
            let ceiling = c.ceiling;
            if live.max(account.active.len() as u64) >= ceiling {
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
