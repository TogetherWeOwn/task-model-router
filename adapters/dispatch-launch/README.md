# Launch a new assignment

The host operator runs `task-model-router` at the point where a new assignment
would otherwise be sent to T3 or the public engineering queue. The command
selects a pair, reserves capacity, checks the destination again and invokes
the installed program. It accepts a task class and constraints from the caller.
It does not classify the brief. Existing sessions stay with their original
dispatcher. No background process changes T3 settings.

## Install on one Linux host

Use the independently reviewed merge and wait for its CI. Build from the
repository root. Preserve the prior executable before each atomic update.

```sh
umask 077
cargo build --release --locked --manifest-path adapters/dispatch-launch/Cargo.toml
state="$HOME/.local/state/task-model-router"
install -d -m 700 "$state" "$state/releases"
version=$(git rev-parse HEAD)
install -m 700 adapters/dispatch-launch/target/release/task-model-router "$state/releases/$version"
"$state/releases/$version" preview assignment.json
```

All consumers share this private directory, the local clock and the same
operator. Keep it on durable local storage. Do not mix direct admissions
from other binaries into its `ledger` subdirectory.

- Create `identity.key` once from 32 random bytes with mode 0600. Reuse it for
  [harness usage](../harness-usage/README.md). Rotating the key changes every
  account identifier and requires draining and reconciling outstanding work.
- Put the verified [Artificial Analysis report](../artificial-analysis/README.md)
  in `report.json`. Retain the report under its SHA-256 digest for later audits.
- For live T3 Codex inventory, supply the operator's private list of
  [approved model and effort pairs](../router-inventory/README.md) as
  `approved.json`. Set `t3.inventory.json` to `{"source":"installed"}`.
  The launcher checks local room and reservations, the installed provider,
  T3's live options, all rotating accounts, and each quota window. It
  checks the rotation and supported target again after reserving. Missing
  evidence blocks dispatch. Examine `gaps` in the preview.
