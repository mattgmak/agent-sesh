//! Picker text filter and match highlight scorer.
//!
//! The filter first keeps an item when its haystack contains the query as a
//! contiguous, case-insensitive substring. The picker haystack joins every
//! session field, so a gapped subsequence match lets one query match every row
//! through letters scattered across those fields. Only when no item holds the
//! query as a run does the filter fall back to the gapped scorer.
//!
//! Highlighting always uses the gapped fzf-style scorer below, so a query like
//! `mybr` still marks `main/my-branch` when the row is shown.
//!
//! Scoring rules, in order of weight:
//!
//! - boundary bonus — the matched character starts the text or follows a separator
//!   (`_`, `-`, `.`, `/`, space, `:`).
//! - camel bonus — the matched character is uppercase after a lowercase one.
//! - consecutive bonus — the matched character follows the previous matched one.
//! - gap penalty — one point per skipped character between two matches.

/// Points for a match at a word boundary.
const BOUNDARY_BONUS: i64 = 16;
/// Extra points for a camelCase hump.
const CAMEL_BONUS: i64 = 28;
/// Points for a run of matched characters.
const CONSECUTIVE_BONUS: i64 = 16;
/// Points lost per skipped character between two matches.
const GAP_PENALTY: i64 = 1;
/// Largest gap penalty one gap can cost.
const GAP_PENALTY_CAP: i64 = 8;

/// One fuzzy match: where it lands and how good it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuzzyMatch {
    /// Display columns of the matched characters, in text order. Wide
    /// glyphs, nerd-font icons and combining marks count through
    /// [`crate::width::rune_width`], the same function the renderer walks.
    pub positions: Vec<usize>,
    /// Higher is better. An empty query scores 0.
    pub score: i64,
}

/// Score returned when the query does not match.
pub const NO_MATCH: i64 = i64::MIN;

/// Match `query` against `haystack` as a case-insensitive subsequence.
///
/// `None` means no match. A query longer than the text never matches.
pub fn match_positions(haystack: &str, query: &str) -> Option<FuzzyMatch> {
    let text: Vec<char> = haystack.chars().collect();
    let needle: Vec<char> = query.chars().flat_map(|c| c.to_lowercase()).collect();
    if needle.is_empty() {
        return Some(FuzzyMatch {
            positions: Vec::new(),
            score: 0,
        });
    }
    if needle.len() > text.len() {
        return None;
    }
    let mut positions: Vec<usize> = Vec::with_capacity(needle.len());
    let mut score = 0i64;
    let mut qi = 0usize;
    let mut last: Option<usize> = None;
    let mut col = 0usize;
    for (i, c) in text.iter().enumerate() {
        if qi == needle.len() {
            break;
        }
        if !eq_ignore_case(*c, needle[qi]) {
            if last.is_some() {
                score -= GAP_PENALTY.min(GAP_PENALTY_CAP);
            }
            col += crate::width::rune_width(*c);
            continue;
        }
        let mut bonus = 0i64;
        if i == 0 || !text[i - 1].is_alphanumeric() {
            bonus += BOUNDARY_BONUS;
        }
        if i > 0 && text[i - 1].is_lowercase() && c.is_uppercase() {
            bonus += CAMEL_BONUS;
        }
        if i > 0 && last == Some(i - 1) {
            bonus += CONSECUTIVE_BONUS;
        }
        score += bonus;
        positions.push(col);
        col += crate::width::rune_width(*c);
        last = Some(i);
        qi += 1;
    }
    if qi < needle.len() {
        return None;
    }
    Some(FuzzyMatch { positions, score })
}

/// Score of the best match, or [`NO_MATCH`].
pub fn score(haystack: &str, query: &str) -> i64 {
    match_positions(haystack, query).map_or(NO_MATCH, |m| m.score)
}

/// True when the query occurs in the text without a gap, ignoring case and
/// surrounding whitespace. An empty query matches everything.
pub fn matches(haystack: &str, query: &str) -> bool {
    let needle = query.trim().to_lowercase();
    needle.is_empty() || haystack.to_lowercase().contains(&needle)
}

/// Display columns of the matched characters, empty when there is no match.
pub fn matched_columns(haystack: &str, query: &str) -> Vec<usize> {
    match_positions(haystack, query).map_or_else(Vec::new, |m| m.positions)
}

