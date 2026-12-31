# GitHub receipt reconciliation

Use this adapter with a GitHub receipt from the router's
`engineering-task submit --target github --public --read-by-script` path.
The adapter supports public change orders on the original revision, their
first GitHub round, and one registered machine and Actions attempt.

Keep the assignment ID, dispatch attempt number, destination repository,
pinned revision, checks, and SHA-256 of the submitted brief available to the
caller across restarts. Hash the UTF-8 brief after the gateway's whitespace
trim. Read the current dispatch record with `Store::inspect(assignment_id)`.
Use the saved receipt with its `consumer` and `order_id` fields.

## Inspect from the command line

Build and call the reader with the gateway order state root and its attempt
registry. Use a private local process with read access to both sources.

```sh
cargo run --quiet --locked --offline --manifest-path adapters/github-receipt/Cargo.toml -- \
  "$ORDER_STATE_ROOT" "$ATTEMPTS_DB" < "$INSPECTION_JSON"
```

The executable accepts one UTF-8 JSON object of at most 8 MiB on stdin.
Send `record` as the serialized `router_dispatch_state::Record`. Send
`request` as an `InspectionRequest` with these fields.

| Field | Value |
| --- | --- |
| `receipt` | `{"consumer":"github","order_id":"route-…"}` from dispatch-launch |
| `attempt` | The dispatch-state attempt number for that receipt |
| `change` | `repo`, `revision`, `checks`, and `brief_sha256` for the submitted change |
| `completion` | Omit for local inspection. Supply a trusted `Completion` for terminal inspection. |

The reader checks the receipt against the reservation and the original order
against the caller's change. It checks the gateway's order digest, round
prompt and checks, and script-owned receipt marker. The registry evidence
binds the order round to the exact machine, repository, control commit, and
OIDC-bound Actions run. Request and registration settings must agree with the
reservation. The adapter checks both sources again before returning the report.

On exit 0, stdout contains one JSON report and a newline.

| Stage | What the reader established |
| --- | --- |
| `ordered` | The original order and first round agree. The registry has no matching attempt. |
| `registered` | One machine registration agrees with the order and reservation. |
| `bound` | The registry ties the machine to a specific Actions run. Provider execution is unknown. |
| `completed` | Independent terminal evidence agrees with the machine and Actions identities. |

An invalid, missing, ambiguous, or conflicting input exits 1 with a short
diagnostic and no report. A report describes the evidence at inspection time.
Keep the reservation in place for every CLI result. SQLite uses its normal
read-only WAL semantics. Run the reader with access to current WAL sidecars
and keep the registry and its sidecars private.

## Supply terminal evidence

Use an authorized observer to project a complete read of matching Actions
runs and the jobs in the exact run attempt. Set `matching_runs` and
`jobs_in_attempt` to those complete counts. The adapter requires one of
each. The `run` and `job` objects carry the identities, terminal states,
and conclusions from the GitHub read. Use the repository's numeric ID.
Use Unix seconds for the job timestamps and for `observed_at`. Take
`observed_at` after reading both records.

For a successful change, supply `verified_result` only for an accepted,
identity-bound gateway result. Use `patched` after the trusted patch
verification and `no_change` after the gateway's verified no-change path.
Bind it to the same `ExecutionId` and the original revision. Matching
Actions success alone leaves `outcome` unset. Matching terminal failure,
cancellation, and timeout are recorded as their corresponding outcomes.

Supply `provider_execution` only when a trusted official-program observer
can bind one completed, unretried execution to that same `ExecutionId`.
Include model, effort, and complete token counts when independently
observed. Leave unknown fields unset. The gateway's result `model` comes
from the launch spec. Its accumulated usage can be incomplete or include
program retries. Both fields need a source that establishes their scope
before the caller supplies them here. The JSON input does not authenticate
the observer. Keep the report and its source under the same private
operator trust boundary.

The adapter reports an independent settings mismatch even when the outcome
is successful. It confirms the settings only when provider, model, and
effort are all independently observed and agree with the reservation.

## Reconcile a closed order in Rust

Call `Reader::inspect` for the same read as the command line. Call
`Reader::reconcile_closed` only with a `ClosureAuthority` backed by the
order owner. Its proof must bind the order ID and digest, repository,
revision, and exact execution. The proof must establish that this was the
sole launch and permanently fence later launches, including queued starts,
reruns, retries, resumes, and later rounds. A status snapshot, a completed
Actions run, a deadline, and a temporary hold each leave that question open.
The current gateway evidence described above supplies no such closure.

`reconcile_closed` re-reads the order, registry, and dispatch record after
the closure check. It uses `Store::reconcile` to commit a single
`Event::Stopped` and release capacity. Replaying the same observation
returns the same stored attempt. The adapter leaves unknown actual fields
unset and preserves independently observed mismatches. Missing completion
or closure keeps capacity reserved. The adapter cannot declare no-start
or authorize another launch.

## Verify with synthetic data

```sh
cargo test --locked --offline --manifest-path adapters/github-receipt/Cargo.toml
```

The process tests use disposable order files, a SQLite registry, and a
dispatch store. They cover delayed registration, an interrupted reader,
repeated terminal reconciliation, and a replacement appearing across the
closure check.
