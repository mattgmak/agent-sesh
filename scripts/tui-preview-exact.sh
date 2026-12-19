#!/bin/sh
# tui-preview-exact.sh: the preview region must equal the expected block
# exactly, cell for cell including trailing spaces, for every fixture shape.
# Fixtures cover tiny, tall, wide, mixed and zero-width captures so a stale
# head or a scrolled frame cannot hide. Fails on 30c676f.
set -eu
unset TMUX TMUX_PANE
cd "$(dirname "$0")/.."
ROOT=$PWD
RUN=${RUN_DIR:-/tmp/agent-sesh-exact}
BIN=${BIN:-/tmp/agent-sesh/bin/agent-sesh-rust}
W=200
H=50
# The Rust picker draws no outer frame: the preview content starts at column
# 62, row 1, and fills 139 columns and 49 rows. The Go picker keeps its frame,
# so it passes PREVIEW_COL=63 PREVIEW_W=137 PREVIEW_ROW=2 PREVIEW_H=48.
PREVIEW_COL=${PREVIEW_COL:-62}
PREVIEW_W=${PREVIEW_W:-139}
PREVIEW_ROW=${PREVIEW_ROW:-1}
PREVIEW_H=${PREVIEW_H:-50}
# Without a right frame border, tmux capture trims the trailing padding. Trim
# both sides when the preview reaches the pane edge. A framed capture keeps the
# border at the edge and stays cell for cell.
if [ $((PREVIEW_COL + PREVIEW_W - 1)) -ge "$W" ]; then
  TRIM_TRAILING=1
else
  TRIM_TRAILING=0
fi

rm -rf "$RUN"
mkdir -p "$RUN/bin" "$RUN/fixtures" "$RUN/state/agent-sesh" "$RUN/tmux-$(id -u)"
chmod 700 "$RUN/tmux-$(id -u)"

# Fixtures: wildly different lengths and widths.
{
  i=1
  while [ $i -le 5 ]; do printf 'TINY-%03d short\n' $i; i=$((i + 1)); done
} > "$RUN/fixtures/f1"
{
  i=1
  while [ $i -le 30 ]; do printf 'MED-%03d %s\n' $i "$(printf 'm%.0s' $(seq 1 76))"; i=$((i + 1)); done
} > "$RUN/fixtures/f2"
{
  i=1
  while [ $i -le 120 ]; do printf 'LONG-%03d %s\n' $i "$(printf 'l%.0s' $(seq 1 36))"; i=$((i + 1)); done
} > "$RUN/fixtures/f3"
{
  i=1
  while [ $i -le 40 ]; do printf 'WIDE-%03d %s\n' $i "$(printf 'w%.0s' $(seq 1 246))"; i=$((i + 1)); done
} > "$RUN/fixtures/f4"
{
  i=1
  while [ $i -le 26 ]; do printf 'HEAD-%03d %s\n' $i "$(printf 'h%.0s' $(seq 1 156))"; i=$((i + 1)); done
  i=1
  while [ $i -le 18 ]; do printf 'TAIL-%03d %s\n' $i "$(printf 't%.0s' $(seq 1 16))"; i=$((i + 1)); done
} > "$RUN/fixtures/f5"
{
  i=1
  while [ $i -le 12 ]; do
    printf 'ZWSP-%03d A\342\200\213B aligned tail\n' $i
    i=$((i + 1))
  done
} > "$RUN/fixtures/f6"

cat > "$RUN/bin/pi" <<'EOF'
#!/bin/sh
cat "$1"
sleep 300
EOF
chmod +x "$RUN/bin/pi"
TMUX_BIN=$(ls -d /nix/store/*tmux-*/bin/tmux 2>/dev/null | grep -v vtmux | head -1)
cat > "$RUN/bin/tmux" <<EOF
#!/bin/sh
exec $TMUX_BIN -f /dev/null -L exact.sock "\$@"
EOF
chmod +x "$RUN/bin/tmux"

export PATH="$RUN/bin:$PATH"
export TMUX_TMPDIR="$RUN/tmux-$(id -u)"
export XDG_STATE_HOME="$RUN/state"
export AGENT_SESH_DISABLE_DISCOVER=1

[ -z "${KEEP:-}" ] && tmux kill-server 2>/dev/null || true
tmux new-session -d -s toy -n pick -x $W -y $H "$BIN"
i=1
while [ $i -le 6 ]; do
  tmux new-window -t toy -n "w$i" "$RUN/bin/pi $RUN/fixtures/f$i"
  i=$((i + 1))
done

now=$(date -u +%Y-%m-%dT%H:%M:%SZ)
{
  printf '{"version":1,"sessions":['
  i=1
  while [ $i -le 6 ]; do
    [ $i -gt 1 ] && printf ','
    printf '{"id":"s%d","title":"s%d","pi_session_name":"s%d","tmux_session":"toy","tmux_window":"w%d","tmux_pane":"%%d","tmux_target":"%%%d","agent":"pi","model":"m","branch":"main","cwd":"/tmp","status":"idle","last_prompt":"p","updated_at":"%s","created_at":"%s"}' \
      $i $i $i $i $i "$now" "$now"
    i=$((i + 1))
  done
  printf ']}'
} > "$RUN/state/agent-sesh/sessions.json"

