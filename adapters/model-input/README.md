# Build and select from one offline v1 snapshot

From the repository root, run the synthetic assignment with stable Rust.

```sh
cargo run --quiet --locked --offline --manifest-path adapters/model-input/Cargo.toml < adapters/model-input/synthetic.rows
cargo test --locked --all-targets --manifest-path adapters/model-input/Cargo.toml
```

Look for `decision.selected.id` equal to `deep`. Its score of 29 out of 200
rounds from 14.5 to 15. Both efforts now score 15. The high effort has
three free units and the low effort has two. Change 29 to
28.999999999999999999 and the high effort scores 14, so `fast` wins.

## Prepare an assignment

Use sanitized inputs only. The builder writes all baseline records to stdout.
It reads no clock, runs no evaluations, and contacts no services.

1. Copy the [example](synthetic.rows). Use one row per line in any order.
   Set the task timestamp in Unix seconds.
2. Follow the [snapshot row format](../snapshot/README.md) for the task,
   candidates, capacities, and optional explicit choice. Give each model
   and effort pair a unique ID. Include reserved units in remaining capacity.
3. For each measured candidate, add one `baseline ID JSON` row. Use a
   complete [baseline input](../baseline/README.md) on one line. Preserve
   decimal spelling. Match the candidate's model and effort and the task
   timestamp. The builder rejects manual `observation` rows.
4. Optionally add one row per measured capacity bucket. Use `gemini` or
   `third-party` and the [pacing window units](../pacing/README.md).

```text
pace MAX_AGE_SECONDS BUCKET OBSERVED_AT RESET_AT USED_BPS [OBSERVED_AT RESET_AT USED_BPS]
```

Give the weekly window first. Omit the second triple if the five-hour
limit is absent. Both windows use the task timestamp and the row's age limit.

## Read the result

- Pass the `snapshot` object to [v1](../../docs/contract.md). Only the
  requested task's evidence enters the snapshot. An absent report, absent
  task, or unusable weighted metric yields missing evidence. The selector
  also checks the task age limit against the oldest contributing observation.
- Read `decision` for the shared selector's choice and reasons. An ineligible
  explicit choice defers the assignment.
- Keep `reports` by candidate ID for full provenance, metrics, and all task
  scores. Use `candidate_buckets` to look up each candidate's capacity bucket.
- Read `pacing` by bucket. Active windows give targets and signed deltas in
  basis points. The largest delta limits the bucket. A stale, invalid, reset,
  or clock-skewed window makes `limiting_delta_bps` null. An absent
  `five_hour` is null and leaves the weekly delta in effect. Buckets without
  samples have no entry. Pacing never changes capacity or ranking.

## Downstream limits and pool mappings

The complete JSON envelope can use at most 1 MiB (1,048,576 UTF-8 bytes),
including JSON escapes and the final newline. The envelope starts at depth
0. Each object member value or array element adds one level. Depth 32 is
valid, including an empty array or object. Brackets in strings add no depth.
In the example, wrapping `null` in 27 arrays reaches depth 32. A 28th
array puts `null` beyond the limit.

The builder checks both limits before writing. Invalid input or an envelope
over either limit produces a diagnostic on stderr, empty stdout, and exit
status 1. The builder never truncates reports or drops metrics to fit.

For downstream admission, use only `gemini` and `third-party` in
`candidate_buckets`. Match each model and effort pair to its configured
pool. The consumer rejects unknown pools and conflicting model/effort
mappings. If admission maps pools by model, all efforts of that model must
share a pool. The synthetic example splits the two `kite` efforts to show
offline selection. Generic offline snapshots also allow custom bucket names.

Keep the sibling adapter sources in place when building.
The executable compiles their parsers directly and needs no other binaries.
