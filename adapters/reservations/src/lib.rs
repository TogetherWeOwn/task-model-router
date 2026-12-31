//! Atomic selection and reservations on one Linux host.
//!
//! Use one dedicated, trusted directory on a local filesystem. All writers
//! must use the same ledger, clock and capacity source. A directory lock
//! serializes changes. Each commit syncs a replacement file, renames it,
//! then syncs the directory. A process exit releases the lock. The next
//! writer overwrites any unfinished temporary file.
//!
//! Assignment and bucket IDs follow the v1 token syntax `[A-Za-z0-9_.-]+`.
//! Each successful assignment ID stays in the ledger permanently. Operations
//! scan that history, so use this ledger for small workloads.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const MAX_LEASE_SECONDS: u64 = 3600;

/// Use the same ID for all candidates sharing capacity. Supply the v1
/// remaining capacity including units already reserved in this ledger.
#[derive(Clone, Copy, Debug)]
pub struct Bucket<'a> {
    pub id: &'a str,
    pub remaining_capacity: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lease {
    pub expires_at: SystemTime,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reservation {
    Created(Lease),
    Existing(Lease),
}

#[derive(Debug, PartialEq, Eq)]
pub struct ReservedCount {
    pub bucket_id: String,
    pub reserved_capacity: u64,
}

/// One candidate and the total local leases its pool can support.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub bucket_id: String,
    pub candidate_id: String,
    pub ceiling: u64,
}

#[derive(Debug)]
pub enum Error {
    InvalidInput,
    Conflict,
    Full(String),
    Finished,
    Corrupt,
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Historical facts about a selection. This never authorizes work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    pub choice: Choice,
    pub expires_at: SystemTime,
    pub evidence: Option<String>,
}

struct Record {
    live: bool,
    lease: Lease,
    hold: Hold,
}

enum Hold {
    Buckets(BTreeSet<String>),
    Selected {
        request: String,
        choice: Choice,
        evidence: Option<String>,
    },
}

// Retain finished IDs so delayed retries cannot start a second lease.
type Assignments = BTreeMap<String, Option<Record>>;

