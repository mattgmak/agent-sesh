#!/bin/sh
# scripts/tui-perf.sh — interactive latency of the picker TUI, Go vs Rust.
#
# The core bench times pure logic. This script times what a user feels: the
# wait between a keystroke and the frame that answers it. Both binaries run in
# one private tmux socket over the 200-row bench registry, and each writes an
# event log through AGENT_SESH_PERF. The picker timestamps every key, every
# frame and every preview capture, so the latency comes from the app and not
# from tmux send-keys timing.
#
# Phases, in order, each tagged in the event log:
#   nav     40 Down keys, 120 ms apart. Keystroke to first repaint.
#   query   type a filter query. Keystroke to the filtered frame.
#   idle    2 s of no input. Frame rate and the preview refresh cadence.
#
# Usage: sh scripts/tui-perf.sh
# Env:   SKIP_BUILD=1 reuse $RUN binaries, KEEP=1 leave the toy server up,
#        NAV (default 40), QUERY (default "refactor").
set -u

REPO=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
RUN=${TUI_PERF_RUN:-${TMPDIR:-/tmp}/agent-sesh/tui-perf}
NAV=${NAV:-40}
QUERY=${QUERY:-refactor}
SKIP_BUILD=${SKIP_BUILD:-0}
KEEP=${KEEP:-0}
W=200
H=50
GAP_MS=120

export TMUX_TMPDIR=$RUN
export XDG_STATE_HOME=$RUN/state
export AGENT_SESH_NOW=${AGENT_SESH_NOW:-2026-12-15T12:00:00Z}
unset TMUX TMUX_PANE

SOCKET=$RUN/perf.sock
# The vtmux shim rejects -e and -x on new-window, so lead with a real tmux.
TMUX_BIN=tmux
for cand in /etc/profiles/per-user/$(id -un)/bin/tmux /nix/var/nix/profiles/default/bin/tmux; do
  [ -x "$cand" ] && TMUX_BIN=$cand && break
done
tmx() { TMUX_TMPDIR=$RUN "$TMUX_BIN" -S "$SOCKET" "$@"; }

say() { printf '%s\n' "$*"; }
section() { printf '\n== %s\n' "$1"; }

cleanup() {
  "$TMUX_BIN" -S "$SOCKET" kill-server 2>/dev/null || :
  # A killed server leaves its socket file behind, and the next new-session
  # blocks on it forever. Drop the file with the server.
  rm -f "$RUN/$(basename "$SOCKET")" "$RUN/tmux-$(id -u)/$(basename "$SOCKET")" 2>/dev/null || :
  [ "$KEEP" = 1 ] && return 0
  return 0
}

build() {
  mkdir -p "$RUN"
  (cd "$REPO" && CGO_ENABLED=0 go build -o "$RUN/agent-sesh-go" ./cmd/agent-sesh) || exit 1
  say "  ok    go build"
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
  (cd "$REPO/rust/app" && cargo build --release --offline) || exit 1
  cp "$REPO/rust/app/target/release/agent-sesh" "$RUN/agent-sesh-rust" || exit 1
  say "  ok    cargo build"
}

# seed — one toy server and the 200-row registry. Every row points at one real
# pane, so the preview capture resolves instead of erroring on a dead target.
seed() {
  "$TMUX_BIN" -S "$SOCKET" kill-server 2>/dev/null || :
  rm -f "$RUN/$(basename "$SOCKET")" "$RUN/tmux-$(id -u)/$(basename "$SOCKET")" 2>/dev/null || :
  rm -f "$RUN"/perf-*.log
  EPOCH0=$(( $(date +%s%N) / 1000 ))
  mkdir -p "$RUN/state/agent-sesh" "$RUN/bin"
  cp "$REPO/tests/golden/fixture/pane-a.txt" "$RUN/pane-a.txt"
  cp "$REPO/tests/golden/fixture/pane-b.txt" "$RUN/pane-b.txt"
  cp "$REPO/tests/golden/fixture/pane-c.txt" "$RUN/pane-c.txt"
  cat >"$RUN/bin/pi" <<'PI'
#!/bin/sh
cat "$1"
sleep 3600
PI
  chmod +x "$RUN/bin/pi"
  tmx new-session -d -s gold -n gold-a -x "$W" -y "$H" "$RUN/bin/pi $RUN/pane-a.txt"
  tmx new-window -t gold: -n gold-b "$RUN/bin/pi $RUN/pane-b.txt"
  tmx new-window -t gold: -n gold-c "$RUN/bin/pi $RUN/pane-c.txt"
  pane=$(tmx list-panes -a -F '#{pane_id}' | head -1)
  sed "s/\"tmux_target\": \"[^\"]*\"/\"tmux_target\": \"$pane\"/g" \
    "$REPO/tests/bench/sessions.json" >"$RUN/state/agent-sesh/sessions.json"
  say "  seed  $(rg -c '"id"' "$RUN/state/agent-sesh/sessions.json") sessions, pane $pane"
}

