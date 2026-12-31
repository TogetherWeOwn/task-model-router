use super::*;

pub(super) enum ReceiptSource {
    Launcher,
    Projection,
}

impl Receipt {
    fn consistent(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::T3 {
                    thread_id: a,
                    run_id: x,
                },
                Self::T3 {
                    thread_id: b,
                    run_id: y,
                },
            ) => a == b && (x.is_none() || y.is_none() || x == y),
            _ => self == other,
        }
    }
}

impl Host {
    // The launcher lock protects both the original reply and the independent
    // first-run identity. Keep both even if a delayed reply contradicts proof.
    pub(super) fn commit_receipt(
        &self,
        label: &str,
        incoming: &Receipt,
        source: ReceiptSource,
    ) -> Result<()> {
        let reply = self.root.join(format!("{label}.json"));
        let proof = self.root.join(format!("{label}.verified"));
        let (own, peer) = match source {
            ReceiptSource::Launcher => (&reply, &proof),
            ReceiptSource::Projection => (&proof, &reply),
        };
        let existing = |p: &PathBuf| -> Result<Option<Receipt>> {
            match p.symlink_metadata() {
                Ok(m) if m.is_file() => Ok(Some(operation::read(p.clone())?)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                _ => Err("unreadable receipt"),
            }
        };
        let record = || {
            let previous = existing(own)?;
            if let Some(old) = previous {
                if old != *incoming {
                    return Err("conflicting receipt");
                }
            } else {
                let mut file = tempfile::NamedTempFile::new_in(&self.root)
                    .map_err(|_| "receipt staging failed")?;
                serde_json::to_writer(&mut file, incoming).map_err(|_| "receipt write failed")?;
                file.as_file()
                    .sync_all()
                    .map_err(|_| "receipt sync failed")?;
                file.persist_noclobber(own)
                    .map_err(|_| "receipt publication failed")?;
                File::open(&self.root)
                    .and_then(|d| d.sync_all())
                    .map_err(|_| "receipt sync failed")?;
            }
            if existing(peer)?.is_some_and(|other| !incoming.consistent(&other)) {
                return Err("mismatched T3 run");
            }
            Ok(())
        };
        if let Err(e) = record() {
            self.pause_locked("receipt identity or persistence failure")?;
            return Err(e);
        }
        Ok(())
    }
}
