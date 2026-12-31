# Record synthetic assignment outcomes offline

Run these commands from the repository root with stable Rust 1.89 or newer.
Use a private local directory on a filesystem that supports file locks and
atomic renames. Supply only synthetic [v1 documents](../../docs/contract.md)
and opaque IDs. Keep prompts and real assignment data out of the store.

```sh
store=$(mktemp -d)
outcomes() {
	cargo run --quiet --offline --locked --manifest-path adapters/outcomes/Cargo.toml -- "$@"
}
outcomes record "$store" job-1 try-1 cases/02a.input.json cases/02b.output.json
outcomes status "$store" job-1 try-1
outcomes finish "$store" job-1 try-1 incomplete
outcomes record "$store" job-1 try-2 cases/02a.input.json cases/02b.output.json
outcomes finish "$store" job-1 try-2 success
outcomes export "$store" > "$store/replay.tsv"
```

The first status prints `missing`. The export contains one row ending in
`success`. The high-effort baseline from 02b is valid for 02a. The recorder
checks the supplied choice without running the selector.

## Record and retry

- `record DIR ASSIGNMENT ATTEMPT SNAPSHOT DECISION` validates the pair and
  copies both files byte for byte, including the original evidence versions.
  Reuse both IDs for repeated delivery. Give a new attempt on the same
  assignment a new attempt ID. Every attempt must supply the same bytes.
- Use IDs of 1 through 255 bytes made of ASCII letters, digits, dots,
  underscores or hyphens. The names `.` and `..` are reserved. Attempt IDs are local to
  each assignment. Use UTF-8 paths without tabs or line breaks.
- `finish DIR ASSIGNMENT ATTEMPT success|failure|incomplete` requires a
  registered attempt and a selected decision. Use `incomplete` for an
  interrupted attempt. Any registered attempt can supply a late final.
  The first final wins across attempts. Repeating it or reporting a later
  interruption has no effect. A conflicting final exits with an error.
- `status DIR ASSIGNMENT ATTEMPT` prints the assignment's final result
  or `deferred`. For a pending selection it prints `incomplete` if that
  attempt reported an interruption and `missing` otherwise.

## Export replay input

`export DIR` writes a complete batch to standard output in assignment ID
order. Replace the previous batch after a successful export. Appending
batches would count assignments twice. Keep the store in place while using
the [replay input](../../README.md#replay-synthetic-assignments-offline).

Each row contains absolute snapshot and decision paths separated by a tab.
Only a final result adds a third field. Replay counts all two-field rows as
missing results. The decision preserves deferral and `status` distinguishes
an incomplete attempt from an unreported one.

After a process interruption, repeat the command. Export ignores unpublished
files. The operating system releases the store lock on exit. The recorder
assumes exclusive management of its files and does not guarantee recovery
after power loss.
