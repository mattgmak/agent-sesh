#!/bin/sh
# tui-shot.sh — render the agent-sesh picker headless and write a PNG.
#
# Xvfb gives a screen, kitty gives real fontconfig metrics, nerd-font
# glyphs and truecolor, and `kitten @ screenshot` grabs the OS window at
# native resolution. The picker runs as a direct kitty child: an outer tmux
# in the path re-renders the frame through its own terminfo and corrupts it.
#
# Usage:
#   sh scripts/tui-shot.sh WIDTH HEIGHT OUT.png [--keys K1 K2 ...]
#        [--query TEXT] [--compare] [--bin BIN] [--font FAMILY]
#        [--font-size N] [--settle N]
#
# WIDTH and HEIGHT are cells. The Xvfb screen and the kitty window take the
# pixel size of that grid, so the PNG shows the whole frame and not a crop.
# The font shrinks when the grid outgrows the capture budget.
#
# Env knobs: SKIP_BUILD, KEEP, OUT, BIN, FONT, FONT_SIZE, SETTLE,
# TIMEOUT, WARMUP, TRACE, TUI_SHOT_RUN, MAX_W, MAX_H.
set -u

WIDTH=${1:-200}
HEIGHT=${2:-50}
OUT=${3:-${OUT:-/tmp/agent-sesh/tui-shot/shot.png}}
shift 3 2>/dev/null || shift $#

KEYS=""
QUERY=""
COMPARE=0
BIN=""
FONT=${FONT:-"IosevkaTerm NFM"}
FONT_SIZE=${FONT_SIZE:-16}
SETTLE=${SETTLE:-6}
TIMEOUT=${TIMEOUT:-240}
WARMUP=${WARMUP:-20}
TRACE=${TRACE:-0}

while [ $# -gt 0 ]; do
  case $1 in
    --keys) shift; KEYS=$* ;;
    --query) shift; QUERY=$1 ;;
    --compare) COMPARE=1 ;;
    --bin) shift; BIN=$1 ;;
    --font) shift; FONT=$1 ;;
    --font-size) shift; FONT_SIZE=$1 ;;
    --settle) shift; SETTLE=$1 ;;
    *) echo "tui-shot: unknown arg $1" >&2; exit 2 ;;
  esac
  shift
done

REPO=$(cd "$(dirname -- "$0")/.." && pwd)

# Cell metrics in px: Iosevka advance is 0.5em and the line box ~1.2em.
# Shrink the font until the whole grid fits the capture budget.
MAX_W=${MAX_W:-2560}
MAX_H=${MAX_H:-1440}
cell_w() {
  echo $((FONT_SIZE * 50 / 100))
}
cell_h() {
  echo $((FONT_SIZE * 120 / 100))
}
while [ "$WIDTH" -gt 1 ] &&
  { [ $((WIDTH * $(cell_w))) -gt "$MAX_W" ] ||
    [ $((HEIGHT * $(cell_h))) -gt "$MAX_H" ]; }; do
  FONT_SIZE=$((FONT_SIZE - 1))
done
[ "$FONT_SIZE" -ge 8 ] || FONT_SIZE=8
CELL_W=$(cell_w)
CELL_H=$(cell_h)
PIX_W=$((WIDTH * CELL_W))
PIX_H=$((HEIGHT * CELL_H))

RUN=${TUI_SHOT_RUN:-/tmp/agent-sesh/tui-shot}
GO_BIN=$RUN/agent-sesh-go
RUST_BIN=$RUN/agent-sesh-rust
SOCK_TOY=shot-toy.sock
SOCK_OUT=shot-outer.sock
mkdir -p "$RUN" "$RUN/bin"

# Tool discovery: PATH first, then the nix store. vtmux-as-tmux on PATH
# ignores -L and pins the default server, so prefer a store tmux that is
# not vtmux for the toy and outer servers.
find_store() {
  for p in /nix/store/*"$1"*/bin/"$2"; do
    [ -x "$p" ] && echo "$p" && return 0
  done
  return 1
}

XVFB=$(command -v Xvfb 2>/dev/null) || XVFB=$(find_store xvfb Xvfb) ||
  XVFB=$(find_store xorg-server Xvfb)
