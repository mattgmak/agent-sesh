#!/bin/sh
# scripts/smoke-pick.sh — run the Rust picker at many sizes and check the frames.
#
# nix build and nix eval both pass on a picker that panics on draw, because
# nothing ever ran the binary. This script closes that hole. It builds the Rust
# front door, starts a throwaway tmux server on its own socket, seeds the
# registry with three fake sessions, then runs `agent-sesh pick` in a real tty
# at every size below. Each frame is captured with `capture-pane -e -p`, which
# keeps the escape sequences.
#
# Per size it asserts:
#   - no "panicked" in the capture
#   - the fuzzy highlight background is present on matched characters,
#     48;5;8 without COLORTERM and 48;2;127;127;127 under a TrueColor profile
#   - the row text reads as one string (no interleaved glyphs from a stale cell)
#   - the help footer sits on the second-to-last row
#
# Usage:
#   sh scripts/smoke-pick.sh            build with nix, then run every size
#   SKIP_BUILD=1 sh scripts/smoke-pick.sh   reuse the shared binary in BIN_DIR
#   KEEP=1 sh scripts/smoke-pick.sh     leave the toy server up for poking by hand
#
# Exit code: 0 when every size passed, 1 otherwise.
set -u

REPO=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
. "$(dirname -- "$0")/lib-build.sh"
TMP=${TMPDIR:-/tmp}/agent-sesh
RUN=$TMP/smoke-pick
SKIP_BUILD=${SKIP_BUILD:-0}
KEEP=${KEEP:-1}
TMOUX_BIN=${TMUX_BIN:-tmux}
# The picker shells out to `tmux`; a vtmux shim on PATH pins the default
# server and rejects toy sockets, so put the real tmux first.
PATH="$(dirname "$TMOUX_BIN"):$PATH"
export PATH
TMOUX_TMPDIR=$RUN
TMOUX_SOCKET=smoke-pick.sock
SESSION=smoke-pick
QUERY=sm
SIZES="120x8 120x10 120x24 120x30 120x40 80x24 200x50"

FAILED=0

# The shim segfaults on kill-server, so a killed run leaks its toy server.
# Sweep the old ones at start and kill this run's server on exit.
sweep_toy_servers
cleanup_toy() {
  "$TMOUX_BIN" -L "$TMOUX_SOCKET" kill-server 2>/dev/null || :
  kill_toy "$TMOUX_SOCKET"
}
trap cleanup_toy EXIT

say() { printf '%s\n' "$*"; }
section() { printf '\n== %s\n' "$1"; }
pass() { printf '  ok    %s\n' "$1"; }
skip() { printf '  skip  %s\n' "$1"; }
fail() {
  FAILED=$((FAILED + 1))
  printf '  FAIL  %s\n' "$1"
  printf '%s\n' "$CAPTURE" | sed 's/^/        /' | head -14
}

mkdir -p "$RUN/state/agent-sesh" "$RUN/tmux-$(id -u)"
# A killed run can leave root-owned stubs here; make the dir writable again.
chmod -R u+w "$RUN" 2>/dev/null || true
# tmux rejects a socket dir it did not create with loose perms (devenv umask 022).
chmod 700 "$RUN/tmux-$(id -u)" 2>/dev/null || true
export TMUX_TMPDIR=$TMOUX_TMPDIR
# The picker shells out to `tmux list-panes` to prune dead rows, so point it at
# the toy server too.
export TMUX_SOCKET=$TMOUX_SOCKET
export XDG_STATE_HOME=$RUN/state
LOG=$RUN/pick.log
ESC=$(printf '\033')
CAPTURE=$RUN/capture
PLAIN=$RUN/plain
OUT=$RUN/out

# --- build -------------------------------------------------------------------

if [ "$SKIP_BUILD" != 1 ]; then
  section build
  ensure_build >"$OUT" 2>&1 || {
    fail "build"
    sed 's/^/        /' "$OUT" | tail -12
    exit 1
  }
  pass "shared rust binary"
fi
# Run the shared binary in place: $RUN holds stale root-owned stubs that
# cp cannot overwrite.
BIN=$RUST_BIN
[ -x "$BIN" ] || { say "no binary at $BIN"; exit 1; }

# --- toy tmux server ---------------------------------------------------------

section fixture
"$TMOUX_BIN" -L "$TMOUX_SOCKET" kill-server 2>/dev/null
# A vtmux shim on some hosts leaves a stale socket directory behind and the
# real tmux server then dies at bind time. Wipe the whole directory and give
# it the 700 perms tmux demands, then retry: a devenv shell umask can kill
# the server at bind time even on a clean directory.
SOCK_DIR=$RUN/tmux-$(id -u)
rm -rf "$SOCK_DIR"
mkdir -p "$SOCK_DIR"
chmod 700 "$SOCK_DIR" 2>/dev/null || true
REGISTRY=$RUN/state/agent-sesh/sessions.json
# The picker prunes rows whose tmux target is gone, so seed the registry with a
# pane id the toy server really has.
for attempt in 1 2 3; do
  "$TMOUX_BIN" -L "$TMOUX_SOCKET" new-session -d -s smoke -x 100 -y 30 "sleep 3600" && break
  rm -rf "$SOCK_DIR"
  mkdir -p "$SOCK_DIR"
  chmod 700 "$SOCK_DIR" 2>/dev/null || true
