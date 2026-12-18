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
| fuzzy/score | 0.2091 | 0.1457 | 1.44x | rust |
| fuzzy/match_positions | 0.2098 | 0.1466 | 1.43x | rust |
| fuzzy/filter | 0.2110 | 0.1475 | 1.43x | rust |
| registry/load | 0.8548 | 0.7900 | 1.08x | rust |
| registry/sanitize | 0.0505 | 1.2262 | 0.04x | go |
| registry/prune | 0.0088 | 1.2291 | 0.01x | go |
| registry/sort | 0.4825 | 0.4057 | 1.19x | rust |
| registry/persist | 0.7453 | 1.0056 | 0.74x | go |
| ansi/truncate | 0.0612 | 0.0260 | 2.35x | rust |
| ansi/clip_line | 0.0637 | 0.0276 | 2.31x | rust |
| ansi/wrap | 0.1359 | 0.0832 | 1.63x | rust |
| ansi/clip_lines_tail | 0.0135 | 0.0108 | 1.25x | rust |
| layout/scroll_rail | 0.0365 | 0.0003 | 133.46x | rust |
| layout/geometry | 0.0030 | 0.0012 | 2.60x | rust |
| preview/sgr | 0.0745 | 0.0716 | 1.04x | rust |
| preview/highlight | 5.9923 | 1.5514 | 3.86x | rust |
| tmux/snapshot | 1.1265 | 1.1519 | 0.98x | go |

Cold `agent-sesh list`, mean over 60 spawns: Go 0.327 ms, Rust 0.305 ms,
1.07x rust, inside the noise.

## Read on every Rust loss

Three rows lose: `registry/sanitize`, `registry/prune` and `registry/persist`.
`tmux/snapshot` sits at 0.98x, which is noise. All three losses trace to one
cause: the Rust registry port moves `serde_json::Value`, and Go moves typed
structs.

### registry/sanitize and registry/prune — 0.04x and 0.01x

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

### registry/sort — 1.19x

A Rust win, and it moved 0.45x once the harness stopped re-encoding the
registry inside the timed region. `sort_sessions` still sorts `Value`, so the
comparator compares JSON objects through dynamic dispatch and string keys,
while Go compares typed fields. The remaining margin is small enough that a
re-run can flip it.

### registry/persist — 0.74x

`save` serializes the whole registry and writes it. Go's `Save` marshals typed
structs with `encoding/json`, which is faster on this shape because the Go
structs are small and `Session` derives no custom serializer. Rust also writes
through `Value`, so it encodes twice on the sanitize path. The file write
itself is shared, so the gap is encode only.

### preview/sgr — 1.04x

A tie. Rust truncates and expands SGR into cell styles, Go only scans and
slices, so the two numbers are not the same job. Go's `splitLineTokens` scans for
`0x1b..m` runs and slices. Rust's `preview_cells` truncates first through
`port::truncate_ansi`, then walks the string applying SGR into a ratatui
`Style`, then expands wide characters. Rust does strictly more work and lands
on the same number, so the honest read is that the Go scanner is the cheaper
of two different jobs, not that Go wins the same job.

## Read on the Rust wins worth a second look

`layout/scroll_rail` at 133.46x is not a geometry win. Both sides return 30
cells and compute the same thumb and start. Go spends 36 us inside lipgloss
`Style.Render`, 30 times per call. Rust spends 0.3 us on 30
`RAIL_THUMB.to_string()` allocations. The ratio measures lipgloss against a
string literal. Rust still allocates per cell where a `&'static str` would do,
so the real headroom is larger than the table shows.

`preview/highlight` at 3.86x is real. Go's `formatSessionEntryFuzzy` re-renders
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
# Live picker latency

`BENCH-CORE.md` above times pure functions. `scripts/tui-perf.sh` times the
running picker, which is where the lag a user feels actually lives.

Both binaries run in one private tmux socket at 200x50 over the 200-row
`tests/bench/sessions.json` registry. `AGENT_SESH_PERF` names a file each
binary appends to. The app writes `us<TAB>event<TAB>detail` lines for `key`,
`view_start`, `view_end`, `draw_start`, `draw_end`, `clear`, `preview_start`
and `preview_end`. The clock is epoch microseconds, so the driver writes a
`phase` marker into the same file and the report buckets by phase.

Phases: 40 `Down` keys 120 ms apart, then a query typed one character at a
time, then 2 s idle. The report prints frame count, mean and max frame cost,
mean and max keystroke to the first frame that answers it, mean capture cost,
and the full-screen wipe count.

Knobs: `SKIP_BUILD`, `KEEP`, `NAV`, `QUERY`, `TUI_PERF_RUN`.

## Results on Ramsay x86-64

Go 1.26.10, Rust 1.99.0 release. 40 navigation keys.

| Metric | Go before | Rust before | Rust after |
| --- | --- | --- | --- |
| Frames drawn | 73 | 80 | 44 |
| Mean frame cost | 2.34 ms | 0.68 ms | 0.61 ms |
| Max frame cost | 4.47 ms | 1.55 ms | 1.34 ms |
| Keystroke to repaint | 3.41 ms | 0.82 ms | 0.64 ms |
| Full-screen wipes | 2 | 42 | 0 |
| Idle frames in 2 s | 7 | 17 | 1 |

Draw cost was never the lag. The signal is the wipe count.

Commit 0a2e2c8 set `Preview.repaint` in `adopt_cached_preview`, so every arrow
key asked for a `terminal.clear()` plus a full redraw. The picker flashed once
per keystroke. The wipe now fires only when a finished capture is shorter than
the one on screen, which is the only case where a lingering glyph shows.

The event loop drew a frame on every `event::poll` timeout, eight screens a
second while idle. It now draws only when a key, a finished capture, a tick
that started a capture, or a resize marked the app dirty.

The 120 ms capture figure is cold start. The first three Rust captures cost
121 ms and the next two cost 3.3 ms and 5.7 ms, against 1.6 to 4.9 ms for Go.
Steady state is even.
