# task-model-router
Choose a model and reasoning effort for each assignment using task requirements, evaluation evidence and available capacity.

See the [routing guide](docs/routing.md) for the release criteria and the
[progress record](docs/progress.tsv) for verified milestones and remaining work.

## Dispatch a new assignment

Use the [launcher guide](adapters/dispatch-launch/README.md) to prepare a
private installation. Review the [consumer map and release procedure](docs/operations.md)
before enabling any caller. A checkout alone never starts a provider.
The original selector and reservation examples below remain available for
offline use. Keep their ledgers separate from the dispatch journal.

## Build and test

Use Rust 1.89 or later with rustfmt and Clippy. The root package has no
external dependencies. Each adapter has its own locked dependencies.
Run `bash .github/check-rust.sh` with Bash, Git and jq to reproduce both CI
workflows on a checkout. The command discovers every tracked adapter
manifest and checks each workspace once, including any doctests.

For the root package and the original offline adapters, run these checks.

```sh
cargo build --locked
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo test --locked --offline --manifest-path adapters/capacity/Cargo.toml
cargo test --locked --offline --manifest-path adapters/reservations/Cargo.toml
cargo test --locked --offline --manifest-path adapters/outcomes/Cargo.toml
cargo test --locked --offline --manifest-path adapters/assignment-record/Cargo.toml
```

The [version 1 contract](docs/contract.md) defines the offline snapshot and decision.
Run `cargo test --locked --test contract` to check the [synthetic examples](examples/minimal/).

## Choose a model offline

Run each example from the repository root.

```sh
cargo run --quiet --locked --bin choose < examples/minimal/selected.input.json
cargo run --quiet --locked --bin choose < examples/minimal/deferred.input.json
```

The first command selects `velpin-high`. The second defers because reserves
leave no capacity for Velpin and Orlune lacks evidence.

For integration, build with `cargo build --locked --release --bin choose`.
Run the binary from any directory without arguments. It needs no checkout,
OMB, network access, or model calls.

Send one UTF-8 version 1 JSON snapshot on stdin and close the stream.
The limit is 1 MiB (1,048,576 bytes), including whitespace.
On exit 0, stdout contains one validated JSON decision followed by a newline.
Check `status` before using `selected`. Stale evidence and unavailable models
cannot qualify. If no candidate qualifies or an explicit choice fails,
the decision has status `deferred` and gives the reasons.

Empty, malformed, oversized, or invalid input and trailing non-whitespace
produce a diagnostic on stderr, no stdout, and exit status 1.
Discard any output on a nonzero exit.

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

## Admit an assignment offline

For atomic selection and admission, use `Quotas::choose_and_reserve` or run
`choose --reserve DIR ID TTL MAX_AGE QUOTAS < snapshot.json`. Both accept
the same v1 snapshot as plain `choose`. The optional mode returns a separate
JSON receipt. Plain `choose` remains a read-only v1 selector.

Try this synthetic assignment twice from the repository root. Expect
`created` followed by `existing` with the same candidate and deadline.

```sh
(
  set -eu
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  now=$(date +%s)
  sed -e "s/1780315200/$now/" -e "s/1780142400/$now/" \
    examples/minimal/selected.input.json > "$work/input"
  cat > "$work/quotas" <<END
gemini model velpin
gemini status true $now hour
gemini window hour $now $((now + 600)) 3 1 1
END
  for attempt in 1 2; do
    cargo run --quiet --locked --offline --bin choose -- \
      --reserve "$work/ledger" job1 60 60 "$work/quotas" < "$work/input"
  done
)
```

Use whitespace-separated rows in the quota file. Prefix each row with
`gemini` or `third-party`. Times are Unix seconds and counts are assignments.

- `model NAME` maps every effort for one model to the pool.
- `status AVAILABLE OBSERVED REQUIRED...` gives availability (`true` or
  `false`), observation time and one or more required window names.
- `window NAME OBSERVED RESET LIMIT USED RESERVED` reports one window.
  Extra windows also constrain admission. Exclude local leases from reserves.

Use a unique v1 token of 1 through 255 bytes for `ID`. Use ASCII letters,
digits, dots, underscores or hyphens. An invalid ID leaves the ledger
directory untouched. Use a lease of 1 through 3600 seconds for `TTL`.
For new work the ledger checks time under its lock. Future snapshots
and snapshots older than `MAX_AGE` seconds fail. Evidence ages advance to
that time. Invalid, stale, future or reset quota observations exclude their
pool. The same age bound applies to each status and window. The adapter
replaces snapshot availability and counts, then ranks all remaining candidates
with live holds included. It never redirects a pin. An excluded pin fails.

Start work only on exit 0 with `created`. The receipt gives the candidate
`id`, `model`, `effort`, `pool` and deadline (`expires_at` seconds plus
`nanos`). Stop before the deadline. A `deferred` receipt takes no lease.
On an uncertain write, retry with the same ID, byte-identical input, TTL
and model mapping. An active retry returns `existing` even after a quota cut.
It cannot extend the lease or authorize another start. Conflicting requests
and finished IDs fail. Errors exit 1. Discard output on error.

### Storage scope

Use one trusted directory on a local Linux filesystem for all cooperating
threads and processes. They must share a clock, mapping and current quota
source. Supply the latest observations on each call. The lock covers expiry,
ranking and commit. It cannot order external updates or detect a superseded
but still fresh quota file. No account selection or network calls occur.
The ledger keeps finished IDs and selected requests permanently.
The [assignment recorder](adapters/assignment-record/README.md) also stores
the exact snapshot and decision with the reservation for crash recovery.
It accepts model-input JSON with candidate or effort mappings. Run
`assignment-record recover ROOT ID ATTEMPT` to restore the original record
without starting work. Use it for small workloads. Call `Ledger::release` after work stops or let
the next operation reclaim expired holds.

### Lower-level Rust API

The following steps are useful for inspecting a projection or admitting
a known pool. A separate projection can go stale before admission.


Use [Quotas](src/admission.rs) with a single local Linux ledger. Map each
model to the same pool for every effort and writer. The ledger IDs are
`gemini` and `third-party`. Supply current [window observations](adapters/capacity/README.md)
and list required windows independently for each pool. Include only external
holds in window reserves. The ledger supplies local holds.

1. Call `Quotas::project` on a fresh, validated assignment snapshot. It replaces
   availability and capacity, preserving the task, timestamp and evidence.
   Unknown and overcommitted pools drop out. An excluded explicit choice
   returns an error. At equality the candidate stays in v1 with no free unit.
2. Run `selection::select`. For a selected model, call `Quotas::admit` with
   its pool, the latest quota observations and a unique assignment ID.
   The ledger checks freshness and capacity under its directory lock.
3. Start work only on `Reservation::Created`. Retry uncertain writes with the
   same ID. Stop by the lease deadline and call `Ledger::release` after work
   stops. A quota reduction leaves live leases intact until release or expiry.
