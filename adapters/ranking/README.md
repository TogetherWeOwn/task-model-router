# Router ranking

`router-ranking` takes one routing snapshot and returns ordered model and
effort choices. Each row represents one executable provider, model, and effort.
The library uses the supplied timestamp. It performs no I/O.

## Rust and JSON interfaces

Pass a `RankingInput` to `rank`. The inputs and output support Serde JSON.

```rust
use router_ranking::{ChoiceStatus, RankingInput, rank};

fn selected(
    snapshot: &str,
) -> Result<Option<(router_ranking::ChoiceKey, String)>, Box<dyn std::error::Error>> {
    let ranking = rank(&serde_json::from_str::<RankingInput>(snapshot)?)?;
    Ok(ranking.selected().and_then(|row| match &row.status {
        ChoiceStatus::Eligible { pool, .. } => Some((row.key.clone(), pool.clone())),
        _ => None,
    }))
}
```

- Set the task class and all required capabilities. Any supplied pin fields
  must match exactly. A model-only pin can select any matching effort. An
  effort-only pin can select any matching model. Set both to pin the pair and
  add the provider to disambiguate a pair exposed by multiple providers.
  The JSON reader rejects unknown fields in the snapshot, task, and pin.
- Supply each pair once. Read executable IDs, capabilities, and per-pool pair
  availability from the dispatcher inventory. Set `effort_order` to the
  catalog's relative effort order, with smaller values for cheaper efforts.
- Supply globally unique pool IDs bound to the exact account and quota scope.
  Match each candidate's pool availability to that account's inventory.
  An account with room and without the pair cannot supply capacity to the pair.
  For model-family limits, include shared and applicable family windows.
  Account projections must share the authoritative account concurrency limits.
- Supply all applicable windows and name the required windows for each pool.
  Additional supplied windows also constrain admission. Provide separate
  observations for Gemini and third-party pools. Each timestamp uses Unix
  seconds. An observation at the maximum age is fresh.
- Recheck account availability and claim the selected pool in the reservation
  system before launch. Ranking calculates a choice against the snapshot.
  Multiple callers can see the same unused slot before any of them claims it.

## Capacity and retry conditions

Each assignment needs one concurrent slot after in-flight work and holds.
Count each outstanding assignment once. `Metered` windows also require
`units_per_assignment` in the same units as their limit, usage, and reserves.
Use these windows when the reservation policy has a trustworthy unit estimate.

For measured percentage usage, use `Percent { used_bps }` with a known cycle
duration and reset. One percent is 100 basis points. A fresh window below
10,000 basis points can take new work within the separate concurrency limit.
`free_units` is null for percentage windows. Exactly 10,000 basis points
exhausts the window. A larger reading requires a replacement observation.
A `VerifiedIdle` cycle has a
fresh measured percentage and no active reset. It contributes no pace delta.
Treat unknown, stale, or unverified windows as missing capacity.

Eligible rows come first. `ChoiceStatus::Excluded` lists request, policy, and
inventory blockers. `NoEligiblePool` directs you to each pool's availability
or capacity blockers. A `Ranking` without an eligible row has a `deferral`.
`PinNotFound` needs a request or inventory change. `EmptyInventory` needs
inventory. For `NoEligibleChoice`, inspect the row and pool blockers.

A `CapacityAvailable` retry needs a newer observation showing that holds
cleared or quota returned. A reported reset is a time to check again. A
`CapacityRefresh` retry needs a replacement observation. A reset without a
fresh observation leaves the pool excluded. An `AvailabilityRefresh` retry
needs confirmation that the pair can launch on the account. Honor
`not_before` if supplied.

## Ranking policy 1

Scores are in basis points. The ranker weights one quality, cost, and latency
measurement per row, plus the selected pool's pace.

| Task class | Quality | Cost | Latency | Pacing |
| --- | ---: | ---: | ---: | ---: |
| Quick and triage | 30% | 23% | 30% | 17% |
| Other tasks | 60% | 12% | 10% | 18% |

An unused evidence dimension gets 5,000 basis points. This includes missing,
stale, future, nonfinite, and negative observations. A measured zero is
evidence. Quality uses the index matching the task, with engineering for
review and intelligence for quick or triage. Coding can fall back to
engineering, agentic can fall back to operations, and most classes can fall
back to general intelligence. Each fallback moves halfway from neutral
toward its measured utility. Coding-agent rows use their own index, cost,
and latency metrics. They require a mapping that covers that agent setup.

Quality utility is index points divided by 100, capped at 1. For a cost or
latency value, utility is `1 / (1 + value / midpoint)`. Cost uses benchmark
dollars per task with a midpoint of 5, then a token-price proxy with a
midpoint of 10 dollars per million tokens. Latency uses seconds per task
with a midpoint of 30, then first-answer-token seconds with a midpoint of
10, then first-token seconds with a midpoint of 2. Output speed uses
`value / (value + 50)`. Price and latency proxies move halfway from neutral.
Time to first answer token has full weight for quick and triage.

Pace uses the largest signed difference between used and elapsed basis
points across the active windows. Metered usage includes reserves. Pace
utility is `5000 - largest_delta / 2` with integer division. Idle windows
leave the active-window calculation unchanged. A pool with only verified
idle windows gets neutral pace. Pool ties prefer more free slots, then the
smallest pool ID. Choice ties prefer cheaper effort, then more free slots,
then the provider, model, and effort IDs in lexical order.

These weights and midpoints are initial policy values. Benchmark utility
describes the public benchmark and its conditions. Treat it as a proxy for
the assignment's performance. The bootstrap check compared the formulas
against the stored field shape and legacy model-pace scoring without using
past assignment outcomes.

## Artificial Analysis evidence

Read a saved `artificial-analysis` importer report with
`artificial_analysis::Baseline::from_report`. It accepts schema and catalog
version 1. Use `baseline.measurements(model, effort)` to populate a candidate's
evidence after verifying that the mapping applies to the executable row,
including its provider and agent setup.
When several coding-agent records map to the same pair, the generic lookup
returns the language evidence for the pair. For a known configuration, use
`baseline.coding_agent_measurements(model, effort, source, record_id)` to read
the exact coding-agent record verified for that launch. The report reader
rejects duplicate metric and source keys, duplicate records within a source,
and conflicting pair mappings for one vendor record within a benchmark scope.

The adapter uses mapped language indices, Intelligence Index cost per task,
and headline Performance v3. It uses the declared 3:1 blended token price
when present. With both component prices, it derives the same blend using
75% input and 25% output. Metric names, units, and directions must match the
importer catalog. Coding-agent records supply the coding-agent index and
measured task cost and time. The policy leaves component benchmarks, workload
breakdowns, legacy performance medians, and media arena scores unweighted.

Each measurement records the source, mapped record ID, extract and mapping
versions, capture time, and exact metric pointers. Capture time reports
when the extract was saved. Fractional seconds round down. Undated sources
supply no score. For Performance v3, a supplied bucket date is the effective
observation time. A date without a time uses midnight UTC. Invalid dates
and buckets after capture supply no performance score. The ranker uses the
newest usable observation of each metric and resolves equal timestamps by
provenance and value. Repeated measures contribute once.

## Verification

Run the standalone package checks from the repository root with Rust 1.89 or
later.

```sh
cargo fmt --manifest-path adapters/ranking/Cargo.toml -- --check
cargo clippy --locked --all-targets --manifest-path adapters/ranking/Cargo.toml -- -D warnings
cargo test --locked --all-targets --manifest-path adapters/ranking/Cargo.toml
```
