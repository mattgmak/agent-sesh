package picker

import (
	"github.com/charmbracelet/x/ansi"
	"github.com/clipperhouse/displaywidth"
)

// tmux and the common terminals count nerd-font private use glyphs as one
// cell, and the bubbletea diff writes changed cells at absolute columns.
// The scorer and the renderer must count one column per icon, or the
// highlight lands one cell off and garbles the row.
// The Rust picker mirrors this rule in rust/picker-rs/src/width.rs.

// RuneWidth returns the terminal columns one rune occupies. The scorer and
// the renderer share this function, so match positions stay display columns.
// Combining marks and joiners report zero columns.
func RuneWidth(r rune) int {
	return displaywidth.Rune(r)
}

// StringWidth returns the display columns s occupies, skipping ANSI escapes.
func StringWidth(s string) int {
	return ansi.StringWidth(s)
}
