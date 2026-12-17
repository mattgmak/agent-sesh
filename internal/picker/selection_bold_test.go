package picker

import (
	"strings"
	"testing"

	"github.com/mattgmak/agent-sesh/internal/registry"
)

// Selection owns the gutter background, never bold. The status style owns
// bold, so a deselected gutter keeps bold plus dim and a selected gutter
// keeps bold plus background 15. The Rust picker mirrors this in
// gutter_style, and the escape-stream test in picker-rs guards the crossterm
// intensity diff that once leaked bold across rows.
func TestSelectionOwnsGutterBackgroundNotBold(t *testing.T) {
	sel := gutterStyleFor(registry.StatusWorking, true).Render("▌")
	if !strings.Contains(sel, "48;5;15") {
		t.Errorf("selected gutter = %q, want background 15", sel)
	}
	if !strings.Contains(sel, "1;") {
		t.Errorf("selected gutter = %q, want the status bold", sel)
	}
	if strings.Contains(sel, "1;2;") || strings.Contains(sel, "[2;") {
		t.Errorf("selected gutter = %q, want no dim", sel)
	}

	des := gutterStyleFor(registry.StatusWorking, false).Render("▌")
	if !strings.Contains(des, "1;2;") {
		t.Errorf("deselected gutter = %q, want bold plus dim", des)
	}
	if strings.Contains(des, "48;5;15") {
		t.Errorf("deselected gutter = %q, want no background", des)
	}

	// StatusIdle is the only status style without bold.
	idle := gutterStyleFor(registry.StatusIdle, false).Render("▌")
	if strings.Contains(idle, "1;") {
		t.Errorf("idle gutter = %q, want no bold", idle)
	}
}
