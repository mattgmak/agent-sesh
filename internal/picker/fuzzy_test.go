package picker

import (
	"fmt"
	"strings"
	"testing"

	"charm.land/lipgloss/v2"
	"charm.land/lipgloss/v2/compat"
	"github.com/charmbracelet/colorprofile"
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

func TestFuzzyByteOffsetsMultibyte(t *testing.T) {
	text := "ünïcøde branch"
	found, ok := MatchPositions(text, "ünb")
	if !ok {
		t.Fatal("expected match")
	}
	want := []int{0, 2, 11}
	if len(found.Positions) != len(want) {
		t.Fatalf("expected %v, got %v", want, found.Positions)
	}
	for i, p := range found.Positions {
		if p != want[i] {
			t.Fatalf("expected %v, got %v", want, found.Positions)
		}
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
