# Offline capacity normalization

Call `normalize` once for each model bucket in a sanitized harness-switch
status snapshot. The caller maps models to `Bucket::Gemini` or
`Bucket::ThirdParty` and supplies the names of all known applicable windows
for that bucket. Keep this list independent of the observations so a missing
window is detectable. Names match exactly. Every extra window reported for
the bucket also constrains capacity.

Supply limits, usage, and reserves as whole assignment units. One assignment
consumes one unit in every applicable window. Convert provider-specific
quantities upstream. Percentages, tokens, and time durations are not assignment
counts. All timestamps are Unix seconds. The caller supplies the decision
time and maximum age in seconds.

```rust
use capacity::{normalize, Bucket, Capacity, Status, Window};

let windows = [
    Window {
        name: "hour", observed_at: 990, reset_at: 1200,
        limit: 10, used: 6, reserved: 1,
    },
    Window {
        name: "week", observed_at: 980, reset_at: 600_000,
        limit: 100, used: 92, reserved: 7,
    },
];
let status = Status {
    bucket: Bucket::Gemini,
    available: true,
    observed_at: 995,
    windows: &windows,
};

assert_eq!(
    normalize(Bucket::Gemini, &[status], &["hour", "week"], 1000, 20),
    Ok(Capacity { available: true, remaining_capacity: 8, reserved_capacity: 7 })
);
```

The hour allows three more assignments. The week allows one, so both counts
come from the week. For equal free counts, the smaller remaining count wins.
The [v1 candidate](../../docs/contract.md#candidate) includes reserves in
`remaining_capacity`. Copy all three fields directly. A model can be
`available` and have no free units.

The requested bucket needs exactly one status and at least one named window.
The required list must be nonempty. The status and each window must be at
most the maximum age and cannot be future observations. A window expires at
its reset time. Obtain a new observation after reset. Duplicate window names,
usage above the limit, and reserves above the remaining count are errors.
On error, treat capacity as unknown. Other buckets supply no fallback.

The crate reads no clock, files, accounts, or provider APIs. Run the synthetic
fixtures and this example from the repository root with
`cargo test --manifest-path adapters/capacity/Cargo.toml --offline --locked`.
