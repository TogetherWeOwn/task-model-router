#![doc = include_str!("../README.md")]

use std::collections::BTreeSet;

/// Independent model quota pools.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bucket {
    /// Gemini models.
    Gemini,
    /// Third-party models.
    ThirdParty,
}

/// One quota window. All counts use whole assignments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window<'a> {
    /// Unique, case-sensitive window name within this bucket.
    pub name: &'a str,
    /// Unix second when the counters were observed.
    pub observed_at: u64,
    /// First Unix second when these counters no longer apply.
    pub reset_at: u64,
    /// Total assignments allowed during this window.
    pub limit: u64,
    /// Assignments already consumed, excluding reservations.
    pub used: u64,
    /// Unused assignments held in reserve.
    pub reserved: u64,
}

/// Sanitized harness-switch status for one model bucket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status<'a> {
    /// Pool to which all these windows apply.
    pub bucket: Bucket,
    /// Reported model availability, independent of quota.
    pub available: bool,
    /// Unix second when the status was observed.
    pub observed_at: u64,
    /// All known windows for this bucket.
    pub windows: &'a [Window<'a>],
}

/// Capacity fields for a v1 candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capacity {
    /// Reported availability, even when no assignments are free.
    pub available: bool,
    /// Unused assignments, including reservations.
    pub remaining_capacity: u64,
    /// Assignments held in reserve within the remaining capacity.
    pub reserved_capacity: u64,
}

/// Why the requested bucket cannot produce a v1 capacity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// No status matched the bucket.
    MissingBucket,
    /// More than one status matched the bucket.
    DuplicateBucket,
    /// The required list is empty, a name is blank, or a required window is absent.
    MissingWindow,
    /// Multiple observations have the same window name.
    DuplicateWindow,
    /// A status or window observation is later than the evaluation time.
    Future,
    /// A status or window observation exceeds the maximum age.
    Stale,
    /// A window has reached its reset time.
    Expired,
    /// Usage exceeds the window limit.
    InvalidUsage,
    /// Reservations exceed unused assignments.
    InvalidReserve,
}

/// Normalize only the requested bucket at Unix second `now`.
///
/// Each observation may be at most `max_age_seconds` old, inclusive.
/// Every name in `required_windows` must be present. Additional windows
/// also constrain capacity. The window with the fewest free assignments
/// supplies both counts. Ties favor the smaller remaining capacity.
pub fn normalize(
    bucket: Bucket,
    statuses: &[Status<'_>],
    required_windows: &[&str],
    now: u64,
    max_age_seconds: u64,
) -> Result<Capacity, Error> {
    let mut matching = statuses.iter().filter(|status| status.bucket == bucket);
    let status = matching.next().ok_or(Error::MissingBucket)?;
    if matching.next().is_some() {
        return Err(Error::DuplicateBucket);
    }

    let check_age = |observed_at| {
        let age = now.checked_sub(observed_at).ok_or(Error::Future)?;
        if age > max_age_seconds {
            return Err(Error::Stale);
        }
        Ok(())
    };
    check_age(status.observed_at)?;

    let mut seen = BTreeSet::new();
    let mut tightest = None;
    for window in status.windows {
        if window.name.trim().is_empty() {
            return Err(Error::MissingWindow);
        }
        if !seen.insert(window.name) {
            return Err(Error::DuplicateWindow);
        }
        check_age(window.observed_at)?;
        if window.reset_at <= now {
            return Err(Error::Expired);
        }

        let remaining = window
            .limit
            .checked_sub(window.used)
            .ok_or(Error::InvalidUsage)?;
        let free = remaining
            .checked_sub(window.reserved)
            .ok_or(Error::InvalidReserve)?;
        let key = (free, remaining);
        if tightest.is_none_or(|best| key < best) {
            tightest = Some(key);
        }
    }

    if required_windows.is_empty() || required_windows.iter().any(|name| !seen.contains(name)) {
        return Err(Error::MissingWindow);
    }
    let (free, remaining) = tightest.ok_or(Error::MissingWindow)?;
    Ok(Capacity {
        available: status.available,
        remaining_capacity: remaining,
        reserved_capacity: remaining - free,
    })
}
