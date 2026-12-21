package picker

import (
	"strings"
	"testing"

	"charm.land/lipgloss/v2"
	"charm.land/lipgloss/v2/compat"
	"github.com/charmbracelet/colorprofile"
)

// The rail uses one fixed grey hue: thumb rows bold, track and padding rows
// dim. Entry status never enters the rail.
func TestScrollRailUsesFixedHue(t *testing.T) {
	compat.Profile = colorprofile.ANSI256
	t.Cleanup(func() { compat.Profile = colorprofile.Ascii })
	// The cursor selects the two rows at offset 2.
	rail := scrollRail(4, 4, 0, 0, 2, 2)
	if len(rail) != 4 {
		t.Fatalf("rail rows = %d, want 4", len(rail))
	}
	for i, row := range rail {
		if !strings.Contains(row, "38;5;8") {
			t.Errorf("rail row %d = %q, want fixed grey hue", i, row)
		}
	}
	for i, row := range rail[:2] {
		if !strings.Contains(row, "2;38;5;8") {
			t.Errorf("track row %d = %q, want grey dim", i, row)
		}
	}
	for i, row := range rail[2:] {
		if !strings.Contains(row, "1;38;5;8") {
			t.Errorf("thumb row %d = %q, want grey bold", i+2, row)
		}
	}
}

// The thumb marks one entry, so its span stays small when the list grows and
// when the window grows. A span sized by the visible fraction covers the
// whole rail as soon as the list fits.
func TestRailThumbStaysEntrySized(t *testing.T) {
	for _, tc := range []struct {
		total, visible, top int
	}{
		{300, 30, 0},
		{300, 30, 120},
		{44, 45, 0},
		{8, 200, 0},
	} {
		thumb, start := railGeometry(tc.total, tc.visible, tc.top, 40, 3)
		if thumb != 3 || start < 0 || start > tc.visible-3 {
			t.Errorf("railGeometry(%d, %d, %d, 40, 3) = %d, %d, want thumb 3 in 0..%d",
				tc.total, tc.visible, tc.top, thumb, start, tc.visible-3)
		}
	}
}

// Both glyphs are the same solid block, so a track row and a thumb row differ
// only in weight. A rail that swapped the glyphs would still read as one bar,
// so pin them. The block also fills the whole cell: a rail that fell back to a
// thin bar would read as a hair and fail here.
func TestScrollRailGlyphs(t *testing.T) {
	compat.Profile = colorprofile.ANSI256
	t.Cleanup(func() { compat.Profile = colorprofile.Ascii })
	rail := scrollRail(6, 4, 0, 0, 0, 1)
	if len(rail) != 4 {
		t.Fatalf("rail rows = %d, want 4", len(rail))
	}
	for i, row := range rail {
		if got := stripRailStyle(row); got != railTrackGlyph {
			t.Errorf("rail row %d glyph = %q, want %q", i, got, railTrackGlyph)
		}
	}
	if got := stripRailStyle(rail[0]); got != "█" {
		t.Errorf("rail glyph = %q, want a solid block that fills the cell", got)
	}
}

// The thumb row must carry the same glyph, only styled.
func TestScrollRailThumbGlyph(t *testing.T) {
	compat.Profile = colorprofile.ANSI256
	t.Cleanup(func() { compat.Profile = colorprofile.Ascii })
	rail := scrollRail(6, 4, 0, 0, 1, 2)
	thumb, _ := railGeometry(6, 4, 0, 1, 2)
	if thumb != 2 {
		t.Fatalf("thumb = %d, want 2", thumb)
	}
	for i := thumb; i < 4; i++ {
		if got := stripRailStyle(rail[i]); got != railTrackGlyph {
			t.Errorf("track row %d glyph = %q, want %q", i, got, railTrackGlyph)
		}
	}
	for i := 0; i < thumb; i++ {
		if got := stripRailStyle(rail[i+1]); got != railThumbGlyph {
			t.Errorf("thumb row %d glyph = %q, want %q", i, got, railThumbGlyph)
		}
	}
}

