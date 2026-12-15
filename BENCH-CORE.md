# Core benchmark: Go vs Rust

`scripts/bench-core.sh` measures the pure logic and data paths. Run it with
`sh scripts/bench-core.sh`. It builds both bench binaries, seeds one tmux
server and one registry fixture, prints the table, and exits 0.

Two harnesses, one case list. `internal/picker/bench_core_test.go` and
`rust/picker-rs/src/bin/bench-core.rs` each time their own iterations inside
one process and print `ns/op` per case. Both calibrate to a 150 ms budget and
average the same three rounds, so neither number carries process startup.
`hyperfine` covers the cold CLI spawn when it is installed, and a
`date +%s%N` loop covers it otherwise.

Fixtures live in `tests/bench/`: `sessions.json` holds 200 seeded rows and
`pane-capture.txt` holds 300 SGR, wide-character and long lines. Both
harnesses read them through `BENCH_DATA`.

## Results

Ramsay, x86-64, go 1.26.10, rustc 1.99.0, release builds, one run.

| case | Go ms/op | Rust ms/op | ratio | winner |
| --- | ---: | ---: | ---: | --- |
| fuzzy/score | 0.2020 | 0.1439 | 1.40x | rust |
| fuzzy/match_positions | 0.2019 | 0.1433 | 1.41x | rust |
| fuzzy/filter | 0.2016 | 0.1455 | 1.39x | rust |
| registry/load | 0.8036 | 0.7844 | 1.02x | rust |
| registry/sanitize | 0.0481 | 1.4049 | 0.03x | go |
| registry/prune | 0.0085 | 1.3917 | 0.01x | go |
| registry/sort | 0.3523 | 0.5803 | 0.61x | go |
| registry/persist | 0.6669 | 1.1923 | 0.56x | go |
| ansi/truncate | 0.0594 | 0.0237 | 2.51x | rust |
| ansi/clip_line | 0.0613 | 0.0256 | 2.39x | rust |
| ansi/wrap | 0.1321 | 0.0762 | 1.73x | rust |
| ansi/clip_lines_tail | 0.0131 | 0.0110 | 1.19x | rust |
| layout/scroll_rail | 0.0359 | 0.0003 | 133.89x | rust |
| layout/geometry | 0.0029 | 0.0011 | 2.63x | rust |
| preview/sgr | 0.0706 | 0.0706 | 1.00x | go |
| preview/highlight | 5.9457 | 1.5431 | 3.85x | rust |
| tmux/snapshot | 1.1691 | 0.8381 | 1.39x | rust |

Cold `agent-sesh list`, mean over 60 spawns: Go 0.335 ms, Rust 0.300 ms,
1.12x rust.

## Read on every Rust loss

### registry/sanitize and registry/prune — 0.03x and 0.01x

The largest loss and the most interesting one. `registry-rs` exposes
`sanitize(sessions: Value, opts: Value) -> Value`, while Go's
`registry.Sanitize` takes and returns typed `[]Session`. So every Rust call
pays a full `serde_json::Value` encode of the kept and removed rows, and the
Go call pays nothing. 1.4 ms for 200 rows is that encode.

Two secondary costs sit on top. The dedupe pass scans `by_target` linearly per
session, so it is O(n^2) where Go uses a map. The `live_panes` filter calls
`Vec::contains` per session instead of building a set.

Fix order: return typed rows or a borrowed slice, then a `HashMap` for both
the target index and the live-pane set. This is an interface cost, not a
compute cost, so the Rust scorer and renderer numbers stay valid.

### registry/sort — 0.61x

`sort_sessions` sorts `Value`, so the comparator compares JSON objects through
dynamic dispatch and string keys. Go's `SortSessions` compares typed fields on
`registry.Session`. Same cause as sanitize: the JSON boundary. Sorting 200
rows costs 0.23 ms of pure comparator overhead.

### registry/persist — 0.56x

`save` serializes the whole registry and writes it. Go's `Save` marshals typed
structs with `encoding/json`, which is faster on this shape because the Go
structs are small and `Session` derives no custom serializer. Rust also writes
through `Value`, so it encodes twice on the sanitize path. The file write
itself is shared, so the gap is encode only.

### preview/sgr — 1.00x

A tie, and the only row that is not a loss. Go's `splitLineTokens` scans for
`0x1b..m` runs and slices. Rust's `preview_cells` truncates first through
`port::truncate_ansi`, then walks the string applying SGR into a ratatui
`Style`, then expands wide characters. Rust does strictly more work and lands
on the same number, so the honest read is that the Go scanner is the cheaper
of two different jobs, not that Go wins the same job.

## Read on the Rust wins worth a second look

`layout/scroll_rail` at 133.89x is not a geometry win. Both sides return 30
cells and compute the same thumb and start. Go spends 36 us inside lipgloss
`Style.Render`, 30 times per call. Rust spends 0.3 us on 30
`RAIL_THUMB.to_string()` allocations. The ratio measures lipgloss against a
string literal. Rust still allocates per cell where a `&'static str` would do,
so the real headroom is larger than the table shows.

`preview/highlight` at 3.85x is real. Go's `formatSessionEntryFuzzy` re-renders
every matched run through lipgloss and re-applies the last active SGR after
each run. Rust builds `Span` vectors with one `Modifier::REVERSED`.

## Harness notes

- The Rust bench `include!`s `tui.rs` at its crate root. `preview_cells`,
  `preview_tail`, `scroll_rail` and `sgr_apply` are private, and a private item
  is visible only inside its own module, so no external crate can reach them.
  `include!` never grants inner attributes the crate root, so the script
  strips the leading `//!` doc comments and the `crate::` prefixes into
  `$BENCH_CORE_RUN/tui-inl.rs` and points `BENCH_TUI_INL` at that copy.
- `fuzzy.rs`, `port.rs` and `width.rs` stay `#[path]` modules, because
  `port.rs` opens with an inner attribute that only a module root accepts.
- The Go and Rust fuzzy scorers share every constant. They diverge in
  filtering: Go matches a plain substring, Rust matches a subsequence. So the
  `fuzzy/filter` row compares different selection sets.
- `tmux/snapshot` forces a refetch on both sides, one `tmux list-panes -a` per
  op. `tmux-rs` exposes no forced read, so the bench calls
  `invalidate_snapshot()` first.
- `registry/prune` has no Rust counterpart. `port::sanitize` with `live_panes`
  subsumes Go's `PruneMissingPanes`, so the row measures sanitize twice.
- Outside devenv there is no `cc` on PATH. The script falls back to a
  `/nix/store/*gcc-wrapper*/bin/cc` and exports `CC` plus the triple-specific
  linker variable. Go builds need `CGO_ENABLED=0`.