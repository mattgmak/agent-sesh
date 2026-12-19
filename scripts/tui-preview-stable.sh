#!/bin/sh
# tui-preview-stable.sh — drive the Rust picker through the whole preview
# lifecycle on a private tmux socket.
#
# The picker runs in a toy tmux server on its own socket. A keystroke script
# types a query, arrows down and up, backspaces to empty, filters to zero
# rows and back, enters and exits rename mode, kills panes and resizes the
# window. After every step the script captures the frame and cuts out the
# preview region. Each capture must be non-empty and free of the "No preview"
# and "Loading preview..." placeholders, and the region must change with the
# selection. A step also returns to a target the picker already captured and
# asserts the region holds that capture, not the placeholder.
#
# Usage: sh scripts/tui-preview-stable.sh
#   BIN=/path/agent-sesh sh scripts/tui-preview-stable.sh
#   SKIP_BUILD=1 sh scripts/tui-preview-stable.sh   reuse $BIN
#
# Exit code: 0 when every step passed, 1 otherwise.
set -u

REPO=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
. "$(dirname -- "$0")/lib-build.sh"
RUN=${PREVIEW_RUN:-/tmp/agent-sesh/preview-stable}
SOCK=preview-stable.sock
W=${W:-200}
H=${H:-50}
SETTLE=${SETTLE:-1.2}
SETTLE_DEFAULT=$SETTLE
SETTLE_FAST=0.1
TIMEOUT=${TIMEOUT:-300}
SKIP_BUILD=${SKIP_BUILD:-0}
BIN=${BIN:-/tmp/agent-sesh/agent-sesh-preview-stable}
NAMES="alpha beta gamma delta epsilon zeta eta theta"
mkdir -p "$(dirname -- "$RUN")"

say() { printf '%s\n' "$*"; }
pass() { say "  ok    $*"; }
fail() {
  FAILED=$((FAILED + 1))
  say "  FAIL  $*"
}
FAILED=0

# The shim segfaults on kill-server, so a killed run leaks its toy server.
sweep_toy_servers

# --- tool discovery ---------------------------------------------------------
# The picker shells out to plain `tmux`. A vtmux shim on PATH ignores -L and
# pins the default server, so prefer a store tmux that is not vtmux and put
# a shim carrying -f /dev/null -L $SOCK first on PATH.
find_store() {
  for p in /nix/store/*"$1"*/bin/"$2"; do
    [ -x "$p" ] && echo "$p" && return 0
  done
  return 1
}
TMUX_REAL=$(command -v tmux 2>/dev/null) || TMUX_REAL=
for p in /nix/store/*tmux-*/bin/tmux; do
  case $p in *vtmux*) ;; *) [ -x "$p" ] && TMUX_REAL=$p && break ;; esac
done
[ -n "$TMUX_REAL" ] || TMUX_REAL=$(command -v tmux 2>/dev/null)
[ -n "$TMUX_REAL" ] || { say "no tmux"; exit 1; }
tm() { "$TMUX_REAL" -f /dev/null -L "$SOCK" "$@"; }

# --- build ------------------------------------------------------------------
if [ "$SKIP_BUILD" != 1 ]; then
  say "build: shared rust binary"
  ensure_build >"$RUN.build.log" 2>&1 || {
    say "cargo build failed"
    tail -15 "$RUN.build.log"
    exit 1
  }
  cp "$RUST_BIN" "$BIN"
fi
[ -x "$BIN" ] || { say "no binary at $BIN"; exit 1; }

# --- seed -------------------------------------------------------------------
rm -rf "$RUN"
mkdir -p "$RUN/state/agent-sesh" "$RUN/bin" "$RUN/tmux-$(id -u)"
chmod 700 "$RUN/tmux-$(id -u)" 2>/dev/null || true
export TMUX_TMPDIR=$RUN
export XDG_STATE_HOME=$RUN/state

printf '#!/bin/sh\ncat "$1"\nexec sleep 3600\n' >"$RUN/bin/pi"
chmod +x "$RUN/bin/pi"
cat >"$RUN/bin/tmux" <<EOF
#!/bin/sh
exec $TMUX_REAL -f /dev/null -L "$SOCK" "\$@"
EOF
chmod +x "$RUN/bin/tmux"
export PATH="$RUN/bin:$PATH"

for name in $NAMES; do
  printf 'preview-stable pane %s\nsecond line %s %s\n' "$name" "$name" "$name" \
    >"$RUN/pane-$name.txt"
done
sed -e "s/__PANE_A__/%0/g" -e "s/__PANE_B__/%1/g" -e "s/__PANE_C__/%2/g" \
  -e "s/__PANE_D__/%3/g" -e "s/__PANE_E__/%4/g" -e "s/__PANE_F__/%5/g" \
  -e "s/__PANE_G__/%6/g" -e "s/__PANE_H__/%7/g" \
  "$REPO/tests/golden/fixture/sessions.json" >"$RUN/state/agent-sesh/sessions.json"

tm kill-server 2>/dev/null || true
for name in $NAMES; do
  tm new-session -d -s "ps-$name" -x "$W" -y "$H" "$RUN/bin/pi" "$RUN/pane-$name.txt"
done
tm new-session -d -s drive -x "$W" -y "$H" "$BIN pick"