- Other callers must publish a trusted [inventory](../route-plan/README.md#trusted-inventory)
  as `t3.inventory.json` or `github.inventory.json`. Use a private file and
  rename it into place after validation. When publishing operator files,
  take an exclusive flock on `launcher.lock` in the state directory for the
  replacement. Never hold that lock when calling the router. For an
  immediate stop use `pause`. Refresh external work, holds, roster,
  model availability and all window observations before dispatch. Preserve
  the time of each observation. Never renew a timestamp by copying old data.
- The service account needs the installed T3 CLI and access to its local
  projections, or the installed engineering-task command and queue controls.
  Do not add a provider login to the router.
- New launches require a file named `t3.enabled` containing the one approved
  T3 project ID or `github.enabled` containing the one approved repository name.
  Keep both absent through shadow verification. A separate `routing.hold`
  blocks both. An operator can scope the first release to one consumer.

## Observe older Codex sessions

A running wrapper from before per-window timestamps can still publish an
undated window. Keep that session intact. On a private installation an
operator can maintain a separate status cache using the installed program.

```sh
install -d -m 700 "$state/observations"
"$state/releases/$version" observe-codex
```

The command checks the normal rotation before and after the supplemental
read. Only the middle status subprocess receives the observation directory.
No launch receives it. An account hold, unknown rotation or missing result
stops the check. The wrapper decides when each reading is due. Keep this
directory across invocations, including failures. A new cache needs a reading
after the recorded sign-in. An observation can supplement a missing date
or effort list only under the [matching rules](../router-inventory/README.md).
The status result confirms a read, never permission to start. Inspect the
inventory after the read. Even a one-second disagreement about a reset
prevents combining those readings. Wait for fresh, matching observations.
Keep the original reset and observation times intact.

For automatic observation on new attempts, put the same approved project ID
in a private `observe.enabled` file and use installed T3 inventory. Keep
that opt-in separate from `t3.enabled`. A replay of an existing attempt
does not request new status. Preview reads the existing metadata only.
Automatic observation requires a fully active rotation. If a slot signs
out, that optional probe stops before reading the separate cache. The
ordinary inventory can use verified sign-out evidence without the probe
when every remaining slot independently has complete, fresh evidence.

## Run and inspect

This example describes a fresh review with a model pin. Omit the pin for
ordinary automatic selection. Every assignment needs a unique opaque ID.
Keep prompts, personal details and account names out of metadata.

```json
{
  "task": {
    "request": {
      "id": "review-42",
      "consumer": "t3",
      "task_class": "review",
      "required_capabilities": ["tools"],
      "pin": {"provider": "codex", "model": "gpt-6.2-sol"},
      "ttl_seconds": 1800
    },
    "attempt": 1
  },
  "destination": {"consumer": "t3", "project": "mcp:project"}
}
```

Use the reviewed executable for every command in one release.

```sh
router="$state/releases/$version"
"$router" preview assignment.json
"$router" dispatch assignment.json < private-brief
"$router" inspect review-42
"$router" reconcile-t3 review-42 1
```

Preview checks the current inputs. Admission also checks existing holds and
overlapping work under the shared lock. Treat the committed target in the
record as authoritative. The ranking lists the eligible pairs and blockers.
Both inventory modes recheck capacity after waiting for the project lookup
and for any prior operator action. Installed mode verifies that the provider
settings and wrapper identity still match the original catalog. The last
project read and process creation gate both refuse lock contention. The launcher
checks the enabled scope, holds and deadline immediately before spawning.
A detected withdrawal records a confirmed no-start. External providers do
not share the launch lock. Changes after the final reads still require
reconciliation. Only a newly created
reservation can start a process. A repeated request can
return the original record. It cannot grant a second start.

T3 launches go through the installed `t3 thread start` command.
The installed inventory checks host resources directly. The launcher passes the selected
provider, model and effort and uses a new worktree from `origin/main`.
The title and branch contain a stable digest of the assignment and attempt.
Existing sessions, project overrides and configured fallback selections keep
their existing controls and are outside this entry point. Global defaults
remain untouched.

GitHub accepts public patch work only. Supply `consumer` set to `github`
in both locations. Set `repo` to an eligible TogetherWeOwn repository,
`revision` to the full commit ID, `checks` to approved public acceptance
commands and `public_approved` to true only for authorized public work.
The brief and check output may become public. The queue retains its own
eligibility, limits, and holds. The command uses `engineering-task submit`
with explicit harness, model, effort and order ID. Only programs accepted by
the queue can run there. An accepted order is still pending. Leave this
consumer disabled without independent execution and terminal evidence.

## Reconcile and roll back

A valid acceptance receipt identifies the new T3 thread or GitHub order.
A missing or invalid receipt after process creation means launch is uncertain.
Keep its hold, even after expiry. Check the original assignment with
`inspect` and the authoritative dispatcher. Preserve all receipts, claim
files and ledger records. Never resubmit the same job under a new ID to
recover from a timeout. Only a deferral or a proven no-start permits a new
attempt, up to three total. A failed, cancelled or ambiguous turn requires
operator reconciliation under the [store contract](../dispatch-state/README.md).

The durable claim binds the attempt to its destination and the digest of
the trimmed brief. T3 reconciliation checks the project, worktree branch,
creation time, first run and its exact user message. It can recover a lost
acceptance reply from that unique match. The recovered thread and run
are stored together in a private `.verified` file before releasing the
reservation. The launcher's `.json` receipt is retained separately, even
if it arrives after recovery. A conflicting thread, run or message pauses
routing. Preserve both records for investigation. The command then reads independent
[execution evidence](../launch-proof/README.md) and compares it with the
reservation. Only a confirmed completed turn records a successful execution
and measured tokens. This outcome describes execution. Quality and independent
acceptance require separate evidence. Applied reasoning effort remains unknown
when the runtime records only the requested option.

After any reconciliation attempt, run `"$router" inspect review-42`
with the original ID. Check `resolved_at` on the same attempt. A recovered
`.verified` file confirms the identity even when `reconcile-t3` exits
nonzero because the completion evidence is still missing. A reservation
with a null `resolved_at` remains held. Wait for the missing evidence,
then repeat reconciliation with the same ID and attempt. Never infer
release from a receipt, a process exit or the passage of time.

For GitHub, run `"$router" inspect-github ID ATTEMPT`. It checks the
original order, dispatch round, and registered machine and run through
[github-receipt](../github-receipt/README.md). Local order inspection
cannot establish that the job finished or that no further rounds can start.
Keep the hold until the queue owner can prove closure and actual execution.

For a mismatch, duplicate, overrun or uncertain release, pause routing.

```sh
"$router" pause
"$router" inspect review-42
```

Pause persists a hold across restarts. A detected T3 selection mismatch also
pauses routing. Missing or conflicting Codex service tier evidence keeps
the reservation unresolved. An operator pause serializes with the final scope
check and process creation. It can stop a pending admission while an input
read or journal operation is blocked. A stalled launch reply also leaves
pause available. Already started work retains its reservation.
Switch the caller back to its previous entry point for new,
unassigned work only. Continue to reconcile accepted and uncertain attempts.
Keep the entire state directory and previous executable. Before any restart,
check for unresolved work, a compatible journal, verified fresh sources and
independent release approval. Preserve existing operator holds. Only the
operator responsible for a hold can archive it to reopen admission.
