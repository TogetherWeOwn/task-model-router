use crate::{Authority, Error, Inventory};
use dispatch_state::{Capacity, Pool, Provider, Record, Window, WindowUsage};
use harness_usage::{
    self as usage, AssessmentState, ModelFamily, Snapshot, WindowScope, WindowState,
};
use router_ranking as rank;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct Projection {
    pub capacity: Capacity,
    pub ranked: rank::Pool,
    pub issue: Option<Issue>,
}

#[derive(Clone, Copy, Debug, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Issue {
    RosterChanged,
    AccountUnavailable,
    MissingWindow,
    UnusableWindow,
    Exhausted,
    WindowLimit,
}

pub(crate) fn provider(pool: Pool) -> Provider {
    match pool {
        Pool::Codex => Provider::Codex,
        Pool::Claude => Provider::Claude,
        Pool::AntigravityGemini | Pool::AntigravityThirdParty => Provider::Antigravity,
    }
}

fn pool_of(pool: usage::Pool) -> Pool {
    match pool {
        usage::Pool::Codex => Pool::Codex,
        usage::Pool::ClaudeCode => Pool::Claude,
        usage::Pool::AntigravityGemini => Pool::AntigravityGemini,
        usage::Pool::AntigravityThirdParty => Pool::AntigravityThirdParty,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    Fable,
    Haiku,
    Opus,
    Sonnet,
}

impl Family {
    fn model(self) -> ModelFamily {
        match self {
            Self::Fable => ModelFamily::Fable,
            Self::Haiku => ModelFamily::Haiku,
            Self::Opus => ModelFamily::Opus,
            Self::Sonnet => ModelFamily::Sonnet,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Fable => "fable",
            Self::Haiku => "haiku",
            Self::Opus => "opus",
            Self::Sonnet => "sonnet",
        }
    }
}

pub(crate) fn scope(pool: Pool, family: Option<Family>) -> Result<String, Error> {
    Ok(match (pool, family) {
        (Pool::Claude, Some(f)) => format!("claude.{}", f.name()),
        (Pool::Codex, None) => "codex".into(),
        (Pool::AntigravityGemini, None) => "gemini".into(),
        (Pool::AntigravityThirdParty, None) => "third-party".into(),
        _ => return Err(Error::InvalidInput),
    })
}

pub(crate) fn project(
    inventory: &Inventory,
    snapshot: &Snapshot,
    pending: &[Record],
    now: u64,
) -> Result<BTreeMap<String, Projection>, Error> {
    let mut result = BTreeMap::new();
    for authority in &inventory.pools {
        let pool = authority.pool;
        if authority.observed_at > now
            || authority.accounts.is_empty()
            || authority.accounts.iter().collect::<BTreeSet<_>>().len() != authority.accounts.len()
            || (pool != Pool::Claude && !authority.required_families.is_empty())
        {
            return Err(Error::InvalidInput);
        }
        let accounts: Vec<_> = snapshot
            .statuses
            .iter()
            .filter(|s| pool_of(s.pool) == pool)
            .collect();
        let roster_ok = accounts.len() == authority.accounts.len()
            && accounts.iter().all(|s| {
                s.account_id.len() == 64
                    && s.account_id
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
            && accounts
                .iter()
                .map(|s| &s.account_id[..32])
                .collect::<BTreeSet<_>>()
                .len()
                == accounts.len()
            && authority
                .accounts
                .iter()
                .all(|id| accounts.iter().any(|a| a.account_id == *id));
        // Store::unresolved includes live leases and expired, uncertain launches.
        // Count each once across all family projections in this rotation.
        let held = pending
            .iter()
            .filter(|r| {
                r.attempts
                    .last()
                    .and_then(|a| a.decision.as_ref())
                    .is_some_and(|d| d.offer.capacity.pool == pool)
            })
            .count() as u64;
        use Family::*;
        let families: &[Option<Family>] = match pool {
            Pool::Claude => &[Some(Fable), Some(Haiku), Some(Opus), Some(Sonnet)],
            _ => &[None],
        };
        for &family in families {
            let id = scope(pool, family)?;
            let mut view = Projection::new(authority, &id, held, snapshot.max_age_seconds);
            let captured = snapshot.capture_started_at_us / 1_000_000;
            if now.saturating_sub(captured) > snapshot.max_age_seconds {
                view.issue = Some(Issue::AccountUnavailable);
            } else if roster_ok {
                let mut required = authority.required_windows.clone();
                if let Some(f) = family.filter(|f| authority.required_families.contains(f)) {
                    required.push(format!("seven_day_{}", f.name()));
                }
                let required: Vec<_> = required.iter().map(String::as_str).collect();
                // harness-switch excludes signed-out slots from its Codex model pool.
                // Keep them in the identity check above, including across sign-in.
                let mut rotating = false;
                for status in &accounts {
                    if pool == Pool::Codex && status.account_state == usage::AccountState::SignedOut
                    {
                        view.add_sign_out(status, snapshot, now);
                        continue;
                    }
                    rotating = true;
                    view.add_account(status, family.map(Family::model), &required, now)?;
                }
                if !rotating {
                    view.issue = Some(Issue::AccountUnavailable);
                }
            } else {
                view.issue = Some(Issue::RosterChanged);
            }
            if view.capacity.required_windows.len() > 16 {
                view.issue = Some(Issue::WindowLimit);
                view.capacity.windows.clear();
                view.capacity.required_windows.clear();
            }
            view.capacity.available = view.issue.is_none();
            if result.insert(id, view).is_some() {
                return Err(Error::InvalidInput);
            }
        }
    }
    Ok(result)
}

impl Projection {
    fn new(a: &Authority, id: &str, held: u64, max_age_seconds: u64) -> Self {
        Self {
            issue: None,
            capacity: Capacity {
                pool: a.pool,
                source_id: format!("rotation.{id}"),
                observed_at: a.observed_at,
                max_age_seconds,
                available: false,
                ceiling: a
                    .ceiling
                    .saturating_sub(a.external_in_flight)
                    .saturating_sub(a.external_reserved),
                windows: vec![],
                required_windows: vec![],
            },
            ranked: rank::Pool {
                observed_at: a.observed_at,
                concurrent: rank::Concurrent {
                    limit: a.ceiling,
                    in_flight: a.external_in_flight,
                    reserved: a.external_reserved.saturating_add(held),
                },
                windows: BTreeMap::new(),
                required_windows: BTreeSet::new(),
            },
        }
    }

    fn add_sign_out(&mut self, status: &usage::PoolStatus, snapshot: &Snapshot, now: u64) {
        let captured = snapshot.captured_at_us;
        let cache_at = status
            .cache_as_of_us
            .filter(|&us| {
                captured
                    .checked_sub(us)
                    .is_some_and(|age| age <= snapshot.max_age_seconds.saturating_mul(1_000_000))
            })
            .map(|us| us / 1_000_000);
        let Some(cache_at) = cache_at.filter(|&at| at > 0 && now - at <= snapshot.max_age_seconds)
        else {
            self.issue = Some(Issue::AccountUnavailable);
            return;
        };
        if status.shared.state != AssessmentState::AccountUnavailable
            || status.windows.iter().any(|w| {
                // Sign-out retains legacy windows with no observation
                // date. They supply no capacity or return evidence.
                w.state == WindowState::ClockSkew
                    || (w.state == WindowState::Unverified && w.observed_at.is_some())
            })
        {
            self.issue = Some(Issue::AccountUnavailable);
            return;
        }
        // The snapshot records the capture time, not the original sign-out
        // time. Use this later boundary for every returning measurement.
        self.capacity.require_codex_sign_out(
            &status.account_id[..32],
            cache_at,
            captured / 1_000_000,
        );
    }

    fn add_account(
        &mut self,
        status: &usage::PoolStatus,
        family: Option<ModelFamily>,
        required: &[&str],
        now: u64,
    ) -> Result<(), Error> {
        let assessment = status.assess(family, required);
        use AssessmentState::*;
        let issue = match assessment.state {
            Ready => None,
            AccountUnavailable => Some(Issue::AccountUnavailable),
            MissingWindow => Some(Issue::MissingWindow),
            UnusableWindow => Some(Issue::UnusableWindow),
            Exhausted => Some(Issue::Exhausted),
        };
        if let Some(issue) = issue {
            self.issue.get_or_insert(issue);
        }
        let Some(as_of) = status.cache_as_of_us.map(|us| us / 1_000_000) else {
            self.issue = Some(Issue::AccountUnavailable);
            return Ok(());
        };
        if as_of > now || now - as_of > self.capacity.max_age_seconds {
            self.issue = Some(Issue::AccountUnavailable);
            return Ok(());
        }
        for w in &status.windows {
            if matches!(w.scope, WindowScope::Family(f) if Some(f) != family)
                || w.scope == WindowScope::Unknown
            {
                continue;
            }
            let Some(observed_at) = w.observed_no_earlier_than else {
                continue;
            };
            let used_bps = ((1.0 - w.remaining_fraction) * 10_000.0).round() as u16;
            let (cycle, deadline) = match (w.state, w.reset_at, w.duration_seconds) {
                (WindowState::Fresh, Some(reset_at), Some(duration_seconds)) => (
                    rank::WindowCycle::Active {
                        reset_at,
                        duration_seconds,
                        usage: rank::WindowUsage::Percent {
                            used_bps: used_bps.into(),
                        },
                    },
                    reset_at,
                ),
                (WindowState::FreshIdle, None, _) if used_bps == 0 => (
                    rank::WindowCycle::VerifiedIdle { used_bps: 0 },
                    observed_at
                        .saturating_add(self.capacity.max_age_seconds)
                        .saturating_add(1),
                ),
                _ => continue,
            };
            // Scope the history to the stable opaque slot, never to the model.
            let name = format!(
                "{}.{}",
                status.account_id.get(..32).ok_or(Error::InvalidInput)?,
                w.name
            );
            if !self.ranked.required_windows.insert(name.clone()) || observed_at > now {
                return Err(Error::InvalidInput);
            }
            self.ranked
                .windows
                .insert(name.clone(), rank::Window { observed_at, cycle });
            self.capacity.required_windows.push(name.clone());
            self.capacity.windows.push(Window {
                name,
                // Both the account and its window must still be fresh under the store lock.
                observed_at: observed_at.min(as_of),
                reset_at: deadline,
                usage: WindowUsage::Percent { used_bps },
            });
        }
        Ok(())
    }
}
