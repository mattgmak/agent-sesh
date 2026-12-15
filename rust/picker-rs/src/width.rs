//! Display width shared by the fuzzy scorer and the row renderer.
//!
//! Nerd-font private use glyphs fill two terminal cells, but the Unicode
//! width tables report one. Picker rows carry these icons, so the scorer and
//! the renderer must count them as two columns or the highlight drifts.
//! The Go picker mirrors this rule in `internal/picker/width.go`.

use unicode_width::UnicodeWidthChar;

/// True for nerd-font private use glyphs.
fn is_nerd_font(c: char) -> bool {
    let cp = c as u32;
    (0xE000..=0xF8FF).contains(&cp)
        || (0xF0000..=0xFFFFD).contains(&cp)
        || (0x100000..=0x10FFFD).contains(&cp)
}

/// Terminal columns one character occupies. Combining marks report zero.
pub fn rune_width(c: char) -> usize {
    if is_nerd_font(c) {
        return 2;
    }
    UnicodeWidthChar::width(c).unwrap_or(1)
}

/// Terminal columns `s` occupies.
pub fn str_width(s: &str) -> usize {
    s.chars().map(rune_width).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nerd_font_private_use_glyphs_count_two_columns() {
        assert_eq!(rune_width('\u{E725}'), 2);
        assert_eq!(rune_width('\u{F018D}'), 2);
        assert_eq!(rune_width('\u{F062C}'), 2);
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
    fn str_width_sums_rune_widths() {
        assert_eq!(str_width("smoke"), 5);
        assert_eq!(str_width("\u{F018D} smoke"), 8);
    }
}
