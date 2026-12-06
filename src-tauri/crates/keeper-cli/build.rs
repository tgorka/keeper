//! Embeds the build-time worker digest and runtime ledger: `keeper-cli graph`
//! refuses to spawn a worker without them (no search path, no fallback).
//! `KEEPER_GRAPH_WORKER_SHA256` is read by `option_env!`; the ledger is the
//! file `KEEPER_GRAPH_RUNTIME_LEDGER` names, copied into `OUT_DIR`.
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-env-changed=KEEPER_GRAPH_RUNTIME_LEDGER");
    println!("cargo:rerun-if-env-changed=KEEPER_GRAPH_WORKER_SHA256");
    let out = Path::new(&std::env::var("OUT_DIR")?).join("ledger.rs");
    let body = match std::env::var("KEEPER_GRAPH_RUNTIME_LEDGER") {
        Ok(path) => {
            println!("cargo:rerun-if-changed={path}");
            let text = std::fs::read_to_string(&path)?;
            format!("pub const LEDGER: Option<&str> = Some({text:?});\n")
        }
        Err(_) => "pub const LEDGER: Option<&str> = None;\n".to_owned(),
    };
    std::fs::write(out, body)?;
    emit_build_sha()?;
    Ok(())
}

fn emit_build_sha() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-env-changed=KEEPER_BUILD_SHA");
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let stamp = manifest_dir.join("../keeper/build-sha.txt");
    println!("cargo:rerun-if-changed={}", stamp.display());
    let root = manifest_dir.join("../../..");
    let git_head = root.join(".git/HEAD");
    if git_head.exists() {
        println!("cargo:rerun-if-changed={}", git_head.display());
    }
    let sha = read_stamp(&stamp)
        .or_else(read_env_sha)
        .or_else(|| probe_git(&manifest_dir, &root))
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=KEEPER_CLI_BUILD_SHA={sha}");
    Ok(())
}

fn read_stamp(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn read_env_sha() -> Option<String> {
    let text = std::env::var("KEEPER_BUILD_SHA").ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn probe_git(manifest_dir: &Path, root: &Path) -> Option<String> {
    let expected_root = std::fs::canonicalize(root).ok()?;
    let toplevel = Command::new("git")
        .arg("-C")
        .arg(manifest_dir)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !toplevel.status.success() {
        return None;
    }
    let toplevel_str = std::str::from_utf8(&toplevel.stdout).ok()?.trim();
    let actual_root = std::fs::canonicalize(toplevel_str).ok()?;
    if actual_root != expected_root {
        return None;
    }
    let head = Command::new("git")
        .arg("-C")
        .arg(manifest_dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !head.status.success() {
        return None;
    }
    let sha = std::str::from_utf8(&head.stdout).ok()?.trim();
    (!sha.is_empty()).then(|| sha.to_owned())
}
