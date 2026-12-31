# Single-host dispatch state

Use one private local Linux directory for every T3 and GitHub caller.
All writers must use this library, the same clock, the same pool mapping and
one authoritative usage source. Keep the directory out of the checkout.
The host owns launch, process supervision and evidence collection.
This library makes no network calls and does no ranking.

## Admit an assignment

1. Call `Store::open(root)`. Use a globally unique opaque `Request.id` per
   assignment. Keep the consumer, optional session ID, task class, ordered
   capability list, pin and lease length unchanged across retries. A pin can
   restrict any combination of provider, model and effort. Omit an empty pin.
2. Call `store.admit(&request, 1, &offers)` with eligible offers in rank
   order. The first matching offer with capacity wins. Only
   `Admission::Created(attempt)` permits the caller to launch once. Check
   the lease deadline, status age, window ages and resets immediately
   before launch. If a delay leaves the evidence invalid, do not launch.
   Correlate the run with the assignment ID and attempt number. Stop
   by the lease deadline.
3. On a lost reply or error, repeat the same number or use
   `store.inspect(id)`. `Existing`, `Deferred`, inspection and recovery
   never authorize a launch. A decision without an observation means
   launch is uncertain. A missing decision means the attempt was deferred.
4. Use `store.reconcile(id, number, event)` with independent evidence.
   Report `Started` with the globally unique opaque run ID and observed
   settings. Report `Stopped` only after the run ends. Include the same
   run ID, terminal outcome and measured token counts if known. A terminal
   report can arrive first. Set each unobserved field of `Actual` to `None`.
   If only the launcher recorded effort, keep it in `decision.offer.target`
   and leave `actual.effort` unset. A partial terminal report keeps earlier
   independent observations. Conflicting observations fail. Leave unknown
   usage as `None`.
   Inspect `decision.mismatches` for changed provider, model or effort.
   An unresolved mismatch blocks new admissions across pools.
5. On restart call `store.unresolved()` and check each entry against the
   launcher. Expired and uncertain attempts continue to count. Report
   `ConfirmedNoStart` only after proving the launch did not happen and
   fencing any delayed launcher so it cannot start. Absence of a receipt
   or a timeout is insufficient. Only a deferral or confirmed no-start
   permits the next consecutive number, up to three attempts total.

For a pin mismatch, correct the inventory or use a new assignment for a
changed request. For full pools, wait for a release or a newer limit.
For stale, reset, missing, exhausted or superseded observations, refresh the
source. An interrupted attempt without a ledger commit can advance one
number. Keep all earlier attempts for late reports and audit.

## Supply capacity

Set `source_id` to a stable opaque identifier for the account that supplies
the pool. Use distinct Antigravity Gemini and third-party pools. Do not
offer capacity unless the launcher can honor that mapping. Account selection
stays with the host. Use `store.observe(&capacity)` for cuts or blocked pools
that the ranker omits. Admission also records observations on a deferral,
a fallback or an identical request replay.

Use Unix seconds for status and window times. Supply a trusted freshness
limit, the complete required window list and all applicable observations.
Previously observed applicable windows cannot disappear. Status and
window times advance independently.
At equal timestamps the stricter limits apply. Keep usage cumulative until
a new sample reaches the previous reset. Conflicting or older data can
defer work until a later complete observation.

For Claude, supply shared windows and the applicable family window.
The names `seven_day_fable`, `seven_day_haiku`, `seven_day_opus` and
`seven_day_sonnet` identify family windows. You can prefix each window name
with an opaque slot ID and a dot. Keep that prefix stable across families.
All other windows are shared. Use the same source ID across an account.
For a single managed Claude rotation, the reserved IDs
`rotation.claude.fable`, `rotation.claude.haiku`, `rotation.claude.opus`
and `rotation.claude.sonnet` share one concurrency limit and shared
window history. Use these IDs when a family has no separate window.
Publish availability for each family and apply account outages to all
families. The inventory must map each model to its correct family.

For `rotation.codex`, name every window with a stable 32-character
lowercase hex slot prefix and a dot. Only after verifying the complete
roster and explicit sign-out, call
`Capacity::require_codex_sign_out(slot, cache_at, captured_at)` for that
slot. Supply the cache and capture times in Unix seconds. Recheck
`oldest_sign_out()` against the freshness limit before launch. The other
slots must still supply real windows. Keep the same source and ceiling.

The existing required-window list stores the reserved entry
`@out/<slot>/<cache-seconds>/<capture-seconds>`. Each entry counts toward
the 16 requirements. The store retains the latest sign-out alongside all
previous window requirements and readings. A returning slot needs readings
strictly after its last sign-out capture. Launches keep their original
window applicability through reconciliation and restart. Older readers can
inspect and reconcile these journals, but an older writer cannot satisfy
the reserved requirement for new admissions. Do not mix writers.

Set `ceiling` to the concurrent jobs allowed after external holds, including
the jobs managed by this store. Exclude local reservations from external
counts. Percent windows block at 10,000 basis points. Metered windows
subtract each applicable unresolved assignment's original unit cost.
If a meter appears after admission or replaces a percentage, an existing
assignment can lack a cost for it. In that case, admission waits until
the host reconciles the assignment. A confirmed no-start frees the hold.
After the store reconciles a stopped run, each applicable window needs a
sample from a later second. This applies to percentage and metered
windows, including windows first reported after the stop. The reserved
account and family determine which windows apply. If the observed
provider or model differs or is missing, the store also requires later
samples across all accounts and pools of the observed provider. An
unknown provider extends this requirement to all providers. The store
uses the recorded reconciliation time on every admission, including
after a restart. An effort change alone keeps the original quota scope.
Percentages do not predict the cost of the next assignment.

## Storage and verification

The root lock serializes recovery and updates. A synced journal records
assignment history, observations and the pending operation. The existing
reservation ledger commits selection and evidence together. After a crash,
the next call recovers the pending choice from ledger history or repeats a
pending release. The ledger counts live leases. Unresolved attempts include
those same leases and any expired runs still awaiting reconciliation.
Admission checks both counts without adding them.

Retain the complete directory. Use this implementation for small workloads.
History is permanent and each write replaces the journal. Keep the directory
private and intact. Recovery covers process interruption. It assumes
working storage, local file locks and atomic rename.

Use opaque IDs of 1 to 255 bytes. Use only ASCII letters, digits, dots,
hyphens and underscores. The IDs `.` and `..` are reserved. Supply sanitized
codes for metadata. Never place credentials, prompts, account names or raw
status in any field. A token validator cannot identify a secret disguised as
an ID. Each request accepts at most 64 offers with 1 to 16 reason codes of
up to 64 bytes each. Lease duration is 1 to 3,600 seconds.

Run the synthetic integration driver from the repository root.

```sh
cargo test --locked --manifest-path adapters/dispatch-state/Cargo.toml --test dispatch
```

The driver races separate processes, kills workers during admission and
release, interrupts publication after a ledger commit and waits for a real
lease to expire. It never invokes a provider.
