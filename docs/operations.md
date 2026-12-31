# Operating the assignment router

The operator owns one Linux host, its local clock, its release files and
one durable journal. Coordinate every participating caller through the
same launcher and journal. A second host with a copy of the files cannot
share this reservation authority.

## Where the choice is made

| Caller or setting | Selection owner | Integration boundary |
| --- | --- | --- |
| New assignment submitted to the router | Rust planner, then dispatch ledger | The committed target goes directly to the launch command. A preview grants no capacity. |
| New T3 worktree | Installed T3 CLI | The router sends the provider instance, model and provider-specific effort. Codex uses the default service tier. |
| T3 composer, MCP launches, workflows and child tasks | Their caller or T3 defaults | These entry points must explicitly submit to the router to participate. Direct calls retain their own selection. |
| T3 project override or configured fallback | T3 operator | The launcher declines the project. A router request can instead carry a pin on an otherwise eligible project. |
| Open thread, resume or in-place follow-up | Existing provider session | Route only new work. Never change the thread to recover a missing receipt. |
| Provider account and session placement | Harness Switch and the official CLI | Observe usage and model support. Keep the provider's account choice and login material outside the planner. |
| Public GitHub patch order | Router, then engineering queue eligibility controls | Send explicit settings and a pinned revision. Compare the saved intent with the registration and eventual execution. A queue hold remains authoritative. |
| Scheduled default writers and legacy admission scripts | Host operator | The launcher does not write defaults or depend on a placement wrapper. Confirm any legacy writer is inactive for the participating caller. |
| Original offline selector | Replay tools | Preserve the v1 fixtures and their score rules for replay. Production ranking uses task fit, quality, cost, latency and quota pace. |

The initial automatic inventory is limited to the approved Codex models.
The planner and T3 launcher also represent Claude Code and both Antigravity
pools. They require a separate trusted catalog, usable status for every
applicable window, an approved provider instance and independent release
evidence. GitHub patch dispatch supports the queue's Codex and Claude
programs. A provider with missing evidence stays outside the release.

## Release one consumer

1. Record the exact reviewed head, base and merged tree, required checks,
   reviewer, rollback target and any holds. A missing required check,
   unknown deployment path or unresolved review prevents activation.
2. Follow the [installation instructions](../adapters/dispatch-launch/README.md).
   Stage the executable beside the prior release. Save the binary digest,
   report digest and mapping version privately. Restrict files to the operator.
   Verify that switching the executable and switching back leave open
   sessions and journal data intact.
3. Preview the actual inventory with dispatch disabled. Verify the approved
   catalog, roster, every applicable reset, concurrency and external holds.
   Run the interrupted, repeated, depleted and stale cases on disposable
   storage. Do not copy real prompts or account data into CI.
4. After release approval, enable just the reviewed project and caller.
   Start a real assignment, then check the first run and reconcile it.
   Repeat with a pin. For each trace retain the opaque assignment ID, time,
   policy and evidence versions, target, reasons, fallback, observed model,
   requested and observed effort, usage, completion and independent outcome.
   Leave unobservable facts unknown. A launch option alone cannot prove
   the provider applied it.
5. On mismatched settings, duplicate work, quota overrun or missing proof,
   pause and restore the old caller for new work. Reconcile outstanding
   work under the original identity. Archive the prior release and journal
   together. Do not reset counters, erase decisions or clear a hold to
   make a retry possible. Retain the journal while any reservation, audit
   or recovery depends on it. This version has no automatic pruning.

## Which new T3 assignments can use this release

Use the launcher for a new, independent worktree from `origin/main` in
the approved project. A direct `t3 thread start`, `t3_thread_launch`,
`create_threads` or `delegate_task` call can still use its own options or
defaults. Replace the eligible call with one `dispatch` and keep its
assignment ID. Pass explicit choices as a pin. Defer an unavailable pin.
Never start the same work through another entry point after a deferral
or uncertain reply. Keep existing sessions, shared checkouts, other bases
and requests requiring unsupported launch options on their original path.

## Read a decision

Set `router` to the exact installed executable and `id` to the original
opaque assignment ID. The following view shows the requested settings
alongside observed completion data without printing the thread identifier.
Keep the output private.

```sh
record=$("$router" inspect "$id") && printf '%s\n' "$record" | jq -e '
  .attempts[] |
  .decision.observation as $event |
  (if .decision == null then "deferred"
   elif $event == null then "unconfirmed"
   elif $event == "confirmed_no_start" then "confirmed_no_start"
   elif $event.stopped then "stopped" else "started" end) as $state |
  (if $state == "stopped" then $event.stopped else null end) as $stop |
  {attempt, state: $state, decided_at, resolved_at, requested: .decision.target,
   policy: .decision.policy_version, evidence: .decision.evidence_version,
   reasons: .decision.reasons, mismatches: .decision.mismatches,
   model: $stop.actual.model, effort: $stop.actual.effort,
   outcome: $stop.outcome, usage: $stop.usage}'
```

