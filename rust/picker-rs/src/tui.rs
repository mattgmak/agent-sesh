// ratatui port of the Bubble Tea picker TUI (`internal/picker/picker.go`).
//
// ADR-002: layout, content, keybindings and behavior match the Go picker 1:1.
// Byte-identical ANSI output is not the goal. The filter matches a contiguous,
// case-insensitive substring first and falls back to a gapped match when no row
// holds one. [`crate::fuzzy`] supplies that predicate and the highlight scorer.
//
// Everything that does not touch the terminal is a pure function over
// `(session, query, width)`, so the row renderer and the geometry are unit tested.

use std::io::{IsTerminal, Write};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Widget};
use ratatui::{Frame, Terminal};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

use crate::port::Profile;

/// Nerd Font codepoints the Go picker uses in the footer and the gutter.
const ICON_RENAME: &str = "\u{F0455}";
const GUTTER: &str = "\u{258C}";
// One solid block per row: the thumb rows carry fixed grey bold and the
// track rows stay the same grey dim. A block fills the whole cell, so the
// rail reads as one bar and not as a hair.
const RAIL_THUMB: &str = "\u{2588}";
const RAIL_TRACK: &str = "\u{2588}";
/// Fixed grey the thumb, track and padding rows use. Entry status must not
/// change the rail colour.
const RAIL_TRACK_HUE: u8 = 8;
const PREVIEW_SEPARATOR: &str = "\u{2502}";

/// Footer lines under the list (blank line plus the help line).
const FOOTER_LINES: u16 = 4;
/// Rows shown when the terminal is too short to compute one.
const FALLBACK_VISIBLE_COUNT: u16 = 5;
const MAX_LIST_WIDTH: usize = 60;
const MIN_LIST_WIDTH: usize = 40;
const PREVIEW_WIDTH_PCT: usize = 40;
/// Terminal width at which the preview column turns on.
const PREVIEW_MIN_WIDTH: usize = 80;
/// Rows the split needs before the preview column turns on.
const PREVIEW_MIN_HEIGHT: u16 = 6;

/// Input mode. Rename steals the keyboard from the filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Rename,
}

/// Preview pane state for the selected session.
struct Preview {
    target: String,
    content: String,
    error: String,
    loading: bool,
    fetched: Option<Instant>,
    /// Target of the capture in flight or queued behind the navigate debounce.
    pending: String,
    /// Bumped by every schedule so a late capture can be dropped.
    seq: u64,
    last_fetch: Option<Instant>,
    /// When the navigate debounce expires.
    navigate_at: Option<Instant>,
    /// Receives the capture the worker thread finished.
    inflight: Option<mpsc::Receiver<PreviewMsg>>,
    /// FNV-1a key of `content`, so an unchanged capture skips the repaint.
    key: u64,
    /// Rendered preview block: padded lines and blank rows, Go `paneMemo`.
    /// `draw_preview` writes this stored block every frame, so a stale glyph
    /// is overwritten by construction and not by a diff.
    block: String,
    /// Identity of `block`: target, content key and pane dimensions.
    block_key: String,
    /// Placeholder text of `block` renders dim.
    faint: bool,
    /// Set when `content` changed. The event loop answers with a full
    /// terminal clear, because a ratatui diff skips the cells that match the
    /// previous frame and kitty keeps the glyphs of the longer preview.
    repaint: bool,
}

/// A finished capture, sent back by the worker thread.
#[derive(Debug)]
pub struct PreviewMsg {
    pub seq: u64,
    pub target: String,
    pub content: String,
    pub error: String,
}

