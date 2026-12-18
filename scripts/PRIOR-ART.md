# Anti-residue research note

Research note for the preview-residue fix. The repo convention is subject-only
commit messages, so the findings live here.

## What mature pickers do

Every mature tmux picker and TUI app treats the preview region as a fixed-size
viewport the app fully owns. The app re-renders every cell of that region each
frame instead of appending to what is already on screen.

| Project | Technique |
| --- | --- |
| fzf `--preview` / `--preview-window` | Fixed-size preview window, full redraw per cursor move, own scroll state. |
| tmux-fzf-links, fzf-pane-switch | Pipe `tmux capture-pane -ep` into fzf; the fzf viewport sizes the capture. |
| sesh | Polls `sesh preview --watch {}` every 500 ms and re-renders. |
| lazygit / gocui | Keeps a viewBuffer per view, swaps an off-screen render atomically. |
| helix popup | Renders preview into a fixed popup area with its own scroll offset. |
| atuin, zoxide | Delegate the picker to fzf. |
| whoah-cli, pcr-developers/cli | Fixed ghosting fixed by a full-frame Clear plus ANSI stripping, because `buf.set_style` patches bg only and never touches symbols. |

## ratatui specifics

- `Terminal::draw` wipes the current buffer, runs the closure, then flushes a
  diff of current buffer against ratatui's OWN previous buffer, never the real
  screen. Any cell the app does not write carries stale content forward.
- `Cell` equality compares symbol, fg, bg, underline color and modifier.
- The idiomatic anti-residue move is a `Clear` widget rendered over the preview
  rect before drawing content. `terminal.clear()` clears both buffers and
  flickers.
- ratatui 0.30.1 had a style-only-diff regression (issue #2585): pin the
  version and test it.

## Technique adopted here

1. Capture with a fixed depth: `tmux capture-pane -e -p -t <target>`.
2. Normalise the capture at the source: drop trailing blank rows, trim trailing
   whitespace per line, keep the tail rows, clip to the inner width, pad every
   line to that width. One capture shape per target.
3. Store the padded block and rewrite every preview cell each draw, including
   the blank padding cells, so the diff sees a full rewrite.
4. Invalidate the stored block and the capture cache on resize, because the
   width is baked into the block.

The normalisation step is the part earlier projects do not name: a capture that
lands mid repaint holds two screens at once. Trimming and padding at ingest
gives one shape per target, so the stale head can never reach the screen.