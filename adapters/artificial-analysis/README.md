# Artificial Analysis evidence importer

This standalone Rust CLI reads saved Artificial Analysis JSON and exports
individual observations for a later router ranking step. It reads no clock and
makes no network requests. Rust 1.89 or later is required.

```sh
cargo run --locked --quiet --manifest-path adapters/artificial-analysis/Cargo.toml \
  < adapters/artificial-analysis/fixtures/extract.json
cargo test --locked --manifest-path adapters/artificial-analysis/Cargo.toml --all-targets
```

## Import a private cache

Use `--cache DIRECTORY MAPPING.json` for the model-pace layout. This reads
`aa.json` and the recognized `aa-*.json` media files that are present.
The language cache combines model list pages and can retain the final page's
pagination header. The adapter indexes its entire `data` array. The media
sources are text-to-image, image editing, text-to-video, image-to-video,
both video-with-audio families, text-to-speech, speech-to-speech,
speech-to-text, instrumental music, and music with vocals.
`aa-attempt.json` records a refresh attempt and is excluded.

Use a directory readable only by the operator for the mapping and report. This
example writes a new temporary report first. Consume the report only after the
command succeeds.

```sh
umask 077
report=$(mktemp "$HOME/.local/state/aa-evidence.XXXXXXXX")
cargo run --locked --offline --quiet --manifest-path adapters/artificial-analysis/Cargo.toml -- \
  --cache "$HOME/.local/state/model-pace" /path/to/private/mapping.json > "$report"
```

The cache mapping file has `extract_version`, `mapping_version` and `mappings`
with the same shapes as the [synthetic extract](fixtures/extract.json).
Use a new extract version when the input files change and a new mapping
version when an association changes. A digest of the source file digests
and a digest of the mapping array are suitable tokens. On a host that can
refresh files during import, verify the digests before and after the run
or import a private copy of that snapshot.

Map each benchmark record by the exact Artificial Analysis `id` and
`kind`. The mapping supplies the configured executable model ID and effort.
Verify the model creator, benchmark variant, and executable effort when
preparing it. A model's name or release slug can cover multiple efforts.
Keep ambiguous variants unmapped until verified. A coding-agent observation
also carries its agent setup and provider in the original row. Map
single-model configurations whose setup applies to the target, with
`is_router` explicitly false. A linked variant and its referenced configuration
are both unassigned when the relationship is present in any supplied page.
A Default Fallback label, missing variant status, or effort mismatch also
leaves the record unassigned. Supply all saved pages to preserve variant
relationships across pages.

## Import response bodies on stdin

The version 1 input in the fixture contains a `sources` object keyed by
local source tokens. Each source supplies its `endpoint`, `captured_at`
(Unix seconds, including fractional seconds, or null), and the decoded
JSON object as `response`. Supply only the response body. Use one source
key per saved page, detail response, or capture.

- `models_free` and `models` accept list responses from
  `/api/v2/language/models/free` and `/api/v2/language/models`.
  `model_detail` accepts `/api/v2/language/models/{id_or_slug}`.
  Their mapping kind is `model`.
- `coding_agents` accepts `/api/v2/language/agents/coding`. Its mapping kind
  is `coding_agent`.
- The media endpoint tokens are `text_to_image`, `image_editing`,
  `text_to_video`, `image_to_video`, `text_to_video_audio`,
  `image_to_video_audio`, `text_to_speech`, `speech_to_speech`,
  `speech_to_text`, `music_instrumental`, and `music_with_vocals`.
  Each uses that same token as its mapping kind. Elo is specific to its arena.

Source keys, versions, record IDs, model IDs, and efforts use
`[A-Za-z0-9_.-]+`. Mapping keys `(kind, record_id)` must be unique and
refer to supplied rows. The importer accepts at most 64 MiB total input
and source responses nested up to 64 levels. It rejects duplicate JSON
keys and duplicate row IDs within a source. It validates metric object
shapes, including Performance v3 workloads, and calendar dates for
Performance v3 buckets. Amounts, durations, throughput, confidence-interval
widths, and word-error ratios must be nonnegative. Fraction metrics use
0 through 1. Whole-token fields require integral counts, and per-task token
averages may be fractional. Coding Agent Index uses 0 through 100.
AA-Omniscience net scores use −100 through 100. Other index and Elo values
keep their vendor scale. The importer validates the source decimal directly
and retains its original unit and precision. Invalid input exits 1 with a
diagnostic and empty stdout. Discard output on a write failure.

