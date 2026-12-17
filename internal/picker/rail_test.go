package picker

import (
	"strings"
	"testing"

	"charm.land/lipgloss/v2/compat"
	"github.com/charmbracelet/colorprofile"
	"github.com/mattgmak/agent-sesh/internal/registry"
)

// The rail hue owns only the thumb rows. Track and padding rows stay grey
// dim, and the thumb keeps one bold weight, so both pickers draw the rail
// at one thickness with one thumb span.
func TestScrollRailHueOwnsThumbOnly(t *testing.T) {
	compat.Profile = colorprofile.ANSI256
	t.Cleanup(func() { compat.Profile = colorprofile.Ascii })
	statuses := []registry.Status{registry.StatusWorking, registry.StatusHalted}
	rail := scrollRail(statuses, 2, 4, 0, 2)
	if len(rail) != 4 {
		t.Fatalf("rail rows = %d, want 4", len(rail))
	}
	for i, row := range rail[:2] {
		if !strings.Contains(row, "2;38;5;8") {
			t.Errorf("track row %d = %q, want grey dim", i, row)
		}
	}
	if !strings.Contains(rail[2], "1;38;5;2") {
		t.Errorf("thumb row 2 = %q, want bold working hue", rail[2])
	}
	if !strings.Contains(rail[3], "1;38;5;1") {
		t.Errorf("thumb row 3 = %q, want bold halted hue", rail[3])
	}
}
