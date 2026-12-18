package picker

// Self-timed core benchmark. BenchmarkCore runs every case once and prints
// `CORE<TAB>case<TAB>ns_per_op`, so scripts/bench-core.sh can pair each Go
// number with the Rust number from rust/picker-rs/benches/core.rs. Both sides
// calibrate to the same wall-clock budget and average the same round count.
//
// Run with:
//
//	go test ./internal/picker -run '^$' -bench '^BenchmarkCore$' -benchtime=1x -cpu=1 -v

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/mattgmak/agent-sesh/internal/registry"
	"github.com/mattgmak/agent-sesh/internal/tmux"
)

const (
	coreRoundBudget = 150 * time.Millisecond
	coreRounds      = 3
	coreMaxIters    = 1 << 22
)

var (
	coreSink   uint64
	coreCases  []coreCase
	coreLoaded bool
)

type coreCase struct {
	name string
	run  func(iter int) uint64
}

func coreRegister(name string, run func(int) uint64) {
	coreCases = append(coreCases, coreCase{name, run})
}

func benchDataDir() string {
	if dir := os.Getenv("BENCH_DATA"); dir != "" {
		return dir
	}
	return filepath.Join("..", "..", "tests", "bench")
}

func benchFixturePath() string { return filepath.Join(benchDataDir(), "sessions.json") }
func benchCapturePath() string { return filepath.Join(benchDataDir(), "pane-capture.txt") }

func benchPersistPath() string {
	return filepath.Join(os.TempDir(), fmt.Sprintf("agent-sesh-bench-persist-%d.json", os.Getpid()))
}

var (
	coreSessions []registry.Session
	coreCapture  string
	coreQueries  = []string{"pi", "mbn", "rail", "ünb", "zzz", "sess-1", "work-3", "perf"}
)

func coreLoad() {
	if coreLoaded {
		return
	}
	coreLoaded = true
	data, err := os.ReadFile(benchFixturePath())
	if err != nil {
		fmt.Fprintf(os.Stderr, "bench fixture: %v\n", err)
		return
	}
	var file struct {
		Version  int                `json:"version"`
		Sessions []registry.Session `json:"sessions"`
	}
	if err := json.Unmarshal(data, &file); err != nil {
		fmt.Fprintf(os.Stderr, "bench fixture: %v\n", err)
		return
	}
	coreSessions = file.Sessions
	capture, err := os.ReadFile(benchCapturePath())
	if err == nil {
		coreCapture = string(capture)
	}
}

// coreHaystacks builds the fuzzy input from the fixture, so both languages
// score the same strings.
func coreHaystacks() []string {
	out := make([]string, 0, len(coreSessions))
	for _, s := range coreSessions {
		out = append(out, s.Title+" "+s.CWD+" "+s.Branch+" "+s.TmuxSession+" "+s.PiSessionName+" "+s.LastPrompt)
	}
	return out
}

var coreHay []string

func coreHaystacksCached() []string {
	if len(coreHay) == 0 {
		coreHay = coreHaystacks()
	}
	return coreHay
}

func BenchmarkCore(b *testing.B) {
	coreLoad()
	if len(coreSessions) == 0 {
		b.Skip("no bench fixture")
	}
	coreSetup()
	for _, tc := range coreCases {
		ns := coreTime(tc.run)
		fmt.Printf("CORE\t%s\t%.1f\n", tc.name, ns)
	}
}

func coreSetup() {
	coreHay = coreHaystacks()
}

// coreTime calibrates an iteration count, then averages coreRounds rounds.
func coreTime(run func(int) uint64) float64 {
	run(0)
	run(1)
	iters := 1
	for {
		start := time.Now()
		for i := 0; i < iters; i++ {
			coreSink ^= run(i)
		}
		elapsed := time.Since(start)
		if elapsed >= coreRoundBudget/8 || iters >= coreMaxIters {
			break
		}
		iters *= 4
	}
	var total time.Duration
	best := time.Duration(1) << 62
	for round := 0; round < coreRounds; round++ {
		start := time.Now()
		for i := 0; i < iters; i++ {
			coreSink ^= run(i)
		}
		elapsed := time.Since(start)
		if elapsed < best {
			best = elapsed
		}
		total += elapsed
	}
	return float64(total) / float64(coreRounds*iters)
}

// ---------------------------------------------------------------------------
// Fuzzy scoring and filtering
// ---------------------------------------------------------------------------

