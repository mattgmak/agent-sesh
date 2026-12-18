package picker

import (
	"strings"
	"unicode/utf8"

	"charm.land/lipgloss/v2"

	"github.com/mattgmak/agent-sesh/internal/registry"
)

const (
	footerLines           = 4
	fallbackVisibleCount  = 5
	maxListWidth          = 60
	minListWidth          = 40
	previewSeparatorCol   = "│"
	previewSeparatorWidth = 1
	previewWidthPct       = 40
	previewMinWidth       = 80
	listGutterWidth       = 1
	listEntryGap          = " "
)

func layoutWidth(width int) int {
	if width < 1 {
		return 1
	}
	return width
}

func layoutHeight(height int) int {
	if height < 1 {
		return 1
	}
	return height
}

func visibleCount(height int) int {
	available := height - footerLines
	if available < 1 {
		return fallbackVisibleCount
	}
	return available
}

func previewActive(width int) bool {
	return width >= previewMinWidth
}

// previewChrome is the column cost of the preview: the separator column.
func previewChrome() int {
	return previewSeparatorWidth
}

func previewInnerWidth(cols int) int {
	w := cols - previewSeparatorWidth
	if w < 1 {
		return 1
	}
	return w
}

func previewInnerHeight(rows int) int {
	if rows < 1 {
		return 1
	}
	return rows
}

func splitActive(width, height int, hasSessions bool) bool {
	return hasSessions && previewActive(width) && previewCols(width) > 0 && height >= footerLines+minListRows()
}

func minListRows() int {
	return 4
}

func previewCols(width int) int {
	if !previewActive(width) {
		return 0
	}
	cols := width * previewWidthPct / 100
	if rest := width - maxListWidth; rest > cols {
		cols = rest
	}
	if max := width - minListWidth; cols > max {
		cols = max
	}
	if cols <= previewChrome() {
		return 0
	}
	return cols
}

// previewColsFor sizes the preview column to the pane it shows. The column
// matches the pane when the terminal has room, so a captured row never wraps or
// truncates. A narrower terminal gives the preview its whole remaining width and
// truncates instead. paneWidth 0 keeps the width-only heuristic.
func previewColsFor(width, paneWidth int) int {
	cols := previewCols(width)
	if cols == 0 || paneWidth <= 0 {
		return cols
	}
	if want := paneWidth + previewChrome(); want < cols {
		cols = want
	}
	return cols
}

func contentWidth(totalWidth int) int {
	w := totalWidth - previewCols(totalWidth)
	if w < 30 {
		w = minListWidth
	}
	if w > maxListWidth {
		w = maxListWidth
	}
	return w
}

func listWindow(cursor, offset, itemCount, visible int) (newOffset, end int) {
	if itemCount == 0 {
		return 0, 0
	}
	if cursor >= itemCount {
		cursor = itemCount - 1
	}
	if cursor < offset {
		offset = cursor
	}
	if cursor >= offset+visible {
		offset = cursor - visible + 1
	}
	end = offset + visible
	if end > itemCount {
		end = itemCount
	}
	return offset, end
}

// renderItemRange picks a subset of items to format. Row scrolling still
// happens later; this bounds lipgloss work to roughly the visible row budget.
func renderItemRange(itemCount, cursor, visibleRows int) (lo, hi int) {
	if itemCount == 0 {
		return 0, 0
	}
	if itemCount <= visibleRows+4 {
		return 0, itemCount
	}
	lo, hi = listWindow(cursor, 0, itemCount, visibleRows+2)
	return lo, hi
}

type listRenderOpts struct {
	showCursor bool
	emptyText  string
	// scrollRail adds a one-column scrollbar at the right edge of the list.
	scrollRail bool
}

// Rail glyphs: one solid block per row. The thumb rows carry the status hue
// bold and the track rows stay grey dim, so the hue owns only the rows the
// thumb owns. A block fills the whole cell, so the rail reads as one bar and
// not as a hair.
const (
	railTrackGlyph = "█"
	railThumbGlyph = "█"
)

// railTrackHue is the grey the track and the padding rows use. The row
// status hue must not bleed onto a rail row the thumb does not own.
const railTrackHue = 8

// railGeometry returns the thumb height and its first rail row.
//
// The thumb marks the entry the cursor selects. Its height is that entry's
// row height and its rail row is the cursor row shifted by the window top.
// A thumb sized by the visible fraction swallows the whole rail as soon as
// the list fits the window, and then the status hue owns every rail row
// instead of one segment. `total` sizes the fallback thumb when the cursor
// owns no row.
func railGeometry(total, visible, top, cursorRow, cursorRows int) (thumb, start int) {
	if visible < 1 {
		return 0, 0
	}
	if total < 1 {
		total = 1
	}
	if cursorRows < 1 {
		cursorRows = visible * visible / total
	}
	thumb = cursorRows
	if thumb < 1 {
		thumb = 1
	}
	if thumb > visible {
		thumb = visible
	}
	start = cursorRow - top
	if start < 0 {
		start = 0
	}
	if start > visible-thumb {
		start = visible - thumb
	}
	return thumb, start
}