## Ranking interface

The report contains `schema_version: 1`, `catalog_version: 1`, `input`,
and `records`. The input includes the original source objects, pagination,
dates, index versions, index components where supplied, and the mapping
manifest. Numeric values retain decimal precision.

For each record, `source` names an entry under `input.sources`.
`pointer` locates its row within that source's response, and `record_id`
is its vendor identifier. `candidate` gives the executable `model` and
`effort`, or null for unmapped rows. `metrics` is keyed by JSON Pointer
relative to that row. Each entry contains `state` (`measured`, `null`,
or `absent`), `value` (number or null), `unit`, `direction` (`higher`,
`lower`, or `contextual`), and `weight_group`. A reported 0 is measured.
`numeric_fields_without_definition` lists numeric row pointers that are
available in the response for inspection. Use only declared metrics for
automatic weighting.

The grain is one observation per source, record and metric pointer. Join
mapped rows on `(candidate.model, candidate.effort)`, then select a
comparable source, scope, version and observation for each task rule.
The following constraints apply when using the exported groups:

- Weight quality for the task. For example, use the Engineering Index
  for a review policy, or choose individual evaluation scores relevant to
  the assignment. Use one composite, or distinct components whose scope and
  versions match the task. Never add a composite to its components. When
  provided, `intelligence_index_evaluations` identifies that index's
  constituents. Use one representation of a benchmark, such as GDPval-AA
  Elo or its normalized score, and one version of each benchmark family.
- Count a measurement once when it appears in both a list and a detail
  response, on overlapping pages, or in successive captures. Pick one
  comparable observation. Keep language API, agent harness and media
  measurements within their own scopes. A coding-agent variant may share
  averaged evaluation scores with its `variant_of` configuration.
- Use one cost representation suited to the assignment. The blended rates,
  component prices and weighted benchmark costs use different denominators.
  Choose one latency representation and workload appropriate for the task.
  Time per Intelligence Index task is derived from output speed and token
  use. Coding-agent time per task is measured wall time. Performance v3
  workload means and headline means can describe the same requests, and
  legacy medians use a different methodology.
- Use the `performance_bucket_date` for model Performance v3 when supplied.
  Cache `captured_at` retains `fetched` exactly. A missing fetch time stays
  null, including for undated media files. Fetch time is the time the
  extract was recorded. Evaluation dates and release dates have separate
  meanings. Keep the vendor's precision for index versions and dates.
- Treat missing, incomparable or older evidence as uncertainty. The report
  carries observations for weighting and leaves eligibility to the router.

The catalog covers language indices and benchmark scores, pricing, index
cost and token counts, legacy and v3 performance, context size, headline
coding-agent quality, cost, time and token use, media Elo and its
confidence interval, speech-to-speech benchmark fractions, and the
word-error ratio for transcription. Confidence intervals, context size,
suite totals and token counts are contextual. Provider details, unclassified
benchmark fields, and coding-agent breakdowns remain in the original
responses. The coding-agent reference describes fraction scores but shows
integer examples for individual evaluation scores. Those fields remain
unclassified until their scale is confirmed for the supplied extract.

The importer reuses the baseline adapter's JSON Pointer and exact value
semantics. The ranking step can choose its own task weights from these
observations. The version 1 snapshot and baseline scoring format are
independent consumers with their own constraints.

Catalog sources include the [API reference](https://artificialanalysis.ai/data-api/docs/reference),
[AA-Omniscience methodology](https://artificialanalysis.ai/evaluations/omniscience),
[language model methodology](https://artificialanalysis.ai/methodology/),
[performance methodology](https://artificialanalysis.ai/methodology/performance-benchmarking),
[speech reasoning methodology](https://artificialanalysis.ai/methodology/speech-to-speech-benchmarking)
and [transcription methodology](https://artificialanalysis.ai/methodology/speech-to-text).
