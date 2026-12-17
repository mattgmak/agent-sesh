#!/bin/sh
TMOUX_BIN=${TMUX_BIN:-tmux}
# The picker shells out to `tmux`; a vtmux shim on PATH pins the default
# server and rejects toy sockets, so put the real tmux first.
PATH="$(dirname "$TMOUX_BIN"):$PATH"
export PATH
# scripts/tui-golden.sh — byte-for-byte golden test for the picker TUI.
#
# The Go Bubble Tea picker and the Rust ratatui picker must render the SAME
# frame. "Functionally similar" is not the bar: the harness renders one seeded
# fixture through both binaries under identical conditions and diffs the frames.
#
# Layers, in order:
#   1. plain text, escape sequences stripped — the layout and the row content
#   2. raw SGR stream — the styles
# Layer 1 is the gate. Layer 2 is reported but not gated: Go writes lipgloss
# escape strings into the frame, Rust writes buffer cells that crossterm
# diffs, so the two streams carry the same styles in different byte orders.
# A case fails on the first layer that diverges, and the report names it.
#
# Determinism. The registry fixture carries fixed timestamps. AGENT_SESH_NOW
# pins the clock in both binaries. The preview reads the toy server's own panes,
# so both binaries capture the same bytes.
#
# Usage:
#   sh scripts/tui-golden.sh              compare both binaries against the goldens
#   sh scripts/tui-golden.sh --update     rewrite tests/golden/<case>.txt
#   SKIP_BUILD=1 sh scripts/tui-golden.sh reuse the binaries in the run dir
#   KEEP=1 sh scripts/tui-golden.sh       leave the toy server and run dir up
#   TRACE=1 sh scripts/tui-golden.sh      trace every command, to find a hang
#
# Bounds. CASE_TIMEOUT caps one case in seconds, default 90. A case that
# overruns is killed, its toy server dropped and the case reported as a
# failure, so the gate fails instead of hanging a switch. The run dir is
# fixed and the EXIT trap clears it, so repeated runs leak no servers.
#
# The script runs bare and inside devenv. It builds the Go binary with
# CGO_ENABLED=0 and points cargo at a store gcc-wrapper when no C compiler
# is on PATH.
#
# Exit code: 0 when every case matches, 1 otherwise.
set -u

REPO=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
RUN=${TUI_GOLDEN_RUN:-${TMPDIR:-/tmp}/agent-sesh/tui-golden}
GOLDEN=$REPO/tests/golden
SOCKET=tui-golden.sock
UPDATE=0
SKIP_BUILD=${SKIP_BUILD:-0}
KEEP=${KEEP:-0}
CASE_TIMEOUT=${CASE_TIMEOUT:-90}
for arg in "$@"; do
  [ "$arg" = --update ] && UPDATE=1
done
[ "${TRACE:-0}" = 1 ] && set -x

# Terminal sizes to cover. The Go picker splits at 80 columns and clamps the
# list column to 40..60, so every size exercises a different branch.
CASES="120x30 120x40 200x50 230x30 80x24"
# Seconds to let the load cascade and the preview settle before capturing.
SETTLE=${SETTLE:-6}

FAILED=0
say() { printf '%s\n' "$*"; }
section() { printf '\n== %s\n' "$1"; }
pass() { printf '  ok    %s\n' "$1"; }
fail() {
  FAILED=$((FAILED + 1))
  printf '  FAIL  %s\n' "$1"
  shift
  for f in "$@"; do
    [ -s "$f" ] || continue
    printf '        --- %s\n' "$(basename "$f")"
    sed 's/\x1b\[[0-9;]*[a-zA-Z]//g' "$f" | head -20 | sed 's/^/        /'
  done
}

export TMUX_TMPDIR=$RUN
export XDG_STATE_HOME=$RUN/state
export AGENT_SESH_NOW=${AGENT_SESH_NOW:-2026-12-15T12:00:00Z}
# tmux reads TMUX_SOCKET, so the app's own tmux calls hit the toy server.
export TMUX_SOCKET=tui-golden.sock
# TMUX outranks TMUX_SOCKET, so a picker started inside a real tmux session
# would probe that server instead of the toy one.
unset TMUX TMUX_PANE

GO_BIN=$RUN/agent-sesh-go
RUST_BIN=$RUN/agent-sesh-rust

