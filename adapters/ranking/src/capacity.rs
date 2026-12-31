use crate::{
    Blocker, CapacityIssue, CapacityScore, Exclusion, Pool, PoolStatus, Retry, Window, WindowCycle,
    WindowScore, WindowUsage,
};
use std::collections::BTreeMap;

const FULL: u64 = 10_000;

fn unknown(issue: CapacityIssue, window: Option<&str>, reset_at: Option<u64>) -> Blocker {
    Blocker {
        reason: Exclusion::CapacityUnknown {
            issue,
            window: window.map(str::to_owned),
        },
        retry: Retry::CapacityRefresh { reset_at },
    }
}

fn check_age(observed_at: u64, now: u64, max_age: u64) -> Result<(), CapacityIssue> {
    let age = now.checked_sub(observed_at).ok_or(CapacityIssue::Future)?;
    if age > max_age {
        return Err(CapacityIssue::Stale);
    }
    Ok(())
}

pub(crate) fn assess(pool: Option<&Pool>, now: u64, max_age: u64) -> PoolStatus {
    let Some(pool) = pool else {
        return PoolStatus::Excluded {
            blockers: vec![unknown(CapacityIssue::MissingPool, None, None)],
        };
    };
    let mut blockers = Vec::new();
    let c = &pool.concurrent;
    let free_slots = c
        .limit
        .saturating_sub(c.in_flight)
        .saturating_sub(c.reserved);
    if let Err(issue) = check_age(pool.observed_at, now, max_age) {
        blockers.push(unknown(issue, None, None));
    } else if free_slots == 0 {
        blockers.push(Blocker {
            reason: Exclusion::ConcurrentLimit { free_slots },
            retry: Retry::CapacityAvailable { reset_at: None },
        });
    }

    if pool.required_windows.is_empty() {
        blockers.push(unknown(CapacityIssue::UnspecifiedWindows, None, None));
    }
    for name in &pool.required_windows {
        if !pool.windows.contains_key(name) {
            blockers.push(unknown(CapacityIssue::MissingWindow, Some(name), None));
        }
    }

    let mut windows = BTreeMap::new();
    for (name, window) in &pool.windows {
        match assess_window(name, window, now, max_age) {
            Ok(score) => {
                windows.insert(name.clone(), score);
            }
            Err(blocker) => blockers.push(blocker),
        }
    }
    if !blockers.is_empty() {
        return PoolStatus::Excluded { blockers };
    }

    let highest_delta = windows
        .values()
        .filter_map(|w| w.pace_delta_bps)
        .max()
        .unwrap_or(0);
    let pacing = (5_000 - highest_delta / 2) as u16;
    PoolStatus::Eligible {
        capacity: CapacityScore {
            pacing,
            free_slots,
            windows,
        },
    }
}

fn assess_window(
    name: &str,
    window: &Window,
    now: u64,
    max_age: u64,
) -> Result<WindowScore, Blocker> {
    let (reset_at, duration_seconds, usage) = match window.cycle {
        WindowCycle::Active {
            reset_at,
            duration_seconds,
            usage,
        } => (reset_at, duration_seconds, usage),
        WindowCycle::VerifiedIdle { used_bps } => {
            check_age(window.observed_at, now, max_age)
                .map_err(|issue| unknown(issue, Some(name), None))?;
            check_percent(name, used_bps, None)?;
            return Ok(WindowScore {
                free_units: None,
                reset_at: None,
                pace_delta_bps: None,
            });
        }
    };
    let invalid = || unknown(CapacityIssue::InvalidWindow, Some(name), None);
    let observed_remaining = reset_at
        .checked_sub(window.observed_at)
        .filter(|&remaining| remaining > 0 && remaining <= duration_seconds)
        .ok_or_else(invalid)?;
    let age = now
        .checked_sub(window.observed_at)
        .ok_or_else(|| unknown(CapacityIssue::Future, Some(name), None))?;
    if age >= observed_remaining {
        return Err(unknown(CapacityIssue::Reset, Some(name), Some(reset_at)));
    }
    if age > max_age {
        return Err(unknown(CapacityIssue::Stale, Some(name), None));
    }

    let retry = Retry::CapacityAvailable {
        reset_at: Some(reset_at),
    };
    let (free_units, spent_bps) = match usage {
        WindowUsage::Metered {
            limit,
            used,
            reserved,
            units_per_assignment,
        } => {
            if limit == 0 || units_per_assignment == 0 || units_per_assignment > limit {
                return Err(invalid());
            }
            let free = limit.saturating_sub(used).saturating_sub(reserved);
            if free < units_per_assignment {
                return Err(Blocker {
                    reason: Exclusion::WindowLimit {
                        window: name.to_owned(),
                        free_units: free,
                        required_units: units_per_assignment,
                    },
                    retry,
                });
            }
            (Some(free), basis_points(limit - free, limit))
        }
        WindowUsage::Percent { used_bps } => {
            check_percent(name, used_bps, Some(reset_at))?;
            (None, used_bps as i32)
        }
    };
    let elapsed = duration_seconds - (reset_at - now);
    let target_bps = basis_points(elapsed, duration_seconds);
    Ok(WindowScore {
        free_units,
        reset_at: Some(reset_at),
        pace_delta_bps: Some(spent_bps - target_bps),
    })
}

fn check_percent(name: &str, used_bps: u64, reset_at: Option<u64>) -> Result<(), Blocker> {
    if used_bps > FULL {
        return Err(unknown(CapacityIssue::InvalidWindow, Some(name), None));
    }
    if used_bps == FULL {
        return Err(Blocker {
            reason: Exclusion::WindowExhausted {
                window: name.to_owned(),
                used_bps,
            },
            retry: Retry::CapacityAvailable { reset_at },
        });
    }
    Ok(())
}

fn basis_points(part: u64, total: u64) -> i32 {
    (u128::from(part) * u128::from(FULL) / u128::from(total)) as i32
}
