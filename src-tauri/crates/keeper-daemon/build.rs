//! Embeds per-module SHA-256 digests of `catalogue/modules/*.json` at build
//! time into `OUT_DIR/catalogue_digests.rs`.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let modules_dir = manifest_dir.join("../../../catalogue/modules");
    println!("cargo:rerun-if-changed={}", modules_dir.display());

    let mut digests = BTreeMap::new();
    for entry in std::fs::read_dir(&modules_dir)? {
        let path = entry?.path();
        if !path.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        println!("cargo:rerun-if-changed={}", path.display());
        let module = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| format!("non-utf8 module snapshot path: {}", path.display()))?
            .to_owned();
        let bytes = std::fs::read(&path)?;
        let hex = format!("{:x}", Sha256::digest(&bytes));
        digests.insert(module, hex);
    }
    if digests.is_empty() {
        return Err(format!("no module snapshots found in {}", modules_dir.display()).into());
    }

    let mut body = String::from("pub const MODULE_DIGESTS: &[(&str, &str)] = &[\n");
    for (module, hex) in &digests {
        body.push_str(&format!("    ({module:?}, {hex:?}),\n"));
    }
    body.push_str("];\n");

    let out = Path::new(&std::env::var("OUT_DIR")?).join("catalogue_digests.rs");
    if std::fs::read_to_string(&out).ok().as_deref() != Some(body.as_str()) {
        std::fs::write(&out, &body)?;
    }
    Ok(())
}
