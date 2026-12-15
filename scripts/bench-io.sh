#!/bin/sh
# scripts/bench-io.sh — Go vs Rust on the process and IO paths.
#
# Three measurement layers, one tmux server and one seeded registry fixture:
#
#   cold   every CLI invocation spawns a fresh process (date +%s%N loop,
#          $ITERS runs, mean per run). This is the number a user feels.
#   warm   one process loops over the same call (Go testing.B and the Rust
#          bench-io binary). The tmux snapshot cache and the registry file
#          stay hot, so only in-process cost shows.
#   spawn  the interactive picker: time from launch to the first rendered
#          frame, captured through the toy server. Covers the bare spawn and
#          the golden-harness render path.
#
# Usage: sh scripts/bench-io.sh
# Env:   ITERS (default 60), SKIP_BUILD=1 to reuse $RUN binaries,
#        KEEP=1 to leave the toy server up, BENCH_REPS (default 5) for spawn.
# Results stay in $RUN/results: cold.txt, warm-go.txt, warm-rust.txt and the
# raw Go benchmark log. Hyperfine replaces the date loop when it is on PATH.
#
# Outside devenv no C compiler is on PATH, so the script points cargo at a
# store gcc-wrapper. Go builds with CGO_ENABLED=0.
set -u

REPO=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
RUN=${BENCH_IO_RUN:-${TMPDIR:-/tmp}/agent-sesh/bench-io}
ITERS=${ITERS:-60}
BENCH_REPS=${BENCH_REPS:-5}
SKIP_BUILD=${SKIP_BUILD:-0}
KEEP=${KEEP:-0}

export TMUX_TMPDIR=$RUN/tmux
export XDG_STATE_HOME=$RUN/state
export AGENT_SESH_NOW=${AGENT_SESH_NOW:-2026-12-15T12:00:00Z}
# The app calls bare tmux, so the toy server must be the default
# socket of TMUX_TMPDIR. -L would leave the CLI on another server.
unset TMUX TMUX_PANE

GO_BIN=$RUN/agent-sesh-go
RUST_BIN=$RUN/agent-sesh-rust
GO_BENCH=$RUN/iobench.test
RUST_BENCH=$RUN/bench-io
RES=$RUN/results
HYPERFINE=$(command -v hyperfine 2>/dev/null || :)

say() { printf '%s\n' "$*"; }
section() { printf '\n== %s\n' "$1"; }

