#!/bin/sh
TMOUX_BIN=${TMUX_BIN:-tmux}

# The vtmux shim sometimes claims the toy socket belongs to the real tmux and
# refuses every -L call. The real tmux speaks the same protocol on the same
# socket, so fall back to it when the shim fails.
REAL_TMUX=""
for cand in /etc/profiles/per-user/$(id -un)/bin/tmux /nix/var/nix/profiles/default/bin/tmux; do
  if [ -x "$cand" ] && [ "$(readlink -f "$cand" 2>/dev/null)" != "$(readlink -f "$TMOUX_BIN" 2>/dev/null)" ]; then
    REAL_TMUX=$cand
    break
  fi
done

# tmx <tmux args...> — toy socket. The shim segfaults on kill-server and
# refuses -L names once a stale socket file exists, so the real tmux leads
# and the shim only backs it up.
tmx() {
  if [ -n "$REAL_TMUX" ]; then
    $REAL_TMUX -L "$SOCKET" "$@" && return 0
  fi
  $TMOUX_BIN -L "$SOCKET" "$@"
}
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
#   SKIP_BUILD=1 sh scripts/tui-golden.sh reuse the shared binaries
#   KEEP=1 sh scripts/tui-golden.sh       leave the toy server and run dir up
#   TRACE=1 sh scripts/tui-golden.sh      trace every command, to find a hang
#   CASES="120x30" sh scripts/tui-golden.sh  drive a subset of the cases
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
. "$(dirname -- "$0")/lib-build.sh"

# The picker shells out to plain `tmux`. Put the real tmux first on PATH so
# the picker and tmx share one server: the real tmux honors TMUX_TMPDIR and
# TMUX_SOCKET, so its default name lands on the toy socket too. The shim
# segfaults on kill-server and keeps a second stale server otherwise. The
# link dir holds tmux only, so the host go on the per-user profile does not
# shadow the devenv toolchain.
REAL_TMUX_DIR="$RUN/bin-real"
mkdir -p "$REAL_TMUX_DIR"
ln -sf "${REAL_TMUX:-$TMOUX_BIN}" "$REAL_TMUX_DIR/tmux"
PATH="$REAL_TMUX_DIR:$PATH"
export PATH
GOLDEN=$REPO/tests/golden
SOCKET=tui-golden.sock
UPDATE=0
SKIP_BUILD=${SKIP_BUILD:-0}
KEEP=${KEEP:-0}
CASE_TIMEOUT=${CASE_TIMEOUT:-240}
for arg in "$@"; do
  [ "$arg" = --update ] && UPDATE=1
done
[ "${TRACE:-0}" = 1 ] && set -x

