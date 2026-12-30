# Routing casebook

These are hand-written expectations for synthetic assignments. All model names,
scores, and limits are invented. Start each case with the shared setup and
apply the changes in that case. The second row changes one input from the first.

## Shared setup

At noon UTC on 1 June 2026, a new assignment needs a patch review. It requires
the `read_diff` tool and one unit of capacity. There is no explicit choice.
Both models are available and support low and high effort. Both have the tool.
Each listed pair has a direct patch review score from 24 hours ago.

| Model and effort | Score out of 100 | Remaining units | Reserved units |
| --- | ---: | ---: | ---: |
| Velpin high | 90 | 6 | 2 |
| Orlune low | 85 | 6 | 2 |

Use these assumptions to check the examples by hand.

- Require a direct score of at least 80 for the exact model and effort.
  Evidence up to 48 hours old qualifies.
- Subtract reserved units before checking whether the assignment fits.
- Among eligible pairs, prefer the higher score, then more usable capacity,
  then lower effort. A pair that loses a tie still qualifies.
- Honor an explicit choice or defer. Keep a continuation on its existing pair.

## 1. Quality floor versus spare capacity

Compare only the high effort pairs. Velpin high scores 80 and has 3 units
left. Orlune high scores 79 and has 42 units left. After reserves, Velpin
has one usable unit and Orlune has 40.

| Input | Expected decision | Why |
| --- | --- | --- |
| Orlune scores 79 | Select Velpin high | Velpin meets the floor and fits. Reject Orlune for scoring below 80. |
| Raise Orlune's score to 80 | Select Orlune high | Both qualify at the floor. Orlune wins on usable capacity. |

## 2. Lower effort breaks a tie

Compare only Velpin low and Velpin high. Each has its own direct score of 90
and draws on the same capacity.

| Input | Expected decision | Why |
| --- | --- | --- |
| Velpin low scores 90 | Select Velpin low | Both qualify. Equal scores and capacity leave effort to decide. |
| Lower the low-effort score to 89 | Select Velpin high | Low still qualifies, but high wins on score. |

## 3. Unsupported effort

| Input | Expected decision | Why |
| --- | --- | --- |
| Velpin supports only low | Select Orlune low | Reject Velpin high for unsupported effort. Velpin low is outside the candidate list. |
| Add high to Velpin's supported efforts | Select Velpin high | Both qualify. Velpin has the higher score. |

## 4. Missing tool

| Input | Expected decision | Why |
| --- | --- | --- |
| Velpin lacks `read_diff` | Select Orlune low | Reject Velpin high because it cannot read the required diff. |
| Give Velpin `read_diff` | Select Velpin high | Both qualify. Velpin has the higher score. |

## 5. Stale evidence

| Input | Expected decision | Why |
| --- | --- | --- |
| Velpin's score is 49 hours old | Select Orlune low | Reject Velpin high because its evidence exceeds the 48-hour limit. |
| Set the age to 48 hours | Select Velpin high | The limit is inclusive. Both qualify and Velpin wins on score. |

## 6. A related benchmark replaces direct evidence

Velpin's only score is 90. The score and its age stay fixed.

| Input | Expected decision | Why |
| --- | --- | --- |
| Velpin's score comes from patch summarization | Select Orlune low | Reject Velpin high for missing direct patch review evidence. Summarization tests a different task. |
| Change the source to patch review | Select Velpin high | Both have direct evidence. Velpin wins on score. |

## 7. Reserves exhaust capacity

Only Velpin high is a candidate. It has 2 units left.

| Input | Expected decision | Why |
| --- | --- | --- |
| Reserve 2 units | Defer | Reject Velpin high because zero units remain for the assignment. |
| Reduce the reserve to 1 unit | Select Velpin high | The single usable unit covers the assignment exactly. |

## 8. Unavailable explicit choice

The assignment explicitly requests Orlune low.

| Input | Expected decision | Why |
| --- | --- | --- |
| Orlune is unavailable | Defer | Reject Orlune low for unavailability. Velpin high qualifies but cannot replace the explicit choice. |
| Mark Orlune available | Select Orlune low | The explicit choice now qualifies and takes priority over Velpin's higher score. |

## 9. New assignment versus continuation

The previous turn in the same thread used Orlune low. Both pairs still qualify.

| Input | Expected decision | Why |
| --- | --- | --- |
| Start a new assignment | Select Velpin high | Rank both pairs anew. Orlune low loses on score. |
| Continue the existing assignment | Keep Orlune low | A continuation keeps the previous pair even though Velpin high scores higher. |

## Replay the casebook

Run `cargo test --locked --test cases`. Each numbered pair has an input and
an expected output for row `a` and row `b`. For example, compare
[05a](05a.input.json) with [05b](05b.input.json) at the age limit.
The contract checks whether each recorded choice is permitted and verifies
every candidate reason. Ranking among eligible candidates belongs to #3.

Version 1 has no thread history field. For 09b the caller supplies the
previous pair as an explicit selection. This exercises the resulting pin.
Choosing when to set that pin belongs to the caller.
