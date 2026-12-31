//! A sign-out is a scoped requirement on a Codex projection, never a new
//! quota source or a synthetic usage window. Keep it with the original
//! offer so recovery and meter accounting use the scope at admission.

use super::{Capacity, Pool, Window};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct SignOut<'a> {
    slot: &'a str,
    cache_at: u64,
    captured_at: u64,
}

impl<'a> SignOut<'a> {
    // The reserved prefix cannot occur in a window token. Older journal
    // readers retain the requirement and fail closed on an unknown scope.
    pub(super) fn parse(text: &'a str) -> Option<Self> {
        if text.len() > 64 {
            return None;
        }
        let mut fields = text.strip_prefix("@out/")?.split('/');
        let slot = fields.next()?;
        let timestamp = |s: &str| {
            s.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| s.parse::<u64>().ok())
                .flatten()
        };
        let cache_at = timestamp(fields.next()?)?;
        let captured_at = timestamp(fields.next()?)?;
        (fields.next().is_none()
            && slot.len() == 32
            && slot
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            && cache_at > 0
            && cache_at <= captured_at)
            .then_some(Self {
                slot,
                cache_at,
                captured_at,
            })
    }

    fn covers(self, name: &str) -> bool {
        name.split_once('.')
            .is_some_and(|(slot, _)| slot == self.slot)
    }

    fn predates(self, windows: &BTreeMap<String, Window>) -> bool {
        windows
            .values()
            .any(|w| self.covers(&w.name) && w.observed_at > self.cache_at)
    }

    pub(super) fn satisfied(self, c: &Capacity) -> bool {
        if let Some(current) = c.sign_outs().find(|out| out.slot == self.slot) {
            return current == self;
        }
        // A slot already signed out on first observation has no prior
        // windows. Require positive evidence of its return even then.
        let mut present = false;
        for w in c.windows.iter().filter(|w| self.covers(&w.name)) {
            if w.observed_at <= self.captured_at {
                return false;
            }
            present = true;
        }
        present
    }
}

impl Capacity {
    /// Attest to a freshly observed, explicitly signed-out slot. The caller
    /// must verify the entire configured roster before making this assertion.
    pub fn require_codex_sign_out(&mut self, slot: &str, cache_at: u64, captured_at: u64) {
        self.required_windows
            .push(format!("@out/{slot}/{cache_at}/{captured_at}"));
    }

    fn sign_outs(&self) -> impl Iterator<Item = SignOut<'_>> {
        self.required_windows
            .iter()
            .filter_map(|s| SignOut::parse(s))
    }

    pub(super) fn excludes_slot(&self, name: &str) -> bool {
        self.pool == Pool::Codex
            && self.source_id == "rotation.codex"
            && self.sign_outs().any(|out| out.covers(name))
    }

    pub(super) fn valid_sign_outs(&self) -> bool {
        let mut seen = BTreeSet::new();
        self.sign_outs().all(|out| {
            self.pool == Pool::Codex && self.source_id == "rotation.codex" && seen.insert(out.slot)
        })
    }

    /// The account status can expire sooner than its projection.
    pub fn oldest_sign_out(&self) -> Option<u64> {
        self.sign_outs().map(|out| out.cache_at).min()
    }

    pub(super) fn future_sign_out(&self, now: u64) -> bool {
        self.sign_outs().any(|out| out.captured_at > now)
    }

    pub(super) fn remember_requirements(
        &self,
        required: &mut BTreeSet<String>,
        windows: &BTreeMap<String, Window>,
        now: u64,
    ) {
        for name in &self.required_windows {
            if let Some(new) = SignOut::parse(name) {
                if now - new.cache_at > self.max_age_seconds || new.predates(windows) {
                    continue;
                }
                let previous = required.iter().find_map(|s| {
                    let old = SignOut::parse(s)?;
                    (old.slot == new.slot).then_some((s, old))
                });
                if let Some((prior, old)) = previous {
                    if old == new
                        || old.captured_at > new.captured_at
                        || old.cache_at > new.cache_at
                    {
                        continue;
                    }
                    let prior = prior.clone();
                    required.remove(&prior);
                }
            }
            required.insert(name.clone());
        }
    }

    pub(super) fn sign_outs_current(
        &self,
        required: &BTreeSet<String>,
        windows: &BTreeMap<String, Window>,
    ) -> bool {
        self.sign_outs().all(|out| {
            required.iter().any(|s| SignOut::parse(s) == Some(out)) && !out.predates(windows)
        })
    }
}
