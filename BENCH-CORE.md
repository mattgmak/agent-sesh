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
| fuzzy/score | 0.2112 | 0.1503 | 1.41x | rust |
| fuzzy/match_positions | 0.2147 | 0.1680 | 1.28x | rust |
| fuzzy/filter | 0.2164 | 0.1504 | 1.44x | rust |
| registry/load | 0.8351 | 0.8091 | 1.03x | rust |
| registry/sanitize | 0.0502 | 1.4670 | 0.03x | go |
| registry/prune | 0.0087 | 1.4609 | 0.01x | go |
| registry/sort | 0.4454 | 0.6014 | 0.74x | go |
| registry/persist | 0.6776 | 1.2069 | 0.56x | go |
| ansi/truncate | 0.0608 | 0.0242 | 2.51x | rust |
| ansi/clip_line | 0.0637 | 0.0262 | 2.43x | rust |
| ansi/wrap | 0.1353 | 0.0851 | 1.59x | rust |
| ansi/clip_lines_tail | 0.0134 | 0.0115 | 1.17x | rust |
| layout/scroll_rail | 0.0366 | 0.0003 | 127.38x | rust |
| layout/geometry | 0.0030 | 0.0012 | 2.50x | rust |
| preview/sgr | 0.0748 | 0.0742 | 1.01x | rust |
| preview/highlight | 5.9396 | 1.5860 | 3.74x | rust |
| tmux/snapshot | 1.0820 | 1.0754 | 1.01x | rust |

Cold `agent-sesh list`, mean over 60 spawns: Go 0.257 ms, Rust 0.261 ms,
0.98x go, inside the noise.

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

### preview/sgr — 1.01x

A tie, and the only row that is not a Rust win. Go's `splitLineTokens` scans for
`0x1b..m` runs and slices. Rust's `preview_cells` truncates first through
`port::truncate_ansi`, then walks the string applying SGR into a ratatui
`Style`, then expands wide characters. Rust does strictly more work and lands
on the same number, so the honest read is that the Go scanner is the cheaper
of two different jobs, not that Go wins the same job.

## Read on the Rust wins worth a second look

`layout/scroll_rail` at 127.38x is not a geometry win. Both sides return 30
cells and compute the same thumb and start. Go spends 36 us inside lipgloss
`Style.Render`, 30 times per call. Rust spends 0.3 us on 30
`RAIL_THUMB.to_string()` allocations. The ratio measures lipgloss against a
string literal. Rust still allocates per cell where a `&'static str` would do,
so the real headroom is larger than the table shows.

`preview/highlight` at 3.74x is real. Go's `formatSessionEntryFuzzy` re-renders
every matched run through lipgloss and re-applies the last active SGR after
each run. Rust builds `Span` vectors with one `Modifier::REVERSED`.

## Harness notes

- The Rust bench `include!`s `tui.rs` at its crate root. `preview_cells`,
  `preview_tail`, `scroll_rail` and `sgr_apply` are private, and a private item
  is visible only inside its own module, so no external crate can reach them.
  `include!` never grants inner attributes the crate root, so `build.rs`
  strips the leading `//!` doc comments and the `crate::` prefixes into
  `$OUT_DIR/tui-inl.rs`. `BENCH_TUI_INL` overrides that source, and the script
  points it at its own copy under `$BENCH_CORE_RUN`.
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