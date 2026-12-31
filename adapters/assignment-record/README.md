# Admit and record a synthetic assignment

Use Rust 1.89 or newer on Linux. Run this example from the repository root.
Build both binaries together. Keep the supplied `outcomes` executable beside
`assignment-record`. Use a private, disposable directory on a local filesystem.

```sh
(
  set -eu
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  cargo build --offline --locked --manifest-path adapters/assignment-record/Cargo.toml --bins --target-dir "$work/build"
  bin="$work/build/debug"
  now=$(date +%s)
  sed -e "s/1780315200/$now/" -e "s/1780228800/$now/" cases/02a.input.json > "$work/input"
  cat > "$work/quotas" <<END
gemini model velpin
gemini status true $now hour
gemini window hour $now $((now+600)) 3 1 1
END
  for job in job1 job1 job2; do
    "$bin/assignment-record" admit "$work" "$job" try1 60 60 "$work/quotas" < "$work/input"
  done
  "$bin/outcomes" finish "$work/outcomes" job1 try1 incomplete
  "$bin/outcomes" status "$work/outcomes" job1 try1
  "$bin/outcomes" finish "$work/outcomes" job1 try1 success
  "$bin/outcomes" finish "$work/outcomes" job1 try1 success
  "$bin/outcomes" export "$work/outcomes"
)
```

Expect `created` and `existing` for `velpin-low` with the same deadline.
The second job gets `deferred`. Status prints `incomplete`. Export prints
one row ending in `success` and one two-field row without a result.

## Use model-input JSON

Pass the complete synthetic output to the same command.

```sh
assignment-record admit ROOT ID ATTEMPT TTL MAX_AGE QUOTAS < model-input.json
```

The object contains a bare v1 `snapshot`, a preview `decision` object,
`reports`, `candidate_buckets`, and `pacing`. The adapter ignores the preview,
reports, and pacing when ranking. It ages the evidence, replaces availability
and counts from the quota file, and includes live holds under the ledger lock.
The recorder saves the resulting v1 snapshot and decision.

`candidate_buckets` must map every snapshot candidate ID exactly once to
`gemini` or `third-party`. Each value must agree with the quota file.
For example, use `{"kite-high":"gemini","kite-low":"third-party"}` for two
efforts of model `kite`. Add these mapping rows alongside the status and
window rows for both pools.

```text
gemini model kite high
third-party model kite low
```

Alternatively, map the candidate IDs directly.

```text
gemini candidate kite-high
third-party candidate kite-low
```

Use `low`, `medium`, or `high` for effort. Include only candidate and effort
rows that match this snapshot. Duplicate keys, conflicting matches, and
missing mappings fail before reservation. All candidates in a pool compete
for the same units. The legacy `model NAME` row covers every effort.
With only legacy rows, bare v1 input still omits unmapped models.

## Admit and retry

Run `assignment-record admit ROOT ID ATTEMPT TTL MAX_AGE QUOTAS < snapshot.json`.
Use the [choose quota format and time limits](../../README.md#admit-an-assignment-offline)
and [recorder IDs](../outcomes/README.md#record-and-retry). Supply only synthetic
bare v1 or model-input documents up to 1 MiB including whitespace. All writers must use this adapter, the same root, clock,
model mapping and current quota source. Keep the entire root together.

* Start work only on exit zero with `created`. Stop before the Unix deadline
  in `expires_at` seconds plus `nanos`. Discard output on error.
* Retry an interruption with the same assignment ID, attempt, input bytes,
  mapping and TTL. Update quota observations as needed. A different attempt
  on the same assignment registers another source of outcomes. An active
  retry returns `existing` and never authorizes another start.
* A recorded deferral stays deferred and holds no unit. Use a fresh assignment
  ID for new work. Finished and expired leases cannot restart.
* Use `outcomes finish ROOT/outcomes ID ATTEMPT success|failure|incomplete`.
  Only registered attempts on selected assignments can report results.
  A late final can follow an interruption or lease expiry. The first final
  wins across attempts. Identical finals are harmless. Conflicting finals fail.
  Results do not release capacity. The ledger reclaims expired holds.
* Use `outcomes export ROOT/outcomes` for a complete replacement batch.
  Read the two absolute paths in each row to inspect the effective snapshot
  and decision. Keep the store while using these paths.

## Recover an interrupted admission

If the process died after reservation, recover the record with the original
assignment ID and attempt. You need the intact root, including the saved
request and ledger. You need no input, quota file, or TTL.

```sh
assignment-record recover ROOT ID ATTEMPT
outcomes status ROOT/outcomes ID ATTEMPT
```

Recovery exits zero with empty stdout after recording the committed selection.
It works before or after expiry, even if another job has reused the unit.
It never authorizes a start, extends a deadline, or adds another attempt.
Concurrent recoveries produce one export row. A wrong attempt or missing
committed selection fails. A recovered result stays missing until reported.

Changed input bytes, including refreshed evidence or preview metadata, still
conflict on `admit`. Use a new ID and current evidence for the next task.
An identical `admit` retry after expiry can repair publication but exits with
an error and prints no receipt.

The root lock serializes publication. Under the ledger lock, the router ranks
the candidates using current quotas, live holds and evidence aged to admission.
One ledger rename commits the lease, request identity, original attempt,
effective snapshot and decision. A retry can restore both documents in
`ROOT/requests/ID` even if another assignment has reused the unit.
Expiry and release end the hold and preserve the original deadline and choice.

The ledger keeps selected requests and their evidence indefinitely. Use a
small, trusted local store. Recovery covers process interruption. It does
not guarantee durability across power loss.

Run `cargo test --locked --all-targets --manifest-path adapters/assignment-record/Cargo.toml`
for the synthetic process tests.
