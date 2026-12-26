//! Which programs say how the small files of a device lie. A library that said
//! it could make a protected device plain.

use std::path::{Path, PathBuf};

/// The crates whose own code may name an installer. A new one is a decision,
/// not a line that is added in passing.
const PROGRAMS: [&str; 4] = ["keeper", "keeperd", "keeper-cli", "keeper-nse"];
const INSTALLERS: [&str; 2] = ["install_plain", "install_side"];

/// The lines of `source` that name an installer, before its tests begin and
/// outside comments. Tests stand at the end of a file.
fn installs(source: &str) -> Vec<&str> {
    source
        .lines()
        .take_while(|line| line.trim() != "#[cfg(test)]")
        .filter(|line| !line.trim_start().starts_with("//"))
        .filter(|line| INSTALLERS.iter().any(|name| line.contains(name)))
        .collect()
}

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).expect("a folder of sources") {
        let path = entry.expect("an entry").path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if path.is_dir() {
            if name != "tests" {
                sources(&path, found);
            }
        } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
            found.push(path);
        }
    }
}

#[test]
fn only_named_programs_install_a_side() {
    assert_eq!(installs("use a::install_plain;\n").len(), 1);
    assert_eq!(
        installs("// install_plain\n#[cfg(test)]\ninstall_side"),
        [""; 0]
    );

    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut looked_at = 0;
    for entry in std::fs::read_dir(&crates).expect("the crates") {
        let entry = entry.expect("a crate");
        let name = entry.file_name().to_string_lossy().into_owned();
        let folder = entry.path().join("src");
        // The port itself says what they are.
        if PROGRAMS.contains(&name.as_str()) || name == "keeper-ports" || !folder.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        sources(&folder, &mut files);
        for file in files {
            let source = std::fs::read_to_string(&file).expect("a source");
            assert_eq!(installs(&source), [""; 0], "{}", file.display());
            looked_at += 1;
        }
    }
    assert!(looked_at > 100, "{looked_at} files");
}
