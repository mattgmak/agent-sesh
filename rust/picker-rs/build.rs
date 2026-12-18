//! Prepares the `tui.rs` copy that `src/bin/bench-core.rs` includes.
//!
//! The bench crate needs picker-rs' private preview and rail helpers, and a
//! private item is visible only inside its own module. Including `tui.rs` at
//! the bench crate root puts every item at the root where `main` can call it.
//! Two edits make that work:
//!
//!   - drop the leading `//!` doc comments, because `include!` never grants
//!     inner attributes the crate root;
//!   - drop the `crate::` prefixes, because at the crate root they are
//!     already implicit and `crate::crate::` is a parse error.
//!
//! Stripping also breaks `crate::perf::`, which becomes a bare `perf::` that
//! resolves to nothing, so the copy re-imports the module by name.
//!
//! `BENCH_TUI_INL` overrides the source, so `scripts/bench-core.sh` can point
//! the build at its own copy.
//!
//! The bench bin is its own crate root, so it reaches the module through the
//! picker-rs library rather than through `crate::`.

use std::path::PathBuf;

fn main() {
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let source = std::env::var("BENCH_TUI_INL")
        .map(PathBuf::from)
        .unwrap_or_else(|_| manifest.join("src/tui.rs"));

    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_else(|| ".".into()));
    let target = out.join("tui-inl.rs");

    let text = std::fs::read_to_string(&source).unwrap_or_default();
    let stripped: String = text
        .lines()
        .filter(|line| !line.starts_with("//!"))
        .map(|line| line.replace("crate::", ""))
        .collect::<Vec<_>>()
        .join("\n");
    let inl = format!("use picker_rs::perf;\n{stripped}");
    let _ = std::fs::write(&target, inl);

    println!("cargo:rustc-env=BENCH_TUI_INL={}", target.display());
    println!("cargo:rerun-if-changed={}", source.display());
}
