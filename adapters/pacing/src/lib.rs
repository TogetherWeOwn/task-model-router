//! Offline spend pacing. Times are Unix seconds and 10,000 basis points equal a full limit.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bucket {
    Gemini,
    ThirdParty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub observed_at: u64,
    pub reset_at: u64,
    pub used_bps: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    pub bucket: Bucket,
    pub weekly: Window,
    pub five_hour: Option<Window>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    /// Positive deltas mean spend is ahead of the linear target.
    Active {
        target_bps: u16,
        delta_bps: i32,
    },
    Stale,
    ClockSkew,
    Reset,
    Invalid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BucketPace {
    pub bucket: Bucket,
    pub weekly: Pace,
    pub five_hour: Option<Pace>,
}

impl Observation {
    /// Evaluate each window at the same instant, accepting ages up to max_age seconds.
    pub fn pace(self, now: u64, max_age: u64) -> BucketPace {
        BucketPace {
            bucket: self.bucket,
            weekly: self.weekly.pace(now, max_age, 7 * 24 * 3600),
            five_hour: self.five_hour.map(|w| w.pace(now, max_age, 5 * 3600)),
        }
    }
}

impl Window {
    fn pace(self, now: u64, max_age: u64, duration: u64) -> Pace {
        if self.used_bps > 10_000 || self.observed_at >= self.reset_at {
            return Pace::Invalid;
        }
        if self.observed_at > now || self.reset_at - self.observed_at > duration {
            return Pace::ClockSkew;
        }
        if now >= self.reset_at {
            return Pace::Reset;
        }
        if now - self.observed_at > max_age {
            return Pace::Stale;
        }

        let elapsed = duration - (self.reset_at - now);
        let target_bps = (elapsed * 10_000 / duration) as u16;
        Pace::Active {
            target_bps,
            delta_bps: i32::from(self.used_bps) - i32::from(target_bps),
        }
    }
}

impl BucketPace {
    /// Largest spend delta, available only when every supplied window is active.
    pub fn limiting_delta_bps(&self) -> Option<i32> {
        let Pace::Active {
            delta_bps: weekly, ..
        } = self.weekly
        else {
            return None;
        };
        match self.five_hour {
            None => Some(weekly),
            Some(Pace::Active { delta_bps, .. }) => Some(weekly.max(delta_bps)),
            Some(_) => None,
        }
    }
}
