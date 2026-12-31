# Verify a launch

Run the reader locally as the operator with read access to the existing SQLite
databases. Use identifiers from the original assignment receipt. Never copy a
live database, its WAL or its credentials into a checkout or CI. SQLite can
create or update WAL and shared-memory sidecar files in the database directory
even for a read-only connection. The reader needs normal locking and a current
view of the WAL. Keep the directory private.

```sh
launch-proof t3 "$T3_DB" "$THREAD_ID" "$RUN_ID"
launch-proof github "$ATTEMPTS_DB" "$QUEUE_TASK_ID" "$ATTEMPT_ID"
```

A successful read prints a JSON object. Compare the receipt with the reserved
settings using `Evidence::compare(instance, model, effort)`. Use the actual
launcher instance name, such as `codex-auto`. Without that comparison the
CLI verdict describes only the launch record and its associated turn.

- `model_confirmed` requires one completed T3 run, attempt and timed turn,
  matching identities, a single matching model in the turn and its complete
  main-agent token report, and positive output tokens.
- `mismatch` identifies conflicting settings. Stop expansion and investigate.
- `unconfirmed` includes partial usage, an active run and a registered GitHub
  attempt. A gateway registration alone cannot confirm provider execution.
  Keep uncertain capacity reserved until independent reconciliation.

The reader checks the launch effort against the reservation when supplied.
Neither source independently reports applied effort in the supported fields.
`observed_effort` stays null. An unknown identity, incompatible schema, or
multiple turns or attempts fails the read. Resolve those cases separately.
No result authorizes a new launch or releases an existing reservation.

Run `cargo test --locked` in this directory to exercise both projections
with temporary SQLite files.
