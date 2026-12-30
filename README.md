# task-model-router
Choose a model and reasoning effort for each assignment using task requirements, evaluation evidence and available capacity.

## Build and test

Use stable Rust with rustfmt and Clippy. The package has no external dependencies.

```sh
cargo build --locked
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

The [version 1 contract](docs/contract.md) defines the offline snapshot and decision.
Run `cargo test --locked --test contract` to check the [synthetic examples](examples/minimal/).

## Replay synthetic assignments offline

Run this from the repository root with the [casebook](cases/README.md) files.

```sh
printf 'cases/02a.input.json\tcases/02b.output.json\tsuccess\n' | cargo run --quiet --locked --bin replay
```

This example uses 02b's high-effort decision as a synthetic baseline for
02a. Both efforts qualify and tie on score and capacity in 02a. The selector
proposes low effort. Only the baseline has a recorded success.

Send one row per assignment on standard input. Separate the snapshot path,
baseline decision path, and optional baseline result (`success` or `failure`)
with tabs. Paths are relative to the working directory. Both files must
satisfy the same [version 1 contract](docs/contract.md).

Each report shows the shared evidence version, both choices, and the
selector's reasons. The summary counts proposed deferrals, differing choices,
valid rows without a result (including deferrals), and invalid rows.
A deferred baseline cannot have a result. Invalid rows print their line
number and error. Replay finishes the batch and exits with status 1 if any
row was invalid.