# mark <tag> <phase> — write a phase boundary into the perf log. Both apps
# timestamp with epoch microseconds, so the marker shares their clock.
mark() {
  printf "%s\tphase\t%s\n" "$(( $(date +%s%N) / 1000 ))" "$2" \
    >>"$RUN/perf-$1.log"
}

# drive <bin> <tag> — run one binary through the three phases.
drive() {
  bin=$1
  tag=$2
  log=$RUN/perf-$tag.log
  tmx new-window -t gold: -n "$tag" \
    -e AGENT_SESH_PERF="$log" "$bin" 2>&1 | sed "s/^/  $tag /"
  win=$tag
  # Let the registry load and the first captures land before any key.
  i=0
  while [ "$i" -lt 20 ]; do
    tmx send-keys -t "gold:$win" ""
    i=$((i + 1))
    sleep 0.1
  done
  mark "$tag" nav
  i=0
  while [ "$i" -lt "$NAV" ]; do
    tmx send-keys -t "gold:$win" Down
    sleep 0.12
    i=$((i + 1))
  done
  mark "$tag" query
  i=0
  while [ "$i" -lt ${#QUERY} ]; do
    tmx send-keys -t "gold:$win" "$(printf '%s' "$QUERY" | cut -c$((i + 1)))"
    sleep 0.12
    i=$((i + 1))
  done
  mark "$tag" idle
  i=0
  while [ "$i" -lt 20 ]; do
    sleep 0.1
    i=$((i + 1))
  done

  tmx send-keys -t "gold:$win" C-c
  sleep 0.5
}

# report <tag> — bucket one event log by the phase markers the driver wrote.
#
# The first keys land while the registry loads and the first captures run, so
# the warm phase is dropped. Each phase reports the wait from a keystroke to
# the first frame after it, the frame cost, the frame rate, the capture cost
# and the full-screen wipe count.
report() {
  tag=$1
  log=$RUN/perf-$tag.log
  [ -s "$log" ] || { say "  FAIL  $tag wrote no perf log"; return 1; }
  awk -v tag="$tag" '
    BEGIN { phase = "pre"; base = -1 }
    {
      if (base < 0) base = $1 + 0
      t = $1 + 0 - base
      ev = $2
      if (ev == "phase") { phase = $3; pt0[phase] = t; pt1[phase] = t; next }
      if (ev == "start") { next }
      if (ev == "key") {
        nkey[phase]++
        if (phase == "warm") next
        last_key = t
        next
      }
      if (ev == "view_start" || ev == "draw_start") { pending = t; next }
      if (ev == "view_end" || ev == "draw_end") {
        nframe[phase]++
        span[phase] += t - pending
        if (t - pending > fmax[phase]) fmax[phase] = t - pending
        pending = 0
        # The frame that answers the key is the first one after it.
        if (last_key >= 0 && t >= last_key) {
          lat = t - last_key
          nlat[phase]++
          sum[phase] += lat
          if (lat > wmax[phase]) wmax[phase] = lat
          last_key = -1
        }
        next
      }
      if (ev == "preview_start") { pstart = t; next }
      if (ev == "preview_end") {
        if (pstart) { psum[phase] += t - pstart; npend[phase]++ }
        pstart = 0
        next
      }
      if (ev == "clear") { nclear[phase]++; next }
      pt1[phase] = t
    }
    END {
      split("nav query idle", order, " ")
      for (i = 1; i <= 3; i++) {
        p = order[i]
        printf "%-6s %-6s key=%-4d frame=%-4d fps=%-6.1f frame_ms=%-6.2f frame_max_ms=%-6.2f repaint_ms=%-7.2f repaint_max_ms=%-7.2f capture_ms=%-7.2f n=%-3d clear=%d\n", \
          tag, p, nkey[p], nframe[p], \
          (nframe[p] && pt1[p] > pt0[p] ? nframe[p] / ((pt1[p] - pt0[p]) / 1e6) : 0), \
          (nframe[p] ? span[p] / nframe[p] / 1000 : 0), fmax[p] / 1000, \
          (nlat[p] ? sum[p] / nlat[p] / 1000 : 0), wmax[p] / 1000, \
          (npend[p] ? psum[p] / npend[p] / 1000 : 0), npend[p], nclear[p]
      }
    }' "$log"
}

[ "$SKIP_BUILD" = 1 ] || build
seed
section drive
drive "$RUN/agent-sesh-go" go
drive "$RUN/agent-sesh-rust" rust

section report
printf "%-5s %-6s %5s %6s %7s %9s %9s %11s %13s %11s %6s %6s\n" \
  tag phase key frame fps frame_ms frame_max repaint_ms repaint_max capture_ms cap_n clear
report go
report rust

say ""
say "  repaint_ms  mean keystroke to first frame that answers it"
say "  capture_ms  mean capture duration on the worker thread"
say "  clear       full-screen wipes in the phase"
say "  logs: $RUN/perf-go.log  $RUN/perf-rust.log"
cleanup
exit 0
