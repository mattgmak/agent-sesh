package picker

import (
	"fmt"
	"strings"
	"testing"

	"charm.land/lipgloss/v2"
	"charm.land/lipgloss/v2/compat"
	"github.com/charmbracelet/colorprofile"
	"github.com/charmbracelet/x/ansi"

	"github.com/mattgmak/agent-sesh/internal/registry"
)

func setANSI256(t *testing.T) {
	compat.Profile = colorprofile.ANSI256
	t.Cleanup(func() { compat.Profile = colorprofile.Ascii })
}

func TestFuzzyEmptyQuery(t *testing.T) {
	if Score("anything", "") != 0 {
		t.Fatalf("empty query should score 0, got %d", Score("anything", ""))
	}
	match, ok := MatchPositions("abc", "")
	if !ok || len(match.Positions) != 0 {
		t.Fatalf("empty query should match with no positions, got %+v %v", match, ok)
	}
	if got := Filter([]string{"a", "b"}, ""); len(got) != 2 {
		t.Fatalf("empty query should keep every item, got %v", got)
	}
}

func TestFuzzySubsequenceInOrder(t *testing.T) {
	if !Matches("foobar", "fbr") {
		t.Fatal("fbr should match foobar")
	}
	if Matches("foobar", "bfr") {
		t.Fatal("bfr should not match foobar out of order")
	}
	if Score("foobar", "xyz") != NoMatch {
		t.Fatalf("expected NoMatch, got %d", Score("foobar", "xyz"))
	}
	if Matches("abc", "abcd") {
		t.Fatal("longer query than text should not match")
	}
}

func TestFuzzyIgnoresCase(t *testing.T) {
	if !Matches("MyBranch", "mb") || !Matches("mybranch", "MB") {
		t.Fatal("case should not matter")
	}
	a, _ := MatchPositions("MyBranch", "MB")
	b, _ := MatchPositions("mybranch", "mb")
	if fmt.Sprint(a.Positions) != fmt.Sprint(b.Positions) {
		t.Fatalf("positions differ across case: %v vs %v", a.Positions, b.Positions)
	}
}

func TestFuzzyBonuses(t *testing.T) {
	hump, _ := MatchPositions("myBranchName", "mbn")
	mid, _ := MatchPositions("myxxbranchname", "mbn")
	if hump.Score <= mid.Score {
		t.Fatalf("camel hump should outrank mid-word: %d vs %d", hump.Score, mid.Score)
	}
	edge, _ := MatchPositions("auth-login", "al")
	if !Matches("auth-login", "al") || edge.Score <= Score("xxauthlogin", "al") {
		t.Fatal("boundary should outrank a later match")
	}
	run, _ := MatchPositions("agent-sesh", "ses")
	gapped, _ := MatchPositions("s-e-s-h-x", "ses")
	if run.Score <= gapped.Score {
		t.Fatalf("consecutive run should outrank a gapped match: %d vs %d", run.Score, gapped.Score)
	}
	// Contiguous beats scattered even without bonuses.
	contig, _ := MatchPositions("xxabcxx", "abc")
	scatter, _ := MatchPositions("axbxcxx", "abc")
	if contig.Score <= scatter.Score {
		t.Fatalf("contiguous should outrank scattered: %d vs %d", contig.Score, scatter.Score)
	}
}

func TestFuzzyColumnsMultibyte(t *testing.T) {
	text := "ünïcøde branch"
	found, ok := MatchPositions(text, "ünb")
	if !ok {
		t.Fatal("expected match")
	}
	// Every glyph is one column, so columns equal rune indices.
	want := []int{0, 1, 8}
	if len(found.Positions) != len(want) {
		t.Fatalf("expected %v, got %v", want, found.Positions)
	}
	for i, p := range found.Positions {
		if p != want[i] {
			t.Fatalf("expected %v, got %v", want, found.Positions)
		}
	}
}

func TestFuzzyColumnsNerdFontIcon(t *testing.T) {
	// The nerd-font icon fills one terminal cell. A query after it must
	// report columns past the icon, not byte or rune indices.
	found, ok := MatchPositions("\U000F018D smoke", "sm")
	if !ok {
		t.Fatal("expected match")
	}
	want := []int{2, 3}
	if fmt.Sprint(found.Positions) != fmt.Sprint(want) {
		t.Fatalf("expected %v, got %v", want, found.Positions)
	}
}

func TestFuzzyColumnsWideGlyphInMatch(t *testing.T) {
	// 中 fills two columns. The characters after it shift by two.
	found, ok := MatchPositions("ab中cd", "中c")
	if !ok {
		t.Fatal("expected match")
	}
	want := []int{2, 4}
	if fmt.Sprint(found.Positions) != fmt.Sprint(want) {
		t.Fatalf("expected %v, got %v", want, found.Positions)
	}
}

