package picker

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"
)

// The perf log answers one question the CPU profile cannot: how long a user
// waits between a keystroke and the frame that answers it. AGENT_SESH_PERF
// names the file. One line per event: microseconds, event, detail.
//
// The clock is epoch microseconds, the same clock a driver script reads, so
// the script can mark phase boundaries in the log and the report can bucket
// by phase.
//
// The file stays open for the whole run. Opening it per event would cost more
// than the events it measures.
var (
	perfMu sync.Mutex
	perfF  *os.File
)

func perfInit() {
	raw := strings.TrimSpace(os.Getenv("AGENT_SESH_PERF"))
	if raw == "" {
		return
	}
	p := raw
	if raw == "1" || strings.EqualFold(raw, "true") {
		state := os.Getenv("XDG_STATE_HOME")
		if state == "" {
			home, err := os.UserHomeDir()
			if err != nil {
				return
			}
			state = filepath.Join(home, ".local", "state")
		}
		p = filepath.Join(state, "agent-sesh", "perf.log")
	}
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		return
	}
	f, err := os.OpenFile(p, os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0o644)
	if err != nil {
		return
	}
	perfMu.Lock()
	perfF = f
	perfMu.Unlock()
	perf("start", p)
}

func perfClose() {
	perfMu.Lock()
	defer perfMu.Unlock()
	if perfF != nil {
		_ = perfF.Close()
		perfF = nil
	}
}

// perf appends one event. A disabled log costs one nil check.
func perf(event string, detail ...string) {
	perfMu.Lock()
	f := perfF
	perfMu.Unlock()
	if f == nil {
		return
	}
	_, _ = fmt.Fprintf(f, "%d\t%s\t%s\n",
		time.Now().UnixNano()/1000, event, strings.Join(detail, " "))
}
