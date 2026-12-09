//! Lint: WGSL packs f16 frame words only through `lux_graph::wgsl::pack` (`lux_pack2` /
//! `lux_pack4`), which saturate a finite value beyond the f16 range before `pack2x16float`
//! (indeterminate for such a value in WGSL). Fails on any other `pack2x16float(` call in a
//! `.wgsl` file or a Rust source (WGSL strings) of the workspace's crates, outside comments.

use std::path::{Path, PathBuf};

/// The one file allowed to call it.
const HELPER: &str = "lux-graph/src/wgsl/pack.rs";

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let name = e.file_name();
        let name = name.to_string_lossy();
        if p.is_dir() {
            if name != "target" && !name.starts_with('.') {
                sources(&p, out);
            }
        } else if name.ends_with(".rs") || name.ends_with(".wgsl") {
            out.push(p);
        }
    }
}

/// Byte offsets of `pack2x16float(` calls in `line` (not `unpack2x16float(`).
fn calls(line: &str) -> usize {
    // Spelled in two parts so this file does not match itself.
    let needle = concat!("pack2x16", "float(");
    line.match_indices(needle)
        .filter(|(i, _)| !line[..*i].ends_with("un"))
        .count()
}

#[test]
fn wgsl_packs_f16_only_through_the_saturating_helper() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    sources(&crates, &mut files);
    assert!(files.len() > 50, "found only {} sources", files.len());
    let mut bad = Vec::new();
    let mut helper_calls = 0;
    for f in &files {
        let rel = f.strip_prefix(&crates).unwrap_or(f);
        let rel = rel.to_string_lossy().replace('\\', "/");
        let Ok(text) = std::fs::read_to_string(f) else {
            continue;
        };
        for (n, line) in text.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            let c = calls(code);
            if c == 0 {
                continue;
            }
            if rel == HELPER {
                helper_calls += c;
            } else {
                bad.push(format!("{rel}:{}: {}", n + 1, line.trim()));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "WGSL must pack frame words with lux_pack2 / lux_pack4 (lux_graph::wgsl::pack), \
         not pack2x16float directly:\n{}",
        bad.join("\n")
    );
    assert_eq!(helper_calls, 1, "the helper's own pack2x16float call");
}

#[test]
fn the_lint_sees_a_direct_call() {
    // Spelled in two parts so the lint does not flag this file.
    assert_eq!(calls(concat!("out[i] = pack2x16", "float(c.xy);")), 1);
    assert_eq!(calls("let v = unpack2x16float(w);"), 0);
    assert_eq!(
        calls(concat!(
            "pack2x16",
            "float(a) + unpack2x16float(b) + pack2x16",
            "float(c)"
        )),
        2
    );
}
