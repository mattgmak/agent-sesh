//! Rust side of the process and IO benchmark. Mirrors `internal/iobench/io_bench_test.go`
//! one case for one case, so `scripts/bench-io.sh` can put Go ns/op next to Rust ns/op.
//!
//! Warm steady state only: every case loops in one process. Cold start comes from
//! spawning the CLI in the script.
//!
//! Usage: BENCH_PANE=%1 cargo run --release --offline --bin bench-io

use std::hint::black_box;
use std::io::Write;
use std::time::{Duration, Instant};

/// Cases the Go side runs, in the same order.
const CASES: &[&str] = &[
    "parse_target",
    "capture_pane",
    "list_pane_ids",
    "resolve_target",
    "list_pipeline",
    "registry_persist",
    "tmux_raw_list_panes",
    "tmux_raw_capture_pane",
];

fn pane_target() -> String {
    std::env::var("BENCH_PANE").unwrap_or_else(|_| {
        tmux_rs::port::list_pane_i_ds()
            .ok()
            .and_then(|ids| ids.into_iter().next())
            .unwrap_or_else(|| "%0".to_string())
    })
}

fn registry_path() -> String {
    registry_rs::port::default_path().unwrap_or_else(|_| "sessions.json".to_string())
}

/// Runs `f` until `min` elapses, then reports the mean over the whole run.
fn measure<F>(name: &str, min: Duration, mut f: F)
where
    F: FnMut(usize),
{
    let mut iters = 64usize;
    let mut elapsed = Duration::ZERO;
    for _ in 0..12 {
        let start = Instant::now();
        for i in 0..iters {
            f(i);
        }
        elapsed = start.elapsed();
        if elapsed >= min {
            break;
        }
        iters = (iters.saturating_mul(2)).min(1 << 20);
    }
    let per = elapsed.as_nanos() as f64 / iters.max(1) as f64;
    println!("{name} {per:.0} ns/op over {iters} iters");
    let _ = std::io::stdout().flush();
}

fn main() {
    let pane = pane_target();
    let path = registry_path();
    let min = Duration::from_millis(300);

    let targets = ["%1", "gold:1.2", "gold", "  %9  ", "session:win", ""];
    for case in CASES {
        match *case {
            "parse_target" => measure("parse_target", min, |i| {
                let kind =
                    tmux_rs::port::parse_target(black_box(targets[i % targets.len()].to_string()))
                        .map(|v| v.get(0).and_then(serde_json::Value::as_u64).unwrap_or(0))
                        .unwrap_or(0);
                black_box(kind);
            }),
            "capture_pane" => measure("capture_pane", min, |_| {
                let out =
                    tmux_rs::port::capture_pane(black_box(pane.clone()), 0).unwrap_or_default();
                black_box(out.len());
            }),
            "list_pane_ids" => measure("list_pane_ids", min, |_| {
                tmux_rs::port::invalidate_snapshot().ok();
                let ids = tmux_rs::port::list_pane_i_ds().unwrap_or_default();
                black_box(ids.len());
            }),
            "resolve_target" => measure("resolve_target", min, |_| {
                let target = picker_rs::port::resolve_target(black_box("golden-a".to_string()))
                    .unwrap_or_default();
                black_box(target);
            }),
            "list_pipeline" => measure("list_pipeline", min, |_| {
                let out = picker_rs::port::list(false).unwrap_or_default();
                black_box(out.len());
            }),
            "registry_persist" => {
                let sessions = registry_rs::port::load(path.clone()).unwrap_or_default();
                let mut n = 0usize;
                measure("registry_persist", min, |_| {
                    registry_rs::port::save(path.clone(), black_box(sessions.clone())).ok();
                    n += 1;
                });
                black_box(n);
            }
            "tmux_raw_list_panes" => measure("tmux_raw_list_panes", min, |_| {
                black_box(
                    std::process::Command::new("tmux")
                        .args(["list-panes", "-a", "-F", "#{pane_id}"])
                        .output()
                        .ok(),
                );
            }),
            _ => measure("tmux_raw_capture_pane", min, |_| {
                black_box(
                    std::process::Command::new("tmux")
                        .args(["capture-pane", "-e", "-p", "-t", &pane])
                        .output()
                        .ok(),
                );
            }),
        }
    }
}
