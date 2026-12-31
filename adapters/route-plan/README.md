# Route one assignment

`route-plan` joins local [usage](../harness-usage/README.md), a saved
[Artificial Analysis report](../artificial-analysis/README.md), and trusted
executor inventory. [Ranking](../ranking/README.md) orders eligible pairs.
[Dispatch state](../dispatch-state/README.md) reserves one. The adapter never
runs a provider, changes a default, selects a login, or launches work.

## Rust API

Supply `Input { task, inventory }` and a fresh `harness_usage::Snapshot`
directly from `collect` or `normalize`. Only the host controls inventory,
report bytes, usage, clock, and storage. Treat the raw Rust results as private.

```rust
use route_plan::{Admission, Error, Input, Router, Snapshot};

fn reserve(router: &Router, input: &Input, usage: &Snapshot, report: &str)
    -> Result<Admission, Error>
{
    let (admission, _current_ranking) = router.admit(input, usage, report)?;
    Ok(admission)
}
```

- `preview(&input, &usage, report)` returns a redacted `Explanation`. It reads
  the system clock. It neither opens the store nor checks local holds.
- `Router::open(root)?.admit(&input, &usage, report)` returns
  `(Admission, Explanation)`. The explanation describes the ranking on this
  call. A rollback, reset, or mismatch can still change admission. Read the
  actual target from the returned attempt. On replay ignore the new ranking.
- Only `Admission::Created(attempt)` permits one launch. Check
  `SystemTime::now() < route_plan::launch_before(decision)` immediately before
  launch. This checks status and window age, resets, and the lease deadline.
  Apply exactly `decision.offer.target`. Fence delayed starts, stop by the
  lease deadline `decision.expires_at`, and correlate the assignment ID and
  attempt with independent observations. An error or lost reply leaves launch uncertain.
- `router.inspect(id)` returns an optional record. `router.unresolved()`
  returns every uncertain or running record, including expired leases.
  `router.reconcile(id, number, event)` records independent evidence and
  returns the updated attempt. These calls never authorize a start.

## CLI

Run the locked checks from the repository root. The [process test](tests/process.rs)
sets up a disposable local roster, shifts fixture times to the current cycle,
and exercises every command. The [routing tests](tests/routes.rs) use
`normalize` and race separate router handles.

```sh
cargo build --locked --manifest-path adapters/route-plan/Cargo.toml
cargo test --locked --manifest-path adapters/route-plan/Cargo.toml --all-targets
```

Run the resulting binary in the same environment as harness-switch. Use
private local files and a mode 0700 state directory. Keep the 32-byte raw
identity key stable. The [collector](../harness-usage/README.md) documents
its configuration paths. A task may supply only the request and attempt.

```sh
route-plan preview INVENTORY REPORT KEY < task.json
route-plan admit ROOT INVENTORY REPORT KEY < task.json
route-plan inspect ROOT ID
route-plan recover ROOT
route-plan reconcile ROOT ID ATTEMPT < event.json
```

`explain` is an alias for `preview`. Each success writes one JSON object
and a newline. Check the exit code and status. Discard output on a nonzero
exit. Retry an uncertain admission with the identical request and attempt,
or inspect its ID. Never execute a saved receipt.

## Input reference

All task, inventory, and event documents are UTF-8 JSON up to 1 MiB each.
Unknown fields fail. Times are unsigned Unix seconds unless specified.
Tokens consist of ASCII letters, digits, underscores, dots, and hyphens.
Use opaque IDs of 1 through 255 bytes other than `.` and `..`.
Keep prompts, paths, account names, and credentials out of these documents.

### Task

[task.json](fixtures/task.json) contains `attempt` and `request`. Start at
attempt 1. Advance by one only after deferral or a proven no-start, through
attempt 3. Reuse the exact request across attempts, including array order.
A session ID records identity only. Leave continuations with their existing
dispatcher or pin every established setting before submitting the request.

