# How to prove a routing decision

The [offline contract](contract.md) answers whether a candidate fits an example.
A scheduler must also decide whether this assignment may start now.
A dispatcher has to show what ran. Only the last two steps can prevent two
workers from spending the last unit or detect a launcher that changed the effort.

## Release criteria

Start with the unmodified Artificial Analysis records, dated usage windows,
supported model options, original request constraints and the launcher's
independent run record. Keep these records private. Store one decision per
assignment and one launch observation per attempt. Report unknown usage or
outcomes as unknown. Do not copy the intended settings into the observed fields.

For every new assignment, rank the supported model and effort pairs in Rust.
Honor pins and preserve continuations. Use relevant task evidence, price,
speed and the most restrictive applicable usage window. Missing measurements
reduce confidence. A benchmark score alone cannot make a model ineligible.
Leave login and account rotation to the official programs and harness-switch.

Before dispatch, reserve capacity once across all participating launchers.
Compare the observed model and effort with the decision. Reconcile interrupted
attempts before retrying. Demonstrate fallback, restart and rollback on the
reviewed build. Stop expansion if any launch, capacity change or outcome
cannot be accounted for. Keep the prior dispatcher and the ledger available.

Prototype competing approaches on the same recorded inputs when a test can
settle a choice. Recommend the one that meets these checks and cite the
observations. Leave decisions about spending and changes to existing holds
with the operator. Run historical comparisons only after live verification.

## Design checks in priority order

| Term and precedent | Meaning here | What to ask the implementer to prove |
| --- | --- | --- |
| [Reservation](https://kubernetes.io/docs/concepts/scheduling-eviction/scheduling-framework/) | Hold capacity before binding a request to a worker. | Race both dispatchers for the last unit and count starts. |
| [Idempotency key](https://docs.stripe.com/api/idempotent_requests) | One stable ID identifies a request through retries. | Lose the receipt, retry and recover one decision without a second start. Reject a changed request under that ID. |
| [Control loop](https://kubernetes.io/docs/concepts/architecture/controller/) | Compare the intended launch with the actual run to decide what needs repair. | Restart after launch but before acknowledgment and recover the same run. |
| [Concurrency limit](https://kubernetes.io/docs/concepts/cluster-administration/flow-control/) | Bound simultaneous work separately from provider consumption. | Never translate a percentage into a count of jobs. Check both constraints. |
| [Filtering](https://kubernetes.io/docs/concepts/scheduling-eviction/scheduling-framework/) | Remove options that cannot legally or technically run. | A missing tool disqualifies a pair. A low benchmark alone does not. |
| [Scoring](https://kubernetes.io/docs/concepts/scheduling-eviction/scheduling-framework/) | Rank feasible choices for this assignment. | Vary the task, price, latency and effort separately and explain the resulting order. |
| [Client-side throttling](https://sre.google/sre-book/handling-overload/) | Defer work before sending it to an exhausted provider. | Record the window or refresh needed before another attempt. |
| [Trace ID](https://opentelemetry.io/docs/concepts/signals/traces/) | Join the decision, reservation, start and result using an opaque identifier. | Detect a different model or effort in the execution record without logging the prompt. |
| [Canary release](https://sre.google/workbook/canarying-releases/) | Enable a reviewed version for limited live work before expansion. | Restore the previous path and show that an in-flight job keeps its identity. |

Cluster schedulers separate filtering, scoring and reservation. A model's
future usage is less predictable than a fixed CPU request. Keep observed usage
separate from any estimate. Payment systems use idempotency keys to make
retries safe. A provider launch and a local write cannot share one transaction,
so a lost reply needs reconciliation. Reliability engineers limit initial
exposure with a canary. A successful canary establishes operation, not the
quality of a model that never ran.

## Verification sequence

1. Reproduce the [handoff](t3-handoff.md) tests on the exact candidate.
   Keep the required independent environments and resolve any failures.
2. Check input provenance, clock skew and reset boundaries. Reject older
   observations even if both snapshots would pass an age check.
3. Compare proposed choices against the current dispatchers without launching.
   Verify that explicit choices and ongoing sessions remain unchanged.
4. After independent clearance, observe an ordinary assignment and a pin.
   Exercise contention, empty capacity, stale input and restart. For each
   enabled consumer, reconcile starts with reservations and terminal results.
5. Exercise rollback before expansion. Keep redacted evidence in the
   [progress record](progress.tsv). A passing replay alone cannot close this step.