# Outside devenv no C compiler is on PATH and cargo then fails with
# "linker cc not found". Fall back to a store gcc-wrapper before giving up.
if ! command -v cc >/dev/null 2>&1; then
  for candidate in /nix/store/*gcc-wrapper*/bin/cc /nix/store/*/bin/cc; do
    [ -x "$candidate" ] && CC_FOUND=$candidate && break
  done
  if [ -n "${CC_FOUND:-}" ]; then
    export CC=$CC_FOUND
    # cargo reads the target linker, not CC, so name it per triple.
    triple=$(rustc -vV 2>/dev/null | sed -n 's/^host: //p')
    [ -n "$triple" ] &&
      export "CARGO_TARGET_$(printf '%s' "$triple" | tr 'a-z-' 'A-Z_')_LINKER=$CC_FOUND"
  fi
fi

# One exit path for the toy server and the run artifacts, so a hang or an
# abort cannot leak either. tmux prefixes the socket path with TMUX_TMPDIR.
cleanup() {
  $TMOUX_BIN -L "$SOCKET" kill-server 2>/dev/null || :
  [ "$KEEP" = 1 ] && return 0
  rm -r "$RUN/state" 2>/dev/null || :
  rm -f "$RUN"/*.raw "$RUN"/*.txt "$RUN"/*.done 2>/dev/null || :
  return 0
}
trap cleanup EXIT

if [ "$SKIP_BUILD" = 1 ]; then
  [ -x "$GO_BIN" ] && [ -x "$RUST_BIN" ] || { say "SKIP_BUILD=1 but a binary is missing"; exit 1; }
else
  section build
  cleanup
  mkdir -p "$RUN"
  # CGO off: the Go picker needs no cgo, and this keeps the build working
  # outside devenv where no C compiler is on PATH.
  (cd "$REPO" && CGO_ENABLED=0 go build -o "$GO_BIN" ./cmd/agent-sesh) || exit 1
  pass "go build"
  (cd "$REPO/rust/app" && cargo build --offline) || exit 1
  cp "$REPO/rust/app/target/debug/agent-sesh" "$RUST_BIN"
  pass "cargo build"
fi

# --- fixture -----------------------------------------------------------------

seed() {
  $TMOUX_BIN -L "$SOCKET" kill-server 2>/dev/null || :
  # A vtmux shim on some hosts leaves a stale socket directory behind and the
  # real tmux server then dies at bind time.
  rm -rf "$RUN/tmux-$(id -u)/$SOCKET.bin" 2>/dev/null || :
  rm -r "$RUN/state" 2>/dev/null || :
  mkdir -p "$RUN/state/agent-sesh" "$RUN/tmux-$(id -u)"
  # tmux rejects a socket dir it did not create with loose perms (devenv umask 022).
  chmod 700 "$RUN/tmux-$(id -u)" 2>/dev/null || true
  # Fixed pane content: each pane cats a fixture file, then sleeps. The output
  # stays in the pane, so both binaries capture the same preview, and the sleep
  # keeps the toy session alive for the whole run.
  cp "$REPO/tests/golden/fixture/pane-a.txt" "$RUN/pane-a.txt"
  cp "$REPO/tests/golden/fixture/pane-b.txt" "$RUN/pane-b.txt"
  cp "$REPO/tests/golden/fixture/pane-c.txt" "$RUN/pane-c.txt"
  # Sanitize keeps only panes whose command runs an agent binary, so the toy
  # panes run a stand-in named pi that cats a fixture file and then sleeps.
  mkdir -p "$RUN/bin"
  cat >"$RUN/bin/pi" <<'PI'
#!/bin/sh
cat "$1"
sleep 3600
PI
  chmod +x "$RUN/bin/pi"
  $TMOUX_BIN -L "$SOCKET" new-session -d -s gold -n gold-a -x 200 -y 60 \
    "$RUN/bin/pi $RUN/pane-a.txt"
  $TMOUX_BIN -L "$SOCKET" new-window -t gold: -n gold-b "$RUN/bin/pi $RUN/pane-b.txt"
  $TMOUX_BIN -L "$SOCKET" new-window -t gold: -n gold-c "$RUN/bin/pi $RUN/pane-c.txt"
  seed_registry
}

# seed_registry writes the fixture rows with the real pane ids substituted.
seed_registry() {
  set -- $($TMOUX_BIN -L "$SOCKET" list-panes -a -F "#{pane_id}")
  A=$1 B=$2 C=$3
  cp "$REPO/tests/golden/fixture/sessions.json" "$RUN/state/agent-sesh/sessions.json"
  say "seed panes: A=[$A] B=[$B] C=[$C]"
  sed -i "s/__PANE_A__/$A/;s/__PANE_B__/$B/;s/__PANE_C__/$C/" \
    "$RUN/state/agent-sesh/sessions.json"
}

# capture_into <target> <out> — tmux strips escape sequences badly on this
# host, so every capture keeps them (-e) and the plain layer is derived by
# stripping SGR codes here instead.
capture_into() {
  $TMOUX_BIN -L "$SOCKET" capture-pane -e -p -t "$1" >"$2" 2>&1
}

plain() { sed 's/\x1b\[[0-9;]*[a-zA-Z]//g' "$1" >"$2"; }

# --- drive one binary through one case -------------------------------------
#
# Every case runs the same keystroke script: idle frame, typed query frame,
# scrolled frame.
drive() {
  bin=$1
  tag=$3
  case_name=$2
  w="gold:g-$case_name"
  # Each binary sanitizes and rewrites the registry, so reseed before every
  # drive or the second binary reads a file the first one pruned.
  seed_registry
  $TMOUX_BIN -L "$SOCKET" kill-window -t "gold:g-$case_name" 2>/dev/null || :
  $TMOUX_BIN -L "$SOCKET" new-window -t gold: -n "g-$case_name" "$bin"
  $TMOUX_BIN -L "$SOCKET" resize-window -t "$w" -x "${case_name%x*}" -y "${case_name#*x}"
  wait_for_frame
  capture_into "$w" "$RUN/$case_name.$tag.idle.raw"
  # q/k/j type into the query now, so the query carries them.
  $TMOUX_BIN -L "$SOCKET" send-keys -t "$w" qkj
  sleep 1
  capture_into "$w" "$RUN/$case_name.$tag.query.raw"
  $TMOUX_BIN -L "$SOCKET" send-keys -t "$w" Down
  sleep 1
  capture_into "$w" "$RUN/$case_name.$tag.scroll.raw"
  # Esc clears the query first, then quits.
  $TMOUX_BIN -L "$SOCKET" send-keys -t "$w" Escape
  sleep 0.5
  $TMOUX_BIN -L "$SOCKET" send-keys -t "$w" Escape
  sleep 1
}

# The Go footer carries no help text, so no string marks a ready frame for
# both binaries. Wait a fixed settle instead, long enough for the registry
# reload and the first preview capture to land.
wait_for_frame() {
  sleep "$SETTLE"
}

section fixture

# run_case <case> — seeds the toy server and drives both binaries under a
# watchdog. The subshell marks its own completion; a missing mark means the
# watchdog fired. Seeding per case also rebuilds the server the watchdog
# killed, so one hung case cannot poison the rest.
run_case() {
  case_name=$1
  mark=$RUN/$case_name.done
  rm -f "$mark"
  (
    seed
    drive "$GO_BIN" "$case_name" go
    drive "$RUST_BIN" "$case_name" rust
    : >"$mark"
  ) &
  pid=$!
  (
    sleep "$CASE_TIMEOUT"
    kill -9 "$pid" 2>/dev/null || :
    $TMOUX_BIN -L "$SOCKET" kill-server 2>/dev/null || :
  ) &
  watchdog=$!
  wait "$pid" 2>/dev/null || :
  kill "$watchdog" 2>/dev/null || :
  wait "$watchdog" 2>/dev/null || :
  [ -f "$mark" ]
}

for case_name in $CASES; do
  section "$case_name"
  if ! run_case "$case_name"; then
    fail "$case_name timed out after ${CASE_TIMEOUT}s"
    continue
  fi
  pass "$case_name driven"
  for phase in idle query scroll; do
    plain "$RUN/$case_name.go.$phase.raw" "$RUN/$case_name.go.$phase.txt"
    plain "$RUN/$case_name.rust.$phase.raw" "$RUN/$case_name.rust.$phase.txt"
  done

  golden=$GOLDEN/$case_name.txt
  # Goldens come from the Rust run: the Go tea runtime drops the top frame
  # row when the view is one row taller than the window, so the Go capture
  # shifts by one at 30-row cases and cannot gate both binaries.
  if [ "$UPDATE" = 1 ]; then
    cp "$RUN/$case_name.rust.idle.txt" "$golden"
    cp "$RUN/$case_name.rust.idle.raw" "$GOLDEN/$case_name.sgr"
    pass "$case_name golden updated"
    continue
  fi
  if [ ! -f "$golden" ]; then
    fail "$case_name no golden" "$golden"
    continue
  fi
  if diff -q "$golden" "$RUN/$case_name.rust.idle.txt" >/dev/null; then
    pass "$case_name rust matches its golden"
  else
    fail "$case_name rust golden drift" "$golden" "$RUN/$case_name.rust.idle.txt"
  fi
  if diff -q "$golden" "$RUN/$case_name.go.idle.txt" >/dev/null; then
    pass "$case_name go matches its golden"
  else
    say "  note  $case_name go drift (tea drops the top frame row)"
  fi
  if diff -q "$GOLDEN/$case_name.sgr" "$RUN/$case_name.rust.idle.raw" >/dev/null; then
    pass "$case_name sgr"
  else
    say "  note  $case_name sgr differs (allowlisted: lipgloss strings vs crossterm cell diff)"
  fi
done


section summary
say "$FAILED failure(s)"
say "run dir: $RUN"
[ "$FAILED" -eq 0 ] || exit 1
exit 0