KITTY=$(command -v kitty 2>/dev/null) || KITTY=$(find_store kitty kitty)
MAGICK=$(command -v magick 2>/dev/null) || MAGICK=magick
TMUX_REAL=$(command -v tmux 2>/dev/null) || :
for p in /nix/store/*tmux-*/bin/tmux; do
  case $p in *vtmux*) ;; *) [ -x "$p" ] && TMUX_REAL=$p && break ;; esac
done
[ -n "$TMUX_REAL" ] || TMUX_REAL=$(command -v tmux 2>/dev/null)
[ -n "$XVFB" ] || { echo "tui-shot: no Xvfb" >&2; exit 1; }
[ -n "$KITTY" ] || { echo "tui-shot: no kitty" >&2; exit 1; }

# Stand-in pi binary so the toy tmux panes look like agent panes and the
# preview has real text: cat the fixture file, then sleep. The golden
# harness uses the same shape and its rows survive sanitize.
printf '#!/bin/sh\ncat "$1"\nexec sleep 3600\n' > "$RUN/bin/pi"
chmod +x "$RUN/bin/pi"
# tmux shim: the picker calls plain tmux, so force -f /dev/null and the toy
# socket here. tmux 3.7b ignores TMUX_SOCKET, so the shim must carry -L. Put
# the shim dir on PATH, or the picker reaches a store tmux that pins another
# server and the sanitize pass prunes the whole registry.
export PATH="$RUN/bin:$PATH"
cat > "$RUN/bin/tmux" <<EOF
#!/bin/sh
exec ${TMUX_REAL:-tmux} -f /dev/null -L "$SOCK_TOY" "\$@"
EOF
chmod +x "$RUN/bin/tmux"

build() {
  [ "${SKIP_BUILD:-0}" = 1 ] && [ -x "$GO_BIN" ] && [ -x "$RUST_BIN" ] && return 0
  cd "$REPO" || exit 1
  CGO_ENABLED=0 go build -o "$GO_BIN" ./cmd/agent-sesh || exit 1
  if [ "${SKIP_BUILD:-0}" != 1 ]; then
    cc=$(command -v cc 2>/dev/null) ||
      cc=$(ls -d /nix/store/*gcc-wrapper*/bin/cc 2>/dev/null | head -1) || :
    triple=$(rustc -vV 2>/dev/null | sed -n 's/^host: //p')
    if [ -n "$cc" ] && [ -n "$triple" ]; then
      export CC="$cc"
      export "CARGO_TARGET_$(printf '%s' "$triple" | tr 'a-z-' 'A-Z_')_LINKER=$cc"
    fi
    (cd rust/app && cargo build --release 2>/dev/null) || exit 1
    cp "$REPO/rust/app/target/release/agent-sesh" "$RUST_BIN" 2>/dev/null ||
      RUST_BIN=
  fi
  [ -x "$RUST_BIN" ] || RUST_BIN=
}

