package picker

import (
	"strings"
	"testing"

	"charm.land/lipgloss/v2"

	"github.com/mattgmak/agent-sesh/internal/registry"
)

func TestRailGeometry(t *testing.T) {
	tests := []struct {
		name       string
		total      int
		visible    int
		top        int
		cursorRow  int
		cursorRows int
		thumb      int
		start      int
	}{
		{name: "no window", total: 10, visible: 0, top: 0, thumb: 0, start: 0},
		{name: "everything fits", total: 4, visible: 10, top: 0, cursorRow: 1, cursorRows: 1, thumb: 1, start: 1},
		{name: "long list at top", total: 100, visible: 10, top: 0, cursorRow: 0, cursorRows: 1, thumb: 1, start: 0},
		{name: "long list middle", total: 100, visible: 10, top: 45, cursorRow: 49, cursorRows: 1, thumb: 1, start: 4},
		{name: "long list bottom", total: 100, visible: 10, top: 90, cursorRow: 99, cursorRows: 1, thumb: 1, start: 9},
		{name: "tall entry", total: 100, visible: 10, top: 0, cursorRow: 0, cursorRows: 5, thumb: 5, start: 0},
		{name: "entry taller than window", total: 100, visible: 10, top: 0, cursorRow: 0, cursorRows: 50, thumb: 10, start: 0},
		{name: "one row window", total: 30, visible: 1, top: 5, cursorRow: 5, cursorRows: 1, thumb: 1, start: 0},
		{name: "cursor owns no row", total: 100, visible: 10, top: 0, cursorRows: 0, thumb: 1, start: 0},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			thumb, start := railGeometry(tt.total, tt.visible, tt.top, tt.cursorRow, tt.cursorRows)
			if thumb != tt.thumb || start != tt.start {
				t.Fatalf("got thumb=%d start=%d, want thumb=%d start=%d", thumb, start, tt.thumb, tt.start)
			}
		})
	}
}

func TestScrollRailCells(t *testing.T) {
	rail := scrollRail(make([]registry.Status, 100), 100, 5, 2, 0, 2, 1)
	if len(rail) != 5 {
		t.Fatalf("rail height = %d, want 5", len(rail))
	}
	for i, cell := range rail {
		if w := lipgloss.Width(cell); w != 1 {
			t.Fatalf("cell %d width = %d, want 1 (%q)", i, w, cell)
		}
	}
	// Every row keeps the same thin glyph; the thumb rows carry the status
	// hue bold and the track rows carry it faint.
	thumb, _ := railGeometry(100, 5, 2, 2, 1)
	bold, faint := 0, 0
	for _, cell := range rail {
		switch {
		case strings.Contains(cell, "\x1b[1;"):
			bold++
		case strings.Contains(cell, "\x1b[2;"):
			faint++
		default:
			t.Fatalf("rail cell without bold or faint: %q", cell)
		}
	}
	if bold != thumb {
		t.Fatalf("bold rows = %d, want %d", bold, thumb)
	}
	if faint != 5-thumb {
		t.Fatalf("faint rows = %d, want %d", faint, 5-thumb)
	}

	// A list that fits the window still shows a thumb of one entry, so the
	// status hue never owns the whole rail.
	fits := scrollRail(make([]registry.Status, 3), 3, 5, 0, 0, 0, 1)
	for i, cell := range fits {
		want := "\x1b[2;"
		if i == 0 {
			want = "\x1b[1;"
		}
		if !strings.Contains(cell, want) {
			t.Fatalf("rail row %d = %q, want the %s style", i, cell, want)
		}
	}
	if scrollRail(make([]registry.Status, 10), 10, 0, 0, 0, 0, 1) != nil {
		t.Fatal("a zero-height window must have no rail")
	}
}

func TestRenderListFrameRailKeepsWidth(t *testing.T) {
	items := []registry.Session{
		{ID: "aaaa1111", TmuxTarget: "main:1.1", Agent: "pi", Branch: "main", Status: registry.StatusIdle},
		{ID: "bbbb2222", TmuxTarget: "main:1.2", Agent: "pi", Branch: "work", Status: registry.StatusWorking},
	}
	const width = 60
	out := renderListFrame(items, 0, 8, width, listRenderOpts{showCursor: true, scrollRail: true}, formatSessionEntry)
	lines := strings.Split(out, "\n")
	if len(lines) != 8 {
		t.Fatalf("frame height = %d, want 8\n%s", len(lines), out)
	}
	for i, line := range lines {
		if got := StringWidth(line); got != width {
			t.Fatalf("line %d width = %d, want %d\n%q", i, got, width, line)
		}
	}
	if !strings.Contains(out, railThumbGlyph) {
		t.Fatal("frame has no thumb")
	}
}

func TestRenderListFrameWithoutRail(t *testing.T) {
	items := []registry.Session{
		{ID: "aaaa1111", TmuxTarget: "main:1.1", Agent: "pi", Branch: "main", Status: registry.StatusIdle},
	}
	out := renderListFrame(items, 0, 4, 60, listRenderOpts{showCursor: true}, formatSessionEntry)
	if strings.Contains(out, railThumbGlyph) || strings.Contains(out, railTrackGlyph) {
		t.Fatalf("rail appeared without opts.scrollRail:\n%s", out)
	}
}
