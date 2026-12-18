// Rust side of the pure-logic and data-path benchmark. Mirrors
// `internal/picker/bench_core_test.go` one case for one case, so
// `scripts/bench-core.sh` can put Go ns/op next to Rust ns/op.
//
// picker-rs internals are compiled into this bench crate instead of linked as
// the rlib. `preview_cells`, `preview_tail` and `scroll_rail` are private, and
// a private item is visible only inside its own module, so no external crate
// can reach them. `tui.rs` is `include!`d at the crate root, which puts every
// item at the root where `main` can call it. `fuzzy.rs`, `port.rs` and
// `width.rs` stay `#[path]` modules, because `port.rs` carries an inner
// attribute that only a module root accepts.
//
// `BENCH_TUI_INL` names the tui.rs copy to include. `scripts/bench-core.sh`
// writes one to $BENCH_CORE_RUN with the leading `//!` doc comments stripped,
// because `include!` never grants inner attributes the crate root. Set it to
// the absolute path of that copy before building.
//
// Usage: BENCH_DATA=tests/bench cargo run --release --offline --bin bench-core

include!(env!("BENCH_TUI_INL"));

#[path = "../fuzzy.rs"]
mod fuzzy;
#[path = "../port.rs"]
mod port;
#[path = "../width.rs"]
mod width;

/// `port.rs` opens with `use crate::tui` and closes with `tui::run()`. The
/// real tui now sits at the crate root, so this shim points back at it.
#[allow(dead_code)]
mod tui {
    pub fn run() -> Result<(), String> {
        super::run()
    }
}

use std::hint::black_box;

const ROUND_BUDGET: Duration = Duration::from_millis(150);
const ROUNDS: usize = 3;

fn data_dir() -> String {
    std::env::var("BENCH_DATA").unwrap_or_else(|_| "tests/bench".to_string())
}

fn fixture_path() -> String {
    format!("{}/sessions.json", data_dir())
}

fn persist_path() -> String {
    format!("/tmp/agent-sesh-bench-persist-{}.json", std::process::id())
}

fn read_fixture() -> Value {
    std::fs::read_to_string(fixture_path())
        .map(|text| serde_json::from_str(&text).unwrap_or(Value::Null))
        .unwrap_or(Value::Null)
}

fn read_capture() -> String {
    std::fs::read_to_string(format!("{}/pane-capture.txt", data_dir())).unwrap_or_default()
}

