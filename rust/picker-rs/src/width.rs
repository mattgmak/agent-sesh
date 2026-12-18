//! Display width shared by the fuzzy scorer and the row renderer.
//!
//! tmux and the common terminals count nerd-font private use glyphs as one
//! cell, and the ratatui diff writes changed cells at absolute columns.
//! The scorer and the renderer must count one column per icon, or the
//! highlight lands one cell off and garbles the row.
//! The Go picker mirrors this rule in `internal/picker/width.go`.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Terminal columns one character occupies. Combining marks report zero.
pub fn rune_width(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(1)
}

/// Terminal columns one grapheme cluster occupies. Go `ansi.StringWidth`
/// measures clusters, so an emoji join sequence counts two cells.
pub fn cluster_width(cluster: &str) -> usize {
    UnicodeWidthStr::width(cluster)
}

/// Terminal columns `s` occupies.
pub fn str_width(s: &str) -> usize {
    s.chars().map(rune_width).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nerd_font_private_use_glyphs_count_one_column() {
        assert_eq!(rune_width('\u{E725}'), 1);
        assert_eq!(rune_width('\u{F018D}'), 1);
        assert_eq!(rune_width('\u{F062C}'), 1);
    }

    #[test]
    fn wide_and_narrow_glyphs_keep_unicode_width() {
        assert_eq!(rune_width('a'), 1);
        assert_eq!(rune_width('中'), 2);
        assert_eq!(rune_width('\u{1F4A7}'), 2);
    }

    #[test]
    fn combining_marks_count_zero_columns() {
        assert_eq!(rune_width('\u{0301}'), 0);
        assert_eq!(str_width("e\u{0301}x"), 2);
    }

    #[test]
    fn zero_width_format_codepoints_take_no_cell() {
        assert_eq!(rune_width('\u{200B}'), 0);
        assert_eq!(cluster_width("\u{200B}"), 0);
        assert_eq!(cluster_width("e\u{0301}"), 1);
    }

    #[test]
    fn str_width_sums_rune_widths() {
        assert_eq!(str_width("smoke"), 5);
        assert_eq!(str_width("\u{F018D} smoke"), 7);
    }
}