| Request field | Value |
| --- | --- |
| `id`, optional `session_id` | Unique assignment ID and optional opaque session ID |
| `consumer` | `t3` or `github`, matching the host inventory |
| `task_class` | `general`, `coding`, `review`, `agentic`, `coding_agent`, `finance`, `operations`, `legal`, `medical`, `engineering`, `economics`, `multilingual`, `quick`, or `triage`. Ranking also accepts `code`, `patch_review`, `agent`, `ops`, and `health` |
| `required_capabilities` | Up to 16 distinct tokens of at most 64 bytes |
| `ttl_seconds` | Integer from 1 through 3600 |
| Optional `pin` | Object with any nonempty subset of `provider`, `model`, and `effort`. Values match exactly. Omitted or null fields impose no constraint |

### Trusted inventory

[inventory.json](fixtures/inventory.json) has `schema_version` 1, `consumer`,
`max_capacity_age_seconds`, `max_evidence_age_seconds`, `mapping_version`,
`pools`, and `pairs`. Use the same capacity age when collecting usage.
Use one current authority per pool across all consumers. Publish every
pool, including cuts and pools with no allowed pair. Exclude router work
from both external counts.

| Pool field | Value |
| --- | --- |
| `pool` | `codex`, `claude`, `antigravity_gemini`, or `antigravity_third_party`. Providers are `codex`, `claude`, and `antigravity` for the last two |
| `accounts` | Nonempty list of distinct full account IDs from harness-usage for this pool. Must match the complete configured roster, including blocked slots |
| `observed_at` | Time the host verified this inventory, ceiling, and external counts. Advance with each new observation. Equal timestamps preserve stricter limits |
| `ceiling` | Trusted concurrent jobs safe even if every launch rotates to the same account |
| `external_in_flight`, `external_reserved` | Disjoint counts of other running jobs and holds across the rotation. Supply explicit zeroes only when known |
| `required_windows` | Additional shared window names required on every slot, such as Codex `secondary` |
| `required_families` | List of Claude families whose weekly window must exist on every slot. Use an empty array elsewhere |

List at most 64 executable pairs. Each row certifies support and permission
on **every** listed slot for the consumer. Omit an unverified pair. Never
infer entitlement from the benchmark mapping or cache. All efforts of a
provider and model must share one pool and family.

| Pair field | Value |
| --- | --- |
| `pool`, `model`, `effort` | Pool above and exact executable tokens up to 128 and 32 bytes. Provider, model, and effort together must be unique |
| `family` | Required for Claude, one of `opus`, `sonnet`, `haiku`, or `fable`. Omit or set null elsewhere |
| `effort_order` | Unsigned 16-bit ordering from the executor catalog. Lower means cheaper |
| `capabilities` | Array of supported tokens up to 64 bytes each |
| `evidence` | Array of objects with `source` and `record_id` verified for this provider, pair, and agent setup. Use an empty array for unknown evidence |

`REPORT` is the importer's saved version 1 report, catalog 1.
[report.json](fixtures/report.json) shows the subset read by the ranker.
The join requires matching model, effort, mapping version, source, and record
ID. An exact link can identify one coding-agent setup among several
mapped to the same pair. Multiple competing setups contribute no agent
measurements. The ranker handles missing and stale evidence. The SHA-256 digest of
the exact report bytes identifies the evidence version. Keep the report
private. The fixture identity key is 32 repetitions of byte 42 for synthetic
slots only. The fixed fixture dates will go stale outside the tests.

### Reconciliation events

Supply one of these JSON values on stdin. The run ID must be globally
unique. Omit unknown actual settings and unmeasured usage. Outcomes are
`success`, `failure`, `cancelled`, and `timed_out`. A terminal report releases
the hold. Use `confirmed_no_start` only with independent proof and after
preventing a delayed start.

```json
{"started":{"run_id":"run-42","provider":"codex","model":"kite","effort":"xhigh"}}
```
```json
{"stopped":{"actual":{"run_id":"run-42"},"outcome":"success","usage":{"input_tokens":120,"output_tokens":30}}}
```
```json
"confirmed_no_start"
```

## Output reference

