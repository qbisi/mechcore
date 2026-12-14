//! Packs `apps/mechbench/web/dist` into `OUT_DIR/embedded_web.rs` when built,
//! enabling a single self-contained `mechbench` binary with zero extra crate
//! dependencies while staying buildable on fresh checkouts without `web/dist`.

use std::{
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let dist_dir = manifest_dir.join("../../web/dist");
    println!("cargo:rerun-if-changed={}", dist_dir.display());

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if dist_dir.join("index.html").is_file() {
        collect_files(&dist_dir, &dist_dir, &mut files);
        files.sort_by(|a, b| a.0.cmp(&b.0));
    }

    let mut out = String::from("pub static EMBEDDED_FILES: &[(&str, &str, &[u8])] = &[\n");
    for (rel, abs) in &files {
        let canonical = fs::canonicalize(abs).unwrap_or_else(|_| abs.clone());
        let mime = mime_for(rel);
        let _ = writeln!(
            out,
            "    ({rel:?}, {mime:?}, include_bytes!({:?})),",
            canonical.to_string_lossy()
        );
    }
    out.push_str("];\n");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("embedded_web.rs"), out).expect("write embedded_web.rs");
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            collect_files(root, &path, out);
            continue;
        }
        // Skip Vite source maps to keep the standalone binary lean.
        if path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("map"))
        {
            continue;
        }
        println!("cargo:rerun-if-changed={}", path.display());
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel_posix = rel
            .components()
            .filter_map(|c| c.as_os_str().to_str())
            .collect::<Vec<_>>()
            .join("/");
        out.push((rel_posix, path));
    }
}

fn mime_for(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}
