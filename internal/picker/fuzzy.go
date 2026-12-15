// fzf-style fuzzy scorer for the native picker. It mirrors
// rust/picker-rs/src/fuzzy.rs, so both pickers agree on match and score.
//
// Scoring rules, in order of weight:
//
//   - boundary bonus — the match starts the text or follows a non-alphanumeric
//   - camel bonus — the match is uppercase after a lowercase one
//   - consecutive bonus — the match follows the previous matched character
//   - gap penalty — one point per skipped character between two matches
package picker

import (
	"math"
	"strings"
	"unicode"
	"unicode/utf8"
)

const (
	fuzzyBoundaryBonus    = 16
	fuzzyCamelBonus       = 28
	fuzzyConsecutiveBonus = 16
	fuzzyGapPenalty       = 1
	fuzzyGapPenaltyCap    = 8
)

// NoMatch is the Score of a query the haystack does not contain.
const NoMatch = math.MinInt

// FuzzyMatch holds where a match lands and how good it is. Positions are
// byte offsets of the matched characters, in text order.
type FuzzyMatch struct {
	Positions []int
	Score     int
}

// MatchPositions matches query against haystack as a case-insensitive
// subsequence. The bool is false when there is no match. An empty query
// matches everything and scores 0.
func MatchPositions(haystack, query string) (FuzzyMatch, bool) {
	text := []rune(haystack)
	needle := []rune(strings.ToLower(query))
	if len(needle) == 0 {
		return FuzzyMatch{}, true
	}
	if len(needle) > len(text) {
		return FuzzyMatch{}, false
	}
	var match FuzzyMatch
	last := -1
	qi := 0
	for i, c := range text {
		if qi == len(needle) {
			break
		}
		if !eqIgnoreCase(c, needle[qi]) {
			if last >= 0 {
				match.Score -= min(fuzzyGapPenalty, fuzzyGapPenaltyCap)
			}
			continue
		}
		bonus := 0
		if i == 0 || !isAlphanumeric(text[i-1]) {
			bonus += fuzzyBoundaryBonus
		}
		if i > 0 && unicode.IsLower(text[i-1]) && unicode.IsUpper(c) {
			bonus += fuzzyCamelBonus
		}
		if i > 0 && last == i-1 {
			bonus += fuzzyConsecutiveBonus
		}
		match.Score += bonus
		match.Positions = append(match.Positions, byteOffset(text, i))
		last = i
		qi++
	}
	if qi < len(needle) {
		return FuzzyMatch{}, false
	}
	return match, true
}

// Score returns the match score, or NoMatch.
func Score(haystack, query string) int {
	match, ok := MatchPositions(haystack, query)
	if !ok {
		return NoMatch
	}
	return match.Score
}

// Matches reports whether the query matches the haystack.
func Matches(haystack, query string) bool {
	_, ok := MatchPositions(haystack, query)
	return ok
}

// Filter returns the indices of the items that match the query, in input
// order. The picker keeps registry order, so this does not re-rank.
func Filter(items []string, query string) []int {
	out := make([]int, 0, len(items))
	for i, text := range items {
		if Matches(text, query) {
			out = append(out, i)
		}
	}
	return out
}

func eqIgnoreCase(a, b rune) bool {
	return a == b || unicode.ToLower(a) == unicode.ToLower(b)
}

func isAlphanumeric(r rune) bool {
	return unicode.IsLetter(r) || unicode.IsDigit(r)
}

// byteOffset returns the byte offset of the character at index i.
func byteOffset(text []rune, i int) int {
	offset := 0
	for _, r := range text[:i] {
		offset += utf8.RuneLen(r)
	}
	return offset
}
