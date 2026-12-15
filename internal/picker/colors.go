package picker

import (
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

	// railThumbStyle paints the scrollbar thumb; dimStyle paints the track.
	railThumbStyle = lipgloss.NewStyle().Foreground(lipgloss.ANSIColor(8)).Faint(true)
)

func initTerminalColors() {
	profile := detectColorProfile()
	compat.Profile = profile
	lipgloss.Writer.Profile = profile
}

func detectColorProfile() colorprofile.Profile {
	if os.Getenv("NO_COLOR") != "" {
		return colorprofile.Ascii
	}
	if forced, ok := colorProfileFromEnv(); ok {
		return forced
	}
	return colorprofile.Detect(os.Stdout, os.Environ())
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
