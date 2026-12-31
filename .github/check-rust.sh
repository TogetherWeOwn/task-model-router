#!/usr/bin/env bash
set -euo pipefail

declare -A checked_workspaces=()

check_workspace() {
    local metadata workspace manifest doctests
    metadata=$(cargo metadata --locked --manifest-path "$1" --no-deps --format-version 1)
    workspace=$(jq -er '.workspace_root' <<< "$metadata")
    if [[ ${checked_workspaces[$workspace]+checked} ]]; then
        return
    fi
    checked_workspaces[$workspace]=1
    manifest=$workspace/Cargo.toml
    manifest=${manifest#"$PWD"/}

    printf '\nChecking %s\n' "$manifest"
    cargo build --locked --manifest-path "$manifest" --workspace
    cargo fmt --manifest-path "$manifest" --all -- --check
    cargo clippy --locked --manifest-path "$manifest" --workspace --all-targets -- -D warnings
    cargo test --locked --manifest-path "$manifest" --workspace --all-targets

    doctests=$(jq 'any(.packages[].targets[]; .doctest)' <<< "$metadata")
    if [[ $doctests == true ]]; then
        cargo test --locked --manifest-path "$manifest" --workspace --doc
    fi
}

{
    printf '%s\0' Cargo.toml
    git ls-files -z -- ':(glob)adapters/**/Cargo.toml'
} | while IFS= read -r -d '' manifest; do
    check_workspace "$manifest"
done