func init() {
	coreRegister("fuzzy/score", func(iter int) uint64 {
		q := coreQueries[iter%len(coreQueries)]
		hay := coreHaystacksCached()
		var sum int
		for _, text := range hay {
			sum += Score(text, q)
		}
		return uint64(sum)
	})

	coreRegister("fuzzy/match_positions", func(iter int) uint64 {
		q := coreQueries[iter%len(coreQueries)]
		hay := coreHaystacksCached()
		var sum int
		for _, text := range hay {
			m, ok := MatchPositions(text, q)
			if ok {
				sum += m.Score + len(m.Positions)
			}
		}
		return uint64(sum)
	})

	coreRegister("fuzzy/filter", func(iter int) uint64 {
		q := coreQueries[iter%len(coreQueries)]
		hay := coreHaystacksCached()
		return uint64(len(Filter(hay, q)))
	})

	// -----------------------------------------------------------------------
	// Registry load, sanitize, prune, persist
	// -----------------------------------------------------------------------

	coreRegister("registry/load", func(int) uint64 {
		sessions, err := registry.Load(benchFixturePath())
		return uint64(len(sessions)) + boolUint(err != nil)
	})

	coreRegister("registry/sanitize", func(int) uint64 {
		opts := coreSanitizeOpts()
		kept, pruned := registry.Sanitize(coreSessions, opts)
		return uint64(len(kept) + len(pruned))
	})

	coreRegister("registry/prune", func(int) uint64 {
		return uint64(len(registry.PruneMissingPanes(coreSessions, corePaneExists)))
	})

	coreRegister("registry/sort", func(int) uint64 {
		work := append([]registry.Session(nil), coreSessions...)
		registry.SortSessions(work)
		return uint64(len(work))
	})

	coreRegister("registry/persist", func(int) uint64 {
		if err := registry.Save(benchPersistPath(), coreSessions); err != nil {
			return boolUint(true)
		}
		return 1
	})

	// -----------------------------------------------------------------------
	// ANSI truncate, clip, wrap, rail geometry
	// -----------------------------------------------------------------------

	coreRegister("ansi/truncate", func(int) uint64 {
		var sum int
		for _, line := range coreAnsiLines() {
			sum += len(truncateANSI(line, 72))
		}
		return uint64(sum)
	})

	coreRegister("ansi/clip_line", func(int) uint64 {
		var sum int
		for _, line := range coreAnsiLines() {
			sum += len(clipLine(line, 72))
		}
		return uint64(sum)
	})

	coreRegister("ansi/wrap", func(int) uint64 {
		var sum int
		for _, line := range coreAnsiLines() {
			for _, chunk := range wrapANSILine(line, 40) {
				sum += len(chunk)
			}
		}
		return uint64(sum)
	})

	coreRegister("ansi/clip_lines_tail", func(int) uint64 {
		return uint64(len(clipLinesUncached(coreCapture, 120, 30)))
	})

	coreRegister("layout/scroll_rail", func(int) uint64 {
		var sum int
		for _, cell := range scrollRail(make([]registry.Status, 300), 300, 30, 7, 0, 40, 3) {
			sum += len(cell)
		}
		return uint64(sum)
	})

	coreRegister("layout/geometry", func(int) uint64 {
		var sum int
		for i := 0; i < 500; i++ {
			w := 60 + i%200
			h := 20 + i%60
			sum += previewCols(w) + previewInnerWidth(w) + previewInnerHeight(h)
			sum += contentWidth(w) + visibleCount(h) + boolInt(splitActive(w, h, i%2 == 0))
			lo, end := listWindow(i%300, i%50, 300, 30)
			sum += lo + end
		}
		return uint64(sum)
	})

	// -----------------------------------------------------------------------
	// Preview tail clip and preview SGR expansion
	// -----------------------------------------------------------------------

	coreRegister("preview/sgr", func(int) uint64 {
		var sum int
		for _, line := range coreAnsiLines() {
			for _, tok := range splitLineTokens(line) {
				sum += len(tok.text) + boolInt(tok.esc)
			}
		}
		return uint64(sum)
	})

	coreRegister("preview/highlight", func(int) uint64 {
		render := formatSessionEntryFuzzy("pi")
		var sum int
		for _, session := range coreSessions {
			for _, line := range render(session, 72) {
				sum += len(line)
			}
		}
		return uint64(sum)
	})

	// -----------------------------------------------------------------------
	// tmux snapshot over one server
	// -----------------------------------------------------------------------

	coreRegister("tmux/snapshot", func(int) uint64 {
		snap, err := tmux.GetSnapshot(true)
		if err != nil || snap == nil {
			return boolUint(true)
		}
		var sum int
		for _, target := range coreTargets() {
			if snap.HasPiAgent(target) {
				sum++
			}
		}
		return uint64(sum)
	})
}

func boolInt(b bool) int {
	if b {
		return 1
	}
	return 0
}

func boolUint(b bool) uint64 {
	return uint64(boolInt(b))
}

func coreSanitizeOpts() registry.SanitizeOptions {
	return registry.SanitizeOptions{
		PaneExists: corePaneExists,
		HasAgent:   func(target, agent string) bool { return agent == "pi" },
		Now:        func() time.Time { return time.Unix(1797000000, 0) },
	}
}

func corePaneExists(target string) bool {
	if target == "" {
		return false
	}
	n := 0
	for _, c := range target {
		n = n*31 + int(c)
	}
	return n%7 != 0
}

func coreAnsiLines() []string {
	if len(coreCapture) == 0 {
		return nil
	}
	lines := strings.Split(coreCapture, "\n")
	if len(lines) > 120 {
		lines = lines[:120]
	}
	return lines
}

func coreTargets() []string {
	out := make([]string, 0, 32)
	for i := 0; i < 32; i++ {
		out = append(out, fmt.Sprintf("%%%d", i+1))
	}
	return out
}

// wrapANSILine splits one line into width-bounded chunks, the Go side of the
// wrap geometry the Rust row renderer performs.
func wrapANSILine(line string, width int) []string {
	if width < 1 {
		return nil
	}
	var out []string
	for len(line) > width {
		out = append(out, truncateANSI(line, width))
		line = line[min(width, len(line)):]
	}
	if line != "" {
		out = append(out, line)
	}
	return out
}
