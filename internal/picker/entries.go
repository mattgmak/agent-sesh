package picker

import (
	"strconv"
	"strings"
	"unicode/utf8"

	"charm.land/lipgloss/v2"
	"charm.land/lipgloss/v2/compat"
	"github.com/charmbracelet/colorprofile"

	"github.com/mattgmak/agent-sesh/internal/config"
	"github.com/mattgmak/agent-sesh/internal/registry"
)

type metaChunk struct {
	icon  string
	text  string
	style lipgloss.Style
}

// isPlainASCII reports whether every byte is printable ASCII, where one byte
// is one cell and no escape or control sequence can appear.
func isPlainASCII(text string) bool {
	for i := 0; i < len(text); i++ {
		if text[i] < 0x20 || text[i] >= 0x7f {
			return false
		}
	}
	return true
}

// ellipsis cuts text to fit width cells, appending an ellipsis cell. Plain
// ASCII slices at the byte offset; any other text binary searches the longest
// fitting prefix, so wide, combining, emoji and ANSI input measures as before.
func ellipsis(text string, width int) string {
	if width < 1 {
		return "…"
	}
	if isPlainASCII(text) {
		if len(text) <= width {
			return text
		}
		if width == 1 {
			return "…"
		}
		return text[:width-1] + "…"
	}
	if StringWidth(text) <= width {
		return text
	}
	// The measured width only grows with the prefix, so binary search the longest
	// prefix that leaves one cell for the ellipsis. That is O(log n) measures
	// where dropping one rune per step was O(n^2) with a string per step.
	runes := []rune(text)
	limit := width - 1
	lo, hi := 0, len(runes)
	for lo < hi {
		mid := (lo + hi + 1) / 2
		if StringWidth(string(runes[:mid])) <= limit {
			lo = mid
		} else {
			hi = mid - 1
		}
	}
	if lo == 0 {
		return "…"
	}
	return string(runes[:lo]) + "…"
}

func shortCWD(path string) string {
	if path == "" {
		return ""
	}
	parts := strings.Split(strings.Trim(path, "/"), "/")
	if len(parts) <= 3 {
		return path
	}
	return "…/" + strings.Join(parts[len(parts)-3:], "/")
}

func renderStatusChunk(status registry.Status) string {
	return ensureResetSuffix(statusLabelStyle(status).Render(statusIcon(status) + " "))
}

func renderIconTextChunk(icon, text string, style lipgloss.Style, maxWidth int) string {
	text = strings.TrimSpace(text)
	if text == "" {
		return ""
	}
	if maxWidth < 1 {
		return ensureResetSuffix(style.Render(icon + " " + text))
	}

	iconPrefix := style.Render(icon + " ")
	iconWidth := StringWidth(iconPrefix)
	if iconWidth >= maxWidth {
		return ensureResetSuffix(truncateANSI(iconPrefix, maxWidth))
	}

	textBudget := maxWidth - iconWidth
	text = ellipsis(text, textBudget)
	rendered := style.Render(icon + " " + text)
	if StringWidth(rendered) > maxWidth {
		rendered = truncateANSI(rendered, maxWidth-1) + "…"
	}
	return ensureResetSuffix(rendered)
}

