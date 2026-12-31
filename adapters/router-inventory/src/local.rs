use crate::Result;
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const GIB: u64 = 1 << 30;

#[derive(Clone, Copy, Serialize)]
pub(crate) struct Resources {
    pub home_free: u64,
    pub memory_available: u64,
    pub t3_headroom: u64,
    pub cpus: usize,
    pub load: f64,
}

fn field(text: &str, name: &str) -> Result<u64> {
    text.lines()
        .find_map(|line| {
            let mut words = line.split_whitespace();
            if words.next() != Some(name) {
                return None;
            }
            words.next()?.parse().ok()
        })
        .ok_or("missing memory observation")
}

fn number(dir: &Path, name: &str) -> Result<u64> {
    fs::read_to_string(dir.join(name))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .ok_or("missing memory limit")
}

pub(crate) fn resources(home: &Path) -> Result<Resources> {
    let disk = rustix::fs::statvfs("/home").map_err(|_| "cannot check home space")?;
    let home_free = disk
        .f_bavail
        .checked_mul(disk.f_frsize)
        .ok_or("invalid home space")?;
    let cpus = std::thread::available_parallelism()
        .map_err(|_| "unknown CPU allowance")?
        .get();
    let data = fs::read_to_string("/proc/loadavg").map_err(|_| "missing load")?;
    let load = data
        .split_whitespace()
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or("invalid load")?;
    let memory = fs::read_to_string("/proc/meminfo").map_err(|_| "missing memory")?;
    let memory_available = field(&memory, "MemAvailable:")?
        .checked_mul(1024)
        .ok_or("invalid memory")?;
    let uid = home.metadata().map_err(|_| "missing home")?.uid();
    let slice = format!(
        "/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/app.slice/app-t3code.slice"
    );
    let dir = Path::new(&slice);
    let stats = fs::read_to_string(dir.join("memory.stat")).map_err(|_| "missing T3 memory")?;
    let used = number(dir, "memory.current")?.saturating_sub(field(&stats, "inactive_file")?);
    let t3_headroom = number(dir, "memory.max")?.saturating_sub(used);
    Ok(Resources {
        home_free,
        memory_available,
        t3_headroom,
        cpus,
        load,
    })
}

#[derive(Serialize)]
pub(crate) struct Local {
    resources: Resources,
    running_turns: u64,
    pending_setup: bool,
}

pub(crate) fn observe(home: &Path, resources: Resources) -> Result<Local> {
    let dir = home.join(".t3/userdata");
    let db =
        Connection::open_with_flags(dir.join("statev2.sqlite"), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| "missing T3 projection")?;
    db.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA query_only = ON;")
        .map_err(|_| "unsupported T3 projection")?;
    let running_turns = db
        .query_row(
            "SELECT count(*) FROM orchestration_v2_projection_provider_turns WHERE status='running'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map_err(|_| "unknown running turns")?
        .try_into()
        .map_err(|_| "bad turn count")?;
    // A setup marker identifies a path, not a turn. Do not add two possibly
    // overlapping counts or infer completion from an old file timestamp.
    let pending_setup = fs::read_dir(dir.join("pending-worktree-setup"))
        .map_err(|_| "unknown worktree setup")?
        .next()
        .is_some();
    Ok(Local {
        resources,
        running_turns,
        pending_setup,
    })
}

impl Local {
    pub fn gap(&self) -> Option<&'static str> {
        let r = &self.resources;
        if r.home_free < 170 * GIB {
            Some("home_space_low")
        } else if r.memory_available < 8 * GIB || r.t3_headroom < 4 * GIB {
            Some("memory_low")
        } else if !r.load.is_finite()
            || r.load < 0.
            || r.load >= r.cpus as f64
            || self.running_turns >= r.cpus as u64
        {
            Some("cpu_busy")
        } else if self.pending_setup {
            Some("pending_worktree_setup")
        } else {
            None
        }
    }
}
