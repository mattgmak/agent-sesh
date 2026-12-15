#!/bin/sh
# scripts/bench-core.sh — Go vs Rust on the pure logic and data paths.
#
# Two measurement layers, one tmux server and one seeded registry fixture:
#
#   core   warm steady state. Each language times its own iterations inside one
#          process and prints ns/op per case, so no process-startup cost lands
#          in the number. Go uses internal/picker/bench_core_test.go and Rust
#          uses rust/picker-rs/src/bin/bench-core.rs. Both calibrate to the
#          same wall-clock budget and average the same round count.
#   cold   every CLI invocation spawns a fresh process (date +%s%N loop).
#          This is the number a user feels.
#
# Cases run one per row, in the same order on both sides, so the pairing is by
# position and not by name.
#
# Usage: sh scripts/bench-core.sh
# Env:   ITERS (default 60), SKIP_BUILD=1 to reuse $RUN binaries,
#        KEEP=1 to leave the toy server up, BENCH_CORE_RUN to move $RUN.
#
# Outside devenv no C compiler is on PATH, so the script points cargo at a
# store gcc-wrapper. Go builds with CGO_ENABLED=0.
set -u

REPO=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
RUN=${BENCH_CORE_RUN:-${TMPDIR:-/tmp}/agent-sesh/bench-core}
ITERS=${ITERS:-60}
SKIP_BUILD=${SKIP_BUILD:-0}
KEEP=${KEEP:-0}

export TMUX_TMPDIR=$RUN/tmux
export XDG_STATE_HOME=$RUN/state
export AGENT_SESH_NOW=${AGENT_SESH_NOW:-2026-12-15T12:00:00Z}
# The app calls bare tmux, so the toy server must be the default
# socket of TMUX_TMPDIR. -L would leave the CLI on another server.
unset TMUX TMUX_PANE

GO_BENCH=$RUN/core.test
RUST_BENCH=$RUN/bench-core
TUI_INL=$RUN/tui-inl.rs

say() { printf '%s\n' "$*"; }
section() { printf '\n== %s\n' "$1"; }

