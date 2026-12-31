# Convert a sanitized Artificial Analysis record to v1 evidence

Run from the repository root with stable Rust. The adapter reads one JSON
object from stdin and writes one report to stdout. It has no runtime
dependencies, reads no clock, and makes no network requests. The example
uses synthetic measurements and arbitrary scoring rules. It runs no evaluations.

```sh
cargo run --locked --quiet --manifest-path adapters/baseline/Cargo.toml < adapters/baseline/synthetic.json
cargo test --locked --all-targets --manifest-path adapters/baseline/Cargo.toml
```

In [synthetic.json](synthetic.json), the review score is 73. The accuracy
contributes 0.8 with weight 3. The first latency contributes 0.5 with weight
1. The weighted mean is 0.725. The oldest input was observed at 1000, exactly
100 seconds before the snapshot. The batch measurement is 101 seconds old,
so batch evidence is missing.

## Prepare one input per model and effort

1. Set `model` to a v1 token and `effort` to `low`, `medium`, or `high`.
   Use only measurements for that pair. Supply `provenance.provider` and
   `provenance.record_id` as nonempty strings. Include any other source
   identifiers or revision details in `provenance`.
2. Put the sanitized model object in `record`. Every numeric leaf becomes a
   metric, including array entries and zero. Keep numeric identifiers and
   timestamps outside the metric tree if they are metadata. Strings, booleans,
   and nulls remain in the record and never become measurements.
3. Set `timestamp` to the snapshot time. Supply a common `observed_at` only
   when it applies across the record. Times and ages are unsigned integer
   seconds. Timestamps use the Unix epoch.
4. Supply a `metadata` object keyed by JSON Pointer relative to `record`.
   Use zero-based array indices. Escape `~` as `~0` and `/` as `~1`.
   For example, `/experimental/0/a~1b~0c` names the first entry's `a/b~c`.
   Each entry can supply a `unit` string and an overriding `observed_at`.
   An explicit null time clears the common time. Leave unknown units absent.
   Use `{}` when no metadata is available.
5. Define each task class in `tasks` with `max_evidence_age_seconds` and
   nonempty `weights`. Model and task tokens match `[A-Za-z0-9_.-]+`.
   Each weighted pointer requires a positive `weight`, an exact `unit`,
   increasing `min` and `max` in that unit, and a `direction` of `higher`
   or `lower`. Omit metrics that should have no influence. Use a task class
   only when the measurements support that attribution.

## Use the report

The report repeats the input for audit and adds `evidence_version` (1),
`metrics`, and `evidence`. The metric index retains the original JSON
numbers and any supplied units and effective observation times. Distinct
units stay separate. No conversion or unit inference occurs.

For each required metric, the adapter clamps the value to the bounds and
computes `(value - min) / (max - min)`. For `lower`, it takes one minus
that fraction. It multiplies the weighted mean by 100 and rounds to the
nearest integer with halves rounded up. It uses exact fractions in sorted
pointer order and rounds only once. For example, 29 on a scale from 0 to
200 gives 14.5 and rounds to 15. A value of 28.999999999999999999 gives 14.
The oldest contributing time becomes
`observed_at`. Missing values, unknown or mismatched units, missing times,
future times, and ages above the limit each produce only
`{"state":"missing"}` for the affected task. Unweighted metrics never fill
a gap. Invalid JSON or invalid scoring rules exit with status 1 and a
diagnostic on stderr.

Copy only `evidence[task_class]` into the matching candidate's `evidence`
in a [v1 snapshot](../../docs/contract.md) at the same timestamp.
For observed evidence, `source` is the task class. Keep the report separately
for provider provenance. Supply candidate availability, capabilities, and
capacity from the snapshot owner.

## Numeric limits

The adapter accepts decimal and scientific notation for scores, bounds,
and weights. The exponent must fit a signed 32-bit integer. For nonzero
values, remove the decimal point and trailing zeros, adjusting the power
of ten to compensate. That power must be between −38 and 38 inclusive.
The remaining signed integer, scaled numerator, positive denominator,
and intermediate fraction calculations must fit signed 128-bit integers.
Even small inputs can exceed this limit when many unrelated denominators
combine. On overflow the adapter exits with status 1, writes a diagnostic
to stderr, and leaves stdout empty.

These scoring limits do not apply to numeric leaves kept only for audit.
Times and ages must fit unsigned 64-bit integers. The process tests use
the repository's v1 parser and selector. The binary builds independently.