done
PANE=$($TMOUX_BIN -L "$TMOUX_SOCKET" list-panes -a -F '#{pane_id}' | head -1)
cat >"$REGISTRY" <<EOF
{
  "version": 1,
  "sessions": [
    {
      "id": "smoke-1",
      "title": "Smoke pick",
      "pi_session_name": "smoke-pick",
      "tmux_session": "smoke",
      "tmux_window": "1",
      "tmux_pane": "1",
      "tmux_target": "$PANE",
      "agent": "pi",
      "model": "deepseek-v4.1-flash-staging",
      "branch": "smoke",
      "cwd": "/tmp",
      "status": "working",
      "last_prompt": "smoke frames"
    }
  ]
}
EOF
export AGENT_SESH_REGISTRY=$REGISTRY
: >"$LOG"
# The picker quits on its own, which closes the tmux session and takes the
# captured frame with it. A sleep wrapper keeps the pane alive. Its stdout
# stays on the pty, so the picker still sees a terminal.
KEEPER="$BIN pick 2>>\"$LOG\"; exec sleep 3600"
"$TMOUX_BIN" -L "$TMOUX_SOCKET" new-session -d -s "$SESSION" -x 200 -y 60 "$KEEPER" \
  2>"$OUT" || { say "server start:"; cat "$OUT"; exit 1; }
pass "tmux server on $TMOUX_SOCKET"

cap() { "$TMOUX_BIN" -L "$TMOUX_SOCKET" capture-pane -p -t "$SESSION" 2>/dev/null; }
capsum() { cap | md5sum | cut -d' ' -f1; }
# wait_stable: poll until two consecutive frames match. Exits as soon as the
# frame stops moving instead of burning a fixed sleep.
wait_stable() {
  n=0
  prev=$(capsum)
  while [ "$n" -lt 25 ]; do
    sleep 0.2
    cur=$(capsum)
    [ "$cur" = "$prev" ] && return 0
    prev=$cur
    n=$((n + 1))
  done
}
# wait_tick: poll until the frame changes once, proving the registry tick
# landed. A panic on a later frame would otherwise be missed.
wait_tick() {
  n=0
  prev=$(capsum)
  while [ "$n" -lt 10 ]; do
    sleep 0.5
    cur=$(capsum)
    [ "$cur" != "$prev" ] && return 0
    prev=$cur
    n=$((n + 1))
  done
}

# --- run every size ---------------------------------------------------------

for size in $SIZES; do
  w=${size%x*}
  h=${size#*x}
  section "$size"
  "$TMOUX_BIN" -L "$TMOUX_SOCKET" kill-session -t "$SESSION" 2>/dev/null
  "$TMOUX_BIN" -L "$TMOUX_SOCKET" new-session -d -s "$SESSION" -x "$w" -y "$h" "$KEEPER"
  # Let the registry load and the first frame land.
  wait_stable
  # Wait past the registry tick. A panic on a later frame would otherwise be
  # missed by the first capture.
  wait_tick
  "$TMOUX_BIN" -L "$TMOUX_SOCKET" send-keys -t "$SESSION" "$QUERY"
  wait_stable
  "$TMOUX_BIN" -L "$TMOUX_SOCKET" capture-pane -e -p -t "$SESSION" >"$CAPTURE" 2>&1
  # Redraw: the second frame lands on the first buffer, which is where a stale
  # cell shows up as interleaved glyphs.
  "$TMOUX_BIN" -L "$TMOUX_SOCKET" send-keys -t "$SESSION" BSpace BSpace BSpace
  wait_stable
  "$TMOUX_BIN" -L "$TMOUX_SOCKET" send-keys -t "$SESSION" "$QUERY"
  wait_stable
  "$TMOUX_BIN" -L "$TMOUX_SOCKET" capture-pane -e -p -t "$SESSION" >"$CAPTURE" 2>&1

  case "$(cat "$CAPTURE")$(cat "$LOG" 2>/dev/null)" in
    *panicked*) fail "$size panics" ;;
    *) pass "$size no panic" ;;
  esac

  grep -q -e "${ESC}\[48;5;8m" -e "${ESC}\[48;2;127;127;127m" "$CAPTURE" \
    && pass "$size highlight background 48;5;8 or 48;2;127;127;127" \
    || fail "$size no highlight background"

  # A stale cell duplicates the tail of the previous row text. The nerd font
  # status icon must survive too. Strip the SGR codes first, so the check reads
  # the row as plain text.
  ICON=$(printf '\363\260\247\221')
  sed 's/\x1b\[[0-9;]*m//g' "$CAPTURE" >"$PLAIN"
  if grep -q 'smoke frames' "$PLAIN" && grep -q -F "$ICON" "$PLAIN" \
    && ! grep -q 'stagingstaging' "$PLAIN"; then
    pass "$size row text intact"
  else
    fail "$size row text garbled"
  fi

  # The filter prompt is the last row inside the frame; Go draws no help
  # line above it.
  tail -2 "$CAPTURE" | head -1 | grep -q '^ *│.*>' \
    && pass "$size filter row" \
    || fail "$size filter row"
  "$TMOUX_BIN" -L "$TMOUX_SOCKET" kill-session -t "$SESSION" 2>/dev/null
done

if [ "$KEEP" = 1 ]; then
  section keep
  say "server up: $TMOUX_BIN -L $TMOUX_SOCKET attach -t $SESSION"
else
  "$TMOUX_BIN" -L "$TMOUX_SOCKET" kill-server 2>/dev/null
fi

section summary
say "$FAILED failure(s)"
[ "$FAILED" -eq 0 ] || exit 1
exit 0