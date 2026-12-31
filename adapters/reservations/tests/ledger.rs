use reservations::{Bucket, Error, Ledger, MAX_LEASE_SECONDS, Reservation, ReservedCount};
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::process::{self, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "reservations-{}-{}",
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn open(&self) -> Ledger {
        Ledger::open(&self.0).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn bucket(id: &str, remaining_capacity: u64) -> Bucket<'_> {
    Bucket {
        id,
        remaining_capacity,
    }
}

fn count(id: &str, reserved_capacity: u64) -> ReservedCount {
    ReservedCount {
        bucket_id: id.into(),
        reserved_capacity,
    }
}

#[test]
fn retry_does_not_extend_or_reassign_a_lease() {
    let dir = Fixture::new();
    let ledger = dir.open();
    let before = SystemTime::now();
    let Reservation::Created(first) = ledger
        .reserve("a", &[bucket("x", 1), bucket("y", 2)], 60)
        .unwrap()
    else {
        panic!()
    };
    let ttl = Duration::from_secs(60);
    assert!((before + ttl..=SystemTime::now() + ttl).contains(&first.expires_at));
    let Reservation::Existing(retry) = dir
        .open()
        .reserve("a", &[bucket("y", 2), bucket("x", 1)], MAX_LEASE_SECONDS)
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(first.expires_at, retry.expires_at);
    assert!(matches!(
        ledger.reserve("a", &[bucket("y", 2)], 60),
        Err(Error::Conflict)
    ));
    assert_eq!(ledger.snapshot().unwrap(), [count("x", 1), count("y", 1)]);
    assert!(dir.open().release("a").unwrap());
    assert!(!ledger.release("a").unwrap());
    assert!(!ledger.release("unknown").unwrap());
    assert!(matches!(
        ledger.reserve("a", &[bucket("x", 1), bucket("y", 2)], 60),
        Err(Error::Finished)
    ));
    assert!(ledger.snapshot().unwrap().is_empty());
}

#[test]
fn full_bucket_rejects_the_whole_request_and_allows_later_retry() {
    let dir = Fixture::new();
    let ledger = dir.open();
    ledger.reserve("first", &[bucket("shared", 1)], 60).unwrap();
    let request = [bucket("other", 2), bucket("shared", 1)];
    assert!(matches!(ledger.reserve("next", &request, 60), Err(Error::Full(id)) if id == "shared"));
    assert_eq!(dir.open().snapshot().unwrap(), [count("shared", 1)]);
    ledger.release("first").unwrap();
    assert!(matches!(
        ledger.reserve("next", &request, 60),
        Ok(Reservation::Created(_))
    ));
    assert_eq!(
        dir.open().snapshot().unwrap(),
        [count("other", 1), count("shared", 1)]
    );
}

#[test]
fn rejects_invalid_requests_without_consuming_capacity() {
    let dir = Fixture::new();
    let ledger = dir.open();
    for ttl in [0, MAX_LEASE_SECONDS + 1, u64::MAX] {
        assert!(matches!(
            ledger.reserve("a", &[bucket("x", 1)], ttl),
            Err(Error::InvalidInput)
        ));
    }
    for (id, buckets) in [
        ("", vec![bucket("x", 1)]),
        ("a", vec![]),
        ("a", vec![bucket("", 1)]),
        ("a", vec![bucket("x", 1), bucket("x", 2)]),
    ] {
        assert!(matches!(
            ledger.reserve(id, &buckets, 60),
            Err(Error::InvalidInput)
        ));
    }
    assert!(matches!(
        ledger.reserve("a", &[bucket("x", 0)], 60),
        Err(Error::Full(_))
    ));
    assert!(ledger.snapshot().unwrap().is_empty());
}

// Child processes signal readiness after opening the ledger. The parent
// releases them together and checks each outcome through its exit status.
fn contender(dir: &str, id: &str) -> ! {
    let ledger = Ledger::open(dir).unwrap();
    println!("ready");
    std::io::stdout().flush().unwrap();
    let mut start = [0];
    std::io::stdin().read_exact(&mut start).unwrap();
    let ttl = if id == "crash" { 2 } else { 60 };
    let result = ledger.reserve(id, &[bucket(id, 1), bucket("shared", 3)], ttl);
    process::exit(match result {
        Ok(Reservation::Created(_)) if id == "crash" => {
            println!("reserved");
            std::io::stdout().flush().unwrap();
            std::io::stdin().read_exact(&mut start).unwrap();
            unreachable!()
        }
        Ok(Reservation::Created(_)) => 10,
        Ok(Reservation::Existing(_)) => 11,
        Err(Error::Full(_)) => 12,
        other => panic!("{other:?}"),
    })
}

fn signal(child: &mut process::Child, expected: &str) {
    let mut line = String::new();
    let mut output = std::io::BufReader::new(child.stdout.as_mut().unwrap());
    while !line.ends_with(expected) {
        assert_ne!(output.read_line(&mut line).unwrap(), 0, "{line}");
    }
}

fn spawn(dir: &Fixture, id: &str) -> process::Child {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "process_races", "--nocapture"])
        .env("RESERVATIONS_TEST_DIR", &dir.0)
        .env("RESERVATIONS_TEST_ID", id)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    signal(&mut child, "ready\n");
    child
}

