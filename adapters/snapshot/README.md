# Assemble one offline snapshot

Run this synthetic example from the repository root with stable Rust.

```sh
cargo run --quiet --locked --offline --manifest-path adapters/snapshot/Cargo.toml <<'ROWS'
task 1780315200 patch_review 80 172800 read_diff
explicit velpin-high
candidate velpin-high velpin high shared true true read_diff
candidate orlune-low orlune low spare true true read_diff
capacity shared 3 2
capacity spare 42 2
observation velpin-high velpin high patch_review 80 1780142400
ROWS
```

The command writes the [selected example snapshot](../../examples/minimal/selected.input.json)
to stdout with candidates sorted by ID. Velpin has one free unit. Orlune has
missing evidence. The adapter validates the JSON with the root crate's
`Snapshot::parse`. It makes no routing decision. On invalid input it writes
a diagnostic to stderr, emits no JSON, and exits with status 1.

## Input rows

Supply one assignment on stdin. Use one row per line in any order.
Separate fields with ASCII whitespace. Blank lines are ignored.
Use sanitized, case-sensitive tokens matching `[A-Za-z0-9_.-]+`.
Each optional capability list contains distinct tokens in any order.

```text
task TIMESTAMP CLASS MIN_QUALITY MAX_AGE_SECONDS [CAPABILITY ...]
candidate ID MODEL EFFORT BUCKET AVAILABLE EFFORT_SUPPORTED [CAPABILITY ...]
capacity BUCKET REMAINING RESERVED
observation ID MODEL EFFORT SOURCE QUALITY OBSERVED_AT
explicit ID
```

- Supply exactly one task. Use Unix seconds for timestamps and scores from 0 through 100.
- Supply zero or more candidates. Each ID and each model and effort pair must be unique.
  Use `low`, `medium`, or `high` for effort and `true` or `false` for each flag.
- Supply one capacity row per referenced bucket. Remaining units include
  reserved units. Candidates that share a bucket receive the same counts.
  Unused buckets are allowed. Missing buckets, duplicate buckets, and
  reserves above the remaining count are errors.
- Supply at most one observation per candidate. ID, model, and effort must
  all match. Source is the measured task class and can differ from the
  requested class. Omit the row for missing evidence. A zero score counts
  as observed. Future observations are invalid.
- Supply at most one explicit selection. Its ID must exist. The adapter
  preserves the choice even if the candidate is unavailable.

See the [v1 contract](../../docs/contract.md) for field meanings and decision rules.