seed() {
  "$TMUX_REAL" -f /dev/null -L "$SOCK_TOY" kill-server 2>/dev/null || :
  rm -f "$RUN/tmux-1000/$SOCK_TOY"
  export TMUX_TMPDIR="$RUN"
  mkdir -p "$RUN/state/agent-sesh"
  printf 'agent-sesh golden fixture pane A\n' > "$RUN/pane-a.txt"
  printf 'agent-sesh golden fixture pane B\n' > "$RUN/pane-b.txt"
  printf 'agent-sesh golden fixture pane C\n' > "$RUN/pane-c.txt"
  sed -e "s/__PANE_A__/%0/g" -e "s/__PANE_B__/%1/g" -e "s/__PANE_C__/%2/g" \
    -e "s/__PANE_D__/%3/g" -e "s/__PANE_E__/%4/g" -e "s/__PANE_F__/%5/g" \
    -e "s/__PANE_G__/%6/g" -e "s/__PANE_H__/%7/g" \
    "$REPO/tests/golden/fixture/sessions.json" > "$RUN/state/agent-sesh/sessions.json"
  "$TMUX_REAL" -f /dev/null -L "$SOCK_TOY" new-session -d -s shot -x "$WIDTH" \
    -y "$HEIGHT" "$RUN/bin/pi" "$RUN/pane-a.txt" || :
  "$TMUX_REAL" -f /dev/null -L "$SOCK_TOY" new-session -d -s shot-b -x "$WIDTH" \
    -y "$HEIGHT" "$RUN/bin/pi" "$RUN/pane-b.txt" || :
  "$TMUX_REAL" -f /dev/null -L "$SOCK_TOY" new-session -d -s shot-c -x "$WIDTH" \
    -y "$HEIGHT" "$RUN/bin/pi" "$RUN/pane-c.txt" || :
  "$TMUX_REAL" -f /dev/null -L "$SOCK_TOY" new-session -d -s shot-d -x "$WIDTH" \
    -y "$HEIGHT" "$RUN/bin/pi" "$RUN/pane-a.txt" || :
  "$TMUX_REAL" -f /dev/null -L "$SOCK_TOY" new-session -d -s shot-e -x "$WIDTH" \
    -y "$HEIGHT" "$RUN/bin/pi" "$RUN/pane-b.txt" || :
  "$TMUX_REAL" -f /dev/null -L "$SOCK_TOY" new-session -d -s shot-f -x "$WIDTH" \
    -y "$HEIGHT" "$RUN/bin/pi" "$RUN/pane-c.txt" || :
  "$TMUX_REAL" -f /dev/null -L "$SOCK_TOY" new-session -d -s shot-g -x "$WIDTH" \
    -y "$HEIGHT" "$RUN/bin/pi" "$RUN/pane-a.txt" || :
  "$TMUX_REAL" -f /dev/null -L "$SOCK_TOY" new-session -d -s shot-h -x "$WIDTH" \
    -y "$HEIGHT" "$RUN/bin/pi" "$RUN/pane-b.txt" || :
}

cleanup() {
  [ "${KEEP:-0}" = 1 ] && return 0
  [ -n "${KITTY_PID:-}" ] && kill "$KITTY_PID" 2>/dev/null || :
  "$TMUX_REAL" -f /dev/null -L "$SOCK_TOY" kill-server 2>/dev/null || :
  "$TMUX_REAL" -f /dev/null -L "$SOCK_OUT" kill-server 2>/dev/null || :
  [ -n "${XVFB_PID:-}" ] && kill "$XVFB_PID" 2>/dev/null || :
}
trap 'cleanup; exit 143' TERM
trap cleanup EXIT

# capture <binary> <out.png> — boots Xvfb + kitty, drives the picker through
# the kitty remote-control socket, screenshots the OS window. An outer tmux
# sits in the path and re-renders the picker through its own terminfo, so the
# picker runs as a direct kitty child.
capture() {
  bin=$1
  out=$2
  # Some Xvfb instances serve a broken GL context and kitty paints black
  # forever. Each attempt gets a fresh display and a fresh Xvfb, and the
  # blank-capture check below moves to the next display when one is cursed.
  attempt=1
  while [ $attempt -le 3 ]; do
  d=$((96 + attempt))
  while [ -e "/tmp/.X$d-lock" ]; do d=$((d + 1)); done
  "$XVFB" ":$d" -screen 0 "${PIX_W}x${PIX_H}x24" -nolisten tcp \
    >/dev/null 2>&1 &
  XVFB_PID=$!
  i=0
  while [ ! -S "/tmp/.X11-unix/X$d" ] && [ $i -lt 50 ]; do
    sleep 0.2
    i=$((i + 1))
  done
  # kitty grabs its GL context at launch. A Xvfb that just started serves a
  # broken context and the window stays black forever, so give it warmup.
  sleep "${WARMUP:-20}"
  rm -f "$RUN"/kitty*.sock
  DISPLAY=":$d" TMUX_SOCKET="$SOCK_TOY" TMUX_TMPDIR="$RUN" \
    XDG_STATE_HOME="$RUN/state" TERM=xterm-256color COLORTERM=truecolor \
    AGENT_SESH_DEBUG_LOG="$RUN/picker.log" \
    AGENT_SESH_DEBUG_FILE="$RUN/picker-frame.txt" \
    "$KITTY" --config NONE \
    -o allow_remote_control=socket-only \
    -o listen_on="unix:$RUN/kitty-{kitty_pid}.sock" \
    -o font_family="$FONT" -o font_size="$FONT_SIZE" \
    -o remember_window_size=no -o initial_window_width="$PIX_W" \
    -o initial_window_height="$PIX_H" \
    --title agent-sesh-shot "$bin" >/dev/null 2>&1 &
  KITTY_PID=$!
  KITTEN=$(dirname "$KITTY")/kitten
  RC="@ --to unix:$RUN/kitty-$KITTY_PID.sock"
  sleep "$SETTLE"
  # kitty applies the initial window size after launch. One keystroke forces
  # a redraw at the final size, so the capture never catches a half frame.
  "$KITTEN" $RC send-key down
  sleep 2
  [ -n "$QUERY" ] &&
    "$KITTEN" $RC send-text --stdin <<EOF && sleep 1
$QUERY
EOF
  for k in $KEYS; do
    case $k in
      Down) esc='\033[B' ;;
      Up) esc='\033[A' ;;
      Enter) esc='\r' ;;
      Tab) esc='\t' ;;
      Escape) esc='\033' ;;
      Backspace) esc='\177' ;;
      C-c) esc='\003' ;;
      C-d) esc='\004' ;;
      *) esc=$(printf '%s' "$k") ;;
    esac
    "$KITTEN" $RC send-text --stdin <<EOF
