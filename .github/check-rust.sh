#!/usr/bin/env bash
set -euo pipefail

check_manifest() {
    local manifest=$1 doctests
    printf '\nChecking %s\n' "$manifest"
    cargo build --locked --manifest-path "$manifest"
    cargo fmt --manifest-path "$manifest" --all -- --check
    cargo clippy --locked --manifest-path "$manifest" --all-targets -- -D warnings
    cargo test --locked --manifest-path "$manifest" --all-targets

    doctests=$(cargo metadata --locked --manifest-path "$manifest" --no-deps --format-version 1 |
        jq 'any(.packages[].targets[]; .doctest)')
    if [[ $doctests == true ]]; then
        cargo test --locked --manifest-path "$manifest" --doc
    fi
}

check_manifest Cargo.toml
git ls-files -z -- ':(glob)adapters/**/Cargo.toml' | while IFS= read -r -d '' manifest; do
    check_manifest "$manifest"
done
