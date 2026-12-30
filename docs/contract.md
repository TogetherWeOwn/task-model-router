# Offline decision contract, version 1

A snapshot describes one assignment. A decision records a choice or a deferral.
All examples use synthetic data.

| Snapshot | Decision | Why |
| --- | --- | --- |
| [Selected input](../examples/minimal/selected.input.json) | [Selected output](../examples/minimal/selected.output.json) | Velpin high meets both limits exactly and has one unit free. |
| [Deferred input](../examples/minimal/deferred.input.json) | [Deferred output](../examples/minimal/deferred.output.json) | Reserves consume both Velpin units. Orlune has no evidence. |

## Rust API

`Snapshot::parse` validates the input. Call `snapshot.decision(Some(id))` to check a
proposed choice or `snapshot.decision(None)` to check a deferral.
The contract leaves ranking among eligible candidates to the caller.
`snapshot.parse_decision` checks a recorded output against the same snapshot.

```rust
use task_model_router::contract::Snapshot;

let snapshot = Snapshot::parse(include_str!("examples/minimal/selected.input.json"))?;
let recorded = snapshot.parse_decision(include_str!("examples/minimal/selected.output.json"))?;
assert_eq!(recorded, snapshot.decision(Some("velpin-high"))?);
```

## JSON rules

Both documents require `schema_version`, `policy_version`, and `evidence_version`.
Each accepts only the integer `1`. The decision repeats the snapshot versions.

- Strings and keys are case-sensitive tokens matching `[A-Za-z0-9_.-]+`.
- Numbers are unsigned 64-bit integers in decimal notation. Scores range from 0 through 100.
- Every field is required unless marked optional or specific to one state.
  Omit absent fields. The parser rejects `null`, duplicate keys, and unknown fields.
- Array order has no effect. Capability lists contain distinct tokens.

## Snapshot

| Field | Meaning |
| --- | --- |
| `timestamp` | Unix seconds at the time of the assignment. Replay never reads the system clock. |
| `task.class` | Task class used to check the evidence source. |
| `task.minimum_quality` | Lowest acceptable score, inclusive. |
| `task.required_capabilities` | Array of all capabilities the assignment needs. |
| `task.max_evidence_age_seconds` | Oldest acceptable evidence in seconds, inclusive. |
| `candidates` | Array of candidate objects. An empty array permits only deferral. |
| `explicit_selection` | Optional candidate ID. An unknown ID is invalid. If the named candidate fails a requirement, defer. |

### Candidate

Each unique `id` identifies a `model` and an `effort` of `low`, `medium`, or `high`.
The booleans `available` and `effort_supported` describe the model and the requested
effort respectively. The `capabilities` array lists what the pair can do.

`remaining_capacity` includes `reserved_capacity`. Reserves cannot exceed the
remaining units. Each assignment requires one unreserved unit.

Each pair has one `evidence` object. Its `state` determines the other fields.

| State | Fields |
| --- | --- |
| `missing` | No other fields. A missing observation has no score. |
| `observed` | `source` names the evaluated task class. `quality` gives the score. `observed_at` gives the measurement time in Unix seconds. |

The parser computes `age_seconds = timestamp - observed_at` and rejects future
observations. A score of zero is a measurement.

## Decision

For `status` equal to `selected`, the `selected` object repeats the chosen
candidate's `id`, `model`, and `effort`. The choice must qualify and honor any
explicit selection. For `status` equal to `deferred`, omit `selected`.
Deferral requires that no candidate qualifies or that the explicit selection fails.

The `reasons` object maps each candidate ID to exactly one reason.
The first applicable row wins.

| Reason | Condition |
| --- | --- |
| `unavailable` | The model is unavailable. |
| `unsupported_effort` | The model does not support the effort. |
| `missing_capability` | A required capability is absent. |
| `missing_evidence` | The evidence state is `missing`. |
| `indirect_evidence` | The source differs from the task class. |
| `stale_evidence` | The observation exceeds the age limit. |
| `below_minimum_quality` | The score falls below the minimum. |
| `insufficient_capacity` | Reserves leave no free unit. |
| `selected` | The candidate qualifies and the caller chose it. |
| `eligible` | The candidate qualifies but another choice or an explicit selection excludes it. |