func buildMetaChunks(session registry.Session) []metaChunk {
	sessionName := strings.TrimSpace(session.TmuxSession)
	if sessionName == "" {
		sessionName = "?"
	}
	agent := strings.TrimSpace(session.Agent)
	if agent == "" {
		agent = config.DefaultAgent
	}

	chunks := make([]metaChunk, 0, 10)
	if piName := strings.TrimSpace(session.PiSessionName); piName != "" {
		chunks = append(chunks, metaChunk{icon: iconSessionName, text: piName, style: sessionNameStyle})
	}
	chunks = append(chunks, metaChunk{icon: iconSession, text: sessionName, style: sessionStyle})
	if paneLabel := sessionPaneLabel(session); paneLabel != "" {
		chunks = append(chunks, metaChunk{icon: iconPane, text: paneLabel, style: paneStyle})
	}
	chunks = append(chunks, metaChunk{icon: iconAgent, text: agent, style: agentStyle})
	if session.SubagentsRunning > 0 {
		chunks = append(chunks, metaChunk{icon: iconSubagentsRunning, text: strconv.Itoa(session.SubagentsRunning), style: subagentCountStyle})
	}
	if session.BgJobsRunning > 0 {
		chunks = append(chunks, metaChunk{icon: iconBgJobsRunning, text: strconv.Itoa(session.BgJobsRunning), style: bgJobCountStyle})
	}
	if model := strings.TrimSpace(session.Model); model != "" {
		chunks = append(chunks, metaChunk{icon: iconModel, text: model, style: modelStyle})
	}
	if branch := strings.TrimSpace(session.Branch); branch != "" {
		chunks = append(chunks, metaChunk{icon: iconBranch, text: branch, style: branchStyle})
	}
	if tool := strings.TrimSpace(session.ToolName); tool != "" {
		chunks = append(chunks, metaChunk{icon: iconToolCall, text: tool, style: toolStyle})
	}
	if cwd := shortCWD(strings.TrimSpace(session.CWD)); cwd != "" {
		chunks = append(chunks, metaChunk{icon: iconFolder, text: cwd, style: cwdStyle})
	}
	return chunks
}

func layoutMetaChunks(status registry.Status, chunks []metaChunk, width int) []string {
	if width < 1 {
		return nil
	}

	type piece struct {
		content  string
		width    int
		chunk    *metaChunk
		isStatus bool
	}

	pieces := make([]piece, 0, len(chunks)+1)
	statusContent := renderStatusChunk(status)
	if statusContent != "" {
		pieces = append(pieces, piece{content: statusContent, width: StringWidth(statusContent), isStatus: true})
	}
	for i := range chunks {
		chunk := chunks[i]
		content := renderIconTextChunk(chunk.icon, chunk.text, chunk.style, 0)
		if content == "" {
			continue
		}
		pieces = append(pieces, piece{content: content, width: StringWidth(content), chunk: &chunks[i]})
	}

	const sep = " "
	sepWidth := StringWidth(sep)

	var lines []string
	var current []piece
	used := 0

	flush := func() {
		if len(current) == 0 {
			return
		}
		parts := make([]string, len(current))
		for i, p := range current {
			parts[i] = p.content
		}
		lines = append(lines, ensureResetSuffix(strings.Join(parts, sep)))
		current = nil
		used = 0
	}

	renderAtWidth := func(p piece, lineWidth int) string {
		if p.isStatus {
			return renderStatusChunk(status)
		}
		if p.chunk == nil {
			return truncateANSI(p.content, lineWidth)
		}
		return renderIconTextChunk(p.chunk.icon, p.chunk.text, p.chunk.style, lineWidth)
	}

	renderExclusive := func(p piece) string {
		content := renderAtWidth(p, width)
		if StringWidth(content) > width {
			content = truncateANSI(content, width-1) + "…"
		}
		return ensureResetSuffix(content)
	}

	for _, p := range pieces {
		need := p.width
		if len(current) > 0 {
			need = used + sepWidth + p.width
		}

		if len(current) > 0 && need > width {
			// The chunk does not fit on the current line. If the line so far
			// only holds the status marker, keep it glued to the leading chunk
			// (the session name) and truncate that chunk to the remaining
			// budget. Truncating to the full width here would overflow the line
			// once the status icon and its space are prepended, so the terminal
			// wraps it.
			if len(current) == 1 && current[0].isStatus {
				if remaining := width - used - sepWidth; remaining >= 1 {
					content := renderAtWidth(p, remaining)
					if StringWidth(content) > remaining {
						content = truncateANSI(content, remaining-1) + "…"
					}
					used += sepWidth
					current = append(current, piece{content: ensureResetSuffix(content), width: StringWidth(content), chunk: p.chunk, isStatus: p.isStatus})
					used += StringWidth(content)
					continue
				}
			}
			flush()
		}

		// Chunks wider than the line always get their own row at the full width budget.
		if p.width > width {
			lines = append(lines, renderExclusive(p))
			continue
		}

		if len(current) > 0 {
			used += sepWidth
		}
		current = append(current, piece{content: p.content, width: p.width, chunk: p.chunk, isStatus: p.isStatus})
		used += p.width
	}
	flush()

	if len(lines) == 0 {
		return []string{""}
	}
	return lines
}