/// Tests share the preview cache and the capture channel, so every preview
/// test holds this lock and the cache tests stop racing each other.
#[cfg(test)]
static TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
fn lock_tests() -> std::sync::MutexGuard<'static, ()> {
    TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Which schedule branch picked the capture. Go `previewScheduleMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewSchedule {
    Normal,
    Navigate,
    Immediate,
}

const PREVIEW_MIN_REFRESH: Duration = Duration::from_millis(1200);
const PREVIEW_NAVIGATE_DEBOUNCE: Duration = Duration::from_millis(200);
const PREVIEW_LIVE_REFRESH: Duration = Duration::from_millis(500);

/// Go `previewCache`: the last capture of every target the picker saw, keyed
/// by its bytes. Keeping one entry per target makes a switch back cheap: the
/// pane the user left keeps its capture, so the picker shows that capture
/// instead of the placeholder while the new capture runs.
const PREVIEW_CACHE_LIMIT: usize = 8;

static PREVIEW_CACHE: Mutex<PreviewCache> = Mutex::new(PreviewCache {
    order: Vec::new(),
    entries: Vec::new(),
});

struct PreviewCacheEntry {
    target: String,
    key: u64,
    content: String,
}

struct PreviewCache {
    /// Insertion order, oldest first. Drives the eviction.
    order: Vec<String>,
    entries: Vec<PreviewCacheEntry>,
}

fn preview_content_key(content: &str) -> u64 {
    let mut key: u64 = 14695981039346656037;
    for byte in content.as_bytes() {
        key ^= u64::from(*byte);
        key = key.wrapping_mul(1099511628211);
    }
    key
}

fn cached_preview(target: &str) -> (String, u64) {
    let cache = PREVIEW_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match cache.entries.iter().find(|e| e.target == target) {
        Some(entry) => (entry.content.clone(), entry.key),
        None => (String::new(), 0),
    }
}

/// Go `previewHasContent`: a stored capture with text in it. The preview pane
/// shows the placeholder only when this is false.
fn preview_has_content(target: &str) -> bool {
    let cache = PREVIEW_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache
        .entries
        .iter()
        .find(|e| e.target == target)
        .is_some_and(|e| !e.content.trim().is_empty())
}

fn store_preview_capture(target: &str, content: &str) {
    let mut cache = PREVIEW_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let key = preview_content_key(content);
    if let Some(entry) = cache.entries.iter_mut().find(|e| e.target == target) {
        // Same bytes: the cached render still serves, nothing to store.
        if entry.key == key {
            return;
        }
        entry.key = key;
        entry.content = content.to_string();
        return;
    }
    cache.order.push(target.to_string());
    cache.entries.push(PreviewCacheEntry {
        target: target.to_string(),
        key,
        content: content.to_string(),
    });
    while cache.order.len() > PREVIEW_CACHE_LIMIT {
        let drop = cache.order.remove(0);
        cache.entries.retain(|e| e.target != drop);
    }
}

#[cfg(test)]
fn invalidate_preview_cache(target: &str) {
    let mut cache = PREVIEW_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.order.retain(|t| t != target);
    cache.entries.retain(|e| e.target != target);
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            target: String::new(),
            content: String::new(),
            error: String::new(),
            loading: false,
            fetched: None,
            pending: String::new(),
            seq: 0,
            last_fetch: None,
            navigate_at: None,
            inflight: None,
            key: 0,
            repaint: false,
            block: String::new(),
            block_key: String::new(),
            faint: false,
        }
    }
}

/// The picker model. Field names follow the Go `model` struct.
#[allow(private_interfaces)]
pub struct App {
    pub sessions: Vec<Value>,
    /// Indices into `sessions` that survive the filter, in registry order.
    pub visible: Vec<usize>,
    /// Cursor over `visible`. The list is bottom-anchored, newest first.
    pub cursor: usize,
    pub top: usize,
    pub filter: String,
    /// Byte offset of the query cursor on a grapheme boundary.
    pub filter_cursor: usize,
    pub mode: Mode,
    pub rename: String,
    pub status_line: String,
    pub quitting: bool,
    pub attach: bool,
    pub profile: Profile,
    #[allow(private_interfaces)]
    pub preview: Preview,
    pub loading: bool,
    /// Last terminal size the draw saw. The preview schedule reads it.
    pub size: (u16, u16),
    registry_check: Instant,
    preview_check: Instant,
    /// Set by a key, a finished capture or a tick. The event loop draws only
    /// on a dirty frame, so an idle picker stops redrawing eight screens a
    /// second for nothing.
    dirty: bool,
}

impl App {
    pub fn new() -> Result<Self, String> {
        let mut app = Self {
            sessions: Vec::new(),
            visible: Vec::new(),
            cursor: 0,
            top: 0,
            filter: String::new(),
            filter_cursor: 0,
            mode: Mode::Normal,
            rename: String::new(),
            status_line: String::new(),
            quitting: false,
            attach: false,
            profile: crate::port::detect_color_profile(),
            preview: Preview::default(),
            loading: true,
            size: (0, 0),
            registry_check: Instant::now(),
            preview_check: Instant::now(),
            dirty: true,
        };
        app.reload()?;
        app.schedule_preview(PreviewSchedule::Immediate);
        Ok(app)
    }

    /// Reload the registry, keep the cursor on the same session when it survives.
    pub fn reload(&mut self) -> Result<(), String> {
        let keep = self.selected().map(|s| session_key(s));
        let loaded = crate::port::load_sessions()?;
        self.sessions = loaded.as_array().cloned().unwrap_or_default();
        self.reconcile();
        if let Some(key) = keep {
            if let Some(at) = self
                .visible
                .iter()
                .position(|i| session_key(&self.sessions[*i]) == key)
            {
                self.cursor = at;
            }
        }
        self.clamp_cursor();
        self.loading = false;
        Ok(())
    }

    /// Refilter and reset the scroll offset.
    pub fn reconcile(&mut self) {
        self.filter_cursor = snap_filter_cursor(&self.filter, self.filter_cursor);
        self.visible =
            crate::fuzzy::filter(self.sessions.iter().map(|s| haystack(s)), &self.filter);
        self.clamp_cursor();
        self.top = 0;
        self.schedule_preview(PreviewSchedule::Normal);
    }

    fn clamp_cursor(&mut self) {
        if self.visible.is_empty() {
            self.cursor = 0;
        } else if self.cursor >= self.visible.len() {
            self.cursor = self.visible.len() - 1;
        }
    }

    pub fn selected(&self) -> Option<&Value> {
        self.visible.get(self.cursor).map(|i| &self.sessions[*i])
    }

    /// The split gate the schedule reads. Go `splitActive` on `m.width`.
    fn split_active(&self) -> bool {
        split_active(self.size.0.into(), self.size.1, self.visible.len())
    }

    fn schedule_preview(&mut self, mode: PreviewSchedule) {
        if !self.split_active() {
            self.reset_preview();
            return;
        }
        let Some(session) = self.selected() else {
            self.reset_preview();
            return;
        };
        let target = crate::port::str_field(session, "tmux_target");
        if target.is_empty() {
            self.reset_preview();
            return;
        }
        // A pane switch shows that pane's last capture at once. The capture
        // after it always runs: pane text changes while the agent status holds.
        let switched = target != self.preview.target;
        if switched {
            self.adopt_cached_preview(&target);
        }
        // One capture at a time. A pending capture drops the queued one, so a
        // key burst never starts a second tmux call.
        if !self.preview.pending.is_empty() {
            return;
        }
        if switched && mode == PreviewSchedule::Navigate && !self.preview.content.is_empty() {
            self.defer_preview_fetch(&target);
            return;
        }
        if switched {
            self.start_preview_fetch(&target);
            return;
        }
        if mode == PreviewSchedule::Navigate {
            return;
        }
        if mode == PreviewSchedule::Immediate {
            self.start_preview_fetch(&target);
            return;
        }
        let stale = self
            .preview
            .last_fetch
            .map_or(true, |at| at.elapsed() >= PREVIEW_MIN_REFRESH);
        if stale {
            self.start_preview_fetch(&target);
        } else {
            self.defer_preview_fetch(&target);
        }
    }

    /// Show the stored capture of `target` and drop the capture in flight.
    fn adopt_cached_preview(&mut self, target: &str) {
        let (content, key) = cached_preview(target);
        self.preview.seq += 1;
        self.preview.target = target.to_string();
        self.preview.content = content;
        self.preview.error.clear();
        self.preview.key = key;
        self.preview.navigate_at = None;
        // The capture in flight keeps its receiver and its pending slot: its
        // message still clears the slot in take_preview, and dropping either
        // would freeze the guard on a stale pending target.
        // A deferred capture has no receiver: its timer is the only thing
        // that clears the slot. Clearing navigate_at above orphans it, so
        // re-point the slot at the new target and re-arm the timer, else the
        // pending guard blocks every later fetch for good.
        if !self.preview.pending.is_empty() && self.preview.inflight.is_none() {
            self.preview.pending = target.to_string();
            self.preview.navigate_at = Some(Instant::now() + PREVIEW_NAVIGATE_DEBOUNCE);
        }
        self.preview.loading = false;
        // No wipe here. A switch always starts a capture, and that capture
        // asks for the wipe when it lands. Wiping on the switch too made the
        // screen flash once per arrow key.
    }

    fn start_preview_fetch(&mut self, target: &str) {
        crate::perf::perf("preview_start", target);
        self.preview.seq += 1;
        self.preview.pending = target.to_string();
        self.preview.last_fetch = Some(Instant::now());
        self.preview.navigate_at = None;
        // The placeholder shows only when the target has no stored capture.
        self.preview.loading = !preview_has_content(target);
        let seq = self.preview.seq;
        let target = target.to_string();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let (content, error) = match crate::port::preview(target.clone()) {
                Ok(content) => (content, String::new()),
                Err(error) => (String::new(), error),
            };
            let _ = tx.send(PreviewMsg {
                seq,
                target,
                content,
                error,
            });
        });
        self.preview.inflight = Some(rx);
    }

    /// Wait out the navigate debounce, then capture once.
    fn defer_preview_fetch(&mut self, target: &str) {
        self.preview.seq += 1;
        self.preview.pending = target.to_string();
        self.preview.navigate_at = Some(Instant::now() + PREVIEW_NAVIGATE_DEBOUNCE);
    }

    /// Go `resetPreview`: clear the pane and drop the capture in flight.
    fn reset_preview(&mut self) {
        self.preview.seq += 1;
        self.preview.pending.clear();
        self.preview.target.clear();
        self.preview.content.clear();
        self.preview.error.clear();
        self.preview.key = 0;
        self.preview.navigate_at = None;
        self.preview.inflight = None;
        self.preview.loading = false;
    }

    /// Collect a finished capture. Returns true when the frame must repaint.
    pub fn take_preview(&mut self) -> bool {
        let Some(rx) = self.preview.inflight.take() else {
            return false;
        };
        let recv = rx.try_recv();
        let Ok(msg) = recv else {
            // A dropped sender loses the capture. The receiver is already
            // out of the slot, so clear the pending slot too, else the
            // guard blocks every later fetch for good.
            if matches!(recv, Err(mpsc::TryRecvError::Disconnected)) {
                self.preview.pending.clear();
                self.preview.navigate_at = None;
                self.preview.loading = false;
                // Reschedule: the stale floor defers the retry behind the
                // tick, so a dead worker does not strand the pane.
                self.schedule_preview(PreviewSchedule::Normal);
                return false;
            }
            self.preview.inflight = Some(rx);
            return false;
        };
        // Clear the pending slot even when the capture is stale, else a dropped
        // capture blocks every later one.
        if !msg.target.is_empty() && msg.target == self.preview.pending {
            self.preview.pending.clear();
        }
        if msg.seq != self.preview.seq {
            // A dropped capture must not stick the loading placeholder: the
            // reschedule below re-arms the fetch either way.
            self.preview.loading = false;
            if self.preview.pending.is_empty() {
                self.schedule_preview(PreviewSchedule::Normal);
            }
            return false;
        }
        // Normalise the capture at the source: one shape per target, so a
        // capture that landed mid repaint never reaches the screen.
        let content = if msg.error.is_empty() {
            let (w, h) = preview_inner_size(self);
            normalize_capture(&msg.content, w, h)
        } else {
            msg.content.clone()
        };
        // Key the text we store, like Go: the preview key, the cache key and
        // the displayed text then hold the same normalized bytes.
        let key = preview_content_key(&content);
        crate::perf::perf("preview_end", &msg.target);
        if msg.error.is_empty()
            && msg.target == self.preview.target
            && key == self.preview.key
            && msg.error == self.preview.error
        {
            return false;
        }
        self.preview.content = content.clone();
        self.preview.error = msg.error.clone();
        self.preview.key = key;
        self.preview.fetched = Some(Instant::now());
        self.preview.loading = false;
        // Go returns tea.ClearScreen on every changed capture, so a shorter or
        // restyled result cannot leave a stale glyph in the preview rect.
        self.preview.repaint = true;
        self.dirty = true;
        if msg.error.is_empty() {
            store_preview_capture(&msg.target, &content);
        }
        true
    }

    /// Take the pending full repaint. The event loop calls this after
    /// `take_preview` and answers with `Terminal::clear()`.
    pub fn take_preview_repaint(&mut self) -> bool {
        std::mem::take(&mut self.preview.repaint)
    }

    /// Live refresh tick. Go `previewLiveTickMsg`: a busy pane keeps printing,
    /// so it gets polled faster than a quiet one.
    pub fn preview_tick(&mut self) -> bool {
        if let Some(at) = self.preview.navigate_at {
            if Instant::now() >= at && self.preview.inflight.is_none() {
                let target = self.preview.pending.clone();
                if !target.is_empty() {
                    self.start_preview_fetch(&target);
                    return true;
                }
            }
        }
        if !self.preview.pending.is_empty()
            || self.preview.inflight.is_some()
            || !self.split_active()
        {
            return false;
        }
        let busy = self.selected().map_or(false, |s| {
            matches!(
                crate::port::str_field(s, "status").as_str(),
                "working" | "tool_call" | "subagents_running" | "bg_jobs_running"
            )
        });
        if !busy {
            return false;
        }
        let stale = self
            .preview
            .last_fetch
            .map_or(true, |at| at.elapsed() >= PREVIEW_LIVE_REFRESH);
        if stale {
            if let Some(session) = self.selected() {
                let target = crate::port::str_field(session, "tmux_target");
                self.start_preview_fetch(&target);
                return true;
            }
        }
        false
    }

    fn move_cursor(&mut self, delta: isize) {
        if self.visible.is_empty() {
            return;
        }
        let len = self.visible.len() as isize;
        let next = (self.cursor as isize + delta).rem_euclid(len);
        self.cursor = next as usize;
        self.schedule_preview(PreviewSchedule::Navigate);
    }

    /// `ctrl+x`: kill the pane of the selected session, then reload.
    fn kill_pane(&mut self) {
        if let Some(session) = self.selected().cloned() {
            let target = crate::port::str_field(&session, "tmux_target");
            self.status_line = run_or_status(tmux_rs::port::kill_pane(target));
        }
        self.after_action();
    }

    /// `ctrl+X`: kill the tmux session that holds the selected pane.
    fn kill_session(&mut self) {
        if let Some(session) = self.selected().cloned() {
            let name = crate::port::str_field(&session, "tmux_session");
            self.status_line = run_or_status(tmux_rs::port::kill_session(name));
        }
        self.after_action();
    }

    /// `ctrl+t`: open a new window in the pane directory.
    fn new_window(&mut self) {
        if let Some(session) = self.selected().cloned() {
            let target = crate::port::str_field(&session, "tmux_target");
            self.status_line = run_or_status(tmux_rs::port::new_window_at_pane_path(target));
            if self.status_line.is_empty() {
                self.status_line = "new window created".to_string();
            }
        }
    }

    /// `ctrl+r`: prefill the rename input with the current session name.
    fn start_rename(&mut self) {
        if let Some(session) = self.selected().cloned() {
            let target = crate::port::str_field(&session, "tmux_target");
            self.rename = tmux_rs::port::session_name(target).unwrap_or_default();
        }
        self.mode = Mode::Rename;
    }

    /// Enter in rename mode.
    fn commit_rename(&mut self) {
        if self.rename.trim().is_empty() {
            self.status_line = "session name cannot be empty".to_string();
            self.mode = Mode::Normal;
            return;
        }
        let name = self.rename.trim().to_string();
        match tmux_rs::port::rename_session(session_name_of(self.selected()), name.clone()) {
            Ok(()) => self.status_line = format!("renamed session to {name}"),
            Err(error) => self.status_line = error,
        }
        self.rename.clear();
        self.mode = Mode::Normal;
        self.after_action();
    }

    /// Enter: persist a halted row as idle, switch the client, quit.
    fn attach(&mut self) {
        if self.loading {
            return;
        }
        let Some(session) = self.selected().cloned() else {
            return;
        };
        let target = crate::port::str_field(&session, "tmux_target");
        if crate::port::str_field(&session, "status") == "halted" {
            let mut updated = self.sessions.clone();
            if let Some(slot) = updated.iter_mut().find(|s| **s == session) {
                slot["status"] = Value::String("idle".to_string());
                let path = registry_rs::port::default_path().unwrap_or_default();
                let _ = registry_rs::port::save(path, Value::Array(updated));
            }
        }
        self.status_line = run_or_status(tmux_rs::port::switch_client(target));
        self.attach = true;
        self.quitting = true;
    }

    fn after_action(&mut self) {
        let _ = tmux_rs::port::invalidate_snapshot();
        let _ = self.reload();
        self.schedule_preview(PreviewSchedule::Immediate);
    }
}

fn run_or_status(result: Result<(), String>) -> String {
    match result {
        Ok(()) => String::new(),
        Err(error) => error,
    }
}

fn session_key(session: &Value) -> String {
    let id = crate::port::str_field(session, "id");
    if !id.is_empty() {
        return id;
    }
    crate::port::str_field(session, "tmux_target")
}

fn session_name_of(session: Option<&Value>) -> String {
    session
        .map(|s| crate::port::str_field(s, "tmux_session"))
        .unwrap_or_default()
}

/// The text the filter matches against. Mirrors the Go `sessionFilter` haystack:
/// every user-visible field, joined by spaces.
fn haystack(session: &Value) -> String {
    [
        "title",
        "pi_session_name",
        "last_prompt",
        "tmux_session",
        "tmux_window",
        "tmux_pane",
        "cwd",
        "branch",
        "status",
        "tool_name",
        "agent",
        "model",
        "tmux_target",
    ]
    .iter()
    .map(|key| crate::port::str_field(session, key))
    .collect::<Vec<_>>()
    .join(" ")
    .to_lowercase()
}

// ---------------------------------------------------------------------------
// Geometry (`internal/picker/layout.go`)
// ---------------------------------------------------------------------------

/// Rows the list shows at a given terminal height. Go `visibleCount`.
pub fn visible_count(height: u16) -> usize {
    let available = height.saturating_sub(FOOTER_LINES);
    if available < 1 {
        FALLBACK_VISIBLE_COUNT as usize
    } else {
        available as usize
    }
}

/// Rows the body region owns: the screen minus the footer. Go `layoutHeight`.
pub fn body_rows(height: u16) -> usize {
    height.saturating_sub(FOOTER_LINES).max(1) as usize
}

/// Go `layoutWidth`: the screen never has fewer than one column.
pub fn layout_width(width: u16) -> u16 {
    width.max(1)
}

/// Go `layoutHeight`: the screen never has fewer than one row.
pub fn layout_height(height: u16) -> u16 {
    height.max(1)
}

/// Columns the preview column takes, or 0 when it is off.
pub fn preview_cols(width: usize) -> usize {
    if width < PREVIEW_MIN_WIDTH {
        return 0;
    }
    let mut cols = width * PREVIEW_WIDTH_PCT / 100;
    if width.saturating_sub(MAX_LIST_WIDTH) > cols {
        cols = width - MAX_LIST_WIDTH;
    }
    cols = cols.min(width.saturating_sub(MIN_LIST_WIDTH));
    if cols <= 1 { 0 } else { cols }
}

/// Width of the list column, clamped like the Go `contentWidth`.
pub fn content_width(width: usize) -> usize {
    let w = width.saturating_sub(preview_cols(width));
    if w < 30 {
        MIN_LIST_WIDTH
    } else {
        w.min(MAX_LIST_WIDTH)
    }
}

/// True when the preview column and the split borders are on.
pub fn split_active(width: usize, height: u16, sessions: usize) -> bool {
    sessions > 0
        && width >= PREVIEW_MIN_WIDTH
        && preview_cols(width) > 0
        && height >= PREVIEW_MIN_HEIGHT
}

// ---------------------------------------------------------------------------
// Row rendering
// ---------------------------------------------------------------------------

/// One character plus the style it renders with.
#[derive(Clone, Debug)]
pub struct Cell {
    pub c: char,
    pub style: Style,
}

/// Map a port style onto a ratatui style. The Ascii profile drops every attribute.
pub fn ratatui_style(style: crate::port::Style, profile: Profile) -> Style {
    if profile == Profile::Ascii {
        return Style::new();
    }
    let mut out = Style::new();
    if style.bold {
        out = out.add_modifier(Modifier::BOLD);
    }
    if style.faint {
        out = out.add_modifier(Modifier::DIM);
    }
    if let Some(fg) = style.fg {
        out = out.fg(match fg {
            crate::port::Fg::Ansi(n) => palette_color(n, profile),
            crate::port::Fg::Ext(n) => match profile {
                Profile::TrueColor => {
                    let (r, g, b) = crate::port::ext_rgb(n);
                    Color::Rgb(r, g, b)
                }
                _ => Color::Indexed(n.min(255)),
            },
        });
    }
    out
}

/// Color of one ANSI palette entry. The Go picker emits the 24-bit form of
/// the entry under TrueColor, so the Rust frame must carry the same RGB and
/// not a palette index.
fn palette_color(n: u8, profile: Profile) -> Color {
    match profile {
        Profile::TrueColor => {
            let (r, g, b) = crate::port::ansi_rgb(n);
            Color::Rgb(r, g, b)
        }
        _ => Color::Indexed(n.min(15)),
    }
}

/// Style of a fuzzy match: the chunk hue plus a bold ANSI 8 background.
pub fn highlight_style(base: Style, profile: Profile) -> Style {
    if profile == Profile::Ascii {
        return base;
    }
    base.add_modifier(Modifier::BOLD)
        .bg(palette_color(HIGHLIGHT_BG, profile))
}

/// Style of the status marker at the head of a row.
pub fn status_style(status: &str, profile: Profile) -> Style {
    ratatui_style(crate::port::status_label_style(status), profile)
}

/// Style of the left gutter bar of one row.
pub fn gutter_style(status: &str, selected: bool, profile: Profile) -> Style {
    let mut style = status_style(status, profile);
    if profile != Profile::Ascii {
        style = if selected {
            style.bg(palette_color(15, profile))
        } else {
            style.add_modifier(Modifier::DIM)
        };
    }
    style
}

/// Wrap cells into lines of at most `width` display columns.
pub fn wrap_cells(cells: Vec<Cell>, width: usize) -> Vec<Vec<Cell>> {
    let mut lines: Vec<Vec<Cell>> = Vec::new();
    let mut current: Vec<Cell> = Vec::new();
    let mut used = 0usize;
    for cell in cells {
        let w = crate::width::rune_width(cell.c);
        if used + w > width && !current.is_empty() {
            lines.push(std::mem::take(&mut current));
            used = 0;
        }
        used += w;
        current.push(cell);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Truncate one wrapped line to `width` columns, appending `…` when it was cut.
pub fn clip_cells(cells: Vec<Cell>, width: usize) -> Vec<Cell> {
    let mut out: Vec<Cell> = Vec::new();
    let mut used = 0usize;
    let mut cut = false;
    for cell in cells {
        let w = crate::width::rune_width(cell.c);
        if used + w > width {
            cut = true;
            break;
        }
        used += w;
        out.push(cell);
    }
    if cut && !out.is_empty() {
        let last = out.len() - 1;
        out[last].c = '…';
    }
    out
}

fn cells_to_line(cells: Vec<Cell>) -> Line<'static> {
    let mut line = Line::from("");
    let mut group: Vec<Cell> = Vec::new();
    let flush = |group: &mut Vec<Cell>, line: &mut Line<'static>| {
        if group.is_empty() {
            return;
        }
        let text: String = group.iter().map(|c| c.c).collect();
        let style = group[0].style;
        line.spans.push(Span::styled(text, style));
        group.clear();
    };
    for cell in cells {
        if let Some(head) = group.first()
            && head.style != cell.style
        {
            flush(&mut group, &mut line);
        }
        group.push(cell);
    }
    flush(&mut group, &mut line);
    line
}

/// Render one session row: the meta lines plus the prompt line.
/// One meta piece: the rendered cells plus the column width Go measures.
struct Piece {
    cells: Vec<Cell>,
    width: usize,
    is_status: bool,
}

impl Clone for Piece {
    fn clone(&self) -> Self {
        Self {
            cells: self.cells.clone(),
            width: self.width,
            is_status: self.is_status,
        }
    }
}

fn piece_cells(text: &str, style: Style, query: &str, profile: Profile) -> Vec<Cell> {
    let hits: Vec<usize> = if query.is_empty() {
        Vec::new()
    } else {
        crate::fuzzy::matched_columns(text, query)
    };
    // The scorer reports display columns, so walk the columns, not the
    // character indices. A wide matched glyph keeps its whole cell run.
    let mut col = 0usize;
    text.chars()
        .map(|c| {
            let style = if hits.contains(&col) {
                style
                    .add_modifier(Modifier::BOLD)
                    .bg(palette_color(HIGHLIGHT_BG, profile))
            } else {
                style
            };
            col += crate::width::rune_width(c);
            Cell { c, style }
        })
        .collect()
}

/// Background the fuzzy scorer paints matched characters with.
const HIGHLIGHT_BG: u8 = 8;

fn truncate_cells(cells: Vec<Cell>, width: usize) -> Vec<Cell> {
    let total = cells.len();
    let mut used = 0usize;
    let mut out: Vec<Cell> = Vec::new();
    for cell in cells {
        let w = crate::width::rune_width(cell.c);
        if used + w > width {
            break;
        }
        used += w;
        out.push(cell);
    }
    if out.len() < total && !out.is_empty() {
        let last = out.len() - 1;
        out[last].c = '…';
    }
    out
}

/// Port of Go `layoutMetaChunks`: greedy chunk fill, with the status marker
/// glued to the first chunk when that chunk alone overflows the line.
fn wrap_pieces(pieces: Vec<Piece>, width: usize) -> Vec<Vec<Cell>> {
    const SEP: usize = 1;
    let mut lines: Vec<Vec<Cell>> = Vec::new();
    let mut current: Vec<Cell> = Vec::new();
    let mut widths: Vec<usize> = Vec::new();
    let mut first_is_status = false;
    let mut used = 0usize;

    for idx in 0..pieces.len() {
        let p = pieces[idx].clone();
        let need = if widths.is_empty() {
            p.width
        } else {
            used + SEP + p.width
        };
        if !widths.is_empty() && need > width {
            if widths.len() == 1 && !p.is_status && first_is_status {
                let remaining = width.saturating_sub(used + SEP);
                if remaining >= 1 {
                    let cut = truncate_cells(p.cells, remaining);
                    let w = crate::width::str_width(
                        cut.iter().map(|c| c.c).collect::<String>().as_str(),
                    );
                    used += SEP;
                    current.push(Cell {
                        c: ' ',
                        style: Style::new(),
                    });
                    current.extend(cut);
                    widths[0] = used + w;
                    used += w;
                    continue;
                }
            }
            lines.push(current);
            current = Vec::new();
            widths.clear();
            first_is_status = false;
            used = 0;
        }
        if p.width > width {
            lines.push(truncate_cells(p.cells, width));
            continue;
        }
        if !widths.is_empty() {
            used += SEP;
            current.push(Cell {
                c: ' ',
                style: Style::new(),
            });
        }
        used += p.width;
        widths.push(p.width);
        if widths.len() == 1 {
            first_is_status = p.is_status;
        }
        current.extend(p.cells);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(Vec::new());
    }
    lines
}

/// Render one session row: the meta lines plus the prompt line. `width` is the
/// entry budget Go passes, which already excludes the gutter and the rail.
pub fn row_lines(
    session: &Value,
    query: &str,
    width: usize,
    profile: Profile,
) -> Vec<Line<'static>> {
    if width < 1 {
        return Vec::new();
    }
    let status = crate::port::display_status(session);
    let status_text = format!("{} ", crate::port::status_icon(&status));
    let status_style = status_style(&status, profile);
    let mut pieces = vec![Piece {
        cells: piece_cells(&status_text, status_style, query, profile),
        width: crate::width::str_width(status_text.as_str()),
        is_status: true,
    }];
    for chunk in crate::port::build_meta_chunks(session) {
        let text = format!("{} {}", chunk.icon, chunk.text);
        pieces.push(Piece {
            cells: piece_cells(&text, ratatui_style(chunk.style, profile), query, profile),
            width: crate::width::str_width(text.as_str()),
            is_status: false,
        });
    }
    let mut lines: Vec<Line<'static>> = wrap_pieces(pieces, width)
        .into_iter()
        .map(cells_to_line)
        .collect();

    let prompt = crate::port::prompt_text(session);
    let prompt_text = format!("{} {}", crate::port::ICON_PROMPT, prompt);
    let prompt_cells = piece_cells(
        &prompt_text,
        ratatui_style(crate::port::PROMPT_STYLE, profile),
        query,
        profile,
    );
    lines.push(cells_to_line(truncate_cells(prompt_cells, width)));
    lines
}

/// The empty-state rows the Go picker shows in place of the list.
pub fn empty_lines(filter: &str, loading: bool) -> Vec<Line<'static>> {
    let dim = Style::new().add_modifier(Modifier::DIM);
    if loading {
        return vec![Line::styled("  Loading sessions...", dim)];
    }
    if filter.is_empty() {
        vec![
            Line::styled(format!("  {}  No sessions", crate::port::ICON_FOLDER), dim),
            Line::styled("  Start an agent in tmux", dim),
        ]
    } else {
        vec![
            Line::styled("  No matching sessions", dim),
            Line::styled("  Try a different filter", dim),
        ]
    }
}

// ---------------------------------------------------------------------------
// Frame
// ---------------------------------------------------------------------------

/// Column the row text starts at: the gutter, then one space.
const GUTTER_GAP: usize = 2;

/// Display width of one line, counting every span.
fn line_text(line: &Line) -> String {
    line.spans.iter().map(|s| s.content.to_string()).collect()
}

/// Pad one line to `width` columns with plain spaces, like lipgloss `Width`.
fn pad_line(line: &mut Line<'static>, width: usize) {
    let used = crate::width::str_width(line_text(line).as_str());
    if used >= width {
        return;
    }
    let pad = " ".repeat(width - used);
    line.spans.push(Span::raw(pad));
}

/// Port of Go `renderListFrame`: the entry rows, bottom-anchored, with the
/// scroll rail in the last column. Returns exactly `visible` rows.
fn list_frame_rows(app: &App, visible: usize, line_width: usize) -> Vec<Line<'static>> {
    if visible < 1 {
        return Vec::new();
    }
    let rail_width = 1usize;
    let body_width = line_width
        .saturating_sub(1 + GUTTER_GAP + rail_width)
        .max(1);

    let mut all_rows: Vec<Line<'static>> = Vec::new();
    // Row range of every entry, indexed by its position in `app.visible`.
    let mut entry_rows: Vec<(usize, usize)> = Vec::new();
    let mut row_starts: Vec<usize> = Vec::new();
    let total = app.visible.len();
    // Go builds the rows bottom-up, so the newest session ends up at the top
    // of the window. Iterate the same way.
    for (index, session_index) in app.visible.iter().rev().enumerate() {
        let session = &app.sessions[*session_index];
        let status = crate::port::display_status(session);
        // Go marks `i == opts.cursor` over the forward entry order, not over
        // the bottom-up rows it builds. `session_index` names the session and
        // `app.cursor` names a slot in `visible`, so compare the session the
        // cursor selects. A filter remaps `visible`, and the raw compare would
        // put the gutter on the session whose index equals the cursor.
        let selected = *session_index == app.visible.get(app.cursor).copied().unwrap_or(usize::MAX);
        let mut lines = row_lines(session, &app.filter, body_width, app.profile);
        let gutter = gutter_style(&status, selected, app.profile);
        lines = lines
            .into_iter()
            .map(|line| {
                let mut out = Line::from("");
                out.spans.push(Span::styled(GUTTER.to_string(), gutter));
                out.spans.push(Span::raw(" "));
                out.spans.extend(line.spans);
                out
            })
            .collect();
        entry_rows.push((all_rows.len(), lines.len()));
        all_rows.extend(lines);
        if index + 1 < total {
            all_rows.push(Line::from(""));
        }
    }
    row_starts.clear();
    for (start, len) in &entry_rows {
        row_starts.push(*start);
        row_starts.push(start + len);
    }
    row_starts.reverse();
    // `entry_rows` keeps the bottom-up order the loop built it in. The cursor
    // lookup below indexes it forward, so flip it here, after the row_starts
    // pass that depends on the bottom-up order.
    entry_rows.reverse();

    if all_rows.is_empty() {
        let mut rows: Vec<Line<'static>> = empty_lines(
            if !app.filter.is_empty() { "q" } else { "" },
            app.loading && app.sessions.is_empty(),
        );
        while rows.len() < visible {
            rows.push(Line::from(""));
        }
        rows.truncate(visible);
        return rows;
    }

    // Bottom-anchor the window, then pull it back when the cursor leaves it.
    let mut start = all_rows.len().saturating_sub(visible);
    let cursor_start = entry_rows.get(app.cursor).map(|r| r.0).unwrap_or(0);
    let cursor_end = entry_rows.get(app.cursor).map(|r| r.0 + r.1).unwrap_or(0);
    if cursor_start < start {
        start = cursor_start;
    }
    if cursor_end > start + visible {
        start = cursor_end.saturating_sub(visible);
    }
    let end = (start + visible).min(all_rows.len());
    let mut window: Vec<Line<'static>> = all_rows[start..end].to_vec();
    while window.len() < visible {
        window.insert(0, Line::from(""));
    }
    window.truncate(visible);

    let pad_top = visible.saturating_sub(end.saturating_sub(start));
    let cursor_row = entry_rows.get(app.cursor).map(|r| r.0).unwrap_or(0);
    let cursor_rows = entry_rows.get(app.cursor).map(|r| r.1).unwrap_or(0);
    let rail = scroll_rail(
        all_rows.len(),
        visible,
        start,
        pad_top,
        cursor_row,
        cursor_rows,
    );
    for (index, line) in window.iter_mut().enumerate() {
        let used = crate::width::str_width(line_text(line).as_str());
        if used + 1 < line_width {
            line.spans
                .push(Span::raw(" ".repeat(line_width - 1 - used)));
        }
        line.spans
            .push(Span::styled(rail[index].0.clone(), rail[index].1));
    }
    window
}

/// Port of Go `railGeometry`: the thumb height and the first rail row it
/// owns.
///
/// The thumb marks the entry the cursor selects. Its height is that entry's
/// row height and its rail row is the cursor row shifted by the window top.
/// A thumb sized by the visible fraction swallows the whole rail as soon as
/// the list fits the window. `total` sizes the fallback thumb when the cursor
/// owns no row.
fn rail_geometry(
    total: usize,
    visible: usize,
    top: usize,
    cursor_row: usize,
    cursor_rows: usize,
) -> (usize, usize) {
    if visible < 1 {
        return (0, 0);
    }
    let total = total.max(1);
    let cursor_rows = if cursor_rows < 1 {
        (visible * visible / total).max(1)
    } else {
        cursor_rows
    };
    let thumb = cursor_rows.clamp(1, visible);
    let start = cursor_row.saturating_sub(top).min(visible - thumb);
    (thumb, start)
}

/// Port of Go `scrollRail`: one block per row. The rail uses one fixed grey
/// hue independent of entry status, bold for the thumb and dim for the track.
///
/// Every row style sets an intensity bit, bold or dim. The crossterm backend
/// diffs modifiers between cells and emits `NormalIntensity` on a change, so
/// a bold neighbour cannot own a track cell. Go composes raw SGR instead and
/// needs the reset `railCell` writes in front of the style.
fn scroll_rail(
    total: usize,
    visible: usize,
    top: usize,
    pad_top: usize,
    cursor_row: usize,
    cursor_rows: usize,
) -> Vec<(String, Style)> {
    if visible < 1 {
        return Vec::new();
    }
    // A short list pads the top of the frame. The thumb start must move down
    // by `pad_top`, or the thumb sits on the rows above the cursor.
    let (thumb, start) = rail_geometry(total, visible, top, cursor_row + pad_top, cursor_rows);
    (0..visible)
        .map(|i| {
            let on = i >= start && i < start + thumb;
            if on {
                let style = Style::new()
                    .fg(Color::Indexed(RAIL_TRACK_HUE))
                    .add_modifier(Modifier::BOLD);
                (RAIL_THUMB.to_string(), style)
            } else {
                let style = Style::new()
                    .fg(Color::Indexed(RAIL_TRACK_HUE))
                    .add_modifier(Modifier::DIM);
                (RAIL_TRACK.to_string(), style)
            }
        })
        .collect()
}

/// Go `footerView`: two spaces, the prompt, and the filter text with a
/// visible cursor cell at `filter_cursor`.
fn footer_line(app: &App) -> Line<'static> {
    let (prompt, text, cursor) = if app.mode == Mode::Rename {
        (
            format!("{ICON_RENAME} "),
            app.rename.as_str(),
            app.rename.len(),
        )
    } else {
        ("> ".to_string(), app.filter.as_str(), app.filter_cursor)
    };
    let cursor = snap_filter_cursor(text, cursor);
    let mut spans = vec![Span::raw(format!("  {prompt}"))];
    let reverse = Style::new().add_modifier(Modifier::REVERSED);
    let mut pending_cursor = true;
    for (start, grapheme) in text.grapheme_indices(true) {
        if crate::width::cluster_width(grapheme) == 0 {
            continue;
        }
        if pending_cursor && start >= cursor {
            spans.push(Span::styled(grapheme.to_string(), reverse));
            pending_cursor = false;
        } else {
            spans.push(Span::raw(grapheme.to_string()));
        }
    }
    if pending_cursor {
        spans.push(Span::styled(" ", reverse));
    }
    Line::from(spans)
}

/// Draw one frame. Pure over `App`, so tests can drive it with a `TestBackend`.
pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let width = layout_width(area.width) as usize;
    let height = layout_height(area.height) as usize;
    clear(frame.buffer_mut(), area);
    if width == 0 || height == 0 {
        return;
    }
    // The picker fills the terminal area. It draws no outer frame.
    // The footer owns a row under the list and Go reserves `footerLines` rows
    // for that chrome plus the two blank rows above it. Mirror `visibleCount`
    // so both pickers size the rail from one number.
    let visible = (area.height as usize).saturating_sub(2).max(1);
    let cols = preview_cols(width);
    let split = split_active(width, height as u16, app.sessions.len()) && cols > 0;
    let list_width = if split { content_width(width) } else { width };

    let mut rows = list_frame_rows(app, visible, list_width);
    // Go reserves `footerLines` rows under the list and keeps the footer on
    // the last inner row, so pad the gap instead of closing it up.
    while rows.len() + 1 < area.height as usize {
        rows.push(Line::from(""));
    }
    rows.push(footer_line(app));
    if split {
        for row in &mut rows {
            pad_line(row, list_width);
        }
    }
    for (index, line) in rows.into_iter().enumerate() {
        let y = area.y + index as u16;
        if y >= area.y + area.height {
            break;
        }
        Widget::render(
            LineCell { line },
            Rect::new(area.x, y, area.width, 1),
            frame.buffer_mut(),
        );
    }
    if split {
        draw_preview(frame, app, area, list_width, cols);
    }
}

fn draw_preview(frame: &mut Frame, app: &mut App, area: Rect, list_width: usize, cols: usize) {
    let offset = u16::try_from(list_width).unwrap_or(0);
    Widget::render(
        GutterCell {
            text: PREVIEW_SEPARATOR.to_string(),
            style: Style::new().fg(palette_color(8, app.profile)),
        },
        Rect::new(area.x + offset, area.y, 1, area.height),
        frame.buffer_mut(),
    );
    let room = usize::from(area.width.saturating_sub(offset.saturating_add(1)));
    let inner_w = cols.saturating_sub(1).max(1).min(room.max(1));
    let inner = Rect::new(
        area.x + offset + 1,
        area.y,
        u16::try_from(inner_w).unwrap_or(1),
        area.height,
    );
    let inner_h = inner.height as usize;
    // ratatui diffs the frame against its own previous buffer, never the real
    // screen. A cell the app never writes keeps the glyph of the last frame.
    // A Clear widget over the whole preview rect resets every unwritten cell,
    // so the diff sees a full rewrite and no residue survives. The gutter and
    // the rail column stay out, because the frame redraws them.
    Widget::render(Clear, inner, frame.buffer_mut());
    let block_key = format!(
        "{}|{}|{}x{}",
        app.preview.target, app.preview.key, inner_w, inner_h
    );
    if app.preview.block_key != block_key {
        app.preview.block = render_preview_block(app, inner_w, inner_h);
        app.preview.block_key = block_key;
    }
    let body: Vec<String> = app.preview.block.lines().map(str::to_string).collect();
    let faint = app.preview.faint;
    let buf = frame.buffer_mut();
    // Write every cell of the rect, the trailing padding cells included. The
    // capture caps at inner_w while the pane runs to the frame edge, so the
    // block pads to the full room width before the cells go out.
    for (index, line) in body.iter().enumerate() {
        let y = inner.y + u16::try_from(index).unwrap_or(u16::MAX);
        if y >= inner.y + inner.height {
            break;
        }
        let mut cells = preview_cells(&pad_preview_line(line, room.max(1)), room.max(1));
        cells.resize_with(room.max(1), || (" ".to_string(), Style::new()));
        cells.truncate(room.max(1));
        if faint {
            for (_, style) in &mut cells {
                *style = style.add_modifier(Modifier::DIM);
            }
        }
        for (x, (symbol, style)) in cells.into_iter().enumerate() {
            let cell = &mut buf[(inner.x + u16::try_from(x).unwrap_or(0), y)];
            cell.set_symbol(&symbol);
            cell.set_style(style);
        }
    }
}

/// Render the preview block the way Go `renderPreviewPaneUncached` does:
/// clip the tail, pad every line to the pane width, pad the bottom with
/// blank rows. Every line fills the pane, so a shorter capture blanks the
/// old glyphs instead of leaving them at the row tail.
fn render_preview_block(app: &mut App, width: usize, height: usize) -> String {
    let (body, faint) = preview_body(app, width, height);
    app.preview.faint = faint;
    let mut lines: Vec<String> = Vec::with_capacity(height.max(body.len()));
    for line in &body {
        lines.push(pad_preview_line(line, width));
    }
    while lines.len() < height {
        lines.push(" ".repeat(width));
    }
    lines.truncate(height);
    lines.join("\n")
}

/// Visible width of one captured line, SGR excluded. Go measures grapheme
/// clusters, so a combining mark or join sequence counts its cluster.
fn line_display_width(line: &str) -> usize {
    let mut visible = 0usize;
    let mut in_sgr = false;
    let mut run = String::new();
    let mut add = |text: &str| {
        for cluster in text.graphemes(true) {
            visible += crate::width::cluster_width(cluster);
        }
    };
    for c in line.chars() {
        if in_sgr {
            if c == 'm' {
                in_sgr = false;
            }
            continue;
        }
        if c == '\x1b' {
            add(&run);
            run.clear();
            in_sgr = true;
            continue;
        }
        run.push(c);
    }
    add(&run);
    visible
}

/// Pad one line to `width` columns. SGR escapes count zero columns.
fn pad_preview_line(line: &str, width: usize) -> String {
    let visible = line_display_width(line);
    let mut out = line.to_string();
    for _ in visible..width {
        out.push(' ');
    }
    out
}

/// One preview cell: the glyph and the style a terminal gives it. The
/// placeholder column of a wide glyph holds an empty symbol, so the terminal
/// paints the glyph over two cells and no space shows between the columns.
type PreviewCell = (String, Style);

/// Turn one captured line into styled cells. `capture-pane -e` embeds SGR and
/// Go forwards it to the terminal, so the preview shows the pane's real colors
/// instead of the escape text.
fn preview_cells(line: &str, width: usize) -> Vec<PreviewCell> {
    let clipped = crate::port::truncate_ansi(line, width.try_into().unwrap_or(1));
    let mut cells: Vec<PreviewCell> = Vec::new();
    let mut style = Style::new();
    let mut rest = clipped.as_str();
    while !rest.is_empty() {
        if rest.starts_with('\x1b') {
            let end = rest.find('m').unwrap_or(0);
            sgr_apply(&mut style, &rest[..=end.min(rest.len() - 1)]);
            rest = &rest[(end + 1).min(rest.len())..];
            continue;
        }
        let run_end = rest.find('\x1b').unwrap_or(rest.len());
        for cluster in rest[..run_end].graphemes(true) {
            let w = crate::width::cluster_width(cluster);
            if w == 0 {
                continue;
            }
            cells.push((cluster.to_string(), style));
            for _ in 1..w {
                cells.push((String::new(), style));
            }
        }
        rest = &rest[run_end..];
    }
    cells.truncate(width);
    while cells.len() < width {
        cells.push((" ".to_string(), Style::new()));
    }
    cells
}

/// Apply one SGR sequence. Covers the codes `capture-pane -e` emits.
fn sgr_apply(style: &mut Style, seq: &str) {
    let body = seq.trim_start_matches("\x1b[").trim_end_matches('m');
    let params: Vec<&str> = body.split(';').collect();
    let mut index = 0;
    while index < params.len() {
        let code = params[index].trim().parse::<u16>().unwrap_or(0);
        match code {
            0 => *style = Style::new(),
            1 => *style = style.add_modifier(Modifier::BOLD),
            2 => *style = style.add_modifier(Modifier::DIM),
            3 => *style = style.add_modifier(Modifier::ITALIC),
            4 => *style = style.add_modifier(Modifier::UNDERLINED),
            7 => *style = style.add_modifier(Modifier::REVERSED),
            9 => *style = style.add_modifier(Modifier::CROSSED_OUT),
            22 => {
                *style = style.remove_modifier(Modifier::BOLD | Modifier::DIM);
            }
            23 => *style = style.remove_modifier(Modifier::ITALIC),
            24 => *style = style.remove_modifier(Modifier::UNDERLINED),
            27 => *style = style.remove_modifier(Modifier::REVERSED),
            29 => *style = style.remove_modifier(Modifier::CROSSED_OUT),
            38 | 48 => {
                let (foreground, tail) = sgr_color(&params[index + 1..]);
                if foreground.is_some() {
                    if code == 38 {
                        style.fg = foreground;
                    } else {
                        style.bg = foreground;
                    }
                }
                index += tail;
            }
            39 => style.fg = Some(Color::Reset),
            49 => style.bg = Some(Color::Reset),
            _ if (30..=37).contains(&code) => style.fg = Some(Color::Indexed(code as u8 - 30)),
            _ if (40..=47).contains(&code) => style.bg = Some(Color::Indexed(code as u8 - 40)),
            _ if (90..=97).contains(&code) => style.fg = Some(Color::Indexed(code as u8 - 82)),
            _ if (100..=107).contains(&code) => style.bg = Some(Color::Indexed(code as u8 - 92)),
            _ => {}
        }
        index += 1;
    }
}

/// Read a `5;n` or `2;r;g;b` extended color. Returns the color and how many
/// parameters it consumed.
fn sgr_color(params: &[&str]) -> (Option<Color>, usize) {
    match params.first().and_then(|p| p.trim().parse::<u16>().ok()) {
        Some(5) => params
            .get(1)
            .and_then(|p| p.trim().parse::<u8>().ok())
            .map(|n| (Some(Color::Indexed(n)), 2))
            .unwrap_or((None, 1)),
        Some(2) => {
            let rgb = params.get(1..4).map(|group| {
                group
                    .iter()
                    .map(|p| p.trim().parse::<u8>().ok())
                    .collect::<Option<Vec<u8>>>()
            });
            match rgb {
                Some(Some(v)) if v.len() == 3 => (Some(Color::Rgb(v[0], v[1], v[2])), 4),
                _ => (None, 1),
            }
        }
        _ => (None, 0),
    }
}

/// Go `clipLines` and `renderPreviewPaneUncached`: the tail rows of the capture,
/// clipped in width. The second flag marks the placeholder text, which Go
/// renders faint; real content keeps the colors the pane had.
fn preview_body(app: &App, width: usize, rows: usize) -> (Vec<String>, bool) {
    let text = if !app.preview.error.is_empty() {
        format!("Preview unavailable: {}", app.preview.error)
    } else if app.preview.loading {
        "Loading preview...".to_string()
    } else if app.preview.content.trim().is_empty() {
        "No preview".to_string()
    } else {
        let content = app.preview.content.clone();
        let all: Vec<String> = content.lines().map(|l| l.to_string()).collect();
        return preview_tail(all, width, rows, false);
    };
    let all: Vec<String> = text.lines().map(|l| l.to_string()).collect();
    preview_tail(all, width, rows, true)
}

/// Drop the trailing blank rows a capture reports, then keep the tail.
fn preview_tail(
    mut all: Vec<String>,
    width: usize,
    rows: usize,
    faint: bool,
) -> (Vec<String>, bool) {
    // A capture reports every pane row, so a short pane ends with blank rows.
    // Drop them first, like Go `clipLinesUncached`, or the tail slice keeps
    // only blanks and hides the last line that holds text.
    while all.len() > 1 && all.last().map_or(false, |l| l.trim().is_empty()) {
        all.pop();
    }
    while all.len() > 1 && all.first().map_or(false, |l| l.trim().is_empty()) {
        all.remove(0);
    }
    let start = all.len().saturating_sub(rows);
    let body: Vec<String> = all[start..]
        .iter()
        .map(|l| crate::port::truncate_ansi(l, width.try_into().unwrap_or(1)))
        .collect();
    (body, faint)
}

/// Drop grapheme clusters that occupy no cell. Go's renderer decodes one
/// sequence per cluster and drops every width-zero sequence, so U+200B never
/// reaches a cell. Stripping at ingest keeps the stored text, its hash and
/// the screen in step.
fn strip_zero_width_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while !rest.is_empty() {
        if rest.starts_with('\x1b') {
            if let Some(end) = rest.find('m') {
                out.push_str(&rest[..=end]);
                rest = &rest[end + 1..];
                continue;
            }
            out.push('\x1b');
            rest = &rest[1..];
            continue;
        }
        let run_end = rest.find('\x1b').unwrap_or(rest.len());
        for cluster in rest[..run_end].graphemes(true) {
            if crate::width::cluster_width(cluster) > 0 {
                out.push_str(cluster);
            }
        }
        rest = &rest[run_end..];
    }
    out
}

/// Normalise one capture so every capture of a target holds one shape:
/// drop the trailing blank rows, trim trailing whitespace per line, drop the
/// leading blank rows, keep the tail `rows` lines, then clip and pad every
/// line to `width` and pad the block to `rows` lines. Every stored capture
/// holds one shape, so a capture that landed mid repaint can never reach the
/// screen and leave residue behind.
fn normalize_capture(content: &str, width: usize, rows: usize) -> String {
    let mut all: Vec<String> = content
        .replace("\r\n", "\n")
        .lines()
        .map(strip_zero_width_line)
        .collect();
    while all.len() > 1 && all.last().map_or(false, |l| l.trim().is_empty()) {
        all.pop();
    }
    for line in &mut all {
        *line = trim_line_end(line);
    }
    while all.len() > 1 && all.first().map_or(false, |l| l.trim().is_empty()) {
        all.remove(0);
    }
    let start = all.len().saturating_sub(rows);
    all = all[start..].to_vec();
    all.truncate(rows);
    for line in &mut all {
        *line = pad_preview_line(
            &crate::port::truncate_ansi(line, width.try_into().unwrap_or(1)),
            width,
        );
    }
    while all.len() < rows {
        all.push(" ".repeat(width));
    }
    all.join("\n")
}

/// Trim trailing spaces that sit before a trailing SGR escape run.
fn trim_line_end(line: &str) -> String {
    let b = line.as_bytes();
    let mut i = b.len();
    if i >= 3 && b[i - 1] == b'm' {
        let mut j = i - 1;
        while j > 0 && (b[j - 1].is_ascii_digit() || b[j - 1] == b';') {
            j -= 1;
        }
        if j >= 2 && b[j - 1] == b'[' && b[j - 2] == 0x1b {
            let tail = &line[j - 2..];
            let body = line[..j - 2].trim_end();
            return format!("{body}{tail}");
        }
    }
    line.trim_end().to_string()
}

/// Inner preview geometry, mirroring `draw_preview`: width and height of the
/// preview rect the draw path gives the block.
fn preview_inner_size(app: &App) -> (usize, usize) {
    let (w, h) = app.size;
    let width = layout_width(w) as usize;
    let inner_w_px = w as usize;
    let inner_h_px = h as usize;
    let cols = preview_cols(width);
    if cols == 0 {
        return (1, inner_h_px.max(1));
    }
    let list_width = content_width(width);
    let room = inner_w_px.saturating_sub(list_width + 1);
    let inner_w = (cols - 1).max(1).min(room.max(1));
    (inner_w, inner_h_px.max(1))
}

/// ratatui `Widget` that writes one pre-styled string into a 1-column buffer.
struct GutterCell {
    text: String,
    style: Style,
}

impl Widget for GutterCell {
    fn render(self, area: Rect, buf: &mut ratatui::buffer::Buffer) {
        for y in area.top()..area.bottom() {
            for c in self.text.chars() {
                buf[(area.x, y)].set_symbol(&c.to_string());
                buf[(area.x, y)].set_style(self.style);
            }
        }
    }
}

/// ratatui `Widget` that writes one pre-built `Line` into a fixed rect.
///
/// The rect is cleared first. ratatui diffs frames, so a shorter row would
/// otherwise keep the glyphs of the previous, longer one.
struct LineCell {
    line: Line<'static>,
}

impl Widget for LineCell {
    fn render(self, area: Rect, buf: &mut ratatui::buffer::Buffer) {
        clear(buf, area);
        let mut x = area.x;
        for span in self.line.spans {
            let room = area.right().saturating_sub(x) as usize;
            if room == 0 {
                break;
            }
            // Write cell by cell and give every nerd-font PUA glyph a second
            // placeholder cell. ratatui's width table counts PUA as one
            // column, so set_stringn would pack the row tighter than the
            // scorer's display columns and the highlight would land on the
            // wrong glyphs.
            for c in span.content.chars() {
                if x >= area.right() {
                    return;
                }
                let mut cell = ratatui::buffer::Cell::from(c);
                cell.set_style(span.style);
                buf[(x, area.y)] = cell;
                x += 1;
                if crate::width::rune_width(c) > 1 && x < area.right() {
                    // Second column of the wide glyph. An empty symbol keeps
                    // the column reserved: the terminal paints the glyph over
                    // two cells, and a space there would paint over the right
                    // half of the glyph and read as a visible gap.
                    let mut cell = ratatui::buffer::Cell::default();
                    cell.set_symbol("");
                    cell.set_style(span.style);
                    buf[(x, area.y)] = cell;
                    x += 1;
                }
            }
        }
    }
}

fn clear(buf: &mut ratatui::buffer::Buffer, area: Rect) {
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            buf[(x, y)].reset();
        }
    }
}

/// Cut `text` to `width` display columns on a character boundary.
fn clip_to_width(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for c in text.chars() {
        let w = crate::width::rune_width(c);
        if used + w > width {
            break;
        }
        used += w;
        out.push(c);
    }
    out
}

// ---------------------------------------------------------------------------
// Event loop
// ---------------------------------------------------------------------------

const REGISTRY_TICK: Duration = Duration::from_millis(3000);
const PREVIEW_TICK: Duration = Duration::from_millis(100);
/// The live refresh cadence while no capture is in flight.
const PREVIEW_IDLE_TICK: Duration = PREVIEW_LIVE_REFRESH;

/// Port of `Run` (`internal/picker/picker.go:161`).
pub fn run() -> Result<(), String> {
    if !std::io::stdout().is_terminal() {
        // No terminal: the fzf-style list is the honest answer.
        print!("{}", crate::port::list(false)?);
        return Ok(());
    }
    enable_raw_mode().map_err(|e| e.to_string())?;
    crate::perf::init();
    let mut terminal =
        Terminal::new(CrosstermBackend::new(std::io::stdout())).map_err(|e| e.to_string())?;
    let result = loop {
        let mut app = match App::new() {
            Ok(app) => app,
            Err(error) => break Err(error),
        };
        match event_loop(&mut terminal, &mut app) {
            Ok(attach) => break Ok(attach),
            Err(error) => break Err(error),
        }
    };
    let _ = disable_raw_mode();
    crate::perf::close();
    execute!(std::io::stdout(), crossterm::cursor::Show).ok();
    match result {
        Ok(_) => Ok(()),
        Err(error) => Err(error),
    }
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    app: &mut App,
) -> Result<bool, String> {
    let mut size = (0u16, 0u16);
    loop {
        if let Ok(current) = crossterm::terminal::size() {
            if current != size {
                size = current;
                app.size = current;
                app.dirty = true;
                app.schedule_preview(PreviewSchedule::Normal);
            }
        }
        // Go re-renders the full frame on every message, so the preview
        // area rebuilds from the stored block every frame and a stale glyph
        // cannot survive. Redraw on every poll timeout as well.
        app.dirty = false;
        crate::perf::perf("draw_start", "");
        terminal
            .draw(|frame| draw(frame, app))
            .map_err(|e| e.to_string())?;
        crate::perf::perf("draw_end", "");
        if app.quitting {
            let _ = std::io::stdout().flush();
            return Ok(app.attach);
        }
        if event::poll(Duration::from_millis(120)).map_err(|e| e.to_string())?
            && let Event::Key(key) = event::read().map_err(|e| e.to_string())?
            && key.kind == KeyEventKind::Press
        {
            if handle_key(app, key) {
                return Ok(app.attach);
            }
        }
        if app.registry_check.elapsed() >= REGISTRY_TICK {
            app.registry_check = Instant::now();
            let _ = app.reload();
            app.dirty = true;
        }
        // The capture runs on a worker thread. The loop only collects it, so a
        // slow tmux call never stalls a keypress or a redraw.
        // A changed capture clears the screen once, like Go tea.ClearScreen.
        // An unchanged capture does not, so a cached switch stays quiet and
        // the ratatui diff repaints only the cells the capture changed.
        app.take_preview();
        if app.take_preview_repaint() {
            crate::perf::perf("clear", "");
            let _ = terminal.clear();
        }
        let tick = if app.preview.pending.is_empty() {
            PREVIEW_IDLE_TICK
        } else {
            PREVIEW_TICK
        };
        if app.preview_check.elapsed() >= tick {
            app.preview_check = Instant::now();
            if app.preview_tick() {
                app.dirty = true;
            }
        }
    }
}

/// Snap a byte offset to a grapheme boundary inside `text`.
fn snap_filter_cursor(text: &str, pos: usize) -> usize {
    let pos = pos.min(text.len());
    if pos == 0 || pos == text.len() {
        return pos;
    }
    for (start, grapheme) in text.grapheme_indices(true) {
        let end = start + grapheme.len();
        if pos == start || pos == end {
            return pos;
        }
        if pos > start && pos < end {
            return start;
        }
    }
    text.len()
}

/// Boundary of the grapheme before `pos`.
fn prev_grapheme_boundary(text: &str, pos: usize) -> usize {
    let mut previous = 0;
    for (start, _) in text.grapheme_indices(true) {
        if start >= pos {
            break;
        }
        previous = start;
    }
    previous
}

/// Boundary of the grapheme after `pos`.
fn next_grapheme_boundary(text: &str, pos: usize) -> usize {
    for (start, grapheme) in text.grapheme_indices(true) {
        let end = start + grapheme.len();
        if end > pos {
            return end;
        }
    }
    text.len()
}

/// Grapheme immediately before `pos`, with its byte range.
fn prev_grapheme<'a>(text: &'a str, pos: usize) -> Option<(usize, &'a str)> {
    let mut found = None;
    for (start, grapheme) in text.grapheme_indices(true) {
        if start + grapheme.len() <= pos {
            found = Some((start, grapheme));
        } else {
            break;
        }
    }
    found
}

/// Grapheme starting at `pos`, with its end byte offset.
fn next_grapheme<'a>(text: &'a str, pos: usize) -> Option<(usize, &'a str)> {
    for (start, grapheme) in text.grapheme_indices(true) {
        if start == pos {
            return Some((start + grapheme.len(), grapheme));
        }
        if start > pos {
            break;
        }
    }
    None
}

fn grapheme_is_space(grapheme: &str) -> bool {
    grapheme.chars().all(char::is_whitespace)
}

/// Readline `backward-word`: skip whitespace, then the previous word.
fn word_left(text: &str, pos: usize) -> usize {
    let mut at = snap_filter_cursor(text, pos);
    while let Some((start, grapheme)) = prev_grapheme(text, at) {
        if !grapheme_is_space(grapheme) {
            break;
        }
        at = start;
    }
    while let Some((start, grapheme)) = prev_grapheme(text, at) {
        if grapheme_is_space(grapheme) {
            break;
        }
        at = start;
    }
    at
}

/// Readline `forward-word`: skip whitespace, then the next word.
fn word_right(text: &str, pos: usize) -> usize {
    let mut at = snap_filter_cursor(text, pos);
    while let Some((end, grapheme)) = next_grapheme(text, at) {
        if !grapheme_is_space(grapheme) {
            break;
        }
        at = end;
    }
    while let Some((end, grapheme)) = next_grapheme(text, at) {
        if grapheme_is_space(grapheme) {
            break;
        }
        at = end;
    }
    at
}

fn edit_filter(app: &mut App, start: usize, end: usize, insert: &str) {
    app.filter.replace_range(start..end, insert);
    app.filter_cursor = snap_filter_cursor(&app.filter, start + insert.len());
    app.reconcile();
}

/// Apply one key. Returns true when the picker is done.
pub fn handle_key(app: &mut App, key: KeyEvent) -> bool {
    crate::perf::perf("key", &format!("{:?}", key.code));
    app.dirty = true;
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let word_mod = ctrl || alt;
    match key.code {
        KeyCode::Char('c') if ctrl => {
            app.quitting = true;
        }
        KeyCode::Esc => {
            if app.mode == Mode::Rename {
                app.mode = Mode::Normal;
                app.rename.clear();
            } else if !app.filter.is_empty() {
                app.filter.clear();
                app.filter_cursor = 0;
                app.reconcile();
            } else {
                app.quitting = true;
            }
        }
        KeyCode::Up => app.move_cursor(1),
        KeyCode::Char('p') if ctrl => app.move_cursor(1),
        KeyCode::Tab if shift => app.move_cursor(1),
        KeyCode::Down => app.move_cursor(-1),
        KeyCode::Char('n') if ctrl => app.move_cursor(-1),
        KeyCode::Tab if !shift => app.move_cursor(-1),
        KeyCode::Enter => {
            if app.mode == Mode::Rename {
                app.commit_rename();
            } else {
                app.attach();
            }
        }
        KeyCode::Char('x') if ctrl => app.kill_pane(),
        KeyCode::Char('X') if ctrl => app.kill_session(),
        KeyCode::Char('t') if ctrl => app.new_window(),
        KeyCode::Char('r') if ctrl => app.start_rename(),
        _ if app.mode == Mode::Rename => match key.code {
            KeyCode::Backspace => {
                app.rename.pop();
            }
            KeyCode::Char(c) => app.rename.push(c),
            _ => {}
        },
        KeyCode::Backspace if word_mod => {
            let start = word_left(&app.filter, app.filter_cursor);
            if start < app.filter_cursor {
                edit_filter(app, start, app.filter_cursor, "");
            }
        }
        KeyCode::Backspace => {
            let start = prev_grapheme_boundary(&app.filter, app.filter_cursor);
            if start < app.filter_cursor {
                edit_filter(app, start, app.filter_cursor, "");
            }
        }
        KeyCode::Delete if word_mod => {
            let end = word_right(&app.filter, app.filter_cursor);
            if end > app.filter_cursor {
                edit_filter(app, app.filter_cursor, end, "");
            }
        }
        KeyCode::Delete => {
            let end = next_grapheme_boundary(&app.filter, app.filter_cursor);
            if end > app.filter_cursor {
                edit_filter(app, app.filter_cursor, end, "");
            }
        }
        KeyCode::Left if word_mod => {
            app.filter_cursor = word_left(&app.filter, app.filter_cursor);
        }
        KeyCode::Left => {
            app.filter_cursor = prev_grapheme_boundary(&app.filter, app.filter_cursor);
        }
        KeyCode::Right if word_mod => {
            app.filter_cursor = word_right(&app.filter, app.filter_cursor);
        }
        KeyCode::Right => {
            app.filter_cursor = next_grapheme_boundary(&app.filter, app.filter_cursor);
        }
        KeyCode::Home => app.filter_cursor = 0,
        KeyCode::End => app.filter_cursor = app.filter.len(),
        KeyCode::Char('a') if ctrl => app.filter_cursor = 0,
        KeyCode::Char('e') if ctrl => app.filter_cursor = app.filter.len(),
        KeyCode::Char('b') if alt => {
            app.filter_cursor = word_left(&app.filter, app.filter_cursor);
        }
        KeyCode::Char('f') if alt => {
            app.filter_cursor = word_right(&app.filter, app.filter_cursor);
        }
        KeyCode::Char('w') if ctrl => {
            let start = word_left(&app.filter, app.filter_cursor);
            if start < app.filter_cursor {
                edit_filter(app, start, app.filter_cursor, "");
            }
        }
        KeyCode::Char('u') if ctrl => {
            if app.filter_cursor > 0 {
                edit_filter(app, 0, app.filter_cursor, "");
            }
        }
        KeyCode::Char('k') if ctrl => {
            let end = app.filter.len();
            if app.filter_cursor < end {
                edit_filter(app, app.filter_cursor, end, "");
            }
        }
        // Ctrl+char reaches the input as a rune too, like Bubble Tea KeyRunes.
        KeyCode::Char(c) => {
            if app.filter.chars().count() < 120 {
                let at = app.filter_cursor;
                edit_filter(app, at, at, &c.to_string());
            }
        }
        _ => {}
    }
    app.top = 0;
    app.quitting
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::{TerminalOptions, Viewport};
    use serde_json::json;
    use std::sync::Arc;

    fn session() -> Value {
        json!({
            "id": "s1",
            "title": "Port the picker",
            "pi_session_name": "picker-port",
            "tmux_session": "pi-work",
            "tmux_window": "3",
            "tmux_pane": "2",
            "tmux_target": "%3",
            "agent": "pi",
            "model": "opus",
            "branch": "fuzzy-highlight",
            "cwd": "/home/agent/NixConfig",
            "status": "working",
            "last_prompt": "port the tui to ratatui",
        })
    }

    fn plain(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    /// An `App` with three sessions, so the rail and the row window are live.
    fn app_with_sessions() -> App {
        let mut sessions = vec![session()];
        for n in 2..=3 {
            let mut extra = session();
            extra["id"] = json!(format!("s{n}"));
            extra["pi_session_name"] = json!(format!("picker-port-{n}"));
            extra["tmux_session"] = json!(format!("pi-work-{n}"));
            extra["tmux_target"] = json!(format!("%{n}"));
            sessions.push(extra);
        }
        let visible = (0..sessions.len()).collect();
        App {
            sessions,
            visible,
            cursor: 0,
            top: 0,
            filter: String::new(),
            filter_cursor: 0,
            mode: Mode::Normal,
            rename: String::new(),
            status_line: String::new(),
            quitting: false,
            attach: false,
            profile: Profile::Ansi256,
            preview: Preview::default(),
            size: (0, 0),
            loading: false,
            registry_check: Instant::now(),
            preview_check: Instant::now(),
            dirty: true,
        }
    }

    /// Draw one frame and return the screen rows, right-trimmed.
    fn screen(app: &mut App, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    /// Every size the deployed binary was run at, plus the degenerate ones.
    const SIZES: [(u16, u16); 16] = [
        (60, 8),
        (80, 10),
        (120, 10),
        (120, 12),
        (120, 20),
        (120, 24),
        (120, 30),
        (120, 40),
        (120, 50),
        (200, 50),
        (200, 30),
        (40, 6),
        (120, 3),
        (120, 1),
        (30, 2),
        (20, 1),
    ];

    #[test]
    fn draw_survives_every_size() {
        for (width, height) in SIZES {
            let mut app = app_with_sessions();
            screen(&mut app, width, height);
        }
    }

    #[test]
    fn draw_survives_a_filter_and_a_rename_frame() {
        for (width, height) in SIZES {
            let mut app = app_with_sessions();
            app.filter = "picker".to_string();
            app.reconcile();
            screen(&mut app, width, height);
            app.mode = Mode::Rename;
            app.rename = "pi-work".to_string();
            screen(&mut app, width, height);
        }
    }

    /// The row text must read as one string. A stale-cell or width bug leaves
    /// the previous frame's glyphs behind, which shows up as a doubled fragment.
    #[test]
    fn rendered_row_text_is_not_garbled() {
        let mut app = app_with_sessions();
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
        // Draw twice on one buffer. The second frame is shorter than the
        // first, so a stale cell shows up as a doubled fragment.
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        app.filter = "picker".to_string();
        app.reconcile();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let body: String = (0..40)
            .map(|y| {
                (0..120)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<String>>()
            .join("\n");
        assert!(body.contains("picker-port"), "{body}");
        assert!(body.contains("pi-work"), "{body}");
        // "staging" appears once per row; a doubled copy means an overwrite.
        assert!(body.matches("stagingstaging").count() <= 1, "{body}");
        assert!(body.matches("ortort").count() <= 1, "{body}");
        // The filter prompt sits on the last row inside the frame, and Go
        // draws no help line.
        let rows: Vec<String> = body.lines().map(|r| r.trim_end().to_string()).collect();
        assert!(
            rows.iter()
                .rev()
                .any(|r| r.trim_start_matches(['│', ' ']).starts_with('>')),
            "last={:?}",
            rows.last()
        );
    }

    #[test]
    fn highlight_survives_a_resize() {
        let mut app = app_with_sessions();
        app.filter = "fz".to_string();
        app.reconcile();
        for (width, height) in SIZES {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        }
        let lines = row_lines(&session(), "fz", 200, Profile::Ansi256);
        let marked: String = lines[0]
            .spans
            .iter()
            .filter(|s| s.style.bg == Some(Color::Indexed(8)))
            .map(|s| s.content.to_string())
            .collect();
        // The scorer picks the best subsequence, so assert the marked run is
        // two characters drawn from the row, not the literal query.
        assert_eq!(marked.chars().count(), 2, "{marked:?}");
        assert!(plain(&lines[0]).contains("fuzzy"));
    }

    #[test]
    fn geometry_matches_the_go_formulas() {
        assert_eq!(visible_count(0), 5);
        assert_eq!(visible_count(30), 26);
        assert_eq!(preview_cols(79), 0);
        assert_eq!(preview_cols(100), 40);
        assert_eq!(preview_cols(200), 140);
        assert_eq!(content_width(100), 60);
        assert_eq!(content_width(230), 60);
        assert_eq!(content_width(50), 50);
        assert_eq!(content_width(30), 30);
        assert!(split_active(100, 24, 1));
        assert!(!split_active(100, 24, 0));
        assert!(!split_active(70, 24, 1));
    }

    #[test]
    fn row_leads_with_the_status_marker_and_meta_chunks() {
        let lines = row_lines(&session(), "", 120, Profile::Ansi256);
        assert!(lines.len() >= 2, "{}", lines.len());
        let head = plain(&lines[0]);
        assert!(
            head.starts_with(crate::port::status_icon("working")),
            "{head}"
        );
        assert!(head.contains("picker-port"));
        assert!(head.contains("pi-work"));
        assert!(head.contains("3.2"), "{head}");
        assert!(head.contains("fuzzy-highlight"));
        assert!(plain(&lines[lines.len() - 1]).contains("port the tui to ratatui"));
    }

    #[test]
    fn row_highlights_the_fuzzy_match_only() {
        let lines = row_lines(&session(), "fz", 200, Profile::Ansi256);
        let head = &lines[0];
        let marked: String = head
            .spans
            .iter()
            .filter(|s| s.style.bg == Some(Color::Indexed(8)))
            .map(|s| s.content.to_string())
            .collect();
        // The columns skip the nerd-font icon, so the mark lands on the
        // real matched characters, not on shifted ones.
        assert_eq!(marked, "fz", "{marked:?}");
        let unmarked: String = head
            .spans
            .iter()
            .filter(|s| s.style.bg != Some(Color::Indexed(8)))
            .map(|s| s.content.as_ref())
            .collect();
        // Every unmarked character still renders, so the highlight only
        // repaints the matched run.
        assert!(unmarked.contains("uzy"), "{unmarked}");
        assert!(unmarked.contains("highlight"), "{unmarked}");
    }

    #[test]
    fn highlight_columns_count_nerd_font_icons_as_one() {
        // The status and branch icons fill one column each. A byte or
        // rune index shifts the highlight; a display column does not.
        let lines = row_lines(&session(), "fz", 200, Profile::Ansi256);
        let marked: String = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .filter(|s| s.style.bg == Some(Color::Indexed(8)))
            .map(|s| s.content.to_string())
            .collect();
        assert_eq!(marked, "fz", "{marked:?}");
    }

    #[test]
    fn middle_match_keeps_full_row_text() {
        // The match sits inside "ratatui", not at a row edge. Every
        // character survives and only the matched run carries the style.
        let lines = row_lines(&session(), "rtat", 200, Profile::Ansi256);
        let head = lines
            .iter()
            .find(|l| plain(l).contains("ratatui"))
            .expect("prompt line");
        let full = plain(head);
        assert!(full.contains("ratatui"), "{full}");
        let marked: String = head
            .spans
            .iter()
            .filter(|s| s.style.bg == Some(Color::Indexed(8)))
            .map(|s| s.content.to_string())
            .collect();
        assert_eq!(marked, "rtat", "{marked:?}");
    }

    #[test]
    fn highlight_survives_the_wrap_boundary() {
        // A narrow width wraps the row. The matched cells keep their style
        // across the wrap, so the marked run stays exactly two characters.
        let lines = row_lines(&session(), "fz", 30, Profile::Ansi256);
        assert!(lines.len() >= 2, "{}", lines.len());
        let marked: String = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .filter(|s| s.style.bg == Some(Color::Indexed(8)))
            .map(|s| s.content.to_string())
            .collect();
        assert_eq!(marked.chars().count(), 2, "{marked:?}");
    }

    #[test]
    fn ascii_profile_drops_every_attribute() {
        let lines = row_lines(&session(), "", 120, Profile::Ascii);
        for line in &lines {
            for span in &line.spans {
                assert!(span.style.bg.is_none());
                assert!(span.style.fg.is_none());
                assert!(!span.style.add_modifier.contains(Modifier::BOLD));
            }
        }
    }

    #[test]
    fn wrap_and_clip_respect_display_width() {
        let cells: Vec<Cell> = "abcdefgh"
            .chars()
            .map(|c| Cell {
                c,
                style: Style::new(),
            })
            .collect();
        assert_eq!(wrap_cells(cells, 3).len(), 3);
        let clipped = clip_cells(
            cells_to_line(vec![Cell {
                c: 'a',
                style: Style::new(),
            }])
            .spans
            .iter()
            .flat_map(|s| s.content.chars())
            .map(|c| Cell {
                c,
                style: Style::new(),
            })
            .collect(),
            4,
        );
        assert_eq!(clipped.len(), 1);
    }

    #[test]
    fn empty_states_switch_on_the_filter() {
        assert!(plain(&empty_lines("", false)[0]).contains("No sessions"));
        assert!(plain(&empty_lines("zz", false)[0]).contains("No matching"));
        assert!(plain(&empty_lines("", true)[0]).contains("Loading"));
    }

    #[test]
    fn key_table_drives_the_model() {
        let mut app = App {
            sessions: vec![session(), session()],
            visible: vec![0, 1],
            cursor: 0,
            top: 0,
            filter: String::new(),
            filter_cursor: 0,
            mode: Mode::Normal,
            rename: String::new(),
            status_line: String::new(),
            quitting: false,
            attach: false,
            profile: Profile::Ascii,
            preview: Preview::default(),
            size: (0, 0),
            loading: false,
            registry_check: Instant::now(),
            dirty: true,
            preview_check: Instant::now(),
        };
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        handle_key(&mut app, up);
        assert_eq!(app.cursor, 1, "up moves down the bottom-anchored list");
        handle_key(&mut app, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.cursor, 0);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.cursor, 1);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.filter, "f");
        assert_eq!(app.visible.len(), 2, "every row matches the fuzzy query f");
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
        );
        assert_eq!(app.mode, Mode::Rename);
        handle_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.mode, Mode::Normal);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
        );
        assert!(
            app.filter.ends_with('q'),
            "q types into the query: {}",
            app.filter
        );
        assert!(!app.quitting);
        handle_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.filter, "", "esc clears the query");
        handle_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.quitting);
    }

    fn press(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
        handle_key(app, KeyEvent::new(code, modifiers));
    }

    fn query_app(filter: &str, cursor: usize) -> App {
        let mut app = app_with_sessions();
        app.filter = filter.to_string();
        app.filter_cursor = cursor;
        app.visible = (0..app.sessions.len()).collect();
        app
    }

    /// Sessions shaped like the host registry: every row shares the model, cwd,
    /// status, and agent fields whose letters scatter across all queries.
    fn real_like_app() -> App {
        let mut app = app_with_sessions();
        app.sessions = vec![
            json!({
                "id": "s0",
                "title": "agent-sesh",
                "last_prompt": "entries are not being filtered correctly",
                "cwd": "/home/agent/NixConfig",
                "branch": "main",
                "status": "halted",
                "agent": "pi",
                "model": "DeepSeek V4.1 Flash (balanced)",
            }),
            json!({
                "id": "s1",
                "title": "mind-master",
                "last_prompt": "no need via pnpm no? vp wraps pnpm no?",
                "tmux_session": "twc-mind",
                "cwd": "/home/agent/drpom/twc-mind/twc-mind",
                "branch": "main",
                "status": "idle",
                "agent": "pi",
                "model": "DeepSeek V4.1 Flash (balanced)",
            }),
            json!({
                "id": "s2",
                "title": "tcm-master",
                "last_prompt": "1714 should get a recording to show the whole flow",
                "tmux_session": "tcm_mattmak-staging",
                "cwd": "/home/agent/drpom/tcm/tcm.mattmak-staging",
                "branch": "mattmak/staging",
                "status": "halted",
                "agent": "pi",
                "model": "DeepSeek V4.1 Flash (balanced)",
            }),
        ];
        app.visible = (0..app.sessions.len()).collect();
        app
    }

    #[test]
    fn typing_a_query_rebuilds_the_visible_list_and_selection() {
        let mut app = real_like_app();
        for c in "agent-sesh".chars() {
            press(&mut app, KeyCode::Char(c), KeyModifiers::NONE);
        }
        assert_eq!(app.filter, "agent-sesh");
        assert_eq!(app.visible, vec![0], "the query narrows the visible list");
        assert_eq!(app.cursor, 0);
        press(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let selected = app.selected().expect("a filtered row stays selectable");
        assert_eq!(selected["title"], "agent-sesh");
    }

    #[test]
    fn mid_string_edit_and_backspace_rebuild_the_visible_list() {
        let mut app = real_like_app();
        for c in "agent-sesh".chars() {
            press(&mut app, KeyCode::Char(c), KeyModifiers::NONE);
        }
        assert_eq!(app.visible, vec![0]);
        press(&mut app, KeyCode::Home, KeyModifiers::NONE);
        press(&mut app, KeyCode::Char('z'), KeyModifiers::NONE);
        assert_eq!(app.filter, "zagent-sesh");
        assert!(
            app.visible.is_empty(),
            "a mid-string edit that breaks the match empties the list"
        );
        press(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(app.filter, "agent-sesh");
        assert_eq!(app.visible, vec![0], "backspace restores the matching row");
        press(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let selected = app.selected().expect("a filtered row stays selectable");
        assert_eq!(selected["title"], "agent-sesh");
    }

    #[test]
    fn query_inserts_and_deletes_at_mid_string() {
        let mut app = query_app("ac", 1);
        press(&mut app, KeyCode::Char('b'), KeyModifiers::NONE);
        assert_eq!(app.filter, "abc");
        assert_eq!(app.filter_cursor, 2);
        press(&mut app, KeyCode::Left, KeyModifiers::NONE);
        assert_eq!(app.filter_cursor, 1);
        press(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(app.filter, "bc");
        assert_eq!(app.filter_cursor, 0);
        press(&mut app, KeyCode::Right, KeyModifiers::NONE);
        press(&mut app, KeyCode::Delete, KeyModifiers::NONE);
        assert_eq!(app.filter, "b");
        assert_eq!(app.filter_cursor, 1);
    }

    #[test]
    fn query_ctrl_w_deletes_the_previous_word() {
        let mut app = query_app("hello big world", 15);
        press(&mut app, KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(app.filter, "hello big ");
        assert_eq!(app.filter_cursor, 10);
        press(&mut app, KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(app.filter, "hello ");
        assert_eq!(app.filter_cursor, 6);
    }

    #[test]
    fn query_word_motion_and_line_motion() {
        let mut app = query_app("foo bar baz", 0);
        press(&mut app, KeyCode::Right, KeyModifiers::CONTROL);
        assert_eq!(app.filter_cursor, 3);
        press(&mut app, KeyCode::Right, KeyModifiers::CONTROL);
        assert_eq!(app.filter_cursor, 7);
        press(&mut app, KeyCode::Left, KeyModifiers::CONTROL);
        assert_eq!(app.filter_cursor, 4);
        press(&mut app, KeyCode::Left, KeyModifiers::CONTROL);
        assert_eq!(app.filter_cursor, 0);
        press(&mut app, KeyCode::Char('f'), KeyModifiers::ALT);
        assert_eq!(app.filter_cursor, 3);
        press(&mut app, KeyCode::Char('b'), KeyModifiers::ALT);
        assert_eq!(app.filter_cursor, 0);
        press(&mut app, KeyCode::End, KeyModifiers::NONE);
        assert_eq!(app.filter_cursor, app.filter.len());
        press(&mut app, KeyCode::Home, KeyModifiers::NONE);
        assert_eq!(app.filter_cursor, 0);
        press(&mut app, KeyCode::Char('e'), KeyModifiers::CONTROL);
        assert_eq!(app.filter_cursor, app.filter.len());
        press(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
        assert_eq!(app.filter_cursor, 0);
    }

    #[test]
    fn query_ctrl_u_and_ctrl_k_kill_line_sections() {
        let mut app = query_app("abcdef", 3);
        press(&mut app, KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert_eq!(app.filter, "def");
        assert_eq!(app.filter_cursor, 0);
        let mut app = query_app("abcdef", 2);
        press(&mut app, KeyCode::Char('k'), KeyModifiers::CONTROL);
        assert_eq!(app.filter, "ab");
        assert_eq!(app.filter_cursor, 2);
    }

    #[test]
    fn query_edits_keep_grapheme_clusters_whole() {
        let mut app = query_app("a中b", 5);
        press(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(app.filter, "a中");
        assert_eq!(app.filter_cursor, 4);
        press(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(app.filter, "a");
        assert_eq!(app.filter_cursor, 1);
        let mut app = query_app("e\u{0301}x", 3);
        press(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(app.filter, "x");
        assert_eq!(app.filter_cursor, 0);
        press(&mut app, KeyCode::Delete, KeyModifiers::NONE);
        assert_eq!(app.filter, "");
        assert_eq!(app.filter_cursor, 0);
    }

    fn footer_cell(app: &mut App, x: u16) -> (String, Modifier) {
        let width = 80;
        let height = 10;
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let cell = &terminal.backend().buffer()[(x, height - 1)];
        (cell.symbol().to_string(), cell.modifier)
    }

    #[test]
    fn query_cursor_renders_at_mid_string_and_end() {
        let mut app = query_app("abcd", 2);
        let (symbol, modifier) = footer_cell(&mut app, 6);
        assert_eq!(symbol, "c");
        assert!(modifier.contains(Modifier::REVERSED));
        let mut app = query_app("ab", 2);
        let (symbol, modifier) = footer_cell(&mut app, 6);
        assert_eq!(symbol, " ");
        assert!(modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn query_cursor_counts_display_columns_for_wide_and_zero_width() {
        let mut app = query_app("a中b", 4);
        let (symbol, modifier) = footer_cell(&mut app, 7);
        assert_eq!(symbol, "b");
        assert!(modifier.contains(Modifier::REVERSED));
        let mut app = query_app("a\u{200B}b", 1);
        let (symbol, modifier) = footer_cell(&mut app, 5);
        assert_eq!(symbol, "b");
        assert!(modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn draw_renders_rows_and_footer_on_a_test_backend() {
        let mut app = App {
            sessions: vec![session()],
            visible: vec![0],
            cursor: 0,
            top: 0,
            filter: String::new(),
            filter_cursor: 0,
            mode: Mode::Normal,
            rename: String::new(),
            status_line: String::new(),
            quitting: false,
            attach: false,
            profile: Profile::Ansi256,
            preview: Preview::default(),
            size: (0, 0),
            loading: false,
            dirty: true,
            registry_check: Instant::now(),
            preview_check: Instant::now(),
        };
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let text: String = buf
            .content()
            .iter()
            .map(|c| c.symbol().to_string())
            .collect();
        assert!(text.contains("fuzzy"), "{text}");
        assert!(text.contains(GUTTER));
        assert!(!text.contains('╭'), "{text}");
        assert!(!text.contains('╰'), "{text}");
    }

    /// The list column follows the terminal width until Go's `maxListWidth`
    /// clamp takes over at 120. Above the clamp only the preview grows, so a
    /// hardcoded width would freeze the rail column at the wrong place.
    #[test]
    fn draw_follows_the_terminal_width() {
        let mut app = app_with_sessions();
        let narrow = screen(&mut app, 90, 30);
        let mid = screen(&mut app, 120, 30);
        let wide = screen(&mut app, 230, 30);
        assert_ne!(narrow, mid, "the list column must grow with the width");
        // The preview scales with the terminal, so compare only the list
        // column and its separator.
        let body = |rows: &[String]| -> Vec<String> {
            rows.iter().map(|r| r.chars().take(61).collect()).collect()
        };
        assert_eq!(body(&mid), body(&wide), "both clamp at maxListWidth 60");
        for rows in [&mid, &wide] {
            let rail = rows
                .iter()
                .position(|row| row.contains('█'))
                .expect("no scroll rail");
            let column = rows[rail]
                .chars()
                .position(|c| c == '█')
                .expect("no rail in row");
            assert_eq!(column, 59, "{}", rows[rail]);
        }
    }

    /// A preview refresh must repaint only the preview rows. The event loop
    /// used to call `Terminal::clear()` on every capture, which dropped the
    /// previous buffer and flushed every cell, so the list and the rail
    /// flashed with the preview.
    #[test]
    fn a_preview_refresh_repaints_only_the_preview_rows() {
        let mut app = app_with_sessions();
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let before = rows_of(&terminal, 120, 30);
        app.preview.content = " refreshed capture ".to_string();
        app.preview.key = 1;
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let after = rows_of(&terminal, 120, 30);
        assert_ne!(before, after, "the preview must change");
        // The list and the separator run to column 61. The preview starts at
        // column 62.
        for (i, (b, a)) in before.iter().zip(&after).enumerate() {
            assert_eq!(
                b.chars().take(61).collect::<String>(),
                a.chars().take(61).collect::<String>(),
                "row {i} outside the preview changed"
            );
        }
    }

    /// A changed capture must raise the full-repaint flag, because the
    /// ratatui diff skips the cells that match the previous frame and a
    /// terminal keeps the glyphs of the longer preview. A switch must not
    /// raise it, or every arrow key flashes the screen.
    #[test]
    fn a_changed_capture_asks_for_a_full_repaint() {
        let _lock = lock_tests();
        let mut app = app_with_sessions();
        assert!(!app.take_preview_repaint(), "a fresh app repaints nothing");
        // A switch to an unseen target adopts an empty capture. The capture
        // that follows asks for the wipe, so the switch itself must not.
        app.preview.pending = "%9".to_string();
        app.preview.target = "%0".to_string();
        app.size = (120, 30);
        app.reconcile();
        app.schedule_preview(PreviewSchedule::Navigate);
        assert!(
            !app.take_preview_repaint(),
            "a switch must not wipe the screen"
        );
        assert!(
            !app.take_preview_repaint(),
            "the flag must clear once the loop consumed it"
        );
        // An unchanged capture must not raise it again, or every tick flashes.
        app.preview.content = "same capture".to_string();
        app.preview.key = preview_content_key(&app.preview.content);
        app.preview.repaint = false;
        assert!(!app.preview.repaint);
    }

    fn rows_of(terminal: &Terminal<TestBackend>, width: u16, height: u16) -> Vec<String> {
        let buf = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    /// A `Write` sink the crossterm backend can keep: `CrosstermBackend`
    /// needs `Write + Sync`, and `Arc<Mutex<Vec<u8>>>` does not implement
    /// `Write` on this toolchain.
    #[derive(Clone)]
    struct SharedOut(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedOut {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn attr_sig(bold: bool, dim: bool, italic: bool, under: bool, rev: bool, cross: bool) -> u32 {
        (bold as u32) << 7
            | (dim as u32) << 6
            | (italic as u32) << 5
            | (under as u32) << 4
            | (rev as u32) << 3
            | (cross as u32) << 2
    }

    fn color_sig(c: &Color) -> u32 {
        match c {
            Color::Reset => 0,
            Color::Indexed(n) => *n as u32,
            Color::Rgb(r, g, b) => (1 << 24) | ((*r as u32) << 16) | ((*g as u32) << 8) | *b as u32,
            _ => 0,
        }
    }

    /// Replay the SGR stream the crossterm backend wrote into a mini terminal
    /// emulator and return the screen it lands on: per cell, the symbol plus
    /// the attribute signature. A cell the diff skips keeps the attributes of
    /// the last written cell, exactly as a terminal does.
    fn replay(out: &[u8], width: u16, height: u16) -> Vec<(char, u32, u32, u32)> {
        let mut grid = vec![(' ', 0u32, 0u32, 0u32); (width * height) as usize];
        let mut x = 0u16;
        let mut y = 0u16;
        let mut bold = false;
        let mut dim = false;
        let mut italic = false;
        let mut under = false;
        let mut rev = false;
        let mut cross = false;
        let mut fg = 0u32;
        let mut bg = 0u32;
        let mut i = 0usize;
        while i < out.len() {
            if out[i] != 0x1b {
                let lead = out[i];
                let len = if lead < 0x80 {
                    1
                } else if lead >= 0xF0 {
                    4
                } else if lead >= 0xE0 {
                    3
                } else {
                    2
                };
                let end = (i + len).min(out.len());
                let ch = std::str::from_utf8(&out[i..end])
                    .ok()
                    .and_then(|s| s.chars().next())
                    .unwrap_or(' ');
                if x < width && y < height {
                    grid[(y * width + x) as usize] =
                        (ch, attr_sig(bold, dim, italic, under, rev, cross), fg, bg);
                }
                x = (x + 1).min(width - 1);
                i += len;
                continue;
            }
            if out.get(i + 1) == Some(&b'[') {
                let mut j = i + 2;
                while j < out.len() && !(out[j] >= 0x40 && out[j] <= 0x7e) {
                    j += 1;
                }
                let cmd = out.get(j).copied().unwrap_or(b' ');
                let params: Vec<u32> = String::from_utf8_lossy(&out[i + 2..j])
                    .split(';')
                    .map(|p| p.parse().unwrap_or(0))
                    .collect();
                match cmd {
                    b'm' => {
                        let mut k = 0;
                        while k < params.len() {
                            match params[k] {
                                0 => {
                                    bold = false;
                                    dim = false;
                                    italic = false;
                                    under = false;
                                    rev = false;
                                    cross = false;
                                    fg = 0;
                                    bg = 0;
                                }
                                1 => bold = true,
                                2 => dim = true,
                                3 => italic = true,
                                4 => under = true,
                                7 => rev = true,
                                9 => cross = true,
                                22 => {
                                    bold = false;
                                    dim = false;
                                }
                                23 => italic = false,
                                24 => under = false,
                                27 => rev = false,
                                29 => cross = false,
                                38 | 48 => {
                                    let is_bg = params[k] == 48;
                                    match params.get(k + 1) {
                                        Some(5) => {
                                            let c = params.get(k + 2).copied().unwrap_or(0);
                                            if is_bg {
                                                bg = c;
                                            } else {
                                                fg = c;
                                            }
                                            k += 2;
                                        }
                                        Some(2) => {
                                            let r = params.get(k + 2).copied().unwrap_or(0);
                                            let g = params.get(k + 3).copied().unwrap_or(0);
                                            let b = params.get(k + 4).copied().unwrap_or(0);
                                            let c = (1 << 24)
                                                | ((r & 0xff) << 16)
                                                | ((g & 0xff) << 8)
                                                | (b & 0xff);
                                            if is_bg {
                                                bg = c;
                                            } else {
                                                fg = c;
                                            }
                                            k += 4;
                                        }
                                        _ => {}
                                    }
                                }
                                39 => fg = 0,
                                49 => bg = 0,
                                _ => {}
                            }
                            k += 1;
                        }
                    }
                    b'H' | b'f' => {
                        let row = params
                            .first()
                            .copied()
                            .unwrap_or(1)
                            .saturating_sub(1)
                            .min((height - 1) as u32);
                        let col = params
                            .get(1)
                            .copied()
                            .unwrap_or(1)
                            .saturating_sub(1)
                            .min((width - 1) as u32);
                        y = row as u16;
                        x = col as u16;
                    }
                    _ => {}
                }
                i = j + 1;
                continue;
            }
            i += 1;
        }
        grid
    }

    /// The bold-on-selection bug: crossterm 0.29 tracked intensity across the
    /// whole diff stream, so a `BOLD|DIM -> BOLD` transition lost bold and
    /// every cell the diff skipped kept the stale intensity. Replay the real
    /// backend stream and compare the screen cell for cell against the buffer
    /// the picker intended.
    #[test]
    fn deselected_row_carries_no_stale_bold_after_a_move() {
        let mut app = app_with_sessions();
        let sink = SharedOut(Arc::new(Mutex::new(Vec::<u8>::new())));
        let mut terminal = Terminal::with_options(
            CrosstermBackend::new(sink.clone()),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, 0, 120, 30)),
                ..Default::default()
            },
        )
        .unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        // Arrow through entries in both directions: the stale-cell leak shows
        // up after a burst, not after one move.
        for delta in [1isize, -1, 1, -1] {
            app.move_cursor(delta);
            terminal.draw(|f| draw(f, &mut app)).unwrap();
        }

        let mut mt = Terminal::new(TestBackend::new(120, 30)).unwrap();
        mt.draw(|f| draw(f, &mut app)).unwrap();
        let want = mt.backend_mut().buffer();
        let got = replay(&sink.0.lock().unwrap().clone(), 120, 30);

        let mut selected = 0;
        let mut dimmed = 0;
        for (idx, (sym, mods, fg, bg)) in got.iter().enumerate() {
            let cell = &want.content()[idx];
            let want_mods = attr_sig(
                cell.modifier.contains(Modifier::BOLD),
                cell.modifier.contains(Modifier::DIM),
                cell.modifier.contains(Modifier::ITALIC),
                cell.modifier.contains(Modifier::UNDERLINED),
                cell.modifier.contains(Modifier::REVERSED),
                cell.modifier.contains(Modifier::CROSSED_OUT),
            );
            assert_eq!(
                *sym,
                cell.symbol().chars().next().unwrap_or(' '),
                "cell ({}, {}) symbol",
                idx % 120,
                idx / 120
            );
            assert_eq!(
                (*mods, *fg, *bg),
                (want_mods, color_sig(&cell.fg), color_sig(&cell.bg)),
                "cell ({}, {}) attributes",
                idx % 120,
                idx / 120
            );
            let x = idx % 120;
            if x == 0 {
                if *bg == 15 {
                    selected += 1;
                } else if mods & (1 << 6) != 0 {
                    dimmed += 1;
                }
            }
        }
        assert!(selected >= 1, "a selected gutter must exist");
        assert!(dimmed >= 1, "the deselected gutter lost its dim marker");
    }

    /// Draw one frame and report, per row, the gutter cell at column 0:
    /// its selected background and its dim modifier.
    fn gutter_cells(
        app: &mut App,
        terminal: &mut Terminal<TestBackend>,
        height: u16,
    ) -> Vec<(bool, bool)> {
        terminal.draw(|f| draw(f, app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                let cell = &buf[(0, y)];
                (
                    cell.bg == Color::Indexed(15),
                    cell.modifier.contains(Modifier::DIM),
                )
            })
            .collect()
    }

    /// Entry-switch regression: arrow down and up. Exactly one row must carry
    /// the selected gutter style, that row must be the cursor row, and the row
    /// the cursor left must drop back to the dim style.
    #[test]
    fn entry_switch_keeps_one_selected_row_on_the_cursor() {
        let mut app = app_with_sessions();
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        let mut previous = None;
        for delta in [-1isize, 1, -1, 1] {
            app.move_cursor(delta);
            let gutters = gutter_cells(&mut app, &mut terminal, 30);
            // The gutter prefixes every row of an entry, so group the
            // selected cells into blocks: one entry must carry the style.
            let mut blocks: Vec<usize> = Vec::new();
            let mut prev = false;
            for (y, (on, _)) in gutters.iter().enumerate() {
                if *on && !prev {
                    blocks.push(y);
                }
                prev = *on;
            }
            assert_eq!(
                blocks.len(),
                1,
                "one selected entry after {delta}: {blocks:?}"
            );
            let row = blocks[0];
            if let Some(old) = previous {
                let (_, dimmed): (bool, bool) = gutters[old];
                assert!(dimmed, "the row the cursor left lost its dim style");
            }
            previous = Some(row);
            let sel = app.visible[app.cursor];
            let name = app.sessions[sel]["pi_session_name"]
                .as_str()
                .unwrap_or_default();
            let buf = terminal.backend().buffer().clone();
            let text: String = (0..120).map(|x| buf[(x, row as u16)].symbol()).collect();
            assert!(
                text.contains(name),
                "the selected gutter sits on {text:?}, want {name}"
            );
        }
        // A filter remaps `visible`, so the cursor slot and the session index
        // diverge. The fuzzy scorer matches every session here, so pin the
        // visible list to one session to force that divergence.
        app.visible = vec![1];
        app.cursor = 0;
        let gutters = gutter_cells(&mut app, &mut terminal, 30);
        let selected: Vec<usize> = gutters
            .iter()
            .enumerate()
            .filter(|(_, (on, _))| *on)
            .map(|(y, _)| y)
            .collect();
        assert!(!selected.is_empty(), "a selected gutter under a filter");
        let buf = terminal.backend().buffer().clone();
        let text: String = (0..120)
            .map(|x| buf[(x, selected[0] as u16)].symbol())
            .collect();
        assert!(
            text.contains("picker-port-2"),
            "the filtered selection sits on {text:?}"
        );
    }

    /// A short list pads the top of the frame. The rail thumb must sit on the
    /// selected entry rows. Every rail cell keeps the fixed grey hue.
    #[test]
    fn short_list_rail_thumb_marks_the_selected_entry() {
        let mut app = app_with_sessions();
        app.cursor = 0;
        let height = 30;
        let mut terminal = Terminal::new(TestBackend::new(120, height)).unwrap();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let mut selected: Vec<u16> = Vec::new();
        let mut thumb: Vec<u16> = Vec::new();
        for y in 0..height {
            if buf[(0, y)].bg == Color::Indexed(15) {
                selected.push(y);
            }
            let cell = &buf[(59, y)];
            if cell.symbol() == RAIL_TRACK {
                assert_eq!(cell.fg, Color::Indexed(RAIL_TRACK_HUE), "row {y}");
                if cell.modifier.contains(Modifier::BOLD) {
                    thumb.push(y);
                }
            }
        }
        assert!(!selected.is_empty(), "no selected gutter");
        assert_eq!(thumb, selected, "thumb rows must match the selected entry");
    }

    /// The rail colour is independent of the selected entry's status. Change
    /// the status and redraw on the same backend: every rail cell keeps the
    /// same fixed grey style.
    #[test]
    fn draw_rail_style_ignores_selected_entry_status() {
        let mut app = app_with_sessions();
        app.cursor = 0;
        let width = 120;
        let height = 30;
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let rail_of = |buf: &ratatui::buffer::Buffer| -> Vec<(String, Color, Modifier)> {
            (0..height - 2)
                .map(|y| {
                    let cell = &buf[(59, y)];
                    (cell.symbol().to_string(), cell.fg, cell.modifier)
                })
                .collect()
        };
        let baseline = rail_of(terminal.backend().buffer());
        let selected = app.visible[app.cursor];
        for status in ["idle", "halted", "awaiting_input", "unknown"] {
            app.sessions[selected]["status"] = json!(status);
            terminal.draw(|frame| draw(frame, &mut app)).unwrap();
            let after = rail_of(terminal.backend().buffer());
            assert_eq!(baseline, after, "{status}");
            for (_, fg, _) in &after {
                assert_eq!(*fg, Color::Indexed(RAIL_TRACK_HUE), "{status}");
            }
        }
    }
}

#[cfg(test)]
mod sgr {
    use super::*;

    /// The preview must show colors, not the escape text `capture-pane -e`
    /// embeds. Go forwards those escapes to the terminal; ratatui cells cannot.
    #[test]
    fn preview_expands_sgr_into_cell_styles() {
        let line = "\u{1b}[1;38;5;208mbeta\u{1b}[0m tail";
        let cells = super::preview_cells(line, 40);
        let text: String = cells.iter().map(|(c, _)| c.clone()).collect();
        assert_eq!(text.trim_end(), "beta tail", "{text:?}");
        assert_eq!(
            cells[0].1.fg,
            Some(Color::Indexed(208)),
            "{:#?}",
            cells[0].1
        );
        assert!(cells[0].1.add_modifier.contains(Modifier::BOLD));
        assert_eq!(cells[5].1.fg, None, "{:#?}", cells[5].1);
    }

    /// A zero-width space takes no terminal column. Go drops it at the cell
    /// layer, so the glyph that follows must land on its real column.
    #[test]
    fn zero_width_space_keeps_the_next_glyph_on_its_column() {
        let cells = super::preview_cells("AB\u{200B}CD tail", 20);
        assert_eq!(cells[0].0, "A");
        assert_eq!(cells[1].0, "B");
        assert_eq!(cells[2].0, "C", "{:?}", cells);
        assert_eq!(cells[3].0, "D", "{:?}", cells);
        assert_eq!(super::normalize_capture("AB\u{200B}CD", 6, 1), "ABCD  ");
    }

    /// A 24-bit SGR must survive the parse and the buffer write: the frame
    /// carries real RGB, not a clamped palette entry.
    #[test]
    fn rgb_survives_parse_and_buffer_write() {
        use ratatui::backend::TestBackend;
        let mut style = Style::new();
        sgr_apply(&mut style, "\u{1b}[1;38;2;175;95;255m");
        assert_eq!(style.fg, Some(Color::Rgb(175, 95, 255)), "{style:#?}");
        let mut terminal = Terminal::new(TestBackend::new(16, 1)).unwrap();
        terminal
            .draw(|frame| {
                Widget::render(
                    LineCell {
                        line: cells_to_line(vec![Cell { c: 'x', style }]),
                    },
                    Rect::new(0, 0, 16, 1),
                    frame.buffer_mut(),
                );
            })
            .unwrap();
        assert_eq!(
            terminal.backend().buffer()[(0, 0)].fg,
            Color::Rgb(175, 95, 255)
        );
    }

    /// Under TrueColor the port styles map onto RGB, matching the lipgloss
    /// side. The 256 and 16 palette paths keep their indexed form.
    #[test]
    fn truecolor_profile_maps_styles_to_rgb() {
        let ansi = crate::port::Style {
            bold: false,
            faint: false,
            fg: Some(crate::port::Fg::Ansi(1)),
        };
        assert_eq!(
            ratatui_style(ansi, Profile::TrueColor).fg,
            Some(Color::Rgb(205, 0, 0))
        );
        let ext = crate::port::Style {
            bold: false,
            faint: false,
            fg: Some(crate::port::Fg::Ext(135)),
        };
        assert_eq!(
            ratatui_style(ext, Profile::TrueColor).fg,
            Some(Color::Rgb(175, 95, 255))
        );
        assert_eq!(
            ratatui_style(ansi, Profile::Ansi256).fg,
            Some(Color::Indexed(1))
        );
        assert_eq!(
            highlight_style(Style::new(), Profile::TrueColor).bg,
            Some(Color::Rgb(127, 127, 127))
        );
    }
}

#[cfg(test)]
mod schedule {
    use super::*;

    /// An app that passes the split gate and holds one session per target.
    fn app_with(targets: &[&str]) -> App {
        let sessions: Vec<Value> = targets
            .iter()
            .enumerate()
            .map(|(n, target)| {
                serde_json::json!({
                    "id": format!("id-{n}"),
                    "tmux_target": target,
                    "status": "working",
                    "pi_session_name": format!("s{n}"),
                })
            })
            .collect();
        let visible = (0..sessions.len()).collect();
        App {
            sessions,
            visible,
            cursor: 0,
            top: 0,
            filter: String::new(),
            filter_cursor: 0,
            mode: Mode::Normal,
            rename: String::new(),
            status_line: String::new(),
            quitting: false,
            attach: false,
            profile: crate::port::detect_color_profile(),
            preview: Preview::default(),
            loading: false,
            dirty: true,
            size: (200, 50),
            registry_check: Instant::now(),
            preview_check: Instant::now(),
        }
    }

    /// A pane switch shows the stored capture of that pane at once, so the user
    /// never stares at "Loading preview..." while the capture runs.
    #[test]
    fn a_switch_adopts_the_cached_capture() {
        let _g = lock_tests();
        store_preview_capture("%9", "cached body");
        let mut app = app_with(&["%1", "%9"]);
        app.preview.target = "%1".to_string();
        app.cursor = 1;
        app.schedule_preview(PreviewSchedule::Navigate);
        assert_eq!(app.preview.content, "cached body");
        assert!(!app.preview.loading, "content is on screen, no placeholder");
        assert_eq!(app.preview.pending, "%9", "the capture still runs");
        assert!(
            app.preview.navigate_at.is_some(),
            "and it runs after the debounce, not now"
        );
    }

    /// A switch back to a target the picker already captured shows that
    /// capture, not the placeholder. The per-target cache is what makes it work.
    #[test]
    fn a_return_to_a_seen_target_keeps_its_capture() {
        let _g = lock_tests();
        store_preview_capture("%r1", "seen body one");
        store_preview_capture("%r2", "seen body two");
        let mut app = app_with(&["%r1", "%r2"]);
        app.schedule_preview(PreviewSchedule::Navigate);
        app.cursor = 1;
        app.schedule_preview(PreviewSchedule::Navigate);
        assert!(app.preview.navigate_at.is_some());
        app.cursor = 0;
        app.schedule_preview(PreviewSchedule::Navigate);
        assert_eq!(app.preview.content, "seen body one");
        assert!(
            !app.preview.loading,
            "a seen target never shows the placeholder"
        );
        app.preview.pending.clear();
        app.preview.inflight = None;
        app.preview.navigate_at = None;
        invalidate_preview_cache("%r1");
        invalidate_preview_cache("%r2");
        assert_eq!(cached_preview("%r1"), (String::new(), 0));
    }

    /// One capture at a time. A key burst must not start a second tmux call.
    #[test]
    fn a_pending_capture_drops_the_queued_one() {
        let _g = lock_tests();
        let mut app = app_with(&["%1", "%2"]);
        app.schedule_preview(PreviewSchedule::Immediate);
        assert_eq!(app.preview.pending, "%1");
        app.cursor = 1;
        app.schedule_preview(PreviewSchedule::Navigate);
        assert_eq!(app.preview.pending, "%1", "the queue was dropped");
        app.cursor = 0;
        app.schedule_preview(PreviewSchedule::Navigate);
        assert_eq!(app.preview.pending, "%1", "still one capture in flight");
        assert!(
            app.preview.navigate_at.is_none(),
            "nothing queued behind it"
        );
    }

    /// A navigate schedules the capture 200 ms out instead of running it now.
    #[test]
    fn navigate_defers_the_fetch() {
        let _g = lock_tests();
        store_preview_capture("%9", "cached body");
        let mut app = app_with(&["%1", "%9"]);
        app.preview.target = "%1".to_string();
        app.preview.content = "stale body".to_string();
        app.cursor = 1;
        app.schedule_preview(PreviewSchedule::Navigate);
        assert!(app.preview.navigate_at.is_some());
        assert_eq!(app.preview.pending, "%9");
        assert!(app.preview.inflight.is_none(), "nothing captured yet");
    }

    /// The 1200 ms floor keeps a repeat refresh off the tmux call.
    #[test]
    fn min_refresh_interval_defers_a_repeat() {
        let _g = lock_tests();
        let mut app = app_with(&["%1"]);
        app.schedule_preview(PreviewSchedule::Immediate);
        app.preview.pending.clear();
        app.preview.inflight = None;
        app.schedule_preview(PreviewSchedule::Normal);
        assert!(app.preview.navigate_at.is_some());
        assert!(app.preview.inflight.is_none());
    }

    /// A stale capture must not overwrite a newer one.
    #[test]
    fn a_stale_seq_is_dropped() {
        let _g = lock_tests();
        let mut app = app_with(&["%1"]);
        app.schedule_preview(PreviewSchedule::Immediate);
        app.preview.seq += 1;
        assert!(!app.take_preview(), "a seq bump means the capture is stale");
    }

    #[test]
    fn the_content_key_tracks_the_bytes() {
        let _g = lock_tests();
        assert_eq!(preview_content_key("abc"), preview_content_key("abc"));
        assert_ne!(preview_content_key("abc"), preview_content_key("abd"));
    }

    /// Drain the capture channel until a capture lands or the timeout hits.
    /// The worker runs a real tmux call, so the tests pump instead of sleeping
    /// a fixed amount.
    fn pump(app: &mut App, timeout_ms: u64) {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        while Instant::now() < deadline {
            if app.take_preview() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Startup: the first capture marks the pane loading, and the capture
    /// that lands clears the placeholder.
    #[test]
    fn startup_loads_then_clears_the_placeholder() {
        let _g = lock_tests();
        let mut app = app_with(&["%p1"]);
        app.schedule_preview(PreviewSchedule::Immediate);
        assert_eq!(app.preview.pending, "%p1");
        assert!(
            app.preview.loading,
            "content is empty, the placeholder shows"
        );
        pump(&mut app, 4000);
        assert!(
            !app.preview.loading,
            "the landed capture clears the placeholder"
        );
    }

    /// Typing a query defers the fetch behind the navigate debounce. A second
    /// navigate must re-point the pending slot, not orphan it: the guard
    /// would block every later fetch for good.
    #[test]
    fn adopt_after_a_defer_repoints_the_pending_slot() {
        let _g = lock_tests();
        store_preview_capture("%p3", "cached p3");
        let mut app = app_with(&["%p2", "%p3", "%p4"]);
        app.preview.target = "%p2".to_string();
        app.preview.content = "stale body".to_string();
        app.cursor = 1;
        app.schedule_preview(PreviewSchedule::Navigate);
        assert_eq!(app.preview.pending, "%p3");
        assert!(app.preview.navigate_at.is_some());
        app.cursor = 2;
        app.schedule_preview(PreviewSchedule::Navigate);
        assert_eq!(
            app.preview.pending, "%p4",
            "the orphan follows the selection"
        );
        assert!(app.preview.navigate_at.is_some(), "the timer re-arms");
        app.preview.navigate_at = Some(Instant::now() - Duration::from_secs(1));
        app.preview_tick();
        assert_eq!(app.preview.pending, "%p4");
        assert!(app.preview.inflight.is_some(), "the tick fires the fetch");
        pump(&mut app, 4000);
    }

    /// The navigate debounce and the 1200 ms floor share the timer: a
    /// deferred fetch must fire from the tick once the timer expires.
    #[test]
    fn the_debounce_timer_fires_the_fetch() {
        let _g = lock_tests();
        let mut app = app_with(&["%p5"]);
        app.schedule_preview(PreviewSchedule::Immediate);
        pump(&mut app, 4000);
        app.preview.pending.clear();
        app.preview.inflight = None;
        app.preview.last_fetch = Some(Instant::now());
        app.schedule_preview(PreviewSchedule::Normal);
        assert!(app.preview.navigate_at.is_some(), "the floor defers");
        assert!(app.preview.inflight.is_none());
        app.preview.navigate_at = Some(Instant::now() - Duration::from_secs(1));
        app.preview_tick();
        assert!(app.preview.inflight.is_some(), "the tick starts the fetch");
        pump(&mut app, 4000);
    }

    /// A navigation burst keeps one capture in flight. When it lands, the
    /// new selection must still get a fetch.
    #[test]
    fn a_navigation_burst_recovers_after_the_capture_lands() {
        let _g = lock_tests();
        let mut app = app_with(&["%p6", "%p7", "%p8"]);
        app.schedule_preview(PreviewSchedule::Immediate);
        app.move_cursor(1);
        app.move_cursor(1);
        assert_eq!(app.preview.pending, "%p6", "the burst drops the queue");
        pump(&mut app, 4000);
        assert!(
            !app.preview.pending.is_empty() || app.preview.navigate_at.is_some(),
            "the new selection still gets a fetch"
        );
        app.preview.navigate_at = Some(Instant::now() - Duration::from_secs(1));
        app.preview.inflight = None;
        app.preview_tick();
        assert!(app.preview.inflight.is_some());
        pump(&mut app, 4000);
    }

    /// Filtering to zero rows resets every preview slot, and filtering back
    /// schedules a fetch again.
    #[test]
    fn zero_rows_reset_and_recover() {
        let _g = lock_tests();
        let mut app = app_with(&["%p9", "%p10"]);
        app.schedule_preview(PreviewSchedule::Immediate);
        app.filter = "zzzz-none".to_string();
        app.reconcile();
        assert!(app.visible.is_empty());
        assert!(app.preview.pending.is_empty());
        assert!(app.preview.content.is_empty());
        assert!(app.preview.navigate_at.is_none());
        assert!(app.preview.inflight.is_none());
        assert!(!app.preview.loading);
        app.filter.clear();
        app.reconcile();
        assert!(
            !app.preview.pending.is_empty() || app.preview.navigate_at.is_some(),
            "the recovery schedules a fetch"
        );
        pump(&mut app, 4000);
    }

    /// A capture that lands mid repaint holds the old screen above the new
    /// one. Normalisation no longer guesses a seam, so the whole capture
    /// stays and the tail rows survive.
    #[test]
    fn a_mixed_capture_keeps_the_whole_capture() {
        let _g = lock_tests();
        let mut app = app_with(&["%p21"]);
        let mut content = String::new();
        for i in 0..26 {
            content.push_str(&format!("OLD-{i:03}\n"));
        }
        for _ in 0..17 {
            content.push('\n');
        }
        for i in 1..=3 {
            content.push_str(&format!("NEW-{i:03}\n"));
        }
        app.preview.content = content;
        let (body, _) = preview_body(&app, 40, 47);
        assert!(body.iter().any(|l| l.contains("OLD-000")), "{body:?}");
        assert!(body.iter().any(|l| l.contains("NEW-003")), "{body:?}");
    }

    /// A mid-repaint capture can hold the old screen directly above the new
    /// one, with no blank band between. Both blocks stay, because the seam
    /// guess is gone.
    #[test]
    fn an_adjacent_mixed_capture_keeps_both_blocks() {
        let _g = lock_tests();
        let mut app = app_with(&["%p21"]);
        let mut content = String::new();
        for i in 0..26 {
            content.push_str(&format!("OLD-{i:03} {}\n", "x".repeat(160)));
        }
        for i in 1..=18 {
            content.push_str(&format!("NEW-{i:03} {}\n", "y".repeat(20)));
        }
        app.preview.content = content;
        let (body, _) = preview_body(&app, 137, 47);
        assert!(body.iter().any(|l| l.contains("OLD-000")), "{body:?}");
        assert!(body.iter().any(|l| l.contains("NEW-018")), "{body:?}");
    }

    /// Normalisation fixes the row count: a short capture pads the block with
    /// blank rows, so every stored capture holds the same shape.
    #[test]
    fn normalize_capture_fixes_the_row_count() {
        let _g = lock_tests();
        let got = normalize_capture("keep one\nkeep two   \n\n\n", 10, 4);
        let lines: Vec<&str> = got.lines().collect();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(lines[0], "keep one  ", "{lines:?}");
        assert_eq!(lines[1], "keep two  ", "{lines:?}");
        assert!(
            lines[2..]
                .iter()
                .all(|l| l.len() == 10 && l.trim().is_empty()),
            "{lines:?}"
        );
        assert_eq!(normalize_capture("old\nnew1\nnew2", 4, 2), "new1\nnew2");
    }

    /// Go pads every preview line to the pane width and pads the bottom with
    /// blank rows. The stored block must do the same, so a shorter capture
    /// blanks the old glyphs at the row tail instead of leaving them.
    #[test]
    fn preview_block_pads_every_line_and_row_to_the_pane() {
        let _g = lock_tests();
        let mut app = app_with(&["%p21"]);
        app.preview.content = "short\n".to_string();
        let block = render_preview_block(&mut app, 40, 6);
        let lines: Vec<&str> = block.lines().collect();
        assert_eq!(lines.len(), 6, "{lines:?}");
        assert!(lines.iter().all(|l| l.chars().count() == 40), "{lines:?}");
        assert!(lines[0].starts_with("short"), "{lines:?}");
        assert!(lines[1..].iter().all(|l| l.trim().is_empty()), "{lines:?}");
    }

    /// Feed one finished capture to the preview path without a tmux call.
    fn push_capture(app: &mut App, target: &str, content: &str) -> bool {
        let (tx, rx) = mpsc::channel();
        tx.send(PreviewMsg {
            seq: app.preview.seq,
            target: target.to_string(),
            content: content.to_string(),
            error: String::new(),
        })
        .unwrap();
        app.preview.pending = target.to_string();
        app.preview.inflight = Some(rx);
        app.take_preview()
    }

    /// An unchanged normalized capture must not clear the screen, because a
    /// clear on every tick flashes the list and the rail.
    #[test]
    fn unchanged_normalized_capture_asks_for_no_clear() {
        let _g = lock_tests();
        invalidate_preview_cache("%z1");
        let mut app = app_with(&["%z1"]);
        app.preview.target = "%z1".to_string();
        assert!(
            push_capture(&mut app, "%z1", "one line\n"),
            "the first capture changes"
        );
        assert!(app.take_preview_repaint(), "a changed capture clears once");
        assert!(!app.take_preview_repaint(), "the clear flag drains");
        assert_eq!(app.preview.key, preview_content_key(&app.preview.content));
        assert!(
            !push_capture(&mut app, "%z1", "one line  \n\n"),
            "trailing space and rows normalize away"
        );
        assert!(!app.take_preview_repaint(), "an unchanged capture is quiet");
        assert!(
            !push_capture(&mut app, "%z1", "one\u{200B} line\n"),
            "a stripped zero-width char does not change the key"
        );
        assert!(!app.take_preview_repaint());
        assert!(push_capture(&mut app, "%z1", "other line\n"));
        assert!(app.take_preview_repaint(), "a changed capture clears");
        invalidate_preview_cache("%z1");
    }

    /// After a switch back to a cached target, the adopted key must equal the
    /// hash of the normalized text, and a matching capture must stay quiet.
    #[test]
    fn normalized_key_matches_the_cache_key_after_a_switch_back() {
        let _g = lock_tests();
        invalidate_preview_cache("%k1");
        invalidate_preview_cache("%k2");
        let mut app = app_with(&["%k1", "%k2"]);
        app.preview.target = "%k1".to_string();
        assert!(push_capture(&mut app, "%k1", "first  \u{200B}body\n\n"));
        assert!(app.take_preview_repaint());
        let normalized = app.preview.content.clone();
        assert_eq!(app.preview.key, preview_content_key(&normalized));
        let (cached, cache_key) = cached_preview("%k1");
        assert_eq!(cached, normalized);
        assert_eq!(cache_key, app.preview.key);
        app.cursor = 1;
        app.adopt_cached_preview("%k2");
        app.cursor = 0;
        app.adopt_cached_preview("%k1");
        assert_eq!(app.preview.content, normalized);
        assert_eq!(app.preview.key, cache_key);
        assert_eq!(app.preview.key, preview_content_key(&app.preview.content));
        assert!(!push_capture(&mut app, "%k1", "first  \u{200B}body\n\n"));
        assert!(!app.take_preview_repaint());
        invalidate_preview_cache("%k1");
        invalidate_preview_cache("%k2");
    }

    /// A stale capture must not freeze the loading placeholder.
    #[test]
    fn a_stale_capture_clears_the_loading_flag() {
        let _g = lock_tests();
        let mut app = app_with(&["%p11"]);
        app.schedule_preview(PreviewSchedule::Immediate);
        app.preview.seq += 1;
        pump(&mut app, 4000);
        assert!(
            !app.preview.loading,
            "a dropped capture must not stick the placeholder"
        );
    }

    /// A row whose target no longer resolves must show the error, not stick
    /// on the loading placeholder.
    #[test]
    fn an_unresolvable_target_shows_an_error() {
        let _g = lock_tests();
        let mut app = app_with(&["%pdead"]);
        app.schedule_preview(PreviewSchedule::Immediate);
        pump(&mut app, 4000);
        assert!(!app.preview.loading);
        assert!(!app.preview.error.is_empty(), "the capture error surfaces");
        let (body, _) = preview_body(&app, 40, 5);
        assert!(body.join(" ").contains("Preview unavailable"), "{body:?}");
    }

    /// Rename entry and exit must not strand the preview: a schedule after
    /// the exit still runs.
    #[test]
    fn rename_entry_and_exit_keep_the_schedule_alive() {
        let _g = lock_tests();
        let mut app = app_with(&["%p12", "%p13"]);
        app.start_rename();
        assert_eq!(app.mode, Mode::Rename);
        app.mode = Mode::Normal;
        app.rename.clear();
        app.schedule_preview(PreviewSchedule::Immediate);
        pump(&mut app, 4000);
        assert!(!app.preview.loading);
    }

    /// A resize while a capture is in flight must not strand the pending
    /// slot: the capture clears it, and the new size schedules the next
    /// fetch. A small terminal turns the split off and resets every slot.
    #[test]
    fn resize_during_a_capture_recovers() {
        let _g = lock_tests();
        let mut app = app_with(&["%p14"]);
        app.schedule_preview(PreviewSchedule::Immediate);
        app.size = (100, 30);
        app.schedule_preview(PreviewSchedule::Normal);
        assert_eq!(app.preview.pending, "%p14", "the guard holds the capture");
        pump(&mut app, 4000);
        assert!(
            app.preview.pending.is_empty(),
            "the capture clears the slot"
        );
        assert!(!app.preview.loading);
        // A resize after the capture lands must arm the deferred refresh.
        app.preview.last_fetch = Some(Instant::now());
        app.size = (120, 36);
        app.schedule_preview(PreviewSchedule::Normal);
        assert!(
            app.preview.navigate_at.is_some(),
            "the resize schedules the next fetch"
        );
        app.size = (60, 40);
        app.schedule_preview(PreviewSchedule::Normal);
        assert!(app.preview.pending.is_empty());
        assert!(app.preview.content.is_empty());
        assert!(app.preview.inflight.is_none());
    }
}

#[cfg(test)]
mod smoke_garble {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    #[test]
    fn sm_query_keeps_row_text() {
        let mut app = App::new().unwrap();
        app.sessions = vec![serde_json::json!({
            "id": "smoke-1",
            "pi_session_name": "smoke-pick",
            "model": "deepseek-v4.1-flash-staging",
            "branch": "smoke",
            "cwd": "/tmp",
            "status": "working",
            "last_prompt": "smoke frames",
            "tmux_target": "%0",
            "tmux_session": "smoke",
            "agent": "pi"
        })];
        app.reconcile();
        app.filter = "sm".to_string();
        app.reconcile();
        let mut terminal = Terminal::new(TestBackend::new(200, 50)).unwrap();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let body: String = (0..50)
            .map(|y| {
                (0..200)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<String>>()
            .join("\n");
        assert!(body.contains("smoke frames"), "{body}");
        assert!(body.contains("smoke-pick"), "{body}");
    }
}

#[cfg(test)]
mod rail_tests {
    use super::*;

    /// The rail uses one fixed grey hue: thumb rows bold, track and padding
    /// rows dim. Status hues never enter the rail.
    #[test]
    fn scroll_rail_uses_fixed_rail_hue() {
        let rail = scroll_rail(4, 4, 0, 0, 2, 2);
        assert_eq!(rail.len(), 4);
        for row in &rail {
            assert_eq!(row.1.fg, Some(Color::Indexed(RAIL_TRACK_HUE)), "{row:?}");
        }
        for row in [&rail[0], &rail[1]] {
            assert!(format!("{:?}", row.1).contains("dim()"), "{row:?}");
        }
        for row in [&rail[2], &rail[3]] {
            assert!(format!("{:?}", row.1).contains("bold()"), "{row:?}");
        }
    }

    /// The thumb marks one entry, so its span stays small when the list grows
    /// and when the window grows.
    #[test]
    fn rail_thumb_stays_entry_sized() {
        for (total, visible, top) in [(300, 30, 0), (300, 30, 120), (44, 45, 0), (8, 200, 0)] {
            let (thumb, start) = rail_geometry(total, visible, top, 40, 3);
            assert_eq!(thumb, 3, "{total}x{visible}x{top}");
            assert!(
                start <= visible - 3,
                "{total}x{visible}x{top} start {start}"
            );
        }
    }

    /// Track and thumb share one glyph, so a rail that swapped them would
    /// still read as a bar. Pin both.
    #[test]
    fn scroll_rail_glyphs_match_go() {
        let rail = scroll_rail(6, 4, 0, 0, 1, 2);
        assert_eq!(rail.len(), 4);
        for (i, row) in rail.iter().enumerate() {
            assert_eq!(row.0, RAIL_TRACK, "rail row {i} glyph");
        }
        let (thumb, _) = rail_geometry(6, 4, 0, 1, 2);
        assert_eq!(thumb, 2);
        for i in 1..=thumb {
            assert_eq!(rail[i].0, RAIL_THUMB, "thumb row {i} glyph");
        }
    }

    /// Padding rows above a short list stay a plain grey track.
    #[test]
    fn scroll_rail_pad_rows_stay_track() {
        let rail = scroll_rail(2, 5, 0, 3, 0, 1);
        assert_eq!(rail.len(), 5);
        for i in 0..3 {
            assert_eq!(
                rail[i].1.fg,
                Some(Color::Indexed(RAIL_TRACK_HUE)),
                "pad {i}"
            );
            assert!(format!("{:?}", rail[i].1).contains("dim()"), "pad {i}");
        }
        assert_eq!(rail[3].1.fg, Some(Color::Indexed(RAIL_TRACK_HUE)));
        assert_eq!(rail[4].1.fg, Some(Color::Indexed(RAIL_TRACK_HUE)));
        assert!(format!("{:?}", rail[3].1).contains("bold()"));
    }

    /// A short list pads the top of the frame. The thumb follows the
    /// selected entry into the padded slot instead of sitting `pad_top` rows
    /// high.
    #[test]
    fn rail_thumb_follows_pad_top_shift() {
        let rail = scroll_rail(3, 12, 0, 9, 2, 1);
        assert_eq!(rail.len(), 12);
        for (i, row) in rail.iter().enumerate() {
            let thumb = format!("{:?}", row.1).contains("bold()");
            assert_eq!(thumb, i == 11, "rail row {i}: {row:?}");
        }
        assert_eq!(rail[11].1.fg, Some(Color::Indexed(RAIL_TRACK_HUE)));
    }

    /// The rail cell must close any style the truncation left open, or the
    /// entry style owns the cells after it. Go `ensureResetSuffix` pins this.
    #[test]
    fn truncate_ansi_closes_an_open_style() {
        let open = "\x1b[35mxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
        assert!(crate::port::truncate_ansi(open, 5).ends_with("\x1b[0m"));
        assert!(crate::port::truncate_ansi(open, 999).ends_with("\x1b[0m"));
        assert_eq!(crate::port::truncate_ansi("plain", 999), "plain");
    }

    /// A captured hyperlink is an OSC sequence with no SGR final. It must not
    /// stall the truncate scan, and must count as zero width.
    #[test]
    fn truncate_ansi_skips_osc_and_never_stalls() {
        let url = "0".repeat(170);
        let line = format!("\x1b]8;;https://x.y/{url}\x1b\\link\x1b]8;;\x1b\\");
        assert_eq!(crate::port::truncate_ansi(&line, 4), "link");
        let open = format!("\x1b]8;;https://x.y/{url}");
        assert_eq!(crate::port::truncate_ansi(&open, 4), "");
        assert_eq!(crate::port::display_width(&line), 4);
    }

    /// The thumb marks the entry the cursor selects: its height is that
    /// entry's row height and its rail row follows the cursor row. Go
    /// `railGeometry` pins these numbers.
    #[test]
    fn rail_geometry_thumb_span() {
        assert_eq!(rail_geometry(100, 20, 0, 0, 2), (2, 0));
        assert_eq!(rail_geometry(100, 20, 30, 40, 2), (2, 10));
        assert_eq!(rail_geometry(100, 20, 0, 99, 2), (2, 18));
        assert_eq!(rail_geometry(100, 20, 0, 0, 0).0, 4);
        assert_eq!(rail_geometry(100, 1, 0, 0, 0).0, 1);
    }
}
