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

## Evaluation after live verification

Keep [issue 5](https://github.com/TogetherWeOwn/task-model-router/issues/5)
separate until the live release, launch traces and rollback have all passed
independent verification. Then stratify historical assignments by class,
capability and difficulty. Keep validation tasks separate from tuning.
Use identical starting revisions, time budgets and held-out acceptance
checks for each approved model and effort. Report acceptance, retries,
duration and measured allowance per successful task. Track missing usage
and uncertain outcomes separately. Review any policy change against the
untouched validation set and preserve the prior policy for rollback.
