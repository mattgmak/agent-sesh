// Package iobench holds the Go side of the process and IO benchmark. scripts/bench-io.sh
// seeds one tmux server and one registry fixture, then runs these against the Rust
// bench binary in rust/app/src/bin/bench-io.rs. Both sides print ns/op.
//
// Warm steady state only: every benchmark loops in one process, so the tmux
// snapshot cache and the registry file stay hot. Cold start is a separate
// measurement the script takes by spawning the CLI.
//
// Usage: BENCH_PANE=%1 go test ./internal/iobench -run '^$' -bench . -benchtime 200x
package iobench

import (
	"io"
	"os"
	"os/exec"
	"testing"

	"github.com/mattgmak/agent-sesh/internal/picker"
	"github.com/mattgmak/agent-sesh/internal/registry"
	"github.com/mattgmak/agent-sesh/internal/tmux"
)

var (
	paneTarget   string
	registryPath string
)

func TestMain(m *testing.M) {
	paneTarget = os.Getenv("BENCH_PANE")
	if paneTarget == "" {
		ids, err := tmux.ListPaneIDs()
		if err == nil && len(ids) > 0 {
			paneTarget = ids[0]
		}
	}
	if paneTarget == "" {
		paneTarget = "%0"
	}
	path, err := registry.DefaultPath()
	if err == nil {
		registryPath = path
	}
	os.Exit(m.Run())
}

func BenchmarkParseTarget(b *testing.B) {
	targets := []string{"%1", "gold:1.2", "gold", "  %9  ", "session:win", ""}
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		t := targets[i%len(targets)]
		kind, _ := tmux.ParseTarget(t)
		if kind == tmux.TargetUnknown && t != "" {
			b.Fatal("bad kind")
		}
	}
}

func BenchmarkCapturePane(b *testing.B) {
	for i := 0; i < b.N; i++ {
		if _, err := tmux.CapturePane(paneTarget, 0); err != nil {
			b.Fatal(err)
		}
	}
}

func BenchmarkListPaneIDs(b *testing.B) {
	for i := 0; i < b.N; i++ {
		tmux.InvalidateSnapshot()
		if _, err := tmux.ListPaneIDs(); err != nil {
			b.Fatal(err)
		}
	}
}

func BenchmarkResolveTarget(b *testing.B) {
	for i := 0; i < b.N; i++ {
		if _, err := picker.ResolveTarget("golden-a"); err != nil {
			b.Fatal(err)
		}
	}
}

// BenchmarkListPipeline is the full `agent-sesh list` path: load, sanitize
// against the live panes, persist, then format.
func BenchmarkListPipeline(b *testing.B) {
	for i := 0; i < b.N; i++ {
		if err := picker.List(io.Discard, picker.ListOptions{}); err != nil {
			b.Fatal(err)
		}
	}
}

func BenchmarkRegistryPersist(b *testing.B) {
	sessions, err := registry.Load(registryPath)
	if err != nil {
		b.Fatal(err)
	}
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		if err := registry.Save(registryPath, sessions); err != nil {
			b.Fatal(err)
		}
	}
}

// benchTmux runs one tmux call through the Go exec path with no cache in the
// way, so the process spawn cost stays visible.
func benchTmux(b *testing.B, args ...string) {
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		cmd := exec.Command("tmux", args...)
		if _, err := cmd.Output(); err != nil {
			b.Fatal(err)
		}
	}
}

func BenchmarkTmuxRawListPanes(b *testing.B) { benchTmux(b, "list-panes", "-a", "-F", "#{pane_id}") }
func BenchmarkTmuxRawCapturePane(b *testing.B) {
	benchTmux(b, "capture-pane", "-e", "-p", "-t", paneTarget)
}
