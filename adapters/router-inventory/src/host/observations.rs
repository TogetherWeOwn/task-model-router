//! Optional status metadata. Only the live wrapper determines the roster and holds.
use super::{AccountState, Harness, MAX_AGE, Metadata, Models, Pool, Snapshot, usage};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use usage::{PoolStatus, WindowScope, WindowState};

type Observations = BTreeMap<String, (String, Vec<u8>)>;

pub(super) fn read(
    root: &Path,
    snapshot: &Snapshot,
    caches: &BTreeMap<String, (PathBuf, Vec<u8>)>,
) -> Option<Observations> {
    let source = root.join("observations");
    let dir = source.join("codex");
    let owner = fs::metadata(root).ok()?.uid();
    for path in [root, &source, &dir] {
        let m = path.symlink_metadata().ok()?;
        if !m.is_dir() || m.uid() != owner || m.mode() & 0o077 != 0 {
            return None;
        }
    }
    let mut files = BTreeSet::new();
    for entry in fs::read_dir(&dir).ok()? {
        let path = entry.ok()?.path();
        if path.extension().is_some_and(|s| s == "lock") {
            continue;
        }
        files.insert(path);
    }
    let mut result = BTreeMap::new();
    for slot in snapshot
        .statuses
        .iter()
        .filter(|s| s.pool == Pool::Codex && s.account_state != AccountState::SignedOut)
    {
        let (live, _) = caches.get(&slot.account_id)?;
        let path = dir.join(live.file_name()?);
        let name = live.file_stem()?.to_str()?;
        if !files.remove(&path) {
            return None;
        }
        let m = path.symlink_metadata().ok()?;
        if !m.is_file() || m.uid() != owner || m.nlink() != 1 {
            return None;
        }
        result.insert(
            slot.account_id.clone(),
            (name.to_owned(), super::read(&path, true).ok()?),
        );
    }
    files.is_empty().then_some(result)
}

// An incomplete or different catalog cannot certify absence on this account.
// If live effort rows exist, never replace or widen them.
fn agrees(live: &Models, extra: &Models) -> bool {
    let Some(known) = &live.known else {
        return false;
    };
    if known.is_empty()
        || live.known != extra.known
        || !live.refused.is_empty()
        || !extra.refused.is_empty()
        || extra.codex_rows.len() != known.len()
        || (!live.codex_rows.is_empty() && live.codex_rows.len() != known.len())
    {
        return false;
    }
    let mut seen = BTreeSet::new();
    extra.codex_rows.iter().all(|row| {
        let Some(id) = row["model"].as_str() else {
            return false;
        };
        !id.is_empty()
            && row["id"] == id
            && known.contains_key(id)
            && seen.insert(id)
            && row["supportedReasoningEfforts"]
                .as_array()
                .is_some_and(|items| {
                    !items.is_empty()
                        && items
                            .iter()
                            .all(|v| super::effort_name(v).is_some_and(|e| !e.is_empty()))
                })
            && (live.codex_rows.is_empty()
                || live.codex_rows.iter().any(|r| {
                    r["model"] == id
                        && r["id"] == id
                        && r["hidden"] == row["hidden"]
                        && r["defaultServiceTier"] == row["defaultServiceTier"]
                        && r["supportedReasoningEfforts"] == row["supportedReasoningEfforts"]
                }))
    })
}

pub(super) fn supplement(
    live: &mut PoolStatus,
    data: &mut Metadata,
    name: &str,
    bytes: &[u8],
    time: usage::CaptureTime,
    key: &[u8; 32],
) -> bool {
    let missing_rows = data.models.codex_rows.is_empty();
    if live.account_state != AccountState::Available
        || live.windows.is_empty()
        || (!missing_rows && live.windows.iter().all(|w| w.state == WindowState::Fresh))
    {
        return false;
    }
    let Ok(extra) = serde_json::from_slice::<Metadata>(bytes) else {
        return false;
    };
    let (Some(signed), Some(observer_signed)) = (data.signed_in_at, extra.signed_in_at) else {
        return false;
    };
    let at = time.finished_at_us / 1_000_000;
    let listed = extra.models.ask_again_at.saturating_sub(3600);
    if signed == 0
        || observer_signed == 0
        || !extra.current(at)
        || listed <= signed
        || data.unsure_since.max(extra.unsure_since) >= listed.checked_mul(1_000_000)
        || !agrees(&data.models, &extra.models)
    {
        return false;
    }
    let account = usage::AccountCapture {
        harness: Harness::Codex,
        name,
        cordoned: false,
        ends_at: None,
        cache: Some(bytes),
    };
    let Ok(mut normalized) = usage::normalize(&[account], time, MAX_AGE, key) else {
        return false;
    };
    let observed = normalized.statuses.remove(0);
    if observed.account_id != live.account_id
        || observed.account_state != AccountState::Available
        || observed.windows.len() != live.windows.len()
    {
        return false;
    }

    if !merge_windows(live, observed, signed, data.unsure_since) {
        return false;
    }
    if missing_rows {
        data.models = extra.models;
    }
    true
}

// Match whole readings, never attach a new date to a different usage value.
// The normalizer orders windows by cache key. Reject the entire slot on conflict.
fn merge_windows(
    live: &mut PoolStatus,
    observed: PoolStatus,
    signed: u64,
    unsure_since: Option<u64>,
) -> bool {
    let mut windows = live.windows.clone();
    for (old, new) in windows.iter_mut().zip(observed.windows) {
        let Some(stamp) = new.observed_at else {
            return false;
        };
        if new.state != WindowState::Fresh
            || new.scope != WindowScope::Shared
            || new.name != old.name
            || new.duration_seconds != old.duration_seconds
            || new.reset_at != old.reset_at
            || stamp <= signed
            || unsure_since >= Some(stamp * 1_000_000)
        {
            return false;
        }
        if old.state == WindowState::Fresh && old.observed_at >= Some(stamp) {
            if old.remaining_fraction > new.remaining_fraction
                || (old.observed_at == Some(stamp)
                    && old.remaining_fraction != new.remaining_fraction)
            {
                return false;
            }
            continue;
        }
        if old.observed_at >= Some(stamp)
            || new.remaining_fraction > old.remaining_fraction
            || !matches!(
                old.state,
                WindowState::Fresh | WindowState::Unverified | WindowState::Stale
            )
        {
            return false;
        }
        *old = new;
    }
    live.windows = windows;
    live.shared = live.assess(None, &[]);
    true
}
