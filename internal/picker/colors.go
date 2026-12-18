package picker

import (
	"image/color"
	"os"
	"strings"

	"charm.land/lipgloss/v2"
	"charm.land/lipgloss/v2/compat"
	"github.com/charmbracelet/colorprofile"

	"github.com/mattgmak/agent-sesh/internal/registry"
)

var (
	// Entry element styles — each meta chunk gets its own hue for quick scanning.
	sessionStyle = lipgloss.NewStyle().Foreground(lipgloss.ANSIColor(15)).Bold(true)
	// User-set pi session name (/name); bright magenta is unused by other chunks.
	sessionNameStyle   = lipgloss.NewStyle().Foreground(lipgloss.ANSIColor(13)).Bold(true)
	paneStyle          = lipgloss.NewStyle().Foreground(lipgloss.ANSIColor(3))
	agentStyle         = lipgloss.NewStyle().Foreground(lipgloss.Color("135"))
	modelStyle         = lipgloss.NewStyle().Foreground(lipgloss.ANSIColor(3))
	branchStyle        = lipgloss.NewStyle().Foreground(lipgloss.ANSIColor(14)).Bold(true)
	toolStyle          = lipgloss.NewStyle().Foreground(lipgloss.ANSIColor(5)).Bold(true)
	subagentCountStyle = lipgloss.NewStyle().Foreground(lipgloss.ANSIColor(5)).Bold(true)
	bgJobCountStyle    = lipgloss.NewStyle().Foreground(lipgloss.ANSIColor(4)).Bold(true)
	cwdStyle           = lipgloss.NewStyle().Foreground(lipgloss.ANSIColor(4)).Faint(true)
	promptStyle        = lipgloss.NewStyle().Foreground(lipgloss.ANSIColor(7)).Faint(true)

	dimStyle   = lipgloss.NewStyle().Foreground(lipgloss.ANSIColor(8)).Faint(true)
	faintStyle = lipgloss.NewStyle().Faint(true)

	// fuzzyHighlightStyle marks the characters a typed query matched: grey
	// background plus bold. The chunk style re-applies its own foreground
	// after the highlight reset, so each chunk keeps its hue.
	fuzzyHighlightStyle = lipgloss.NewStyle().Background(lipgloss.ANSIColor(8)).Bold(true)

	// outerFrameStyle paints the rounded chrome frame; 59 and the 145 label
	// match the fzf border so both picker modes share one look.
	outerFrameStyle      = lipgloss.NewStyle().Foreground(lipgloss.Color("59"))
	outerFrameLabelStyle = lipgloss.NewStyle().Foreground(lipgloss.Color("145"))
)

// railRowStyle paints one scroll-rail row. The thumb row carries that row's
// status hue bold. The track row starts from a fresh style, never from
// statusLabelStyle: that map sets bold on every non-idle status, and the
// inherited bold would make the faint track read as heavy as the thumb.
func railRowStyle(status registry.Status, thumb bool) lipgloss.Style {
	if thumb {
		return lipgloss.NewStyle().Foreground(railHue(status)).Bold(true)
	}
	return lipgloss.NewStyle().Foreground(lipgloss.ANSIColor(railTrackHue)).Faint(true)
}

// railReset clears every SGR attribute. The entry text sits directly in front
// of the rail cell and often fills the whole line, so the rail cell would
// inherit the entry's bold or faint. A bold or faint the rail row does not ask
// for is the hue leak: the block reads heavy on a track row.
const railReset = "\x1b[0m"

// railCell paints one scroll-rail cell. The reset in front stops the entry
// attributes from bleeding in, and the reset lipgloss appends stops the rail
// style from bleeding out into the preview separator.
func railCell(status registry.Status, thumb bool) string {
	glyph := railTrackGlyph
	if thumb {
		glyph = railThumbGlyph
	}
	return railReset + railRowStyle(status, thumb).Render(glyph)
}

// railHue maps a status to the rail thumb hue. Same table as
// statusLabelStyles, minus the intensity.
func railHue(status registry.Status) color.Color {
	switch status {
	case registry.StatusHalted:
		return lipgloss.ANSIColor(1)
	case registry.StatusAwaitingInput:
		return lipgloss.Color("220")
	case registry.StatusUnknown:
		return lipgloss.ANSIColor(6)
	case registry.StatusIdle:
		return lipgloss.ANSIColor(8)
	default:
		return lipgloss.ANSIColor(2)
	}
}

func initTerminalColors() {
	profile := detectColorProfile()
	compat.Profile = profile
	lipgloss.Writer.Profile = profile
}

func detectColorProfile() colorprofile.Profile {
	if os.Getenv("NO_COLOR") != "" {
		return colorprofile.Ascii
	}
	var profile colorprofile.Profile
	if forced, ok := colorProfileFromEnv(); ok {
		profile = forced
	} else {
		profile = colorprofile.Detect(os.Stdout, os.Environ())
	}
	// Cap at 256: the 256 table follows the user terminal palette, while the
	// 16-entry xterm RGB table overrides it and shifts every hue.
	if profile == colorprofile.TrueColor {
		return colorprofile.ANSI256
	}
	return profile
}

func colorProfileFromEnv() (colorprofile.Profile, bool) {
	term := os.Getenv("TERM")
	colorTerm := strings.ToLower(os.Getenv("COLORTERM"))
	switch {
	case colorTerm == "truecolor" || colorTerm == "24bit":
		return colorprofile.TrueColor, true
	case strings.Contains(term, "256color"):
		return colorprofile.ANSI256, true
	case strings.Contains(term, "color"), strings.Contains(term, "ansi"):
		return colorprofile.ANSI, true
	default:
		return colorprofile.Ascii, false
	}
}

func gutterStyleFor(status registry.Status, selected bool) lipgloss.Style {
	s := statusLabelStyle(status)
	if selected {
		return s.Background(lipgloss.ANSIColor(15)).UnsetFaint()
	}
	return s.Faint(true)
}

var statusLabelStyles = map[registry.Status]lipgloss.Style{
	registry.StatusWorking:          lipgloss.NewStyle().UnsetBackground().Foreground(lipgloss.ANSIColor(2)).Bold(true),
	registry.StatusToolCall:         lipgloss.NewStyle().UnsetBackground().Foreground(lipgloss.ANSIColor(2)).Bold(true),
	registry.StatusSubagentsRunning: lipgloss.NewStyle().UnsetBackground().Foreground(lipgloss.ANSIColor(2)).Bold(true),
	registry.StatusBgJobsRunning:    lipgloss.NewStyle().UnsetBackground().Foreground(lipgloss.ANSIColor(2)).Bold(true),
	registry.StatusHalted:           lipgloss.NewStyle().UnsetBackground().Foreground(lipgloss.ANSIColor(1)).Bold(true),
	registry.StatusAwaitingInput:    lipgloss.NewStyle().UnsetBackground().Foreground(lipgloss.Color("220")).Bold(true),
	registry.StatusUnknown:          lipgloss.NewStyle().UnsetBackground().Foreground(lipgloss.ANSIColor(6)).Bold(true),
	registry.StatusIdle:             lipgloss.NewStyle().UnsetBackground().Foreground(lipgloss.ANSIColor(8)),
}

func statusLabelStyle(status registry.Status) lipgloss.Style {
	if style, ok := statusLabelStyles[status]; ok {
		return style
	}
	return statusLabelStyles[registry.StatusIdle]
}