func TestFuzzyColumnsCombiningMark(t *testing.T) {
	// A combining mark adds no column. The next character keeps its column.
	found, ok := MatchPositions("e\u0301x", "ex")
	if !ok {
		t.Fatal("expected match")
	}
	want := []int{0, 1}
	if fmt.Sprint(found.Positions) != fmt.Sprint(want) {
		t.Fatalf("expected %v, got %v", want, found.Positions)
	}
}

// highlightedRuns returns the visible characters inside fuzzyHighlightStyle.
func highlightedRuns(line string) []string {
	const open = "\x1b[1;48;5;8m"
	var runs []string
	for _, part := range strings.Split(line, open)[1:] {
		run, _, _ := strings.Cut(part, "\x1b[m")
		runs = append(runs, run)
	}
	return runs
}

func TestHighlightFuzzyNerdIconAndWideGlyph(t *testing.T) {
	setANSI256(t)
	line := "\U000F018D a中b"
	out := highlightFuzzy(line, "中b")
	runs := highlightedRuns(out)
	if len(runs) != 1 || runs[0] != "中b" {
		t.Fatalf("expected one run %q, got %q", "中b", runs)
	}
	if StringWidth(out) != StringWidth(line) {
		t.Fatalf("highlight changed width: %d vs %d", StringWidth(out), StringWidth(line))
	}
}

func TestHighlightFuzzySpansWrapBoundary(t *testing.T) {
	setANSI256(t)
	s := registry.Session{
		TmuxSession: "demo",
		Branch:      "feature/wide-branch-extra",
		LastPrompt:  "wide branch work",
	}
	lines := formatSessionEntryFuzzy("widebranch")(s, 16)
	if len(lines) < 2 {
		t.Fatalf("expected the entry to wrap, got %d lines: %q", len(lines), lines)
	}
	var marked []string
	for _, line := range lines {
		marked = append(marked, highlightedRuns(line)...)
	}
	joined := strings.Join(marked, "")
	if !strings.Contains(joined, "wide") {
		t.Fatalf("wrap split the match, marked runs: %q", marked)
	}
}

func TestFuzzyFilterKeepsInputOrder(t *testing.T) {
	items := []string{"alpha", "beta", "gamma-x", "delta"}
	got := Filter(items, "a")
	want := []int{0, 1, 2, 3}
	if len(got) != len(want) {
		t.Fatalf("expected %v, got %v", want, got)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Fatalf("expected %v, got %v", want, got)
		}
	}
}

func TestHighlightFuzzyMarksMatchedCharsOnly(t *testing.T) {
	setANSI256(t)
	line := "\x1b[38;5;13;1mp\x1b[0m e2e-work"
	out := highlightFuzzy(line, "e2e")

	const open = "\x1b[1;48;5;8m"
	parts := strings.Split(out, open)
	if len(parts) != 2 {
		t.Fatalf("expected one highlighted run, got %d parts: %q", len(parts), out)
	}
	run, _, _ := strings.Cut(parts[1], "\x1b[m")
	if run != "e2e" {
		t.Fatalf("expected highlighted run %q, got %q", "e2e", run)
	}
	if lipgloss.Width(out) != lipgloss.Width(line) {
		t.Fatalf("highlight changed width: %d vs %d", lipgloss.Width(out), lipgloss.Width(line))
	}
}

func TestHighlightFuzzyMiddleMatchPreservesRowText(t *testing.T) {
	// The match sits in the middle of the row, not at the start or the end.
	// Highlighting must keep every character and repaint only the matched run.
	setANSI256(t)
	line := "pi smoke frames 1.1"
	out := highlightFuzzy(line, "sm")
	if ansi.Strip(out) != line {
		t.Fatalf("row text changed: %q vs %q", ansi.Strip(out), line)
	}
	runs := highlightedRuns(out)
	if len(runs) != 1 || runs[0] != "sm" {
		t.Fatalf("expected one run %q, got %q", "sm", runs)
	}
}

func TestHighlightFuzzyNoMatchKeepsLine(t *testing.T) {
	setANSI256(t)
	line := "\x1b[38;5;13mp\x1b[0m e2e"
	if out := highlightFuzzy(line, "zzz"); out != line {
		t.Fatalf("no-match query should leave the line alone, got %q", out)
	}
}

func TestFormatSessionEntryFuzzyHighlights(t *testing.T) {
	setANSI256(t)
	s := sampleSessions()[0]
	lines := formatSessionEntryFuzzy("agent")(s, 120)
	found := false
	for _, line := range lines {
		if strings.Contains(line, "48;5;8") {
			found = true
			break
		}
	}
	if !found {
		t.Fatalf("expected background highlight in entry, got %q", lines)
	}
}
