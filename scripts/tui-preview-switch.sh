#!/bin/sh
# tui-preview-switch.sh — reproduce the mixed-capture preview bug.
#
# Two toy tmux sessions hold panes that differ hard in shape: one fills the
# pane with 60 marker lines, the other holds a mixed capture: 26 stale head
# lines 160 columns wide, then 18 new tail lines 20 columns wide, with no
# blank band between. A busy pane repaints, and capture-pane lands mid
# repaint, so the capture holds both screens. The picker runs in an outer
# tmux pane on a private socket. The harness captures the picker frame at
# each cursor position, cuts out the preview region, and asserts that no line
# of the old capture survives the switch, at the row tail or below the tail.
#
# Usage: sh scripts/tui-preview-switch.sh
#   BIN=/path/agent-sesh sh scripts/tui-preview-switch.sh
#   SKIP_BUILD=1 sh scripts/tui-preview-switch.sh
#
# Exit code: 0 when the region holds only the new capture, 1 otherwise.
set -u

REPO=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
. "$(dirname -- "$0")/lib-build.sh"
RUN=${PREVIEW_SWITCH_RUN:-/tmp/agent-sesh/preview-switch}
SOCK=preview-switch.sock
W=${W:-200}
H=${H:-50}
SETTLE=${SETTLE:-2}
TIMEOUT=${TIMEOUT:-120}
SKIP_BUILD=${SKIP_BUILD:-0}
mkdir -p "$RUN"
ensure_build || { say "tui-preview-switch: build failed" >&2; exit 1; }
BIN=${BIN:-$RUST_BIN}

say() { printf '%s\n' "$*"; }
pass() { say "  ok    $*"; }
fail() {
  FAILED=$((FAILED + 1))
  say "  FAIL  $*"
}
FAILED=0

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
[ -n "$TMUX_REAL" ] || { say "tui-preview-switch: no tmux" >&2; exit 1; }

mkdir -p "$RUN/bin"
printf '#!/bin/sh\ncat "$1"\nexec sleep 3600\n' > "$RUN/bin/pi"
chmod +x "$RUN/bin/pi"
export PATH="$RUN/bin:$PATH"
cat > "$RUN/bin/tmux" <<EOF
#!/bin/sh
exec ${TMUX_REAL} -f /dev/null -L "$SOCK" "\$@"
EOF
chmod +x "$RUN/bin/tmux"

# --- fixtures ---------------------------------------------------------------
# 60 marker lines fill a 50-row pane and scroll. 6 lines leave 44 blank rows
# the tail clip must drop.
: > "$RUN/long.txt"
i=1
while [ $i -le 60 ]; do
  printf 'LONG-%03d filler text to widen the line\n' "$i" >> "$RUN/long.txt"
  i=$((i + 1))
done
: > "$RUN/short.txt"
i=1
while [ $i -le 26 ]; do
  printf 'HEAD-%03d ' "$i" >> "$RUN/short.txt"
  j=1
  while [ $j -le 160 ]; do printf x >> "$RUN/short.txt"; j=$((j + 1)); done
  printf '\n' >> "$RUN/short.txt"
  i=$((i + 1))
done
i=1
while [ $i -le 18 ]; do
  printf 'TAIL-%03d ' "$i" >> "$RUN/short.txt"
  j=1
  while [ $j -le 20 ]; do printf y >> "$RUN/short.txt"; j=$((j + 1)); done
  printf '\n' >> "$RUN/short.txt"
  i=$((i + 1))
done

# --- toy server -------------------------------------------------------------
"$TMUX_REAL" -f /dev/null -L "$SOCK" kill-server 2>/dev/null || :
rm -f "$RUN/tmux-1000/$SOCK"
export TMUX_TMPDIR="$RUN"
mkdir -p "$RUN/state/agent-sesh"
"$TMUX_REAL" -f /dev/null -L "$SOCK" new-session -d -s psw-a -x "$W" \
  -y "$H" "$RUN/bin/pi" "$RUN/long.txt" || exit 1
"$TMUX_REAL" -f /dev/null -L "$SOCK" new-session -d -s psw-b -x "$W" \
  -y "$H" "$RUN/bin/pi" "$RUN/short.txt" || exit 1