#[test]
fn process_races() {
    if let Ok(dir) = std::env::var("RESERVATIONS_TEST_DIR") {
        contender(&dir, &std::env::var("RESERVATIONS_TEST_ID").unwrap());
    }
    for same_id in [false, true] {
        let dir = Fixture::new();
        let mut children: Vec<_> = (0..12)
            .map(|i| {
                let id = if same_id {
                    "same".into()
                } else {
                    format!("job{i}")
                };
                (id.clone(), spawn(&dir, &id))
            })
            .collect();
        for (_, child) in &mut children {
            child.stdin.as_mut().unwrap().write_all(b"!").unwrap();
        }
        let winners = if same_id { 1 } else { 3 };
        let mut expected = vec![count("shared", winners)];
        for (id, mut child) in children {
            match child.wait().unwrap().code() {
                Some(10) => expected.push(count(&id, 1)),
                Some(11) if same_id => (),
                Some(12) if !same_id => (),
                status => panic!("unexpected status {status:?}"),
            }
        }
        assert_eq!(expected.len(), winners as usize + 1);
        expected.sort_by(|a, b| a.bucket_id.cmp(&b.bucket_id));
        assert_eq!(dir.open().snapshot().unwrap(), expected);
    }
}

#[test]
fn killed_owner_holds_capacity_until_expiry() {
    let dir = Fixture::new();
    let mut child = spawn(&dir, "crash");
    child.stdin.as_mut().unwrap().write_all(b"!").unwrap();
    signal(&mut child, "reserved\n");
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    let request = [bucket("crash", 1), bucket("shared", 3)];
    let ledger = dir.open();
    assert!(matches!(
        ledger.reserve("next", &request, 60),
        Err(Error::Full(_))
    ));
    std::thread::sleep(Duration::from_secs(2));
    assert!(dir.open().snapshot().unwrap().is_empty());
    assert!(matches!(
        ledger.reserve("crash", &request, 60),
        Err(Error::Finished)
    ));
    assert!(matches!(
        ledger.reserve("next", &request, 60),
        Ok(Reservation::Created(_))
    ));
}

#[test]
fn interrupted_write_preserves_prior_commit_and_unlocks_ledger() {
    use std::os::unix::process::ExitStatusExt;

    if let Some(path) = std::env::var_os("RESERVATIONS_LIMITED_WRITER") {
        let ledger = Ledger::open(path).unwrap();
        ledger
            .reserve("large", &[bucket(&"x".repeat(8192), 1)], 60)
            .unwrap();
        panic!("write exceeded the file size limit");
    }

    let dir = Fixture::new();
    let request = [bucket("shared", 1)];
    dir.open().reserve("first", &request, 60).unwrap();

    // Linux sends SIGXFSZ to the writer when its file crosses 1 KiB.
    let output = Command::new("bash")
        .args([
            "-c",
            r#"ulimit -c 0 && ulimit -f 1 && exec "$@""#,
            "limited-writer",
        ])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "interrupted_write_preserves_prior_commit_and_unlocks_ledger",
        ])
        .env("RESERVATIONS_LIMITED_WRITER", &dir.0)
        .output()
        .unwrap();
    assert_eq!(output.status.signal(), Some(25), "{output:?}");

    let recovered = dir.open();
    assert_eq!(recovered.snapshot().unwrap(), [count("shared", 1)]);
    assert!(matches!(
        recovered.reserve("second", &request, 60),
        Err(Error::Full(_))
    ));
    assert!(recovered.release("first").unwrap());
    assert!(matches!(
        recovered.reserve("second", &request, 60),
        Ok(Reservation::Created(_))
    ));
}

#[test]
fn release_preserves_history_without_granting_a_lease() {
    use reservations::{Choice, History};

    let dir = Fixture::new();
    let ledger = dir.open();
    let selected = Choice {
        bucket_id: "shared".into(),
        candidate_id: "original".into(),
        ceiling: 1,
    };
    let evidence = Some("snapshot\ndecision".to_owned());
    let Some((_, Reservation::Created(lease))) = ledger
        .choose_with_evidence("job", "request", 60, |_, _| {
            Ok(Some((selected.clone(), evidence.clone())))
        })
        .unwrap()
    else {
        panic!()
    };
    assert!(dir.open().release("job").unwrap());
    assert!(!ledger.release("job").unwrap());
    ledger.reserve("new", &[bucket("shared", 1)], 60).unwrap();
    assert!(matches!(
        ledger.choose_with("job", "request", 60, |_, _| panic!()),
        Err(Error::Finished)
    ));
    assert!(matches!(
        ledger.history("job", "different"),
        Err(Error::Conflict)
    ));
    assert_eq!(
        dir.open().history("job", "request").unwrap(),
        Some(History {
            choice: selected,
            expires_at: lease.expires_at,
            evidence,
        })
    );
    assert_eq!(ledger.snapshot().unwrap(), [count("shared", 1)]);
}