cleanup() {
  [ "$KEEP" = 1 ] && return 0
  tmux kill-server 2>/dev/null || :
  rm -f "$RES"/*.raw "$RUN"/*.done 2>/dev/null || :
  return 0
}
trap cleanup EXIT

# --- build -------------------------------------------------------------------

build() {
  mkdir -p "$RUN"
  cleanup
  mkdir -p "$RUN"
  (cd "$REPO" && CGO_ENABLED=0 GOFLAGS="${GOFLAGS:--mod=vendor}" GOPROXY=off \
    go build -o "$GO_BIN" ./cmd/agent-sesh) || exit 1
  (cd "$REPO" && CGO_ENABLED=0 GOFLAGS="${GOFLAGS:--mod=vendor}" GOPROXY=off \
    go test -c -o "$GO_BENCH" ./internal/iobench) || exit 1
  say "  ok    go build + go test -c"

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
  (cd "$REPO/rust/app" && cargo build --offline --release) || exit 1
  cp "$REPO/rust/app/target/release/agent-sesh" "$RUST_BIN"
  cp "$REPO/rust/app/target/release/bench-io" "$RUST_BENCH"
  say "  ok    cargo build --release"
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
  seed_registry
}

seed_registry() {
  set -- $(tmux list-panes -a -F '#{pane_id}')
  A=$1
  B=${2:-$1}
  C=${3:-$1}
  sed -e "s/__PANE_A__/$A/" -e "s/__PANE_B__/$B/" -e "s/__PANE_C__/$C/" \
    "$REPO/tests/golden/fixture/sessions.json" >"$RUN/state/agent-sesh/sessions.json"
  BENCH_PANE=$A
  export BENCH_PANE
}

# --- cold start --------------------------------------------------------------

now_ns() { date +%s%N; }

# cold_ms <bin> <args...> — mean wall time per process spawn, in ms.
# Hyperfine measures the same thing with warmup and repeats, so use it when
# present. The date loop keeps the script runnable with coreutils alone.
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

# --- spawn to first frame ----------------------------------------------------

# frame_ms <bin> <tag> — median ms from launch to the first non-empty frame.
frame_ms() {
  bin=$1
  tag=$2
  i=0
  out=""
  while [ "$i" -lt "$BENCH_REPS" ]; do
    tmux kill-window -t "gold:$tag" 2>/dev/null || :
    tmux new-window -d -t gold: -n "$tag" "$bin" >/dev/null 2>&1
    t0=$(now_ns)
    j=0
    while [ "$j" -lt 400 ]; do
      body=$(tmux capture-pane -p -t "gold:$tag" 2>/dev/null | tr -d ' \n')
      [ -n "$body" ] && break
      j=$((j + 1))
    done
    t1=$(now_ns)
    out="$out $(( (t1 - t0) / 1000000 ))"
    i=$((i + 1))
  done
  # median of the samples
  printf '%s\n' $out | sort -n | awk '{ a[NR] = $1 } END { print a[int((NR + 1) / 2)] }'
}

# --- warm micro benchmarks ---------------------------------------------------

warm_go() {
  "$GO_BENCH" -test.run '^$' -test.bench . -test.benchtime 300x -test.benchmem 2>&1 |
    tee "$RES/warm-go.raw" |
    awk '/^Benchmark/ {
      name = $1; sub(/^-?[0-9]+$/, "", name); sub(/^Benchmark/, "", name)
      ns[name] += $3; n[name]++
    } END {
      for (k in ns) printf "%s %.2f\n", k, ns[k] / n[k]
    }' | sort
}

warm_rust() {
  "$RUST_BENCH" 2>/dev/null | awk '/ns\/op/ { print $1, $2 }' | sort
}

# --- report ------------------------------------------------------------------

# row <case> <go-ms> <rust-ms>
row() {
  printf '%s|%s|%s\n' "$1" "$2" "$3"
}

# help and version are not symmetric: the Rust front door answers `version`
# natively, while `--help` and any unknown command fall through to the
# interactive picker. Go prints usage for both. Read those two rows as
# "what the binary does on start", not as equal work.
CASES="help version list list_json preview counts"

run_cold() {
  : >"$RES/cold.txt"
  for case_name in $CASES; do
    case $case_name in
      help) set -- --help ;;
      version) set -- version ;;
      list) set -- list ;;
      list_json) set -- list --json ;;
      preview) set -- preview golden-a ;;
      counts) set -- counts --json ;;
    esac
    go_ms=$(cold_ms "$GO_BIN" "$@")
    rs_ms=$(cold_ms "$RUST_BIN" "$@")
    row "$case_name" "$go_ms" "$rs_ms" >>"$RES/cold.txt"
  done
  # The interactive spawn and the golden render path.
  go_ms=$(frame_ms "$GO_BIN" bench-go)
  rs_ms=$(frame_ms "$RUST_BIN" bench-rust)
  row picker_spawn "$go_ms" "$rs_ms" >>"$RES/cold.txt"
}

run_warm() {
  warm_go >"$RES/warm-go.txt"
  warm_rust >"$RES/warm-rust.txt"
}

print_table() {
  printf '\n%-20s %12s %12s %9s  %s\n' CASE GO_MS RUST_MS RATIO WINNER
  printf '%-20s %12s %12s %9s  %s\n' '--- cold start ---' '' '' '' ''
  while IFS='|' read -r name go rs; do
    [ -n "${name:-}" ] || continue
    awk -v n="$name" -v g="$go" -v r="$rs" 'BEGIN {
      ratio = (r + 0) > 0 ? g / r : 0
      win = (r < g) ? "rust" : ((g < r) ? "go" : "tie")
      printf "%-20s %12.3f %12.3f %9.2f  %s\n", n, g, r, ratio, win
    }'
  done <"$RES/cold.txt"
  printf '%-20s %12s %12s %9s  %s\n' '--- warm steady state (ns/op) ---' '' '' '' ''
  join_warm
}

# join_warm pairs Go BenchmarkX with the Rust case of the same name.
join_warm() {
  awk '
    BEGIN {
      # Rust cases are snake_case, Go benchmarks are CamelCase.
      m["capture_pane"] = "CapturePane"
      m["list_pane_ids"] = "ListPaneIDs"
      m["list_pipeline"] = "ListPipeline"
      m["parse_target"] = "ParseTarget"
      m["registry_persist"] = "RegistryPersist"
      m["resolve_target"] = "ResolveTarget"
      m["tmux_raw_capture_pane"] = "TmuxRawCapturePane"
      m["tmux_raw_list_panes"] = "TmuxRawListPanes"
    }
    FILENAME ~ /warm-go/ {
      k = $1; sub(/-[0-9]+$/, "", k); sub(/^Bench/, "", k)
      go[k] = $2; next
    }
    { rust[$1] = $2; order[++n] = $1 }
    END {
      for (i = 1; i <= n; i++) {
        k = order[i]
        gk = m[k]
        if (gk == "") gk = k
        g = go[gk]; r = rust[k]
        if (g == 0 && r == 0) continue
        ratio = (r + 0) > 0 ? g / r : 0
        win = (r < g) ? "rust" : ((g < r) ? "go" : "tie")
        printf "%-20s %12.2f %12.2f %9.2f  %s\n", k, g, r, ratio, win
      }
    }
  ' "$RES/warm-go.txt" "$RES/warm-rust.txt"
}

HYPERFINE=${HYPERFINE:-}
mkdir -p "$RES"

section build
[ "$SKIP_BUILD" = 1 ] || build
[ -x "$GO_BIN" ] && [ -x "$RUST_BIN" ] || { say "missing a binary"; exit 1; }

section fixture
seed
say "  pane $BENCH_PANE, registry $XDG_STATE_HOME/agent-sesh/sessions.json"

section cold
say "  ${HYPERFINE:-date loop}, $ITERS runs per case"
run_cold

section warm
run_warm
say "  done"

section table
print_table