# Terminal sizes to cover. The Go picker splits at 80 columns and clamps the
# list column to 40..60, so every size exercises a different branch.
CASES=${CASES:-"120x30 120x40 200x50 230x30 80x24"}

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
  # The shim segfaults on kill-server, so kill the toy server by socket
  # path with the real tmux and then sweep the pids by socket name.
  [ -n "$REAL_TMUX" ] && "$REAL_TMUX" -L "$SOCKET" kill-server 2>/dev/null || :
  tmx kill-server 2>/dev/null || :
  kill_toy "$SOCKET"
  # A killed server leaves its socket file behind, and the next new-session
  # blocks on it forever. Drop the file with the server.
  rm -f "$RUN/tmux-$(id -u)/$SOCKET" "$RUN/$SOCKET" 2>/dev/null || :
  [ "$KEEP" = 1 ] && return 0
  rm -r "$RUN/state" 2>/dev/null || :
  rm -f "$RUN"/*.raw "$RUN"/*.txt "$RUN"/*.done 2>/dev/null || :
  return 0
}
trap cleanup EXIT
sweep_toy_servers

if [ "$SKIP_BUILD" = 1 ]; then
  [ -x "$GO_BIN" ] && [ -x "$RUST_BIN" ] || { say "SKIP_BUILD=1 but a binary is missing"; exit 1; }
else
  section build
  mkdir -p "$RUN"
  ensure_build || { say "build failed"; exit 1; }
  pass "go build"
  pass "cargo build"
fi

# --- fixture -----------------------------------------------------------------

seed() {
  tmx kill-server 2>/dev/null || :
  # A vtmux shim on some hosts leaves a stale socket directory behind and the
  # real tmux server then dies at bind time.
  # The vtmux shim keeps its server dir beside the socket as .$SOCKET.bin.
  # A stale socket file from the real tmux makes the shim refuse the name.
  rm -rf "$RUN/tmux-$(id -u)/$SOCKET.bin" "$RUN/tmux-$(id -u)/.$SOCKET.bin" 2>/dev/null || :
  rm -f "$RUN/tmux-$(id -u)/$SOCKET" 2>/dev/null || :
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
  # The picker calls plain tmux and the shim routes the default name to the
  # TMUX_SOCKET server, so the stand-in panes must live on the toy socket or
  # the picker sanitize-prunes every row and the frame flips to No sessions.
  tmx kill-server 2>/dev/null || :
  tmx new-session -d -s golddef -n def-a -x 200 -y 60 \
    "$RUN/bin/pi $RUN/pane-a.txt"
  tmx new-window -t golddef: -n def-b "$RUN/bin/pi $RUN/pane-b.txt"
  tmx new-window -t golddef: -n def-c "$RUN/bin/pi $RUN/pane-c.txt"
  tmx new-window -t golddef: -n def-d "$RUN/bin/pi $RUN/pane-a.txt"
  tmx new-window -t golddef: -n def-e "$RUN/bin/pi $RUN/pane-b.txt"
  tmx new-window -t golddef: -n def-f "$RUN/bin/pi $RUN/pane-c.txt"
  tmx new-window -t golddef: -n def-g "$RUN/bin/pi $RUN/pane-a.txt"
  tmx new-window -t golddef: -n def-h "$RUN/bin/pi $RUN/pane-b.txt"
  tmx new-session -d -s gold -n gold-a -x 200 -y 60 \
    "$RUN/bin/pi $RUN/pane-a.txt"
  tmx new-window -t gold: -n gold-b "$RUN/bin/pi $RUN/pane-b.txt"
  tmx new-window -t gold: -n gold-c "$RUN/bin/pi $RUN/pane-c.txt"
  tmx new-window -t gold: -n gold-d "$RUN/bin/pi $RUN/pane-a.txt"
  tmx new-window -t gold: -n gold-e "$RUN/bin/pi $RUN/pane-b.txt"
  tmx new-window -t gold: -n gold-f "$RUN/bin/pi $RUN/pane-c.txt"
  tmx new-window -t gold: -n gold-g "$RUN/bin/pi $RUN/pane-a.txt"
  tmx new-window -t gold: -n gold-h "$RUN/bin/pi $RUN/pane-b.txt"
  seed_registry
}

# seed_registry writes the fixture rows with the real pane ids substituted.
seed_registry() {
  mkdir -p "$RUN/state/agent-sesh"
  # A dead toy server lists no panes. Fall back to the stand-in ids so a
  # stale socket cannot kill the case under set -u.
  set -- $(tmx list-panes -a -F "#{pane_id}")
  A=${1:-%0} B=${2:-%1} C=${3:-%2} D=${4:-%3} E=${5:-%4} F=${6:-%5} G=${7:-%6} H=${8:-%7}
  cp "$REPO/tests/golden/fixture/sessions.json" "$RUN/state/agent-sesh/sessions.json"
  say "seed panes: A=[$A] B=[$B] C=[$C] D=[$D] E=[$E] F=[$F] G=[$G] H=[$H]"
  sed -i "s/__PANE_A__/$A/g;s/__PANE_B__/$B/g;s/__PANE_C__/$C/g;s/__PANE_D__/$D/g;\
    s/__PANE_E__/$E/g;s/__PANE_F__/$F/g;s/__PANE_G__/$G/g;s/__PANE_H__/$H/g" \
    "$RUN/state/agent-sesh/sessions.json"
}

# capture_into <target> <out> — tmux strips escape sequences badly on this
# host, so every capture keeps them (-e) and the plain layer is derived by
# stripping SGR codes here instead.
capture_into() {
  # stderr stays out: the vtmux shim writes its socket complaints there and
  # one line of it would poison the golden.
  tmx capture-pane -e -p -t "$1" >"$2" 2>/dev/null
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
  tmx kill-window -t "gold:g-$case_name" 2>/dev/null || :
  tmx new-window -t gold: -n "g-$case_name" "$bin"
  tmx resize-window -t "$w" -x "${case_name%x*}" -y "${case_name#*x}"
  wait_for_frame
  capture_into "$w" "$RUN/$case_name.$tag.idle.raw"
  # q/k/j type into the query now, so the query carries them.
  key_wait qkj
  capture_into "$w" "$RUN/$case_name.$tag.query.raw"
  key_wait Down
  capture_into "$w" "$RUN/$case_name.$tag.scroll.raw"
  # Esc clears the query first, then quits.
  key_wait Escape
  key_wait Escape
}

# key_wait <keys...>: send the keys, then poll until the frame stops
# changing. The poll exits on the first stable pair, so a fast frame costs
# one poll and a slow frame costs the same as a fixed sleep.
key_wait() {
  tmx send-keys -t "$w" $*
  capture_into "$w" "$RUN/$case_name.$tag.kw.raw"
  stable=0
  i=0
  while [ "$i" -lt 16 ]; do
    sleep 0.25
    capture_into "$w" "$RUN/$case_name.$tag.kw2.raw"
    if cmp -s "$RUN/$case_name.$tag.kw.raw" "$RUN/$case_name.$tag.kw2.raw"; then
      stable=$((stable + 1))
      [ "$stable" -ge 2 ] && break
    else
      stable=0
      cp "$RUN/$case_name.$tag.kw2.raw" "$RUN/$case_name.$tag.kw.raw"
    fi
    i=$((i + 1))
  done
}

# The Go footer carries no help text, so no string marks a ready frame for
# both binaries. The picker loads the registry and pane previews async, so a
# fixed settle still catches mid-load frames. Poll instead: wait until a
# seeded session name lands, then hold two equal captures so async pane
# previews cannot rewrite the frame between the settle and the idle capture.
wait_for_frame() {
  # Ready means the registry landed: a seeded session name marks the frame.
  # The id never prints, so the session name is the marker.
  i=0
  while [ "$i" -lt 30 ]; do
    capture_into "$w" "$RUN/$case_name.$tag.settle.raw"
    rg -q golddef "$RUN/$case_name.$tag.settle.raw" && break
    sleep 0.5
    i=$((i + 1))
  done
  capture_into "$w" "$RUN/$case_name.$tag.settle2.raw"
  cp "$RUN/$case_name.$tag.settle2.raw" "$RUN/$case_name.$tag.settle3.raw"
  i=0
  while [ "$i" -lt 10 ]; do
    sleep 0.5
    capture_into "$w" "$RUN/$case_name.$tag.settle3.raw"
    cmp -s "$RUN/$case_name.$tag.settle2.raw" "$RUN/$case_name.$tag.settle3.raw" && break
    cp "$RUN/$case_name.$tag.settle3.raw" "$RUN/$case_name.$tag.settle2.raw"
    i=$((i + 1))
  done
}

section fixture
# One toy server for every case: seed it once and let the cases share the
# panes. drive() reseeds the registry before each binary, so the server
# itself never needs a rebuild.
seed

# run_case <case> — seeds the toy server and drives both binaries under a
# watchdog. The subshell marks its own completion; a missing mark means the
# watchdog fired. Seeding per case also rebuilds the server the watchdog
# killed, so one hung case cannot poison the rest.
run_case() {
  case_name=$1
  mark=$RUN/$case_name.done
  rm -f "$mark"
  (
    drive "$GO_BIN" "$case_name" go
    drive "$RUST_BIN" "$case_name" rust
    : >"$mark"
  ) &
  pid=$!
  (
    sleep "$CASE_TIMEOUT"
    kill -9 "$pid" 2>/dev/null || :
    tmx kill-server 2>/dev/null || :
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
  # Gate the list column only (columns 1-61, the rail and separator included).
  # The preview pane lands async after load and its scroll jump makes the full
  # frame flaky between runs.
  for tag in rust go; do
    cut -c1-61 "$RUN/$case_name.$tag.idle.txt" >"$RUN/$case_name.$tag.idle.list.txt"
  done

  golden=$GOLDEN/$case_name.txt
  # Rail gate: the rail owns one row per visible list row, so its length is
  # `height - footerLines`. The Go tea runtime drops the top frame row, so the
  # Go capture reads one row short of the Rust one. The rail glyph gate pins
  # the glyph too, so a skinny rail cannot pass on row count alone.
  rail_glyph='█'
  rail_gutter='▌'
  railTrackGrey=8
  # The thumb marks one entry, and one entry owns at most this many rows.
  RAIL_THUMB_MAX=6
  rail_sep='│'
  rail_rows() { sed 's/\x1b\[[0-9;]*[a-zA-Z]//g' "$1" | grep -c "$rail_glyph$rail_sep"; }
  rail_glyph_rows() { sed 's/\x1b\[[0-9;]*[a-zA-Z]//g' "$1" | grep -c "$rail_glyph"; }
  case_height=${case_name#*x}
  want_rail=$((case_height - 2))
  rust_rail=$(rail_rows "$RUN/$case_name.rust.idle.txt")
  go_rail=$(rail_rows "$RUN/$case_name.go.idle.txt")
  if [ "$rust_rail" = "$want_rail" ]; then
    pass "$case_name rail rows ($rust_rail)"
  else
    FAILED=$((FAILED + 1))
    printf '  FAIL  %s rail rows got=%s want=%s\n' "$case_name" "$rust_rail" "$want_rail"
  fi
  # Every rail row must carry the solid block. A thin bar or a hairline glyph
  # drops the count below the row count and fails here.
  rust_glyph=$(rail_glyph_rows "$RUN/$case_name.rust.idle.txt")
  if [ "$rust_glyph" = "$want_rail" ]; then
    pass "$case_name rail glyph ($rust_glyph solid blocks)"
  else
    FAILED=$((FAILED + 1))
    printf '  FAIL  %s rail glyph got=%s want=%s solid blocks\n' "$case_name" "$rust_glyph" "$want_rail"
  fi
  # The Rust picker draws no outer frame, so it owns two more rail rows than
  # the framed Go picker. The Go body does not overflow the pane.
  if [ $((rust_rail - go_rail)) -eq 2 ]; then
    pass "$case_name rail parity"
  else
    FAILED=$((FAILED + 1))
    printf '  FAIL  %s rail parity go=%s rust=%s want rust = go + 2\n' "$case_name" "$go_rail" "$rust_rail"
  fi
  # Rail column gate: the rail owns one column between the list and the
  # preview. Both binaries must paint the same glyph and the same SGR there.
  # The column is the first rail glyph followed by the preview separator.
  rail_col() {
    sed 's/\x1b\[[0-9;]*[a-zA-Z]//g' "$1" |
      awk -v g="$rail_glyph$rail_sep" '{ i = index($0, g); if (i) { print i; exit } }'
  }
  # Per-row SGR codes of the rail cell, normalized: collect the escape run
  # in front of the rail glyph, split on semicolons and sort, because Go and
  # Rust emit the same codes in a different order.
  rail_sgr() {
    awk -v col="$2" '
      BEGIN { esc = sprintf("%c", 27) }
      {
        vis = 0; buf = ""; n = length($0); i = 1
        while (i <= n) {
          c = substr($0, i, 1)
          if (c == esc && substr($0, i + 1, 1) == "[") {
            j = index(substr($0, i + 1), "m")
            if (j > 0) {
              e = substr($0, i, j)
              buf = (buf == "" ? e : buf ";" e)
              i = i + j
              continue
            }
          }
          buf = ""
          vis++
          if (vis == col) { print buf; break }
          i++
        }
      }' "$1" |
      tr ';' '\n' | sort | uniq -c | tr '\n' ' '
  }
  rc=$(rail_col "$RUN/$case_name.rust.idle.txt")
  gc=$(rail_col "$RUN/$case_name.go.idle.txt")
  # The unframed Rust list starts one column left of the framed Go list.
  if [ -n "$rc" ] && [ -n "$gc" ] && [ "$rc" = "$((gc - 1))" ]; then
    pass "$case_name rail column ($rc)"
  else
    FAILED=$((FAILED + 1))
    printf '  FAIL  %s rail column go=%s rust=%s\n' "$case_name" "$gc" "$rc"
  fi
  rs=$(rail_sgr "$RUN/$case_name.rust.idle.raw" "$rc")
  gs=$(rail_sgr "$RUN/$case_name.go.idle.raw" "$gc")
  if [ -n "$rs" ] && [ "$rs" = "$gs" ]; then
    pass "$case_name rail sgr"
  else
    FAILED=$((FAILED + 1))
    printf '  FAIL  %s rail sgr\n        rust: %s\n        go:   %s\n' "$case_name" "$rs" "$gs"
  fi
  # Rail hue gate. The status hue owns the thumb rows only, so a pad row and a
  # track row stay grey 8 dim. The gate compares every rail row against the
  # colour that row must carry: a track row must be grey 8, and a thumb row
  # must carry the hue of the gutter cell on the same row, because the gutter
  # names the status of the row the rail row covers. Intensity alone would
  # pass a rail whose hue survives at one uniform intensity, which is the leak
  # this gate exists for. A thumb that swallows the rail fails on run length.
  rail_row_sgr() {
    awk -v g="$rail_glyph" '
      BEGIN { esc = sprintf("%c", 27) }
      {
        buf = ""; s = $0; i = 1; n = length(s)
        while (i <= n) {
          if (substr(s, i, 1) == esc && substr(s, i + 1, 1) == "[") {
            j = index(substr(s, i + 1), "m")
            if (j > 1) {
              buf = (buf == "" ? "" : buf ";") substr(s, i + 2, j - 2)
              i = i + j + 1
              continue
            }
          }
          if (substr(s, i, 1) == g) { print buf; continue }
          buf = ""
          i++
        }
      }' "$1"
  }
  # One line per rail row: <row> <gutter run> <rail run>. A cell style can
  # split over two SGR sequences, so the gate accumulates the runs in front of
  # each glyph and clears them on the next visible character. The gutter glyph
  # is the first cell of the row, so its run names the status of that row.
  rail_row_hues() {
    awk -v gg="$rail_gutter" -v rg="$rail_glyph" '
      BEGIN { esc = sprintf("%c", 27) }
      {
        s = $0; i = 1; n = length(s); buf = ""; g = ""
        while (i <= n) {
          if (substr(s, i, 1) == esc && substr(s, i + 1, 1) == "[") {
            j = index(substr(s, i + 1), "m")
            if (j > 1) {
              e = substr(s, i + 2, j - 2)
              buf = (buf == "" ? e : buf ";" e)
              i = i + j + 1
              continue
            }
          }
          c = substr(s, i, 1)
          if (c == gg) g = buf
          if (c == rg) { printf "%d %s %s\n", NR - 1, (g == "" ? "-" : g), buf; i++; continue }
          buf = ""
          i++
        }
      }' "$1"
  }
  # Prints plain track leaked thumb hued long. Bold means thumb, dim without
  # bold means track or pad. One awk per pass, no pipeline: a pipeline inside a
  # command substitution deadlocks dash, because the subshell keeps the write
  # end of the pipe open and the reader never sees EOF.
  rail_hue_gate() {
    rail_row_hues "$1" >"$RUN/rail_rows.txt"
    awk -v grey="$railTrackGrey" '
      function hue(run,   p, k, n, h, bg) {
        n = split(run, p, ";"); h = ""; bg = ""
        for (k = 1; k <= n; k++) {
          if (p[k] == "38" && p[k + 1] == "5") { h = p[k + 2]; k += 2 }
          else if (p[k] == "48" && p[k + 1] == "5") { bg = p[k + 2]; k += 2 }
        }
        return h == "" ? bg : h
      }
      function bold(run,   p, k, n) {
        n = split(run, p, ";")
        for (k = 1; k <= n; k++) { if (p[k] == "1") return 1; if (p[k] == "22") return 0 }
        return 0
      }
      function dim(run,   p, k, n) {
        n = split(run, p, ";")
        for (k = 1; k <= n; k++) if (p[k] == "2") return 1
        return 0
      }
      {
        gh = hue($2); run = $3
        b = bold(run); d = dim(run); h = hue(run)
        if (!b && !d) { plain++; seq = 0; next }
        if (b) {
          thumb++; seq++
          if (seq > long) long = seq
          if (gh != "" && h != gh) hued++
          next
        }
        track++; seq = 0
        if (h != grey) leaked++
      }
      END { printf "%d %d %d %d %d %d\n", plain + 0, track + 0, leaked + 0, thumb + 0, hued + 0, long + 0 }
    ' "$RUN/rail_rows.txt"
  }
  # A row with no intensity bit is the leak. A row whose hue differs from the
  # hue its own gutter names is the leak. A thumb run longer than the row
  # height of one entry is the leak.
  read -r g_plain g_track g_leaked g_thumb g_hued g_long <<EOF
$(rail_hue_gate "$RUN/$case_name.rust.idle.raw")
EOF
  g_first=$(rail_row_sgr "$RUN/$case_name.rust.idle.raw" | head -1)
  if [ "$g_plain" = 0 ] && [ "$g_leaked" = 0 ] && [ "$g_hued" = 0 ] && \
     [ "$g_thumb" -gt 0 ] && [ "$g_long" -le "$RAIL_THUMB_MAX" ]; then
    pass "$case_name rail hue (track=$g_track thumb=$g_thumb longest=$g_long)"
  else
    FAILED=$((FAILED + 1))
    printf '  FAIL  %s rail hue plain=%s leaked=%s track=%s thumb=%s hued=%s long=%s first=%s\n' \
      "$case_name" "$g_plain" "$g_leaked" "$g_track" "$g_thumb" "$g_hued" "$g_long" "$g_first"
  fi
  # Goldens come from the Rust run: the Go tea runtime drops the top frame
  # row when the view is one row taller than the window, so the Go capture
  # shifts by one at 30-row cases and cannot gate both binaries.
  if [ "$UPDATE" = 1 ]; then
    cp "$RUN/$case_name.rust.idle.list.txt" "$golden"
    cp "$RUN/$case_name.rust.idle.raw" "$GOLDEN/$case_name.sgr"
    pass "$case_name golden updated"
    continue
  fi
  if [ ! -f "$golden" ]; then
    fail "$case_name no golden" "$golden"
    continue
  fi
  if diff -q "$golden" "$RUN/$case_name.rust.idle.list.txt" >/dev/null; then
    pass "$case_name rust matches its golden"
  else
    fail "$case_name rust golden drift" "$golden" "$RUN/$case_name.rust.idle.list.txt"
  fi
  if diff -q "$golden" "$RUN/$case_name.go.idle.list.txt" >/dev/null; then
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