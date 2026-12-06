//! Builds the Herdr desktop app's Sessions panel (`mods/herdr-wake-sessions`) into the binary, so
//! `herdr-wake install` (and so every update) puts the matching panel in place.

use std::path::Path;

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("mods/herdr-wake-sessions");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files: Vec<String> = std::fs::read_dir(&dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .filter_map(|e| e.file_name().into_string().ok())
                // The app writes its own type files and jsconfig; tests stay in the repository.
                .filter(|n| {
                    !n.starts_with('.')
                        && !n.ends_with(".d.ts")
                        && n != "jsconfig.json"
                        && !n.starts_with("test_")
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let mut out = String::from(
        "/// The panel's files: name and contents.\npub const FILES: &[(&str, &[u8])] = &[\n",
    );
    for name in &files {
        let path = dir.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        out.push_str(&format!(
            "    ({name:?}, include_bytes!({:?})),\n",
            path.display().to_string()
        ));
    }
    out.push_str("];\n");
    let dest = Path::new(&std::env::var("OUT_DIR").unwrap()).join("mod_files.rs");
    std::fs::write(dest, out).unwrap();
}