// scrollRail renders the scrollbar column. `cursorRow` and `cursorRows` name
// the row range of the entry the cursor selects.
func scrollRail(rowStatuses []registry.Status, total, visible, top, padTop, cursorRow, cursorRows int) []string {
	if visible < 1 {
		return nil
	}
	thumb, start := railGeometry(total, visible, top, cursorRow, cursorRows)
	rail := make([]string, visible)
	for i := range rail {
		// A padding row owns no list row, so it keeps the idle hue and the
		// status hue never reaches it.
		status := registry.StatusIdle
		if i >= padTop {
			idx := top + i - padTop
			if idx >= 0 && idx < len(rowStatuses) {
				status = rowStatuses[idx]
			}
		}
		if i >= start && i < start+thumb {
			rail[i] = railCell(status, true)
		} else {
			rail[i] = railCell(status, false)
		}
	}
	return rail
}

// renderOuterFrame wraps the picker body in the rounded gray frame that the
// fzf path draws natively, so both modes share one chrome.
func renderOuterFrame(content string, width int) string {
	if width < 6 {
		return content
	}
	inner := width - 2
	label := " agent-sesh "
	if len(label) > inner-1 {
		label = "─"
	}
	lines := strings.Split(strings.TrimSuffix(content, "\n"), "\n")
	labelRunes := utf8.RuneCountInString(label)
	pad := inner - labelRunes
	left := pad / 2
	if left < 0 {
		left = 0
	}
	right := pad - left
	if right < 0 {
		right = 0
	}
	// fzf centers the label in the top border; mirror that.
	out := []string{
		outerFrameStyle.Render("╭") + strings.Repeat("─", left) +
			outerFrameLabelStyle.Render(label) +
			outerFrameStyle.Render(strings.Repeat("─", right)+"╮"),
	}
	for _, line := range lines {
		runes := []rune(line)
		for StringWidth(line) > inner && len(runes) > 0 {
			runes = runes[:len(runes)-1]
			line = string(runes)
		}
		// The rune trim above cuts the tail, and the tail carries the reset a
		// rail or entry style closed with. Re-add it, or that style owns the
		// frame border cells that follow.
		line = ensureResetSuffix(line)
		pad := inner - StringWidth(line)
		if pad < 0 {
			pad = 0
		}
		out = append(out, "│"+line+strings.Repeat(" ", pad)+"│")
	}
	out = append(out, outerFrameStyle.Render("╰"+strings.Repeat("─", inner)+"╯"))
	for i := 1; i < len(out)-1; i++ {
		out[i] = outerFrameStyle.Render(out[i])
	}
	return strings.Join(out, "\n")
}

func truncateLine(line string, width int) string {
	return truncateANSI(line, width)
}

func renderListGutter(selected bool, status registry.Status) string {
	return gutterStyleFor(status, selected).Render(strings.Repeat("▌", listGutterWidth))
}

var listEntryGapWidth = StringWidth(listEntryGap)

// previewBodyStyle renders preview text with no border and no padding. The
// separator column carries the visual break, so the preview keeps every column
// it owns for content.
var previewBodyStyle = lipgloss.NewStyle().UnsetBackground()

// previewSeparatorStyle is the vertical rule between the list and the preview.
var previewSeparatorStyle = lipgloss.NewStyle().UnsetBackground().
	Foreground(lipgloss.ANSIColor(8))

const (
	memoTagClip uint8 = iota
	memoTagPaneBody
	memoTagPaneLoading
	memoTagPaneError
)

