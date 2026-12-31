use std::io::{self, BufRead};
use std::process::ExitCode;

use pacing::{Bucket, Observation, Pace, Window};

fn window(fields: &[&str]) -> Option<Window> {
    let [observed, reset, used] = fields else {
        return None;
    };
    Some(Window {
        observed_at: observed.parse().ok()?,
        reset_at: reset.parse().ok()?,
        used_bps: used.parse().ok()?,
    })
}

fn parse(line: &str) -> Option<Observation> {
    let fields: Vec<_> = line.split_ascii_whitespace().collect();
    let (name, windows) = fields.split_first()?;
    let (weekly, rest) = windows.split_at_checked(3)?;
    Some(Observation {
        bucket: match *name {
            "gemini" => Bucket::Gemini,
            "third-party" => Bucket::ThirdParty,
            _ => return None,
        },
        weekly: window(weekly)?,
        five_hour: if rest.is_empty() {
            None
        } else {
            Some(window(rest)?)
        },
    })
}

fn signal(pace: Pace) -> String {
    match pace {
        Pace::Active {
            target_bps,
            delta_bps,
        } => format!("{target_bps},{delta_bps}"),
        Pace::Stale => "stale".into(),
        Pace::ClockSkew => "clock-skew".into(),
        Pace::Reset => "reset".into(),
        Pace::Invalid => "invalid".into(),
    }
}

fn main() -> io::Result<ExitCode> {
    let mut args = std::env::args().skip(1);
    let mut number = || args.next()?.parse::<u64>().ok();
    let (Some(now), Some(max_age), None) = (number(), number(), args.next()) else {
        eprintln!("usage: pacing NOW MAX_AGE_SECONDS");
        return Ok(ExitCode::FAILURE);
    };

    for (index, line) in io::stdin().lock().lines().enumerate() {
        let Some(observation) = parse(&line?) else {
            eprintln!("invalid observation on line {}", index + 1);
            return Ok(ExitCode::FAILURE);
        };
        let pace = observation.pace(now, max_age);
        let bucket = match pace.bucket {
            Bucket::Gemini => "gemini",
            Bucket::ThirdParty => "third-party",
        };
        println!(
            "{bucket} weekly={} five_hour={} limiting_delta_bps={}",
            signal(pace.weekly),
            pace.five_hour.map_or_else(|| "absent".into(), signal),
            pace.limiting_delta_bps()
                .map_or_else(|| "unknown".into(), |d| d.to_string())
        );
    }
    Ok(ExitCode::SUCCESS)
}