/// Indices of the items that match, in input order. The Go picker keeps registry
/// order, so this does not re-rank. Contiguous matches narrow the list first; the
/// gapped scorer only widens it when no item holds the query as a run.
pub fn filter<I>(items: I, query: &str) -> Vec<usize>
where
    I: IntoIterator,
    I::Item: AsRef<str>,
{
    let mut contiguous = Vec::new();
    let mut gapped = Vec::new();
    for (i, text) in items.into_iter().enumerate() {
        let text = text.as_ref();
        if matches(text, query) {
            contiguous.push(i);
        } else if match_positions(text, query).is_some() {
            gapped.push(i);
        }
    }
    if contiguous.is_empty() {
        gapped
    } else {
        contiguous
    }
}

fn eq_ignore_case(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_matches_everything() {
        assert_eq!(score("anything", ""), 0);
        assert_eq!(matched_columns("abc", ""), Vec::<usize>::new());
        assert_eq!(filter(["a", "b"], ""), vec![0, 1]);
    }

    #[test]
    fn filter_prefers_contiguous_and_falls_back_to_gaps() {
        let items = ["fbr here", "foobar"];
        assert_eq!(
            filter(items.iter(), "fbr"),
            vec![0],
            "a contiguous run excludes a gapped match"
        );
        let gapped = ["scatter f b r"];
        assert_eq!(
            filter(gapped.iter(), "fbr"),
            vec![0],
            "no run anywhere keeps the gapped score"
        );
    }

    #[test]
    fn filter_requires_a_contiguous_run() {
        assert!(matches("foobar", "oob"));
        assert!(!matches("foobar", "fbr"), "a gapped query does not match");
        assert!(!matches("foobar", "bfr"));
        assert_eq!(NO_MATCH, score("foobar", "xyz"));
    }

    #[test]
    fn scorer_accepts_a_gapped_subsequence() {
        assert!(match_positions("foobar", "fbr").is_some());
        assert!(match_positions("MyBranch", "mb").is_some());
    }

    #[test]
    fn matching_ignores_case_and_whitespace() {
        assert!(matches("MyBranch", "mybranch"));
        assert!(matches("mybranch", "MYBRANCH"));
        assert!(matches("mybranch", "  branch  "));
        assert_eq!(
            matched_columns("MyBranch", "Branch"),
            matched_columns("mybranch", "BRANCH")
        );
    }

    #[test]
    fn camel_hump_scores_higher_than_mid_word() {
        let hump = match_positions("myBranchName", "mbn").unwrap();
        let mid = match_positions("myxxbranchname", "mbn").unwrap();
        assert_eq!(hump.positions, vec![0, 2, 5]);
        assert!(hump.score > mid.score, "{} > {}", hump.score, mid.score);
    }

    #[test]
    fn boundary_beats_a_later_match() {
        let edge = match_positions("auth-login", "al").unwrap();
        assert_eq!(edge.positions, vec![0, 5]);
        assert!(edge.score > score("xxauthlogin", "al"));
    }

    #[test]
    fn consecutive_run_outranks_a_gapped_match() {
        let run = match_positions("agent-sesh", "ses").unwrap();
        let gapped = match_positions("s-e-s-h-x", "ses").unwrap();
        assert_eq!(run.positions, vec![6, 7, 8]);
        assert!(run.score > gapped.score);
    }

    #[test]
    fn columns_are_display_columns_on_multibyte_text() {
        let text = "ünïcøde branch";
        let found = match_positions(text, "ünb").unwrap();
        // Every glyph is one column, so columns equal rune indices.
        assert_eq!(found.positions, vec![0, 1, 8]);
    }

    #[test]
    fn columns_count_nerd_font_icons_as_one() {
        // The nerd-font icon fills one terminal cell. A query after it
        // must report columns past the icon, not byte or rune indices.
        let found = match_positions("\u{F018D} smoke", "sm").unwrap();
        assert_eq!(found.positions, vec![2, 3]);
    }

    #[test]
    fn columns_count_wide_glyphs_as_two() {
        // 中 fills two columns. The characters after it shift by two.
        let found = match_positions("ab中cd", "中c").unwrap();
        assert_eq!(found.positions, vec![2, 4]);
    }

    #[test]
    fn columns_skip_combining_marks() {
        // A combining mark adds no column. The next character keeps its column.
        let found = match_positions("e\u{0301}x", "ex").unwrap();
        assert_eq!(found.positions, vec![0, 1]);
    }

    #[test]
    fn filter_keeps_input_order() {
        let items = ["alpha", "beta", "gamma-x", "delta"];
        assert_eq!(filter(items.iter(), "a"), vec![0, 1, 2, 3]);
    }

    #[test]
    fn longer_query_needs_more_characters() {
        assert!(matches("abc", "abc"));
        assert!(!matches("abc", "abcd"));
    }
}
