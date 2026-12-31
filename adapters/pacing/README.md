# Offline spend pacing

Run this synthetic example from the repository root with stable Rust.

```sh
printf 'gemini 1000000 1302400 4000 1000000 1013500 4500\nthird-party 999940 1302400 3500\n' |
  cargo run --quiet --offline --locked --manifest-path adapters/pacing/Cargo.toml -- 1000000 60
```

Expected output

```text
gemini weekly=5000,-1000 five_hour=2500,2000 limiting_delta_bps=2000
third-party weekly=5000,-1500 five_hour=absent limiting_delta_bps=-1500
```

## Input

Pass `NOW MAX_AGE_SECONDS` as decimal integers. The adapter never reads the
system clock. Supply one sanitized harness-switch observation per line on
standard input. Separate fields with spaces or tabs.

```text
BUCKET OBSERVED_AT RESET_AT USED_BPS [OBSERVED_AT RESET_AT USED_BPS]
```

- Use `gemini` or `third-party`. Each row stands alone, even for the same bucket.
- Give the weekly window first. Omit the entire second triple when there is
  no five-hour limit. Zero usage means a measured zero.
- Use unsigned Unix seconds for all timestamps. Give the next reset for
  each window. Use cumulative spend since that window started, in basis
  points of its own limit. One percent equals 100 basis points.
- Supply only these fields. The adapter stops with exit code 1 on an unknown
  bucket, malformed row, or number outside its unsigned type (64 bits for
  times and ages, 16 bits for usage). Earlier output remains available.

## Read the signal

Rust callers use `Observation::pace(now, max_age)` to get a `BucketPace`.
Each active window prints `target_bps,delta_bps`. A week lasts 604800 seconds.
A five-hour window lasts 18000 seconds. The reset determines the start even
if the first observation arrives midway through the cycle.

```text
elapsed_seconds = duration_seconds - (reset_at - now)
target_bps = floor(10000 * elapsed_seconds / duration_seconds)
delta_bps = used_bps - target_bps
```

The target advances linearly from zero. Spend stays at its last observed
value. Positive means ahead of target, negative means behind, and zero means
on target. In the example, Gemini has spent 45% of its five-hour limit after
25% of the time, so it is 2000 basis points ahead.

`BucketPace::limiting_delta_bps()` returns the largest signed delta across
the supplied windows. This preserves the tighter limit when their cycles
overlap. An absent five-hour window leaves the weekly signal alone.
If any supplied window has one of the following states, the combined value
is `None` (printed as `unknown`). The other window keeps its own result.
The first matching condition wins.

| State | Condition |
| --- | --- |
| `invalid` | Usage exceeds 10000 or the observation is at or after its stated reset. |
| `clock-skew` | The observation is in the future or before the implied cycle start. |
| `reset` | The evaluation time has reached or passed the reset. Supply a new observation for the next cycle. |
| `stale` | The observation is older than MAX_AGE_SECONDS. The exact age limit is valid. |

Pace is advisory. It never changes remaining capacity, reservations, quality
requirements, or selector ranking. The adapter neither selects accounts
nor contacts providers.

## Run process tests

```sh
cargo test --locked --all-targets --manifest-path adapters/pacing/Cargo.toml
```
