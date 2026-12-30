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