cleanup() {
  tm kill-server 2>/dev/null || true
  kill_toy "$SOCK"
}
trap cleanup EXIT
( sleep "$TIMEOUT"; kill -TERM $$ ) &
WD=$!

# --- drive ------------------------------------------------------------------
# The list caps at 60 columns, so the separator sits at column 61 and the
# preview starts at column 62. Cut columns 62..cw out of every line.
REGION="$RUN/region"
capture() { # capture <label> [ok-empty] [width]
  # Poll until the frame stops changing, capped at SETTLE. The preview live
  # refresh keeps the frame moving for up to 1.2 s after a keystroke, so a
  # fixed sleep both waits too long and can still catch a mid-refresh frame.
  # Require the frame quiet for SETTLE seconds, not one stable pair: a
  # mid-refresh pair would freeze a half-drawn frame.
  n=0
  run=0
  need=$(awk -v s="$SETTLE" 'BEGIN { m = int(s * 10); if (m < 1) m = 1; print m }')
  max=$((need / 2 + 10))
  prev=$(tm capture-pane -p -t drive 2>/dev/null | cksum)
  while [ "$n" -lt "$max" ]; do
    sleep 0.2
    cur=$(tm capture-pane -p -t drive 2>/dev/null | cksum)
    if [ "$cur" = "$prev" ]; then
      run=$((run + 1))
    else
      run=0
      prev=$cur
    fi
    [ $((run * 2)) -ge "$need" ] && break
    n=$((n + 1))
  done
  cw=${3:-$W}
  tm capture-pane -p -t drive >"$RUN/cap-$1.txt" 2>&1
  awk -v from=62 '{ print substr($0, from) }' "$RUN/cap-$1.txt" \
    >"$REGION-$1.txt"
  case "$(cat "$RUN/cap-$1.txt")" in *panicked*) fail "$1 panics" ;; esac
  grep -q '[^[:space:]]' "$REGION-$1.txt" || { fail "$1 region blank"; return 1; }
  if [ "${2:-0}" != 1 ]; then
    grep -q 'No preview' "$REGION-$1.txt" && fail "$1 shows No preview"
    grep -q 'Loading preview' "$REGION-$1.txt" && fail "$1 shows Loading preview"
  fi
  grep -q '[^[:space:]]' "$REGION-$1.txt" && pass "$1 region non-empty"
}
same_as() { # same_as <a> <b> — region text hashes must differ
  a=$(cksum <"$REGION-$1.txt")
  b=$(cksum <"$REGION-$2.txt")
  [ "$a" = "$b" ] && fail "$1 and $2 show the same preview" || pass "$1 and $2 differ"
}
same_content() { # same_content <a> <b> — selection unchanged, preview stable
  a=$(cksum <"$REGION-$1.txt")
  b=$(cksum <"$REGION-$2.txt")
  [ "$a" = "$b" ] && pass "$1 and $2 hold the same preview" ||
    fail "$1 and $2 changed under an unchanged selection"
}
keys() { # keys <delay> <key>...
  d=$1
  shift
  for k in "$@"; do
    tm send-keys -t drive "$k"
    sleep "$d"
  done
}

say "== startup"
capture startup

say "== type a query"
tm send-keys -t drive golden
capture query

say "== arrow down x3"
keys 0.6 Down
capture down1
keys 0.6 Down
capture down2
keys 0.6 Down
capture down3
keys 0.15 Down Down Down
capture down-burst
same_as query down-burst

say "== arrow up x2"
keys 0.6 Up Up
capture up1
capture up2
same_as down-burst up1

say "== return to a target already seen"
# Step off the current target and back. The capture of the target it left must
# stay on screen while the new capture runs, so the fast capture taken right
# after the key must already hold that content, not the placeholder.
tm send-keys -t drive Down
capture away 1
SETTLE=$SETTLE_FAST
tm send-keys -t drive Up
capture return-fast 1
SETTLE=$SETTLE_DEFAULT
capture return-seen
same_content up2 return-fast
same_content up2 return-seen

say "== backspace to empty"
keys "$SETTLE" BSpace BSpace BSpace BSpace BSpace BSpace
capture empty
same_as empty query

say "== filter to zero rows and back"
tm send-keys -t drive zzzz-none
capture zero 1
keys "$SETTLE" BSpace BSpace BSpace BSpace BSpace
capture z1
keys "$SETTLE" BSpace BSpace BSpace BSpace
capture unfiltered
same_as unfiltered empty

say "== rename mode entry and exit"
tm send-keys -t drive C-r
capture rename-in
tm send-keys -t drive Escape
capture rename-out
same_content unfiltered rename-in
same_content unfiltered rename-out

say "== dead panes"
tm kill-session -t ps-eta 2>/dev/null || true
capture dead
tm kill-session -t ps-theta 2>/dev/null || true
capture dead2

say "== resize while a capture is in flight"
tm resize-window -t drive -x 120 -y 40
capture resize-small 1 120
tm resize-window -t drive -x 200 -y 50
capture resize-back
SETTLE=2.5
capture resize-back2
SETTLE=1.2
same_content resize-back resize-back2

say "== quit"
tm send-keys -t drive C-c
sleep 1
kill "$WD" 2>/dev/null || true

say ""
say "$FAILED failure(s)"
[ "$FAILED" -eq 0 ] || exit 1
exit 0