cleanup() {
  tmux kill-server 2>/dev/null || :
  [ "$KEEP" = 1 ] && return 0
  rm -f "$RUN"/*.raw "$RUN"/*.done 2>/dev/null || :
  return 0
}

# --- build -------------------------------------------------------------------

build() {
  mkdir -p "$RUN"
  cleanup
  mkdir -p "$RUN"
  (cd "$REPO" && CGO_ENABLED=0 GOFLAGS="${GOFLAGS:--mod=vendor}" GOPROXY=off \
    go test -c -o "$GO_BENCH" ./internal/picker) || exit 1
  say "  ok    go test -c ./internal/picker"

  # The bench crate includes tui.rs at its crate root, so the private preview
  # and rail helpers stay reachable. include! never grants inner attributes
  # the crate root, so the leading //! doc comments go first, and `crate::`
  # prefixes go too: at the crate root they are already implicit.
  sed -e '/^\/\/!/d' -e 's/crate:://g' "$REPO/rust/picker-rs/src/tui.rs" >"$TUI_INL" || exit 1

  if ! command -v cc >/dev/null 2>&1; then
    for candidate in /nix/store/*gcc-wrapper*/bin/cc /nix/store/*/bin/cc; do
      [ -x "$candidate" ] && CC_FOUND=$candidate && break
    done
    if [ -n "${CC_FOUND:-}" ]; then
      export CC=$CC_FOUND
      triple=$(rustc -vV 2>/dev/null | sed -n 's/^host: //p')
      [ -n "$triple" ] &&
        export "CARGO_TARGET_$(printf '%s' "$triple" | tr 'a-z-' 'A-Z_')_LINKER=$CC_FOUND"
    fi
  fi
  (cd "$REPO/rust/picker-rs" && BENCH_TUI_INL=$TUI_INL \
    cargo build --offline --release --bin bench-core) || exit 1
  cp "$REPO/rust/picker-rs/target/release/bench-core" "$RUST_BENCH" || exit 1
  say "  ok    cargo build --release --bin bench-core"
}

# --- fixture -----------------------------------------------------------------

seed() {
  tmux kill-server 2>/dev/null || :
  rm -rf "$RUN/state"
  mkdir -p "$RUN/state/agent-sesh" "$RUN/bin"
  cp "$REPO/tests/golden/fixture/pane-a.txt" "$RUN/pane-a.txt"
  cp "$REPO/tests/golden/fixture/pane-b.txt" "$RUN/pane-b.txt"
  cp "$REPO/tests/golden/fixture/pane-c.txt" "$RUN/pane-c.txt"
  # Sanitize keeps only panes whose command runs an agent binary.
  cat >"$RUN/bin/pi" <<'PI'
#!/bin/sh
cat "$1"
sleep 3600
PI
  chmod +x "$RUN/bin/pi"
  tmux new-session -d -s gold -n gold-a -x 200 -y 60 "$RUN/bin/pi $RUN/pane-a.txt"
  tmux new-window -t gold: -n gold-b "$RUN/bin/pi $RUN/pane-b.txt"
  tmux new-window -t gold: -n gold-c "$RUN/bin/pi $RUN/pane-c.txt"
}

# --- run ---------------------------------------------------------------------

# core_rows <bin> — one `case<TAB>ns_per_op` line per case, in case order.
core_rows() {
  bin=$1
  shift
  BENCH_DATA="$REPO/tests/bench" "$bin" "$@" 2>/dev/null |
    awk -F'\t' '$1 == "CORE" { print $2 "\t" $3 }'
}

now_ns() { date +%s%N; }

# cold_ms <bin> — mean wall time per process spawn, in ms. Hyperfine measures
# the same thing with warmup and repeats, so use it when present. The date
# loop keeps the script runnable with coreutils alone.
cold_ms() {
  bin=$1
  shift
  if [ -n "$HYPERFINE" ]; then
    "$HYPERFINE" --warmup 3 --runs "$ITERS" --export-json "$RUN/hf.json" \
      -- "$bin" "$@" >/dev/null 2>&1
    awk 'match($0, /"mean":[0-9.]+/) {
      v = substr($0, RSTART + 7, RLENGTH - 7)
      if (n == 0 || v < lo) { lo = v }
      if (n == 0 || v > hi) { hi = v }
      s += v; n++
    } END { if (n) printf "%.3f", s / n * 1000 }' "$RUN/hf.json"
    return 0
  fi
  i=0
  while [ "$i" -lt 5 ]; do "$bin" "$@" >/dev/null 2>&1; i=$((i + 1)); done
  t0=$(now_ns)
  i=0
  while [ "$i" -lt "$ITERS" ]; do "$bin" "$@" >/dev/null 2>&1; i=$((i + 1)); done
  t1=$(now_ns)
  awk -v a="$t0" -v b="$t1" -v n="$ITERS" 'BEGIN { printf "%.3f", (b - a) / n / 1e6 }'
}

# table — join the two core_rows streams by position and print the report.
table() {
  core_rows "$GO_BENCH" -test.run '^$' -test.bench '^BenchmarkCore$' \
    -test.benchtime=1x -test.cpu=1 -test.timeout=30m >"$RUN/go.tsv"
  core_rows "$RUST_BENCH" >"$RUN/rust.tsv"

  if [ ! -s "$RUN/go.tsv" ] || [ ! -s "$RUN/rust.tsv" ]; then
    say "  FAIL  a bench binary printed no CORE rows"
    cat "$RUN/go.tsv" "$RUN/rust.tsv"
    return 1
  fi

  printf '\n%-24s %12s %12s %10s %9s\n' \
    case "Go ms/op" "Rust ms/op" "ratio" winner
  printf '%s\n' \
    "--------------------------------------------------------------------------------"
  paste "$RUN/go.tsv" "$RUN/rust.tsv" |
    awk -F'\t' '
      {
        name = $1
        go = $2
        rust = $4
        ratio = go / rust
        win = (rust < go) ? "rust" : "go"
        printf "%-24s %12.4f %12.4f %10.2fx %9s\n", name, go / 1e6, rust / 1e6, ratio, win
      }'
}

# --- main --------------------------------------------------------------------

HYPERFINE=$(command -v hyperfine || :)
[ "$SKIP_BUILD" = 1 ] || build
seed

section core
table || exit 1

section cold
GO_COLD=$(cold_ms "$REPO/scripts/../bin/agent-sesh" list 2>/dev/null || :)
if [ -z "$GO_COLD" ]; then
  say "  (cold start skipped: no prebuilt CLI binaries)"
else
  RUST_COLD=$(cold_ms "$RUN/agent-sesh-rust" list 2>/dev/null || :)
  printf '%-24s %12s %12s %10s %9s\n' case "Go ms" "Rust ms" ratio winner
  awk -v g="$GO_COLD" -v r="$RUST_COLD" 'BEGIN {
    printf "%-24s %12.3f %12.3f %10.2fx %9s\n", "cli/list", g, r, g / r, (r < g) ? "rust" : "go"
  }'
fi

say ""
say "  raw rows: $RUN/go.tsv  $RUN/rust.tsv"
exit 0