| Status | Additional fields |
| --- | --- |
| `preview` | `explanation` |
| `created`, `existing`, `deferred` | `id`, `attempt`, `explanation` (null on replay) |
| `inspection` | `record` or null |
| `recovery` | `records` array |
| `reconciled` | `id`, `attempt` |

An explanation contains numeric `policy_version`, `evidence_version`,
`deferral` (null, `empty_inventory`, `pin_not_found`, or `no_eligible_choice`),
and ordered `choices`. Each choice has `target` (provider, model, effort),
`pool`, nullable `issue`, nullable `score_bps`, nullable `basis` (quality,
cost, latency), and `blockers` with `reason` and `retry` codes.
Basis values are `direct`, `proxy`, or `no_usable_measurement`. Issue codes
are `roster_changed`, `account_unavailable`, `missing_window`, `unusable_window`,
`exhausted`, and `window_limit`. See [the redaction map](src/lib.rs) for
blocker codes and [ranking](../ranking/README.md) for retry conditions.

A record contains `id` and an array of `attempts`. Each attempt has `number`,
`decided_at`, `skipped` (dispatch blocks in offer order), and `decision`
(null for deferral). A decision has `target`, `pool`, string `policy_version`,
`evidence_version`, `reasons`, `launch_before`, `expires_at`, `state` (uncertain, started,
stopped, or confirmed_no_start), and `mismatches`. All three timestamps are
objects with `secs_since_epoch` and `nanos_since_epoch`. On dispatch blocks
follow the [store retry rules](../dispatch-state/README.md). An unresolved
mismatch requires reconciliation before any new work.

## Shared authority and dispatch compatibility

All admissions must pass through `Router` in one private local Linux
directory with one clock. `route.lock` covers the unresolved count, ranking,
observations, and store admission. Each unresolved attempt consumes one
pool slot across models and families, even after expiry. Ranking subtracts
that count once. Dispatch checks its own holds against the ceiling after
external work. It receives every eligible offer in order. Even excluded
projections publish cuts. An interrupted series of observations can publish
a prefix. Resupply current inputs before retrying.

Dispatch state at `4b6092a8` uses separate keys for `rotation.claude.opus`,
`rotation.claude.sonnet`, `rotation.claude.haiku`, and `rotation.claude.fable`.
The router lock and pooled count are required with that version. Dispatch state at
`29e9ee80` groups those keys for concurrency and shared observations, and
keeps the family suffix for applicable `seven_day_<family>` limits. Keep
the source IDs, the window suffixes, and the same ceiling on every projection.
Run the race, fallback, and restart tests on the combined revision. Check
journal compatibility before any upgrade. This adapter does no migration.
Never mix direct store admissions or different binaries in the directory.

Each projection includes every reported shared window and every reported
window for its family on every rotating account. A fresh roster must still
include signed-out Codex slots. Match the complete opaque IDs against the
inventory. Window names prefix the original name with 32 hex characters
of the slot ID and a dot. Prefix collisions block admission.

Only an explicit normalized Codex sign-out with a fresh cache can exclude
a slot from rotation. A missing slot or an entirely signed-out pool blocks
admission. The store retains earlier readings, requirements and shared
holds. Since the normalized snapshot omits the original sign-out time,
admission requires every returning reading to be strictly newer than the
last capture that saw the slot signed out. Preview cannot check that
journal history. The caller must keep the roster valid through launch.

Unknown scopes, stale readings, missing requirements, unusable rotating
slots, or more than 16 combined windows and sign-outs block the projection.
Percentages affect
pace and exhaustion only. A verified idle cycle has no pace delta. For
dispatch its deadline is the first second outside its freshness bound.
Previously recorded windows remain required whenever the slot rotates.
A roster or key change needs
a coordinated cutover with outstanding work reconciled and history preserved.

The host must keep inventory, configuration, and cache identity consistent
through launch. No local transaction can freeze external rotation or see an
unpublished quota cut. Recheck that the host can honor the target and roster
before launch. If it cannot, fence the launch and reconcile. An offline
reservation alone provides no evidence that work started.
