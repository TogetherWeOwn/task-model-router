# Harness usage

The `harness-usage` crate reads harness-switch's local usage evidence for the
router. It emits one status for each configured Codex or Claude Code account
and two for each Antigravity account, one for Gemini and one for third-party
models. The adapter reports fractional usage and timing evidence.

## Interfaces

Rust callers can use `collect(&LocalPaths, &key, max_age_seconds)` to read the
local wrapper configuration and usage cache, or `normalize` to validate and
transform supplied cache captures with a deterministic clock. Both return a
`Snapshot`. `PoolStatus::assess` evaluates the shared windows and a Claude
model family, with additional required windows supplied by the caller.

The CLI writes one version 1 JSON document followed by a newline.

```sh
harness-usage KEY_FILE MAX_AGE_SECONDS
```

Pass a private file containing 32 raw random bytes as the identity key. Reuse
the same key and configured account labels to correlate samples. Keep the key
and real quota reports private.

The root object has `schema_version`, `capture_started_at_us`, `captured_at_us`,
`max_age_seconds` and `statuses`. Each status has `account_id`, `pool`,
`account_state`, `cache_as_of_us`, `blocked_until`, `windows`, `shared` and
`model_families`. Only Claude Code has entries in `model_families`.

A window reports `name`, `scope`, `duration_seconds`, `reset_at`,
`observed_no_earlier_than`, `remaining_fraction`, `state` and `delta_bps`.
An assessment reports `state`, `remaining_fraction` and
`limiting_delta_bps`. Times without the `_us` suffix are Unix seconds.

## Local evidence and privacy

The collector reads wrapper configuration, managed account directory entries,
and `<state>/<cli>/<account>.json`. It applies explicit homes, the default
account setting, cordons and end dates. It ignores orphaned cache files.
It follows harness-switch's Linux XDG paths and `HARNESS_SWITCH_CONFIG`,
`HARNESS_SWITCH_DATA_DIR`, `HARNESS_SWITCH_STATE_DIR`, `CODEX_HOME` and
`CLAUDE_CONFIG_DIR` overrides. Run it in the same environment as the wrapper.
Use regular configuration and cache files in trusted local directories.

The adapter opens no provider programs or sockets. The installed
`harness-switch status --json` can refresh usage. Its report omits window
duration and observation time. The management API uses `updated_at` for its
quota timestamp, and harness-switch can advance that field after an empty
check. A partial update can also preserve earlier windows. The collector
uses neither surface to date a window. This behavior was checked against
harness-switch main at `9bbfcb9`.

Account IDs are HMAC-SHA-256 of the harness and configured slot label under
the local identity key. Both Antigravity pools share the account ID. Scope
the ID to this installation and key. Changing the key or label changes the
ID. The wrapper cache is keyed by slot label, so it cannot identify which
provider login was behind a reassigned slot. Harness-switch must invalidate
the old evidence when a slot is reassigned. Account names, home paths, model
catalogs and cache errors from external parsers stay out of JSON and stderr.
Unrecognized window names become stable opaque names and prevent assessment
of the affected pool until their applicability is known.

## Freshness and capacity

`cache_as_of_us` dates the wrapper's account record. It can reflect a sign-in
event or update to a different quota window. An enabled pool still needs a
recent account record with no newer sign-in uncertainty. Disabled, signed-out,
unpaid, cordoned, ended and blocked accounts are unavailable. A live
Antigravity block applies only to its own pool.

For each window, `observed_at` is the optional producer-stamped Unix second.
A partial update must preserve the earlier timestamp of any untouched window.
For legacy active windows, `reset_at - duration_seconds` is a conservative
lower bound on the reading time within that active cycle. The adapter reports
the exact or bounded value in `observed_no_earlier_than` and never substitutes
a collection time, cache modification time, or account-level timestamp.
The maximum age is inclusive at capture completion. The assessment rejects
future readings, invalid cycle timing, and readings at or after reset.
After a sign-in or a possible account change, a window must establish that
its reading came later. A partial update cannot revalidate untouched windows,
and a whole-second stamp in the same second as sign-in gives no ordering.
A legacy idle window
lacks freshness evidence. A timestamped idle window with zero use can pass
freshness. It has no reset and contributes no pace delta until it starts.

Codex's `primary` and any reported `secondary` preserve their recorded
durations, including single-window plans. Older Codex cache entries without
a duration keep their fractions and cannot supply pace. Claude Code and
both Antigravity pools require their shared five-hour and weekly windows.
Claude's reported Fable, Haiku, Opus and Sonnet weekly windows apply only to
their respective families. `scope` is `"shared"`, `"unknown"` or a value such
as `{"family":"opus"}`. Use the intended Claude family assessment when
routing a known model. Where policy expects a particular optional window,
require its name with `PoolStatus::assess` or check its presence in JSON.
The cache cannot establish the completeness of model-specific provider
data that harness-switch does not record, including non-account Codex limits.
Pool availability is independent of named-model entitlement.

Pace uses the linear cycle target from the router's offline pacing adapter.
The target is the elapsed share of the window, floored to basis points.
The signed delta is used basis points, rounded to the nearest basis point,
minus the target. An assessment takes the maximum delta and minimum
remaining fraction across all applicable windows. Those metrics describe the
evidence even when an account restriction blocks a pool. Use the assessment
state to gate use. An exhausted or unusable window cannot qualify.
An assessment describes the capture instant. Collect again for a later
decision. Freshness limits and reset boundaries still apply during admission.

The fractional data has no mapping to whole assignments. Use this evidence
for availability and pacing. The v1 count-based capacity and reservation
interfaces require a separate source of assignment counts.

Missing cache files appear as `missing_cache`. Malformed selected cache files,
duplicate accounts and duplicate window keys fail the command. The CLI
prepares the entire report before writing stdout. On exit 1, discard stdout
and use the redacted diagnostic on stderr. Capture can overlap an atomic
harness-switch cache replacement. Each file supplies one complete reading.
A report is a bounded capture across accounts, with a second roster check,
without a global lock on harness-switch.

## Verification

Run the locked checks from the repository root.

```sh
cargo build --locked --offline --manifest-path adapters/harness-usage/Cargo.toml
cargo fmt --manifest-path adapters/harness-usage/Cargo.toml --all -- --check
cargo clippy --locked --offline --all-targets --manifest-path adapters/harness-usage/Cargo.toml -- -D warnings
cargo test --locked --offline --all-targets --manifest-path adapters/harness-usage/Cargo.toml
```

With a pre-provisioned private key, this command checks the live cache shape
without printing account IDs, timestamps, fractions or provider quota state.
It exits successfully when there is a valid status document.

```sh
set -o pipefail
harness-usage "$HARNESS_USAGE_KEY_FILE" 600 |
  jq -e '(.schema_version == 1) and
         (.capture_started_at_us <= .captured_at_us) and
         (.statuses | length > 0) and
         (.statuses | all(.account_id | test("^[a-f0-9]{64}$"))) and
         (.statuses | group_by([.pool, .account_id]) | all(length == 1))'
```
