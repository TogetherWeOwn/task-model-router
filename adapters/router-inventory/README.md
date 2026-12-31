# Refresh a private T3 shadow

Build this Linux adapter from the repository root. Run it as the operator
in the same trusted environment as the local wrapper.

```sh
cargo build --locked --manifest-path adapters/router-inventory/Cargo.toml
cargo test --locked --manifest-path adapters/router-inventory/Cargo.toml --all-targets
cargo fmt --manifest-path adapters/router-inventory/Cargo.toml -- --check
cargo clippy --locked --manifest-path adapters/router-inventory/Cargo.toml --all-targets -- -D warnings
```

Pass a private approval file and a new absolute directory outside the
installation. Use a trusted parent directory. Do not reuse a path after
an interruption. Only read the files after exit 0.

```sh
umask 077
shadow="$(mktemp -d)/capture"
adapters/router-inventory/target/debug/router-inventory refresh "$approval" "$shadow"
```

The optional third path supplies a current operator limit. The producer
allows at most one router assignment, even when the operator permits more.
The command prints a JSON status of `preview` or `deferred` with gap codes.
Both are read-only results. No result authorizes a start.

- `t3.inventory.json` follows the [route-plan contract](../route-plan/README.md#trusted-inventory).
- `catalog.json` records the T3 check time, the approved pairs, evidence
  links, opaque slot IDs, window states, local room inputs, active remote
  run count, and a review-task preview with the report digest. An empty
  `evidence` list means there was no usable direct link. A null
  `effort_order` means the T3 instance did not verify that option.

Keep both files private. To test a different task against the same report
and a fresh usage capture, run the [route-plan CLI](../route-plan/README.md#cli).

```sh
root="$HOME/.local/state/task-model-router"
route-plan preview "$shadow/t3.inventory.json" "$root/report.json" "$root/identity.key" < task.json
```

## Rust integration

Call `router_inventory::refresh(approved: &Path, capacity: Option<&Path>)`
inside the host's dispatch operation. It returns `Result<Refresh, &'static str>`
without writing files. Use the same capture for all three arguments to the
planner. The optional `Refresh::write_shadow` method is for private diagnostics.

```rust
let sample = router_inventory::refresh(approved, capacity)?;
let input = route_plan::Input { task, inventory: sample.inventory };
let plan = route_plan::preview(&input, &sample.snapshot, &sample.report)?;
```

The caller controls both paths. Keep `sample.audit`, reports, and errors
private. Use an error or deferral to stop the request. Never fall back to
an earlier capture. The launcher owns the admission lock and the final
check before starting a process.

## Input contract

Supply mode 0600 files. The producer reads the installed report, identity
key, and the private dispatch journal. It does not initialize the ledger,
recover transactions, replace installed files, change defaults, or call
a provider. It needs the local T3 settings, the installed read-only
`t3_official` client, and [harness usage](../harness-usage/README.md)
configuration and metadata. The operator owns all input paths.

The approval file is an array of distinct model rows with distinct efforts.
Approval includes the tools capability. Only `gpt-6.2-sol` and
`gpt-6.3-astra` on `codex-auto` with `serviceTier=default` qualify.
This synthetic example narrows approval to one pair.

```json
[{"model":"gpt-6.2-sol","efforts":["high"]}]
```

The optional capacity file is one JSON object. Use unsigned integers for
all fields except `accounts`.

| Field | Meaning |
| --- | --- |
| `accounts` | Array of every configured Codex slot ID under the installed key, including unavailable slots |
| `observed_at` | Unix second when the authority observed the ceiling and counts |
| `ceiling` | Verified concurrency limit safe if every launch lands on one slot |
| `external_in_flight` | All running Codex jobs outside the router, including local and remote work |
| `external_reserved` | Disjoint external Codex holds |

A trusted operator source must attest these fields. A thread limit, account
count, session count, and usage percentage cannot establish the ceiling.
The producer counts unended, unexpired harness-switch remote runs as a
lower bound on external work. It rejects a smaller count. It never adds
that lower bound to the supplied count.

## Optional Codex observations

Both admission and launch verification can read existing harness-switch
status metadata under `$HOME/.local/state/task-model-router/observations/codex`.
Keep the status-only state directory separate from live wrapper state.
The producer never runs a status probe or writes there.

The private directories and files must belong to the installation owner.
Use mode 0700 directories and 0600 files. The JSON filenames must exactly
match the rotating roster. Lock files are ignored. Both reads must agree.
A missing or unusable source leaves the live evidence and its gaps in place.

A slot can use a separate reading when its live window lacks fresh proof or
its effort rows are absent. Both accounts must be available. The listing
must be current after both sign-ins, agree with the live model map and
preserve existing efforts. Refusals block supplementation. Every window
must match by key, duration and exact reset. Each status reading needs its
own fresh timestamp after both sign-ins. Consumption cannot decrease
within a cycle. The producer uses whole readings and keeps the original
account timestamp, holds and new-session threshold. It records
`supplemented` per slot in the private audit.

## When the result defers

- The producer queries the current T3 catalog without requesting a provider
  refresh. It checks each rotating slot's own listed model and effort,
  refusals, sign-in boundary, and listing expiry. A merged list can contain
  a model available on only one slot. A failed relist can retain old rows.
  The listing must remain valid through the 600-second inventory lifetime.
- The roster always retains every configured slot. The producer excludes
  only signed-out slots from its rotation checks. The planner must also
  recognize signed-out slots to use the remaining rotation. A planner that
  checks every configured slot still defers. Other unavailable states block.
- At least one rotating slot must list the exact model and effort. A slot
  that lacks the model can stay in the pool only if its current list and
  catalog rows agree, no display name or alias matches, and it has no
  refusals. This relies on harness-switch's model and effort enforcement
  for new explicit requests. Unknown or partial effort support blocks that
  pair. Every rotating slot still constrains usage, including a slot that
  lacks the requested model. Recheck before launch because the wrapper can
  forward on its current account if the last matching slot disappears.
- Normalized account and window readings must pass the 600-second limit.
  Codex needs a weekly or 30-day window, which can be its primary.
  Each required long window must be present in this capture. The producer
  also requires a secondary in the inventory when every rotating slot has
  one. The wrapper's new-session threshold applies. Account timestamps
  never renew individual windows.
- The producer uses the ranker's model measurements and the report's
  mapping version. It links only exact model and effort matches within
  seven days. It excludes coding-agent records without a verified agent
  binding. Missing measurements retain the existing ranking policy.
- Local admission requires at least 170 GiB available on `/home`, 8 GiB
  available host memory and 4 GiB headroom in the T3 service slice after
  reclaimable file cache. The one-minute load and the count of running T3
  provider turns must each be below available parallelism. The producer
  queries the live SQLite projection read-only. Pending worktree setup
  blocks admission because markers can overlap turns. Missing observations
  also block. These checks do not claim a place.
- An active remote Codex reservation closes the serial slot. The operator's
  count must already include it. An expired or ended remote run consumes
  no place. An operator limit can only reduce the serial allowance.
  Without one, the ceiling of one expresses a router concurrency policy.
  No provider job count is inferred from quota percentages.
- Pending transactions and unresolved attempts, even expired ones, close
  admission. Reconcile through the existing dispatcher before refreshing.
  A zero ceiling denies new work. Counts on cuts without authority carry
  no observation. Other configured pools remain closed.
- The snapshot cannot freeze another process. Refresh after any change
  in roster, sign-in, catalog, holds, or work. Recheck under the dispatcher's
  authority before any future launch integration. Never copy a shadow into
  an enabled installation.