// Padding rows above a short list stay a plain grey track.
func TestScrollRailPadRowsStayTrack(t *testing.T) {
	compat.Profile = colorprofile.ANSI256
	t.Cleanup(func() { compat.Profile = colorprofile.Ascii })
	rail := scrollRail(2, 5, 0, 3, 0, 1)
	if len(rail) != 5 {
		t.Fatalf("rail rows = %d, want 5", len(rail))
	}
	for i := 0; i < 3; i++ {
		if !strings.Contains(rail[i], "2;38;5;8") {
			t.Errorf("pad row %d = %q, want grey dim track", i, rail[i])
		}
		if got := stripRailStyle(rail[i]); got != railTrackGlyph {
			t.Errorf("pad row %d glyph = %q, want %q", i, got, railTrackGlyph)
		}
	}
	if !strings.Contains(rail[3], "1;38;5;8") {
		t.Errorf("thumb row 3 = %q, want grey bold", rail[3])
	}
	if !strings.Contains(rail[4], "2;38;5;8") {
		t.Errorf("row 4 = %q, want grey dim track", rail[4])
	}
}

// The thumb marks the entry the cursor selects: its height is that entry's
// row height and its rail row follows the cursor row. A cursor that owns no
// row falls back to the visible fraction.
func TestRailGeometryThumbSpan(t *testing.T) {
	thumb, start := railGeometry(100, 20, 0, 0, 2)
	if thumb != 2 || start != 0 {
		t.Errorf("railGeometry(100, 20, 0, 0, 2) = %d, %d, want 2, 0", thumb, start)
	}
	thumb, start = railGeometry(100, 20, 30, 40, 2)
	if thumb != 2 || start != 10 {
		t.Errorf("railGeometry(100, 20, 30, 40, 2) = %d, %d, want 2, 10", thumb, start)
	}
	thumb, start = railGeometry(100, 20, 0, 99, 2)
	if thumb != 2 || start != 18 {
		t.Errorf("railGeometry(100, 20, 0, 99, 2) = %d, %d, want 2, 18", thumb, start)
	}
	thumb, _ = railGeometry(100, 20, 0, 0, 0)
	if thumb != 4 {
		t.Errorf("fallback thumb = %d, want 4", thumb)
	}
	thumb, _ = railGeometry(100, 1, 0, 0, 0)
	if thumb != 1 {
		t.Errorf("one-row thumb = %d, want 1", thumb)
	}
}

func stripRailStyle(row string) string {
	var out strings.Builder
	for i := 0; i < len(row); i++ {
		c := row[i]
		if c == 0x1b {
			for i < len(row) && row[i] != 0x6d {
				i++
			}
			continue
		}
		out.WriteByte(c)
	}
	return out.String()
}

// The entry text fills the list line, so the rail cell follows it with no
// space between. A rail style that opens without a reset inherits the bold or
// faint of that text, and the hue leak lands on a track row. Pin the reset.
func TestRailCellResetsBeforeItWrites(t *testing.T) {
	compat.Profile = colorprofile.ANSI256
	t.Cleanup(func() { compat.Profile = colorprofile.Ascii })
	for _, thumb := range []bool{true, false} {
		cell := railCell(thumb)
		if !strings.HasPrefix(cell, "\x1b[0m") {
			t.Errorf("railCell(thumb=%t) = %q, want a leading reset", thumb, cell)
		}
		if !strings.HasSuffix(cell, "\x1b[0m") && !strings.HasSuffix(cell, "\x1b[m") {
			t.Errorf("railCell(thumb=%t) = %q, want a trailing reset", thumb, cell)
		}
		want := "1;38;5;8"
		if !thumb {
			want = "2;38;5;8"
		}
		if !strings.Contains(cell, want) {
			t.Errorf("railCell(thumb=%t) = %q, want %q", thumb, cell, want)
		}
	}
}

// A rail cell appended straight after a bold entry cell must not read as bold.
// The reset in front of the style is what stops it.
func TestRailCellDoesNotOwnNeighbourCells(t *testing.T) {
	compat.Profile = colorprofile.ANSI256
	t.Cleanup(func() { compat.Profile = colorprofile.Ascii })
	bold := lipgloss.NewStyle().Bold(true).Render("entry")
	line := bold + "  " + railCell(false)
	head := line[:strings.Index(line, "\x1b[2;38;5;8")]
	if !strings.HasSuffix(head, "\x1b[0m") {
		t.Errorf("rail cell head = %q, want the entry reset before it", head)
	}
}