func renderListFrame(
	items []registry.Session,
	cursor int,
	visible int,
	lineWidth int,
	opts listRenderOpts,
	renderEntry func(session registry.Session, width int) []string,
) string {
	if visible < 1 {
		return ""
	}

	if len(items) == 0 {
		empty := opts.emptyText
		if empty == "" {
			empty = formatEmptyListMessage(false)
		}
		return formatAnchoredBody(visible, strings.Split(empty, "\n"))
	}

	type entryBlock struct {
		itemIndex int
		lines     []string
	}

	renderLo, renderHi := renderItemRange(len(items), cursor, visible)
	renderItems := items[renderLo:renderHi]
	localCursor := cursor - renderLo

	railWidth := 0
	if opts.scrollRail {
		railWidth = 1
	}

	blocks := make([]entryBlock, len(renderItems))
	allRows := make([]string, 0, len(renderItems)*3)
	rowStatuses := make([]registry.Status, 0, len(renderItems)*3)
	rowStarts := make([]int, len(renderItems))

	for i := len(renderItems) - 1; i >= 0; i-- {
		item := renderItems[i]
		selected := opts.showCursor && i == localCursor

		gutter := renderListGutter(selected, item.DisplayStatus())
		gutterWidth := StringWidth(gutter)
		bodyWidth := lineWidth - gutterWidth - listEntryGapWidth - railWidth
		if bodyWidth < 1 {
			bodyWidth = lineWidth
		}

		entryLines := renderEntry(item, bodyWidth)
		styled := make([]string, 0, len(entryLines))
		for _, part := range entryLines {
			line := gutter + listEntryGap + part
			styled = append(styled, line)
		}
		rowStarts[i] = len(allRows)
		blocks[i] = entryBlock{itemIndex: renderLo + i, lines: styled}
		allRows = append(allRows, styled...)
		for range styled {
			rowStatuses = append(rowStatuses, item.DisplayStatus())
		}
		if i > 0 {
			allRows = append(allRows, "")
			rowStatuses = append(rowStatuses, registry.StatusIdle)
		}
	}
	// rowStatuses stays in allRows order. The loop above runs bottom-up, but
	// it appends to both slices in the same order, so a flip here would put
	// the status of the mirrored row on the rail row.

	if len(allRows) == 0 {
		return strings.Repeat("\n", visible-1)
	}

	cursorStart := rowStarts[localCursor]
	cursorEnd := cursorStart + len(blocks[localCursor].lines)

	start := len(allRows) - visible
	if start < 0 {
		start = 0
	}
	if cursorStart < start {
		start = cursorStart
	}
	if cursorEnd > start+visible {
		start = cursorEnd - visible
	}
	if start < 0 {
		start = 0
	}

	end := start + visible
	if end > len(allRows) {
		end = len(allRows)
	}
	window := allRows[start:end]

	padTop := visible - len(window)
	lines := make([]string, 0, visible)
	for i := 0; i < padTop; i++ {
		lines = append(lines, "")
	}
	lines = append(lines, window...)
	for len(lines) < visible {
		lines = append(lines, "")
	}
	if len(lines) > visible {
		lines = lines[:visible]
	}
	if opts.scrollRail && lineWidth > 1 {
		rail := scrollRail(rowStatuses, len(allRows), visible, start, padTop,
			cursorStart, cursorEnd-cursorStart)
		for i := range lines {
			pad := lineWidth - 1 - StringWidth(lines[i])
			if pad < 0 {
				pad = 0
			}
			lines[i] += strings.Repeat(" ", pad) + rail[i]
		}
	}
	return strings.Join(lines, "\n")
}

func renderPreviewPane(content string, cols, rows int, previewErr error, loading bool) string {
	tag, aux := memoTagPaneBody, ""
	switch {
	case previewErr != nil:
		tag, aux = memoTagPaneError, previewErr.Error()
	case loading:
		tag = memoTagPaneLoading
	}

	dims := memoDims{width: cols, height: rows}
	key := memoKey(content, dims, tag, aux)
	if out, ok := paneMemo.get(content, aux, key, dims, tag); ok {
		return out
	}
	out := renderPreviewPaneUncached(content, cols, rows, previewErr, loading)
	paneMemo.put(content, aux, key, dims, tag, out)
	return out
}

func renderPreviewPaneUncached(content string, cols, rows int, previewErr error, loading bool) string {
	faint := faintStyle
	var body string
	switch {
	case previewErr != nil:
		body = faint.Render("Preview unavailable: " + previewErr.Error())
	case loading:
		body = faint.Render("Loading preview...")
	case strings.TrimSpace(content) == "":
		body = faint.Render("No preview")
	default:
		body = clipLines(content, previewInnerWidth(cols), previewInnerHeight(rows))
	}

	block := previewBodyStyle.
		Width(previewInnerWidth(cols)).
		Height(previewInnerHeight(rows)).
		Render(body)
	return withSeparator(block, previewInnerHeight(rows))
}

// withSeparator prefixes every line of block with the vertical rule.
func withSeparator(block string, rows int) string {
	sep := previewSeparatorStyle.Render(previewSeparatorCol)
	lines := strings.Split(strings.TrimSuffix(block, "\n"), "\n")
	if len(lines) < rows {
		for len(lines) < rows {
			lines = append(lines, "")
		}
	}
	for i, line := range lines {
		lines[i] = sep + line
	}
	return strings.Join(lines, "\n")
}

func padFrame(content string, height int) string {
	if height < 1 {
		return content
	}
	lines := strings.Split(strings.TrimSuffix(content, "\n"), "\n")
	for len(lines) < height {
		lines = append(lines, "")
	}
	if len(lines) > height {
		lines = lines[:height]
	}
	return strings.Join(lines, "\n")
}

func loadingLine(text string) string {
	return faintStyle.Render("  " + text)
}

func formatAnchoredBody(visible int, contentLines []string) string {
	if visible < 1 {
		return ""
	}
	if len(contentLines) > visible {
		contentLines = contentLines[len(contentLines)-visible:]
	}
	padTop := visible - len(contentLines)
	lines := make([]string, 0, visible)
	for i := 0; i < padTop; i++ {
		lines = append(lines, "")
	}
	lines = append(lines, contentLines...)
	return strings.Join(lines, "\n")
}

func formatEmptyListMessage(noMatches bool) string {
	if noMatches {
		return faintStyle.Render("  No matching sessions") + "\n" + dimStyle.Render("  Try a different filter")
	}
	return dimStyle.Render("  "+iconSession+"  No sessions") + "\n" + dimStyle.Render("  Start an agent in tmux")
}

func formatLoadingBody(visible int, text string) string {
	return formatAnchoredBody(visible, []string{loadingLine(text)})
}
