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

The optional third path supplies a current Codex capacity observation.
Without it the producer still checks the catalog and publishes a cut.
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

## When the result defers

- The producer queries the current T3 catalog without requesting a provider
  refresh. It checks each rotating slot's own listed model and effort,
  refusals, sign-in boundary, and listing expiry. A merged list can contain
  a model available on only one slot. A failed relist can retain old rows.
  The listing must remain valid through the 600-second inventory lifetime.
- The roster always retains every configured slot. The producer excludes
  signed-out and disabled slots from `verified_on_rotation`. The current
  planner requires certification and usable windows on the full roster.
  Such a slot therefore keeps executable pairs out of the inventory until
  the roster qualifies again. A model missing on a rotating slot disqualifies
  that model across the rotation. The wrapper can forward on its current
  account when it finds no matching slot.
- Normalized account and window readings must pass the 600-second limit.
  Codex needs a weekly or 30-day window, which can be its primary. If a
  secondary exists, the shared inventory requires it on all slots. Mixed
  layouts can therefore defer. The wrapper's new-session threshold also
  applies. Account timestamps never renew individual windows.
- The producer uses the ranker's model measurements and the report's
  mapping version. It links only exact model and effort matches within
  seven days. It excludes coding-agent records without a verified agent
  binding. Missing measurements retain the existing ranking policy.
- Provider room and `t3-agent-pool --local-status` independently constrain
  free jobs. The smaller free count wins. Missing local status or a missing
  `new-work` executable closes admission. The producer never invokes
  `new-work` or claims a place. A launcher must enforce all placement,
  project, and work controls again.
- Pending transactions and unresolved attempts, even expired ones, close
  admission. Reconcile through the existing dispatcher before refreshing.
  A zero ceiling denies new work. Counts on cuts without authority carry
  no observation. Other configured pools remain closed.
- The snapshot cannot freeze another process. Refresh after any change
  in roster, sign-in, catalog, holds, or work. Recheck under the dispatcher's
  authority before any future launch integration. Never copy a shadow into
  an enabled installation.
