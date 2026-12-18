# Shared build helpers for the tui scripts. One binary pair lives in BIN_DIR
# and every script reuses it, so a check run builds each binary once. A
# source file newer than the binary triggers the rebuild.
#
# Callers set REPO and source this file. SKIP_BUILD=1 skips ensure_build.
BIN_DIR=${AGENT_SESH_BIN_DIR:-${TMPDIR:-/tmp}/agent-sesh/bin}
mkdir -p "$BIN_DIR" 2>/dev/null || BIN_DIR=/tmp/agent-sesh/bin
mkdir -p "$BIN_DIR"
GO_BIN=$BIN_DIR/agent-sesh-go
RUST_BIN=$BIN_DIR/agent-sesh-rust

# bin_stale <bin> <paths...>: true when the binary is missing or a path is newer.
bin_stale() {
  b=$1
  shift
  [ -x "$b" ] || return 0
  for p in "$@"; do
    [ -n "$(find "$p" -not -path '*/target/*' -newer "$b" -print -quit 2>/dev/null)" ] && return 0
  done
  return 1
}

build_go() {
  (cd "$REPO" && CGO_ENABLED=0 go build -o "$GO_BIN" ./cmd/agent-sesh)
}

build_rust() {
  # Outside devenv no C compiler is on PATH and cargo then fails with
  # "linker cc not found". Fall back to a store gcc-wrapper.
  cc=$(command -v cc 2>/dev/null) ||
    cc=$(ls -d /nix/store/*gcc-wrapper*/bin/cc 2>/dev/null | head -1) || :
  triple=$(rustc -vV 2>/dev/null | sed -n 's/^host: //p')
  if [ -n "$cc" ] && [ -n "$triple" ]; then
    upper=$(printf '%s' "$triple" | tr 'a-z-' 'A-Z_')
    CC=$cc
    export CC
    eval "CARGO_TARGET_${upper}_LINKER=$cc"
    export "CARGO_TARGET_${upper}_LINKER"
    (cd "$REPO/rust/app" && cargo build --offline) ||
      (cd "$REPO/rust/app" && cargo build) || return 1
  else
    (cd "$REPO/rust/app" && cargo build --offline) ||
      (cd "$REPO/rust/app" && cargo build) || return 1
  fi
  cp "$REPO/rust/app/target/debug/agent-sesh" "$RUST_BIN"
}

# sweep_toy_servers: the vtmux shim segfaults on kill-server, so a killed
# run leaks its toy server. Kill toy servers older than an hour at start.
sweep_toy_servers() {
  ps -eo pid,etimes,args 2>/dev/null |
    awk '/tmux/ && /tui-golden\.sock|smoke-pick\.sock|preview-stable\.sock|preview-switch\.sock|shot-toy|fresh1/ && $2 > 3600 { print $1 }' |
    while read -r p; do
      kill "$p" 2>/dev/null || :
    done
}

# kill_toy <socket-name>: kill the toy server that owns this socket path.
# The shim segfaults on kill-server, so the pid path is the reliable one.
kill_toy() {
  ps -eo pid,args 2>/dev/null |
    awk -v s="$1" '/tmux/ && index($0, s) { print $1 }' |
    while read -r p; do
      kill "$p" 2>/dev/null || :
    done
}

# ensure_build: rebuild only what went stale. Returns 1 on a build failure.
ensure_build() {
  [ "${SKIP_BUILD:-0}" = 1 ] && return 0
  if bin_stale "$GO_BIN" "$REPO/cmd" "$REPO/internal" "$REPO/go.mod" "$REPO/go.sum"; then
    build_go || return 1
  fi
  if bin_stale "$RUST_BIN" "$REPO/rust"; then
    build_rust || return 1
  fi
  return 0
}