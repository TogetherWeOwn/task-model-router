# Offline classification replay

[Issue 5](https://github.com/TogetherWeOwn/task-model-router/issues/5) is
exercised by one Rust integration test. The first block of the
[synthetic fixture](../tests/fixtures/classification.tsv) declares the gold
classes, acceptable routes, and split. The Save pair is for development,
the Export pair is reserved for evaluation, and guard cases exercise policy
boundaries. The second block records hand-authored simulated distributions
over copy, retry, and abstain. Each record includes its timestamp and
simulator revision, question schema, and input version.

The baseline calls the shipped Rust selector. The variant checks snapshot
time, requires the current versions and at least 80% for one class, and
abstains on invalid or disagreeing records. It applies a fixed class
preference to the original eligible set and validates the proposed choice
against the original snapshot. A continuation is represented by its
already-bound model and effort pair. The report counts baseline deferral
with no eligible choice as abstention and lists explicit bypasses as locked.

Run from the repository root with the preinstalled toolchain.

```sh
cargo test --locked --offline --test classification -- --nocapture
cargo test --locked --offline --all-targets
cargo clippy --locked --offline --all-targets -- -D warnings
cargo fmt --all -- --check
```

The test compares complete report bytes from two runs of each replay and
prints per-case results. With the original holdout advice, acceptable routes
rose from 1/2 to 2/2 (one correction, zero regressions, fixture class accuracy
2/2). Swapping the two holdout distributions gave 0/2 acceptable routes
(one regression, fixture class accuracy 0/2). The 14 guard cases included
nine abstentions and one regression from confidently wrong advice. All eight
excluded pairs in that case stayed excluded. Both replays had zero constraint
violations.

The two hand-authored cases in the holdout split exercise replay behavior.
Requests are fixture labels and no classifier reads their text. Verified task
success is unknown, and cost and latency are unmeasured. Enabling
classification would require real held-out predictions that improve on
the baseline with zero constraint violations.
