//! Embed the built Liveboard (`liveboard/dist`) into the clodex binary.
//! Build it first: `cd liveboard && bun install --frozen-lockfile && bun run build`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=liveboard/dist");
    let dist = Path::new("liveboard/dist");
    if !dist.join("index.html").is_file() {
        panic!(
            "liveboard/dist/index.html is missing. Build the Liveboard before Cargo: \
             `cd liveboard && bun install --frozen-lockfile && bun run build`"
        );
    }
    let mut files = Vec::new();
    collect(dist, dist, &mut files);
    files.sort();
    let mut out = String::from("pub static ASSETS: &[(&str, &str, &[u8])] = &[\n");
    for relative in &files {
        let absolute = dist.join(relative).canonicalize().expect("asset path");
        println!("cargo:rerun-if-changed={}", absolute.display());
        let name = relative.to_string_lossy().replace('\\', "/");
        writeln!(
            out,
            "    ({name:?}, {:?}, include_bytes!({:?})),",
            mime(&name),
            absolute.to_string_lossy()
        )
        .unwrap();
    }
    out.push_str("];\n");
    let target = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("liveboard_assets.rs");
    std::fs::write(target, out).expect("write liveboard_assets.rs");
}

fn collect(root: &Path, dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read liveboard/dist") {
        let path = entry.expect("dist entry").path();
        if path.is_dir() {
            collect(root, &path, files);
        } else {
            files.push(path.strip_prefix(root).unwrap().to_path_buf());
        }
    }
}

fn mime(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "json" => "application/json",
        "woff2" => "font/woff2",
        "map" => "application/json",
        _ => "application/octet-stream",
    }
}
