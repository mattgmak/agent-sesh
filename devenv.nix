{
  pkgs,
  lib,
  config,
  inputs,
  ...
}:

{
  # https://devenv.sh/basics/

  # The host Go toolchain (a different minor version) shares GOCACHE with the
  # nixpkgs Go here, and cached std objects then fail with "compile: version
  # does not match go tool version". Give the devenv Go its own cache.
  env.GOCACHE = "/tmp/agent-sesh-devenv-gocache";

  packages = [
    pkgs.git
    # tmux is the runtime target; needed for integration work (`debug panes`,
    # capture-pane previews) and for the tmux plugin tests.
    pkgs.tmux
    # Optional sesh-style picker: `agent-sesh fzf` requires fzf.
    pkgs.fzf
    pkgs.golangci-lint
    # Rust toolchain for the rust/ port. This nixpkgs revision has no
    # rust-bin attribute, so the toolchain comes as top-level packages.
    # stdenv.cc provides the linker cargo needs (the .cargo/config.toml
    # build.linker entry is ignored by cargo).
    pkgs.rustc
    pkgs.cargo
    pkgs.rustfmt
    pkgs.clippy
    pkgs.stdenv.cc
  ];

  # https://devenv.sh/languages/
  languages.go = {
    enable = true;
    # Use the nixpkgs default Go toolchain, same as the flake's buildGoModule
    # (go.mod requires go >= 1.25; current unstable ships 1.26). Pinning an
    # older Go here breaks tooling like gopls, which is rebuilt against the
    # pinned toolchain and now requires >= 1.26.
    # gopls LSP + Delve debugger are enabled by default; keep them.
  };

  # https://devenv.sh/scripts/
  scripts = {
    # Run the picker locally (outside tmux it renders standalone).
    run.exec = "go run ./cmd/agent-sesh \"$@\"";
    # `go install` → $GOPATH/bin/agent-sesh, which is on PATH.
    build.exec = "go install ./cmd/agent-sesh";
    test.exec = "go test ./...";
    vet.exec = "go vet ./...";
    lint.exec = "golangci-lint run ./...";
    fmt.exec = "gofmt -w .";
    # agent-sesh debug <subcommand> — inspect registry/tmux state.
    debug.exec = "go run ./cmd/agent-sesh debug \"$@\"";
    # CI gate: run all checks locally before pushing.
    check.exec = ''
      set -euo pipefail

      echo "=== gofmt ==="
      unformatted=$(gofmt -l .)
      if [ -n "$unformatted" ]; then
        echo "Unformatted files:" >&2
        echo "$unformatted" >&2
        exit 1
      fi
      echo "ok"

      echo "=== govet ==="
      go vet ./...
      echo "ok"

      echo "=== golangci-lint ==="
      golangci-lint run ./...
      echo "ok"

      echo "=== gotest ==="
      go test -count=1 ./...
      echo "ok"

      # rust/app is the cargo workspace root; rust/picker-rs is a standalone
      # package, so each crate gets its own run from its own directory.
      echo "=== cargo fmt ==="
      (cd rust/app && cargo fmt --all --check)
      (cd rust/picker-rs && cargo fmt --check)
      echo "ok"

      echo "=== cargo clippy ==="
      (cd rust/app && cargo clippy --all-targets)
      (cd rust/picker-rs && cargo clippy --all-targets)
      echo "ok"

      echo "=== cargo test ==="
      (cd rust/app && cargo test)
      (cd rust/picker-rs && cargo test)
      echo "ok"

      # The Rust picker needs a real tty, so cargo test never draws a frame.
      # This runs the built binary at many sizes and checks each frame.
      echo "=== smoke-pick ==="
      sh scripts/smoke-pick.sh
      echo "ok"

      # The golden harness drives both binaries, so it needs a built Go one.
      echo "=== tui-golden ==="
      sh scripts/tui-golden.sh
      echo "ok"

      # The preview stability drive walks the whole lifecycle on a private
      # socket and asserts the preview region after every step.
      echo "=== tui-preview-stable ==="
      sh scripts/tui-preview-stable.sh
      echo "ok"

      # The exact-preview gate compares the preview region cell for cell
      # against the expected block for both binaries.
      echo "=== tui-preview-exact ==="
      sh scripts/tui-preview-exact.sh
      BIN="''${AGENT_SESH_BIN_DIR:-/tmp/agent-sesh/bin}/agent-sesh-go" \
        PREVIEW_COL=63 PREVIEW_W=137 PREVIEW_ROW=2 PREVIEW_H=48 \
        sh scripts/tui-preview-exact.sh
      echo "ok"

      echo "All checks passed."
    '';
  };

  # Pre-commit hooks moved to .github/workflows/ci.yml (PR CI).
}
