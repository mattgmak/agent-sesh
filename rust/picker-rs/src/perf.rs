//! Perf event log. AGENT_SESH_PERF names the file, `1` picks the state dir.
//!
//! The log answers one question the CPU profile cannot: how long a user waits
//! between a keystroke and the frame that answers it. One line per event:
//! microseconds, event name, detail.
//!
//! The clock is epoch microseconds, the same clock a driver script reads, so
//! the script can mark phase boundaries in the log and the report can bucket
//! by phase.
//!
//! The file stays open for the whole run. Opening it per event would cost more
//! than the events it measures.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

static FILE: LazyLock<Mutex<Option<File>>> = LazyLock::new(|| Mutex::new(None));

fn log_path() -> Option<PathBuf> {
    let raw = std::env::var("AGENT_SESH_PERF").ok()?;
    let raw = raw.trim().to_string();
    if raw.is_empty() {
        return None;
    }
    if raw == "1" || raw.eq_ignore_ascii_case("true") {
        let state = std::env::var("XDG_STATE_HOME").unwrap_or_else(|_| {
            std::env::var("HOME")
                .map(|h| format!("{h}/.local/state"))
                .unwrap_or_else(|_| ".".to_string())
        });
        return Some(PathBuf::from(state).join("agent-sesh").join("perf.log"));
    }
    Some(PathBuf::from(raw))
}

fn epoch_us() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros())
        .unwrap_or(0)
}

/// Open the log once. A disabled log costs one env read per event.
pub fn init() {
    let Some(p) = log_path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(f) = OpenOptions::new().create(true).append(true).open(&p) else {
        return;
    };
    *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
    perf("start", &p.to_string_lossy());
}

pub fn close() {
    *FILE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn perf(event: &str, detail: &str) {
    let mut guard = FILE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(f) = guard.as_mut() else { return };
    let _ = writeln!(f, "{}\t{}\t{}\n", epoch_us(), event, detail);
}
