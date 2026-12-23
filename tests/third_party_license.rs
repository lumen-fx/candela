//! THIRD-PARTY-LICENSE ships in every archive beside the toolchain, the
//! language server and the std native libraries, so it has to name every
//! crate any of them depends on. It is generated with cargo-about (see
//! about.toml); this checks the direct dependencies of each crate that ships
//! against it, so a dependency added without regenerating the file fails here.

use std::path::Path;

/// The manifests of the workspace crates that ship in an archive.
const SHIPPED: &[&str] = &[
    "Cargo.toml",
    "vm/Cargo.toml",
    "lsp/Cargo.toml",
    "libs/std_src/sys/Cargo.toml",
    "libs/std_src/process/Cargo.toml",
    "libs/std_src/archive/Cargo.toml",
    "libs/std_src/net/Cargo.toml",
    "libs/std_src/regex/Cargo.toml",
    "libs/std_src/toml/Cargo.toml",
];

/// The registry dependencies a manifest declares for its build, on any
/// target: every entry of a `[dependencies]` table that is not a path
/// dependency. Development dependencies ship in nothing and are left out.
fn registry_dependencies(manifest: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut in_dependencies = false;
    for line in manifest.lines() {
        if line.starts_with('[') {
            let header = line.trim();
            in_dependencies = header == "[dependencies]"
                || (header.starts_with("[target.") && header.ends_with(".dependencies]"));
            continue;
        }
        if !in_dependencies {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let is_key = !line.starts_with([' ', '\t', '#'])
            && !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if is_key && !value.contains("path =") {
            names.push(name.to_owned());
        }
    }
    names
}

#[test]
fn the_license_file_names_every_dependency_that_ships() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let licenses = std::fs::read_to_string(root.join("THIRD-PARTY-LICENSE"))
        .expect("read THIRD-PARTY-LICENSE");
    let mut missing = Vec::new();
    for manifest in SHIPPED {
        let text = std::fs::read_to_string(root.join(manifest))
            .unwrap_or_else(|e| panic!("read {manifest}: {e}"));
        for name in registry_dependencies(&text) {
            if !licenses.contains(&format!("\n- {name} ")) {
                missing.push(format!("{name} (from {manifest})"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "THIRD-PARTY-LICENSE does not name {}. Regenerate it with \
         `cargo about generate --workspace --features native about.hbs -o THIRD-PARTY-LICENSE`",
        missing.join(", ")
    );
}