PA=$("$TMUX_REAL" -f /dev/null -L "$SOCK" list-panes -t psw-a -F '#{pane_id}')
PB=$("$TMUX_REAL" -f /dev/null -L "$SOCK" list-panes -t psw-b -F '#{pane_id}')
cat > "$RUN/state/agent-sesh/sessions.json" <<EOF
{
  "version": 1,
  "sessions": [
    {
      "id": "psw-long",
      "title": "Preview switch long",
      "pi_session_name": "psw-long",
      "tmux_session": "psw-a",
      "tmux_window": "1",
      "tmux_pane": "1",
      "tmux_target": "$PA",
      "agent": "pi",
      "model": "opus",
      "branch": "main",
      "cwd": "$RUN",
      "status": "idle",
      "last_prompt": "long prompt",
      "updated_at": "2026-12-18T00:00:00Z",
      "created_at": "2026-12-18T00:00:00Z"
    },
    {
      "id": "psw-short",
      "title": "Preview switch short",
      "pi_session_name": "psw-short",
      "tmux_session": "psw-b",
      "tmux_window": "1",
      "tmux_pane": "1",
      "tmux_target": "$PB",
      "agent": "pi",
      "model": "opus",
      "branch": "main",
      "cwd": "$RUN",
      "status": "idle",
      "last_prompt": "short prompt",
      "updated_at": "2026-12-18T00:00:00Z",
      "created_at": "2026-12-18T00:00:00Z"
    }
  ]
}
EOF

# --- picker -----------------------------------------------------------------
# The preview column starts after the 60-column list plus the separator.
# Cut the frame from column 62 to the right edge.
"$TMUX_REAL" -f /dev/null -L "$SOCK" new-session -d -s psw-run -x "$W" \
  -y "$H" env XDG_STATE_HOME="$RUN/state" TERM=xterm-256color \
  AGENT_SESH_DEBUG_LOG="$RUN/picker.log" "$BIN" || exit 1
sleep "$SETTLE"

region() {
  "$TMUX_REAL" -f /dev/null -L "$SOCK" capture-pane -p -t psw-run |
    awk -v c=62 '{ line = substr($0, c); print line }'
}

check() {
  label=$1
  want=$2
  avoid=$3
  avoid2=$4
  region > "$RUN/frame-$label.txt"
  if rg -q "$want" "$RUN/frame-$label.txt"; then
    pass "$label holds $want"
  else
    fail "$label holds no $want"
  fi
  for avoid in "$avoid" "$avoid2"; do
    if rg -q "$avoid" "$RUN/frame-$label.txt"; then
      fail "$label still holds $avoid"
    else
      pass "$label holds no $avoid"
    fi
  done
}

check first LONG- HEAD- TAIL-
"$TMUX_REAL" -f /dev/null -L "$SOCK" send-keys -t psw-run Down
sleep "$SETTLE"
check second TAIL- LONG- HEAD-
# The old head lines are 160 columns wide and the new tail 20. A row that
# keeps the old glyphs shows the wide run at the row tail, and rows below the
# new tail hold the old screen.
f=$RUN/frame-second.txt
if rg -q "x{20}" "$f"; then
  fail "second still holds wide old glyphs at the row tail"
else
  pass "second holds no wide old glyphs"
fi
if awk 'NR>19 && /[xy]/ { found = 1 } END { exit !found }' "$f"; then
  fail "second holds old glyphs below the new tail"
else
  pass "second holds nothing below the new tail"
fi

# Switch back once more: the long capture must return and the mixed one go.
"$TMUX_REAL" -f /dev/null -L "$SOCK" send-keys -t psw-run Up
sleep "$SETTLE"
check third LONG- HEAD- TAIL-

"$TMUX_REAL" -f /dev/null -L "$SOCK" send-keys -t psw-run C-c
sleep 1
kill_toy preview-switch.sock

[ "$FAILED" -eq 0 ] || say "tui-preview-switch: $FAILED check(s) failed"
say "frames in $RUN"
exit $([ "$FAILED" -eq 0 ] && echo 0 || echo 1)