fn sessions_of(fixture: &Value) -> Vec<Value> {
    fixture
        .get("sessions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn field(session: &Value, key: &str) -> String {
    session
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// The fuzzy input, built from the fixture exactly as the Go side builds it.
fn haystacks(fixture: &Value) -> Vec<String> {
    sessions_of(fixture)
        .iter()
        .map(|s| {
            [
                field(s, "title"),
                field(s, "cwd"),
                field(s, "branch"),
                field(s, "tmux_session"),
                field(s, "pi_session_name"),
                field(s, "last_prompt"),
            ]
            .join(" ")
        })
        .collect()
}

fn ansi_lines(capture: &str) -> Vec<String> {
    capture.lines().take(120).map(str::to_string).collect()
}

fn queries() -> Vec<String> {
    [
        "pi", "mbn", "rail", "ünb", "zzz", "sess-1", "work-3", "perf",
    ]
    .iter()
    .map(|q| (*q).to_string())
    .collect()
}

fn live_panes() -> Vec<String> {
    (1..=203).map(|i| format!("%{i}")).collect()
}

fn targets() -> Vec<String> {
    (1..=32).map(|i| format!("%{i}")).collect()
}

/// Calibrate an iteration count, then average ROUNDS rounds. Same algorithm as
/// `coreTime` on the Go side, so both numbers mean the same thing.
fn measure(f: impl Fn(usize) -> u64) -> f64 {
    black_box(f(0));
    black_box(f(1));
    let mut iters = 1usize;
    loop {
        let start = Instant::now();
        let mut sink = 0u64;
        for i in 0..iters {
            sink ^= f(i);
        }
        let elapsed = start.elapsed();
        black_box(sink);
        if elapsed >= ROUND_BUDGET / 8 || iters >= 1 << 22 {
            break;
        }
        iters = (iters * 4).min(1 << 22);
    }
    let mut total = Duration::ZERO;
    for _ in 0..ROUNDS {
        let start = Instant::now();
        let mut sink = 0u64;
        for i in 0..iters {
            sink ^= f(i);
        }
        let elapsed = start.elapsed();
        black_box(sink);
        total += elapsed;
    }
    total.as_nanos() as f64 / (ROUNDS * iters) as f64
}

fn main() {
    let fixture = read_fixture();
    let sessions = sessions_of(&fixture);
    if sessions.is_empty() {
        eprintln!("bench-core: no fixture at {}", fixture_path());
        return;
    }
    let capture = read_capture();
    let hay = haystacks(&fixture);
    let queries = queries();
    let lines = ansi_lines(&capture);
    let panes = live_panes();
    let tmux_targets = targets();
    let sessions = sessions;
    let path = fixture_path();
    let out_path = persist_path();
    // Hoisted: the Rust registry port is JSON-Value based, so the encode
    // must not land inside the timed region or it measures serde, not sanitize.
    let sessions_json = serde_json::to_value(&sessions).unwrap_or(Value::Null);
    let panes_json = serde_json::json!({ "live_panes": panes });
    let profile = picker_rs::port::Profile::TrueColor;

    // Boxed so the case table can hold closures of different shapes.
    type Case<'a> = Box<dyn Fn(usize) -> u64 + 'a>;
    let cases: Vec<(&str, Case)> = vec![
        (
            "fuzzy/score",
            Box::new(|i: usize| {
                let q = queries[i % queries.len()].as_str();
                let mut sum = 0i64;
                for text in hay.iter() {
                    sum += fuzzy::score(text, q);
                }
                sum as u64
            }),
        ),
        (
            "fuzzy/match_positions",
            Box::new(|i: usize| {
                let q = queries[i % queries.len()].as_str();
                let mut sum = 0i64;
                for text in hay.iter() {
                    if let Some(m) = fuzzy::match_positions(text, q) {
                        sum += m.score + m.positions.len() as i64;
                    }
                }
                sum as u64
            }),
        ),
        (
            "fuzzy/filter",
            Box::new(|i: usize| {
                let q = queries[i % queries.len()].as_str();
                fuzzy::filter(hay.iter().map(|s| s.as_str()), q).len() as u64
            }),
        ),
        (
            "registry/load",
            Box::new(|_| {
                registry_rs::port::load(path.clone())
                    .map(|v| v.as_array().map_or(0, Vec::len) as u64)
                    .unwrap_or(1)
            }),
        ),
        (
            "registry/sanitize",
            Box::new(|_| {
                let opts = panes_json.clone();
                registry_rs::port::sanitize(sessions_json.clone(), opts)
                    .map(|v| {
                        v.as_array().map_or(0, |pair| {
                            pair.iter()
                                .map(|x| x.as_array().map_or(0, Vec::len))
                                .sum::<usize>()
                        }) as u64
                    })
                    .unwrap_or(1)
            }),
        ),
        (
            "registry/prune",
            Box::new(|_| {
                // registry-rs has no PruneMissingPanes entry point, so sanitize
                // with live_panes is the Rust prune.
                let opts = panes_json.clone();
                registry_rs::port::sanitize(sessions_json.clone(), opts)
                    .map(|v| {
                        v.as_array()
                            .and_then(|pair| pair.first())
                            .map_or(0, |kept| kept.as_array().map_or(0, Vec::len))
                            as u64
                    })
                    .unwrap_or(1)
            }),
        ),
        (
            "registry/sort",
            Box::new(|_| {
                registry_rs::port::sort_sessions(sessions_json.clone())
                    .map_or(1, |_| sessions.len() as u64)
            }),
        ),
        (
            "registry/persist",
            Box::new(|_| {
                registry_rs::port::save(out_path.clone(), sessions_json.clone()).map_or(1, |_| 1)
            }),
        ),
        (
            "ansi/truncate",
            Box::new(|_| {
                let mut sum = 0usize;
                for line in lines.iter() {
                    sum += port::truncate_ansi(line, 72).len();
                }
                sum as u64
            }),
        ),
        (
            "ansi/clip_line",
            Box::new(|_| {
                let mut sum = 0usize;
                for line in lines.iter() {
                    sum += port::ensure_reset_suffix(&port::truncate_ansi(line, 72)).len();
                }
                sum as u64
            }),
        ),
        (
            "ansi/wrap",
            Box::new(|_| {
                let mut sum = 0usize;
                for line in lines.iter() {
                    let cells = preview_cells(line, 40);
                    let cells: Vec<Cell> = cells
                        .into_iter()
                        .map(|(c, style)| Cell {
                            // The wide-glyph placeholder holds an empty
                            // symbol; the bench only counts cells.
                            c: c.chars().next().unwrap_or(' '),
                            style,
                        })
                        .collect();
                    for row in wrap_cells(cells, 40) {
                        sum += row.len();
                    }
                }
                sum as u64
            }),
        ),
        (
            "ansi/clip_lines_tail",
            Box::new(|_| {
                let all: Vec<String> = capture.lines().map(str::to_string).collect();
                preview_tail(all, 120, 30, false).0.len() as u64
            }),
        ),
        (
            "layout/scroll_rail",
            Box::new(|_| {
                let mut sum = 0usize;
                let statuses: Vec<String> = (0..300).map(|i| i.to_string()).collect();
                for (glyph, _) in scroll_rail(&statuses, 300, 30, 7, 0, 40, 3, Profile::TrueColor) {
                    sum += glyph.len();
                }
                sum as u64
            }),
        ),
        (
            "layout/geometry",
            Box::new(|_| {
                let mut sum = 0i64;
                for i in 0..500 {
                    let w = 60 + i % 200;
                    let h = 20 + i % 60;
                    sum += picker_rs::tui::preview_cols(w) as i64;
                    sum += picker_rs::tui::content_width(w) as i64;
                    sum += picker_rs::tui::visible_count(h as u16) as i64;
                    sum += picker_rs::tui::body_rows(h as u16) as i64;
                    sum += picker_rs::tui::split_active(w, h as u16, i % 2) as i64;
                }
                sum as u64
            }),
        ),
        (
            "preview/sgr",
            Box::new(|_| {
                let mut sum = 0usize;
                for line in lines.iter() {
                    for (_, style) in preview_cells(line, 120) {
                        sum += 1 + usize::from(style.add_modifier.contains(Modifier::BOLD));
                    }
                }
                sum as u64
            }),
        ),
        (
            "preview/highlight",
            Box::new(|_| {
                let mut sum = 0usize;
                for session in sessions.iter() {
                    for line in picker_rs::tui::row_lines(session, "pi", 72, profile) {
                        sum += line.spans.len();
                    }
                }
                sum as u64
            }),
        ),
        (
            "tmux/snapshot",
            Box::new(|_| {
                // Go calls tmux.GetSnapshot(true), which forces a refetch on
                // every op. tmux-rs exposes no forced read, so invalidate first
                // and then read the snapshot, to keep one tmux spawn per op.
                tmux_rs::port::invalidate_snapshot().ok();
                let ids = tmux_rs::port::list_pane_i_ds().unwrap_or_default();
                let mut sum = 0u64;
                for id in &ids {
                    if tmux_targets.iter().any(|t| t == id) {
                        sum += 1;
                    }
                }
                sum
            }),
        ),
    ];

    for (name, run) in &cases {
        let ns = measure(run);
        println!("CORE\t{name}\t{ns:.1}");
    }
}