/// Check for a nonempty ASCII ledger token using letters, digits, or `_.-`.
pub fn is_token(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

fn counts(assignments: &Assignments) -> BTreeMap<&str, u64> {
    let mut totals = BTreeMap::new();
    for active in assignments.values().flatten().filter(|r| r.live) {
        match &active.hold {
            Hold::Buckets(ids) => {
                for id in ids {
                    *totals.entry(id.as_str()).or_default() += 1;
                }
            }
            Hold::Selected { choice, .. } => {
                *totals.entry(choice.bucket_id.as_str()).or_default() += 1;
            }
        }
    }
    totals
}

fn rows(totals: &BTreeMap<&str, u64>) -> Vec<ReservedCount> {
    totals
        .iter()
        .map(|(&id, &reserved_capacity)| ReservedCount {
            bucket_id: id.to_owned(),
            reserved_capacity,
        })
        .collect()
}

pub struct Ledger(PathBuf);

impl Ledger {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        fs::create_dir_all(&path)?;
        Ok(Self(fs::canonicalize(path)?))
    }

    /// Reserve one unit in every distinct bucket or fail without taking any.
    /// Supply at least one bucket and a TTL of 1 through 3600 seconds.
    ///
    /// Start work only on `Created` and stop before the host clock reaches
    /// `expires_at`. An active retry with the same bucket IDs returns
    /// `Existing` with the original deadline. Different IDs give `Conflict`.
    /// Released and expired assignments return `Finished`. After an I/O
    /// error, retry with the same assignment ID to resolve an uncertain commit.
    pub fn reserve(
        &self,
        assignment: &str,
        buckets: &[Bucket<'_>],
        ttl_seconds: u64,
    ) -> Result<Reservation, Error> {
        self.reserve_with(
            assignment,
            buckets
                .iter()
                .map(|b| (b.id, move |_| Ok(b.remaining_capacity))),
            ttl_seconds,
        )
    }

    /// Like reserve, but evaluate limits under the lock at the lease decision
    /// time. Each callback supplies the ceiling including live ledger leases.
    /// Retries resolve from history without consulting current capacity.
    pub fn reserve_with<'a, F>(
        &self,
        assignment: &str,
        buckets: impl IntoIterator<Item = (&'a str, F)>,
        ttl_seconds: u64,
    ) -> Result<Reservation, Error>
    where
        F: FnOnce(SystemTime) -> Result<u64, Error>,
    {
        let buckets: Vec<_> = buckets.into_iter().collect();
        let mut ids = BTreeSet::new();
        if !is_token(assignment)
            || !(1..=MAX_LEASE_SECONDS).contains(&ttl_seconds)
            || buckets.is_empty()
            || buckets
                .iter()
                .any(|(id, _)| !is_token(id) || !ids.insert((*id).to_owned()))
        {
            return Err(Error::InvalidInput);
        }
        self.transaction(|entries, now| {
            if let Some(record) = entries.get(assignment) {
                let active = record.as_ref().filter(|r| r.live).ok_or(Error::Finished)?;
                if !matches!(&active.hold, Hold::Buckets(existing) if *existing == ids) {
                    return Err(Error::Conflict);
                }
                return Ok((Reservation::Existing(active.lease), false));
            }
            let used = counts(entries);
            for (id, limit) in buckets {
                if used.get(id).copied().unwrap_or_default() >= limit(now)? {
                    return Err(Error::Full(id.to_owned()));
                }
            }
            let lease = Lease {
                expires_at: now + Duration::from_secs(ttl_seconds),
            };
            entries.insert(
                assignment.to_owned(),
                Some(Record {
                    live: true,
                    lease,
                    hold: Hold::Buckets(ids),
                }),
            );
            Ok((Reservation::Created(lease), true))
        })
    }

    /// Choose from live counts under the directory lock. Return None to defer.
    /// The callback must not reenter this ledger. Supply a stable, nonempty
    /// request identity. Active retries recover the original choice and deadline
    /// without reselecting. A different request or a plain reserve conflicts.
    pub fn choose_with(
        &self,
        assignment: &str,
        request: &str,
        ttl_seconds: u64,
        choose: impl FnOnce(SystemTime, &[ReservedCount]) -> Result<Option<Choice>, Error>,
    ) -> Result<Option<(Choice, Reservation)>, Error> {
        self.choose_with_evidence(assignment, request, ttl_seconds, |now, counts| {
            Ok(choose(now, counts)?.map(|choice| (choice, None)))
        })
    }

    /// Like choose_with, atomically storing optional recovery data alongside
    /// the choice. Only a new selection can set this data.
    pub fn choose_with_evidence(
        &self,
        assignment: &str,
        request: &str,
        ttl_seconds: u64,
        choose: impl FnOnce(
            SystemTime,
            &[ReservedCount],
        ) -> Result<Option<(Choice, Option<String>)>, Error>,
    ) -> Result<Option<(Choice, Reservation)>, Error> {
        if !is_token(assignment)
            || request.is_empty()
            || !(1..=MAX_LEASE_SECONDS).contains(&ttl_seconds)
        {
            return Err(Error::InvalidInput);
        }
        self.transaction(|entries, now| {
            if let Some(record) = entries.get(assignment) {
                let active = record.as_ref().filter(|r| r.live).ok_or(Error::Finished)?;
                match &active.hold {
                    Hold::Selected {
                        request: prior,
                        choice,
                        ..
                    } if prior == request => {
                        return Ok((
                            Some((choice.clone(), Reservation::Existing(active.lease))),
                            false,
                        ));
                    }
                    _ => return Err(Error::Conflict),
                }
            }
            let used = counts(entries);
            let Some((choice, evidence)) = choose(now, &rows(&used))? else {
                return Ok((None, false));
            };
            if !is_token(&choice.bucket_id) || !is_token(&choice.candidate_id) {
                return Err(Error::InvalidInput);
            }
            if used
                .get(choice.bucket_id.as_str())
                .copied()
                .unwrap_or_default()
                >= choice.ceiling
            {
                return Err(Error::Full(choice.bucket_id));
            }
            let lease = Lease {
                expires_at: now + Duration::from_secs(ttl_seconds),
            };
            entries.insert(
                assignment.to_owned(),
                Some(Record {
                    live: true,
                    lease,
                    hold: Hold::Selected {
                        request: request.to_owned(),
                        choice: choice.clone(),
                        evidence,
                    },
                }),
            );
            Ok((Some((choice, Reservation::Created(lease))), true))
        })
    }

    /// Look up a committed selection even after release or expiry.
    /// No quota checks or new reservations are performed.
    pub fn history(&self, assignment: &str, request: &str) -> Result<Option<History>, Error> {
        if !is_token(assignment) || request.is_empty() {
            return Err(Error::InvalidInput);
        }
        self.transaction(|entries, _| {
            let Some(entry) = entries.get(assignment) else {
                return Ok((None, false));
            };
            let record = entry.as_ref().ok_or(Error::Finished)?;
            let Hold::Selected {
                request: prior,
                choice,
                evidence,
            } = &record.hold
            else {
                return Err(Error::Conflict);
            };
            if prior != request {
                return Err(Error::Conflict);
            }
            Ok((
                Some(History {
                    choice: choice.clone(),
                    expires_at: record.lease.expires_at,
                    evidence: evidence.clone(),
                }),
                false,
            ))
        })
    }

    /// Return true if this call released a live lease. Call after work stops.
    pub fn release(&self, assignment: &str) -> Result<bool, Error> {
        if !is_token(assignment) {
            return Err(Error::InvalidInput);
        }
        self.transaction(|entries, _| {
            let removed = entries
                .get_mut(assignment)
                .and_then(Option::as_mut)
                .is_some_and(|record| std::mem::take(&mut record.live));
            Ok((removed, removed))
        })
    }

    /// Return live v1 reserved counts in bucket ID order. Omitted buckets
    /// have zero reservations. Copy each count to every candidate sharing
    /// that bucket. A snapshot alone never grants capacity.
    pub fn snapshot(&self) -> Result<Vec<ReservedCount>, Error> {
        self.transaction(|entries, _| Ok((rows(&counts(entries)), false)))
    }

    fn transaction<T>(
        &self,
        action: impl FnOnce(&mut Assignments, SystemTime) -> Result<(T, bool), Error>,
    ) -> Result<T, Error> {
        // The directory inode survives replacement of the data file. Open a
        // fresh descriptor even for concurrent calls on the same Ledger.
        let directory = File::open(&self.0)?;
        directory.lock()?;
        let path = self.0.join("ledger");
        let mut entries = match fs::read(&path) {
            Ok(bytes) => decode(std::str::from_utf8(&bytes).map_err(|_| Error::Corrupt)?)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Assignments::new(),
            Err(e) => return Err(e.into()),
        };
        let now = SystemTime::now();
        let mut expired = false;
        for record in entries.values_mut().flatten() {
            if record.live && record.lease.expires_at <= now {
                record.live = false;
                expired = true;
            }
        }
        let result = action(&mut entries, now);
        if expired || matches!(result, Ok((_, true))) {
            self.save(&directory, entries)?;
        }
        result.map(|(value, _)| value)
    }

    fn save(&self, directory: &File, entries: Assignments) -> Result<(), Error> {
        let temp = self.0.join("ledger.tmp");
        let mut file = io::BufWriter::new(File::create(&temp)?);
        writeln!(file, "reservations-v1")?;
        for (id, record) in entries {
            write!(file, "{id}")?;
            if let Some(record) =
                record.filter(|r| r.live || matches!(r.hold, Hold::Selected { .. }))
            {
                if !record.live {
                    write!(file, " finished")?;
                }
                let deadline = record
                    .lease
                    .expires_at
                    .duration_since(UNIX_EPOCH)
                    .map_err(io::Error::other)?;
                write!(file, " {} {}", deadline.as_secs(), deadline.subsec_nanos())?;
                match record.hold {
                    Hold::Buckets(ids) => {
                        for bucket in ids {
                            write!(file, " {bucket}")?;
                        }
                    }
                    Hold::Selected {
                        request,
                        choice,
                        evidence,
                    } => {
                        // ':' cannot be a legacy bucket ID. Hex keeps arbitrary
                        // request bytes within one space-delimited field.
                        write!(
                            file,
                            " : {} {} {} ",
                            choice.bucket_id, choice.candidate_id, choice.ceiling
                        )?;
                        write_hex(&mut file, &request)?;
                        if let Some(data) = evidence {
                            write!(file, " ")?;
                            write_hex(&mut file, &data)?;
                        }
                    }
                }
            }
            writeln!(file)?;
        }
        writeln!(file, "!")?;
        file.flush()?;
        file.get_ref().sync_all()?;
        fs::rename(temp, self.0.join("ledger"))?;
        directory.sync_all()?;
        Ok(())
    }
}

fn write_hex(file: &mut impl Write, value: &str) -> io::Result<()> {
    for byte in value.bytes() {
        write!(file, "{byte:02x}")?;
    }
    Ok(())
}

fn decode(data: &str) -> Result<Assignments, Error> {
    let body = data
        .strip_prefix("reservations-v1\n")
        .and_then(|s| s.strip_suffix("!\n"))
        .ok_or(Error::Corrupt)?;
    let mut entries = Assignments::new();
    for line in body.lines() {
        let mut fields = line.split(' ');
        let id = fields
            .next()
            .filter(|id| is_token(id))
            .ok_or(Error::Corrupt)?;
        let record = if let Some(deadline) = fields.next() {
            let live = deadline != "finished";
            let deadline = if live {
                deadline
            } else {
                fields.next().ok_or(Error::Corrupt)?
            };
            let seconds = deadline.parse().map_err(|_| Error::Corrupt)?;
            let nanos = fields
                .next()
                .and_then(|n| n.parse().ok())
                .filter(|&n| n < 1_000_000_000)
                .ok_or(Error::Corrupt)?;
            let expires_at = UNIX_EPOCH
                .checked_add(Duration::new(seconds, nanos))
                .ok_or(Error::Corrupt)?;
            Some(Record {
                live,
                lease: Lease { expires_at },
                hold: decode_hold(fields)?,
            })
        } else {
            None
        };
        if entries.insert(id.to_owned(), record).is_some() {
            return Err(Error::Corrupt);
        }
    }
    Ok(entries)
}

fn decode_hold(mut fields: std::str::Split<'_, char>) -> Result<Hold, Error> {
    let first = fields.next().ok_or(Error::Corrupt)?;
    if first != ":" {
        let mut ids = BTreeSet::new();
        for id in std::iter::once(first).chain(fields) {
            if !is_token(id) || !ids.insert(id.to_owned()) {
                return Err(Error::Corrupt);
            }
        }
        return Ok(Hold::Buckets(ids));
    }
    let bucket_id = fields
        .next()
        .filter(|s| is_token(s))
        .ok_or(Error::Corrupt)?;
    let candidate_id = fields
        .next()
        .filter(|s| is_token(s))
        .ok_or(Error::Corrupt)?;
    let ceiling = fields
        .next()
        .and_then(|s| s.parse().ok())
        .filter(|&n| n > 0)
        .ok_or(Error::Corrupt)?;
    let request = read_hex(fields.next().ok_or(Error::Corrupt)?)?;
    let evidence = fields.next().map(read_hex).transpose()?;
    if request.is_empty() || fields.next().is_some() {
        return Err(Error::Corrupt);
    }
    Ok(Hold::Selected {
        request,
        evidence,
        choice: Choice {
            bucket_id: bucket_id.to_owned(),
            candidate_id: candidate_id.to_owned(),
            ceiling,
        },
    })
}

fn read_hex(hex: &str) -> Result<String, Error> {
    if !hex.len().is_multiple_of(2) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Corrupt);
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| Error::Corrupt))
        .collect::<Result<Vec<_>, _>>()?;
    String::from_utf8(bytes).map_err(|_| Error::Corrupt)
}