$(printf "$esc")
EOF
    sleep 0.5
  done
  sleep 1
  # kitten screenshots the OS window at native resolution. A black frame
  # shows up as one unique color. Retry while the capture is blank so a slow
  # first paint does not poison the shot.
  i=0
  while [ $i -lt 4 ]; do
    "$KITTEN" $RC screenshot "$out" || return 1
    [ "$($MAGICK identify -format '%k' "$out" 2>/dev/null)" -gt 2 ] && break
    i=$((i + 1))
    sleep 2
  done
  [ "$($MAGICK identify -format '%k' "$out" 2>/dev/null)" -gt 2 ] || {
    [ -n "${KITTY_PID:-}" ] && kill "$KITTY_PID" 2>/dev/null || :
    kill "$XVFB_PID" 2>/dev/null || :
    XVFB_PID=
    attempt=$((attempt + 1))
    continue
  }
  [ "${KEEP:-0}" = 1 ] && return 0
  [ -n "${KITTY_PID:-}" ] && kill "$KITTY_PID" 2>/dev/null || :
  kill "$XVFB_PID" 2>/dev/null || :
  wait "$XVFB_PID" 2>/dev/null || :
  XVFB_PID=
  return 0
  done
  return 0
}

seed
mkdir -p "$(dirname -- "$OUT")"

( sleep "$TIMEOUT"; kill -TERM $$ ) &
WD=$!

if [ "$COMPARE" = 1 ]; then
  build
  [ -n "$BIN" ] && GO_BIN=$BIN
  capture "$GO_BIN" "$RUN/cmp-go.png"
  capture "$RUST_BIN" "$RUN/cmp-rust.png"
  kill "$WD" 2>/dev/null || :
  gs=$(wc -c < "$RUN/cmp-go.png")
  rs=$(wc -c < "$RUN/cmp-rust.png")
  echo "go=$gs rust=$rs"
  [ "$gs" = "$rs" ] && echo "byte-size: match" || echo "byte-size: differ"
  if command -v magick >/dev/null 2>&1; then
    # Unique colour counts expose truecolor loss: a grayscale frame keeps a
    # high count from font antialiasing but reports the Gray color space.
    for side in go rust; do
      png="$RUN/cmp-$side.png"
      [ -f "$png" ] || continue
      colors=$($MAGICK identify -format '%k' "$png" 2>/dev/null)
      space=$($MAGICK identify -format '%[colorspace]' "$png" 2>/dev/null)
      echo "$side: colors=$colors colorspace=$space"
    done
    ae=$($MAGICK compare -metric AE "$RUN/cmp-go.png" "$RUN/cmp-rust.png" \
      null: 2>&1) || :
    echo "pixel-diff AE=$ae"
  fi
  cp "$RUN/cmp-go.png" "$OUT"
  exit 0
fi

build
[ -n "$BIN" ] && GO_BIN=$BIN
capture "$GO_BIN" "$OUT"
kill "$WD" 2>/dev/null || :
echo "wrote $OUT ($(identify "$OUT" 2>/dev/null | awk '{print $3}'))"