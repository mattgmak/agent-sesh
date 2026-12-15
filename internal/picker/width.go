package picker

import (
	"github.com/charmbracelet/x/ansi"
	"github.com/clipperhouse/displaywidth"
)

// Nerd-font private use glyphs fill two terminal cells, but the Unicode
// width tables report one. Picker rows carry these icons, so the scorer and
// the renderer must count them as two columns or the highlight drifts.
// The Rust picker mirrors this rule in rust/picker-rs/src/width.rs.
func isNerdFontRune(r rune) bool {
	return (r >= 0xE000 && r <= 0xF8FF) ||
		(r >= 0xF0000 && r <= 0xFFFFD) ||
		(r >= 0x100000 && r <= 0x10FFFD)
}

// RuneWidth returns the terminal columns one rune occupies. The scorer and
// the renderer share this function, so match positions stay display columns.
// Combining marks and joiners report zero columns.
func RuneWidth(r rune) int {
	if isNerdFontRune(r) {
		return 2
	}
	return displaywidth.Rune(r)
}

// StringWidth returns the display columns s occupies, skipping ANSI escapes.
func StringWidth(s string) int {
	w := ansi.StringWidth(s)
	for _, r := range s {
		if isNerdFontRune(r) {
			w++
		}
	}
	return w
}