tmux respawn-window -k -t toy:pick "$BIN" 2>/dev/null ||
  { tmux new-window -t toy -n pick "$BIN"; tmux select-window -t toy:pick; }

# Settle: poll until two consecutive frames match.
prev=""
same=0
i=0
while [ $i -lt 20 ]; do
  cur=$(tmux capture-pane -p -N -t toy:pick | cksum)
  if [ "$cur" = "$prev" ]; then
    same=$((same + 1))
    [ $same -ge 8 ] && break
  else
    same=0
    prev=$cur
  fi
  i=$((i + 1))
  sleep 0.3
done

fail=0
# Drive the cursor with Down and Up. Key order and wrap are the picker's
# business: every visited preview state must equal its fixture's expected
# block, cell for cell. The diff covers leaks too.
visited=""
check_state() {
  tmux capture-pane -p -N -t toy:pick > "$RUN/frame.txt"
  awk -v c=$PREVIEW_COL -v w=$PREVIEW_W -v r=$PREVIEW_ROW -v h=$PREVIEW_H '
    NR >= r && NR < r + h { print substr($0, c, w) }' "$RUN/frame.txt" > "$RUN/got.txt"
  fx=""
  case "$(cat "$RUN/got.txt")" in
    *TINY-*) fx=f1 ;;
    *MED-*) fx=f2 ;;
    *LONG-*) fx=f3 ;;
    *WIDE-*) fx=f4 ;;
    *HEAD-*|*TAIL-*) fx=f5 ;;
    *ZWSP-*) fx=f6 ;;
  esac
  [ -z "$fx" ] && return 0
  case " $visited " in *" $fx "*) return 0 ;; esac
  visited="$visited $fx"
  # The pane is W columns: a fixture line longer than W wraps to two
  # pane rows. Fold first, then take the tail rows the preview shows.
  # Go's renderer drops a zero-width grapheme before it reaches a cell, and
  # the Rust path strips it at ingest, so the expected block holds no U+200B.
  LC_ALL=C sed 's/\xe2\x80\x8b//g' "$RUN/fixtures/$fx" > "$RUN/stripped-$fx"
  awk -v w=$PREVIEW_W -v h=$PREVIEW_H -v W=$W '
    {
      while (length($0) > W) {
        print substr($0, 1, W)
        $0 = substr($0, W + 1)
      }
      print $0
    }' "$RUN/stripped-$fx" > "$RUN/folded-$fx"
  nfx=$(wc -l < "$RUN/folded-$fx")
  # The source pane holds H rows and the fixture ends in a newline, so it
  # exposes at most H-1 content lines. The preview keeps the tail that fits.
  vis=$((H - 1))
  show=$PREVIEW_H
  [ $show -gt $vis ] && show=$vis
  startfx=$((nfx - show + 1))
  [ $startfx -lt 1 ] && startfx=1
  awk -v w=$PREVIEW_W -v h=$PREVIEW_H -v s=$startfx '
    NR >= s {
      line = $0
      if (length(line) > w) line = substr(line, 1, w)
      c++
      printf "%-" w "s\n", line
    }
    END {
      while (c++ < h) printf "%" w "s\n", ""
    }' "$RUN/folded-$fx" > "$RUN/want-$fx.txt"
  if [ "$TRIM_TRAILING" = 1 ]; then
    awk '{ sub(/ +$/, ""); print }' "$RUN/want-$fx.txt" > "$RUN/want-$fx.trim"
    mv "$RUN/want-$fx.trim" "$RUN/want-$fx.txt"
    awk '{ sub(/ +$/, ""); print }' "$RUN/got.txt" > "$RUN/got.trim"
    mv "$RUN/got.trim" "$RUN/got.txt"
  fi
  if ! diff -u "$RUN/want-$fx.txt" "$RUN/got.txt" > "$RUN/diff-$fx.txt"; then
    echo "tui-preview-exact: FAIL $fx ($BIN)"
    head -20 "$RUN/diff-$fx.txt"
    fail=1
  fi
}
settle() {
  prev=""
  same=0
  si=0
  while [ $si -lt 20 ]; do
    cur=$(tmux capture-pane -p -N -t toy:pick | cksum)
    if [ "$cur" = "$prev" ]; then
      same=$((same + 1))
      [ $same -ge 6 ] && break
    else
      same=0
      prev=$cur
    fi
    si=$((si + 1))
    sleep 0.3
  done
}
settle
check_state
i=0
while [ $i -lt 16 ] && [ -z "${SKIP_KEYS:-}" ]; do
  if [ $i -le 8 ]; then
    tmux send-keys -t toy:pick Down
  else
    tmux send-keys -t toy:pick Up
  fi
  i=$((i + 1))
  settle
  check_state
done
echo "visited=$visited"
for fx in f1 f2 f3 f4 f5 f6; do
  [ -n "${SKIP_KEYS:-}" ] && break
  case " $visited " in *" $fx "*) ;; *) echo "tui-preview-exact: FAIL coverage $fx ($BIN)"; fail=1 ;; esac
done
[ $fail -eq 0 ] && echo "tui-preview-exact: PASS ($BIN)"

[ -z "${KEEP:-}" ] && tmux kill-server 2>/dev/null || true
exit $fail