func formatPromptLine(session registry.Session, width int) string {
	prompt := strings.TrimSpace(session.LastPrompt)
	if prompt == "" {
		prompt = strings.TrimSpace(session.Title)
	}
	if prompt == "" {
		prompt = "(no prompt)"
	}
	// Prompts are free text and can contain line breaks. Collapse all
	// whitespace runs to a single space so the prompt always renders on one
	// line inside the entry block.
	prompt = strings.Join(strings.Fields(prompt), " ")
	return renderIconTextChunk(iconPrompt, prompt, promptStyle, width)
}

func formatSessionEntry(session registry.Session, width int) []string {
	meta := layoutMetaChunks(session.DisplayStatus(), buildMetaChunks(session), width)
	prompt := formatPromptLine(session, width)
	if prompt == "" {
		return meta
	}
	return append(meta, prompt)
}

func formatSessionLine(session registry.Session, width int) string {
	return strings.Join(formatSessionEntry(session, width), "\n")
}

// lineToken is one piece of a rendered line: an SGR escape sequence or a
// run of visible runes.
type lineToken struct {
	esc  bool
	text string
}

func splitLineTokens(line string) []lineToken {
	var toks []lineToken
	var visible strings.Builder
	flush := func() {
		if visible.Len() > 0 {
			toks = append(toks, lineToken{false, visible.String()})
			visible.Reset()
		}
	}
	for i := 0; i < len(line); {
		if line[i] == 0x1b {
			flush()
			j := i + 1
			for j < len(line) && line[j] != 'm' {
				j++
			}
			if j < len(line) {
				j++
			}
			toks = append(toks, lineToken{true, line[i:j]})
			i = j
			continue
		}
		r, size := utf8.DecodeRuneInString(line[i:])
		visible.WriteRune(r)
		i += size
	}
	flush()
	return toks
}

// highlightFuzzy wraps the characters query matches in fuzzyHighlightStyle.
// It runs after truncation: escapes carry no width, so the line keeps its
// width. Match positions are display columns, so the walk advances by
// RuneWidth, the same function the scorer used. The last active SGR sequence
// is re-applied after each highlighted run, so a meta chunk keeps its own
// foreground hue.
func highlightFuzzy(line, query string) string {
	if query == "" || compat.Profile == colorprofile.Ascii {
		return line
	}
	toks := splitLineTokens(line)
	var visible strings.Builder
	for _, tok := range toks {
		if !tok.esc {
			visible.WriteString(tok.text)
		}
	}
	match, ok := MatchPositions(visible.String(), query)
	if !ok {
		return line
	}
	matched := make(map[int]bool, len(match.Positions))
	for _, p := range match.Positions {
		matched[p] = true
	}

	var out strings.Builder
	active := ""
	off := 0
	col := 0
	runStart := -1
	flushRun := func() {
		if runStart < 0 {
			return
		}
		out.WriteString(fuzzyHighlightStyle.Render(visible.String()[runStart:off]))
		out.WriteString(active)
		runStart = -1
	}
	for _, tok := range toks {
		if tok.esc {
			flushRun()
			active = tok.text
			out.WriteString(tok.text)
			continue
		}
		for _, r := range tok.text {
			if matched[col] {
				if runStart < 0 {
					runStart = off
				}
			} else {
				if runStart >= 0 {
					flushRun()
				}
				out.WriteRune(r)
			}
			off += utf8.RuneLen(r)
			col += RuneWidth(r)
		}
	}
	flushRun()
	return ensureResetSuffix(out.String())
}

// formatSessionEntryFuzzy renders the entry like formatSessionEntry and then
// highlights the characters query matches on every line.
func formatSessionEntryFuzzy(query string) func(registry.Session, int) []string {
	return func(session registry.Session, width int) []string {
		lines := formatSessionEntry(session, width)
		for i := range lines {
			lines[i] = highlightFuzzy(lines[i], query)
		}
		return lines
	}
}
