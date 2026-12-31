use super::*;
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Deserialize)]
struct Report {
    version: u8,
    clis: Vec<Cli>,
}

#[derive(Deserialize)]
struct Cli {
    cli: String,
    accounts: Vec<Account>,
}

#[derive(Deserialize)]
struct Account {
    account: String,
    home: String,
    rank: Value,
    disabled: bool,
    disabled_since: Value,
    signed_out_since: Value,
    blocked_until: Value,
    options: Options,
    windows: Vec<Window>,
}

#[derive(Deserialize)]
struct Options {
    cordon: bool,
    ends_at: Value,
}

#[derive(Deserialize)]
struct Window {
    used_percent: f64,
    rolled_over: bool,
}

type Roster = BTreeSet<(String, String)>;

fn active(data: &[u8]) -> Result<Roster> {
    let report: Report = serde_json::from_slice(data).map_err(|_| "unrecognized Codex status")?;
    let [cli] = report.clis.as_slice() else {
        return Err("unexpected status scope");
    };
    if report.version != 1 || cli.cli != "codex" || cli.accounts.is_empty() {
        return Err("unavailable Codex rotation");
    }
    let mut identities = BTreeSet::new();
    let mut homes = BTreeSet::new();
    for a in &cli.accounts {
        if a.account.is_empty()
            || a.home.is_empty()
            || !identities.insert(&a.account)
            || !homes.insert(&a.home)
            || a.rank.as_u64().is_none_or(|r| r == 0)
            || a.disabled
            || !a.disabled_since.is_null()
            || !a.signed_out_since.is_null()
            || !a.blocked_until.is_null()
            || a.options.cordon
            || !a.options.ends_at.is_null()
            || a.windows.is_empty()
            || a.windows
                .iter()
                .any(|w| w.rolled_over || !(0.0..100.0).contains(&w.used_percent))
        {
            return Err("observation deferred for restricted rotation");
        }
    }
    Ok(cli
        .accounts
        .iter()
        .map(|a| (a.account.clone(), a.home.clone()))
        .collect())
}

fn status(program: &Path, observations: Option<&Path>) -> Result<Roster> {
    let mut cmd = Command::new(program);
    if let Some(dir) = observations {
        cmd.env("HARNESS_SWITCH_STATE_DIR", dir);
    }
    let out = cmd
        .args(["status", "codex", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| "cannot read Codex status")?;
    if !out.status.success() {
        return Err("Codex status failed");
    }
    active(&out.stdout)
}

impl Host {
    pub(super) fn observe_locked(&self) -> Result<Value> {
        match self.root.join("routing.hold").symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err("routing paused"),
        }
        let dir = self.root.join("observations");
        let meta = dir
            .symlink_metadata()
            .map_err(|_| "private observation directory required")?;
        if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
            return Err("unsafe observation directory");
        }
        if std::env::var_os("HARNESS_SWITCH_STATE_DIR").is_some() {
            return Err("use the installed rotation for observation");
        }
        let codex = dir.join("codex");
        match codex.symlink_metadata() {
            Ok(m) if m.is_dir() && m.permissions().mode() & 0o077 == 0 => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err("unsafe observation cache"),
        }
        let wrapper = self.home.join(".local/bin/harness-switch");
        let before = status(&wrapper, None)?;
        let observed = status(&wrapper, Some(&dir))?;
        let after = status(&wrapper, None)?;
        if before != observed || before != after {
            return Err("Codex rotation changed");
        }
        Ok(serde_json::json!({"status":"checked","accounts":before.len()}))
    }

    pub fn observe_codex(&self) -> Result<Value> {
        let _lock = self.guard()?;
        self.observe_locked()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_a_complete_active_rotation_may_be_observed() {
        let sample = json!({"version":1,"clis":[{"cli":"codex","accounts":[{
            "account":"a","home":"path","disabled":false,"disabled_since":null,
            "rank":1,"signed_out_since":null,"blocked_until":null,
            "options":{"cordon":false,"ends_at":null},
            "windows":[{"used_percent":10.0,"rolled_over":false}]
        }]}]});
        let read = |v: &Value| active(v.to_string().as_bytes());
        assert_eq!(read(&sample).unwrap().len(), 1);
        for (field, bad) in [
            ("/rank", Value::Null),
            ("/disabled", json!(true)),
            ("/disabled_since", json!(8)),
            ("/signed_out_since", json!(8)),
            ("/blocked_until", json!(8)),
            ("/options/cordon", json!(true)),
            ("/options/ends_at", json!(9)),
            ("/windows/0/used_percent", json!(100)),
            ("/windows/0/rolled_over", json!(true)),
        ] {
            let mut input = sample.clone();
            *input["clis"][0]["accounts"][0].pointer_mut(field).unwrap() = bad;
            assert!(read(&input).is_err(), "{field}");
        }
        let mut partial = sample.clone();
        partial["clis"][0]["accounts"][0]
            .as_object_mut()
            .unwrap()
            .remove("blocked_until");
        assert!(read(&partial).is_err());
    }
}