Check the full record for a deferral, confirmed no-start or incomplete
run. A null observed effort means it is unknown. A successful outcome
records execution. Assess the work independently against its brief.

## Recover a missing T3 receipt

Keep the original assignment ID, claim, journal, receipts and hold. Use
the exact installed version that accepted the assignment. Set `id` and
`attempt` to the original values and inspect the same attempt before and
after reconciliation.

```sh
(
  "$router" inspect "$id" || exit $?
  status=0
  "$router" reconcile-t3 "$id" "$attempt" || status=$?
  "$router" inspect "$id" || exit $?
  exit "$status"
)
```

A recovered `.verified` file identifies a thread and its first run.
Reconciliation can still exit nonzero while completion evidence is
missing. If the attempt has a reservation and `resolved_at` is null, keep
it held even after expiry. Retry reconciliation on the same identity once
evidence arrives. Escalate conflicting records to the operator and preserve
the pause. For a resolved attempt check the recorded outcome separately.
See [recovery and rollback](../adapters/dispatch-launch/README.md#reconcile-and-roll-back)
for the identity checks and GitHub procedure.

## After a completion

An available slot alone is insufficient. Check that every applicable
usage reading is newer than the whole second of the last relevant
resolution. A timestamp equal to that second cannot establish ordering.
Wait for the next genuine observation if any required window is older,
undated or inconsistent. Preserve the journal and the original source
timestamps across restarts.

## Restore after a controlled rollback

1. Stop new submissions and check queued work, both ledgers, previous
   caller, release digests and all existing holds. Obtain independent
   clearance and a separate operator decision for the exact scope.
2. Keep every enable file absent. If the owner needs fresh Codex status
   after a deliberate rollback pause, first verify ownership of that
   exact pause and rule out intervening requests. Under exclusive
   `launcher.lock` then `spawn.lock`, the owner may archive that pause
   without replacing any prior record. Leave any other hold intact.
3. Release both locks. Once observations are due, run
   [the installed observer](../adapters/dispatch-launch/README.md#observe-older-codex-sessions).
   It takes the launcher lock itself. Recheck that all opt-ins remain off
   and no new hold has appeared.
4. Under the same lock order, verify the approved inventory, overrides,
   resource limits, complete roster, resets, usage and ordinary and pinned
   previews. Repeat the checks against stable data newer than the final
   stop. Require an intact journal and reservation ledger. On any failure
   leave dispatch off. Restore only the approved scope, with the consumer
   enable file last. Verify the files and both ledgers after publication.
5. If interrupted, preserve intermediate records. A written proof can
   precede enablement. If the final link might exist, treat dispatch as
   active and pause before investigating. Check actual state before any
   retry. Apply fresh admission checks to every subsequent assignment.

## Evaluation after live verification

Wait for independent verification of live decisions, execution, outcomes and
rollback before starting either study. Keep experimental results outside
the production ranking path.

### Offline classification

[Issue 5](https://github.com/TogetherWeOwn/task-model-router/issues/5) covers
an optional classifier on synthetic public examples. Use the existing Rust
replay and a recorded distribution over allowed classes. Define expected
classes and acceptable choices first. Keep a separate unseen set.
Allow abstention. Preserve explicit classifications and continuations.
Missing, stale, malformed, uncertain or conflicting advice must reproduce
the baseline. Advice can reorder only eligible pairs. Test deliberately
wrong advice, repeat the replay twice and check identical output. Report
corrections, regressions, abstentions and constraint violations per case.
Keep the experiment off by default. Synthetic outcomes establish behavior
only. Do not send examples to providers or enable dispatch for this study.

### Historical assignment outcomes

Use a separate private, authorized sample with known acceptance checks.
Stratify assignments by class, capability and difficulty. Keep related
revisions together when splitting the tuning and validation sets.
Compare the shipped policy and eligible alternatives on matching starting
revisions and budgets. Preserve explicit selections and original holds.
Mark absent counterfactual results as unknown. Compare task acceptance,
retries, elapsed time and measured allowance per accepted task. Report
missing usage, ambiguous outcomes and coverage by stratum. Do not infer
an applied effort from launch options. Validate any candidate policy on
the untouched set, require independent review and keep the shipped policy
available for rollback.
