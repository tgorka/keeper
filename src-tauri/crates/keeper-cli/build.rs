//! Embeds the build-time worker digest and runtime ledger: `keeper-cli graph`
//! refuses to spawn a worker without them (no search path, no fallback).
//! `KEEPER_GRAPH_WORKER_SHA256` is read by `option_env!`; the ledger is the
//! file `KEEPER_GRAPH_RUNTIME_LEDGER` names, copied into `OUT_DIR`.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest as _, Sha256};

#[path = "build_identity.rs"]
mod build_identity;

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
    if std::fs::read_to_string(&out).ok().as_deref() != Some(body.as_str()) {
        std::fs::write(&out, &body)?;
    }
    emit_catalogue_digests()?;
    emit_build_sha()?;
    Ok(())
}

/// Computes per-module SHA-256 digests of `catalogue/modules/*.json` into
/// `OUT_DIR/catalogue_digests.rs`.
fn emit_catalogue_digests() -> Result<(), Box<dyn std::error::Error>> {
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

/// The commit this build is of, by `build_identity`'s policy (the app's):
/// the stamp, then the environment, then this checkout's `git`, and a
/// stated sha that disagrees with the checkout's `git` loses to it.
fn emit_build_sha() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-env-changed=KEEPER_BUILD_SHA");
    println!("cargo:rerun-if-changed=build_identity.rs");
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let stamp = manifest_dir.join("../keeper/build-sha.txt");
    let is_release = std::env::var("PROFILE").as_deref() == Ok("release");
    if is_release || stamp.exists() {
        println!("cargo:rerun-if-changed={}", stamp.display());
    }
    let root = manifest_dir.join("../../..");
    // `-e`, not a directory test: in a worktree `.git` is a file. Without
    // a `.git` of its own the tree is a copy (an rsync, a tarball), and a
    // probe would answer for whatever repository it sits inside.
    let dot_git = root.join(".git");
    let probed = if dot_git.exists() {
        if dot_git.is_file() {
            println!("cargo:rerun-if-changed={}", dot_git.display());
        }
        probe_git(&manifest_dir, &root)
    } else {
        None
    };
    let file = std::fs::read_to_string(&stamp).ok();
    let env = std::env::var("KEEPER_BUILD_SHA").ok();
    let identity = build_identity::choose(file.as_deref(), env.as_deref(), probed.as_deref());
    for warning in &identity.warnings {
        println!("cargo:warning={warning}");
    }
    println!("cargo:rustc-env=KEEPER_CLI_BUILD_SHA={}", identity.sha);
    Ok(())
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// What `git` says of THIS checkout (`root`): the short head, `-dirty` when
/// tracked files differ from it, as `scripts/lib/build-sha.sh` writes the
/// stamp, so a stamp of the same tree compares equal. It also makes the
/// build rerun when the head moves: `HEAD` changes on a checkout, the
/// reflog on every commit, both under the checkout's own git directory (a
/// worktree's is not `<root>/.git`).
fn probe_git(manifest_dir: &Path, root: &Path) -> Option<String> {
    let expected_root = std::fs::canonicalize(root).ok()?;
    let toplevel = git(manifest_dir, &["rev-parse", "--show-toplevel"])?;
    if std::fs::canonicalize(toplevel).ok()? != expected_root {
        return None;
    }
    if let Some(git_dir) = git(manifest_dir, &["rev-parse", "--absolute-git-dir"]) {
        let git_dir = PathBuf::from(git_dir);
        for rel in ["HEAD", "logs/HEAD"] {
            let path = git_dir.join(rel);
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
        if let Some(head_ref) = git(manifest_dir, &["symbolic-ref", "-q", "HEAD"]) {
            if let Some(ref_path) = git(
                manifest_dir,
                &[
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-path",
                    &head_ref,
                ],
            ) {
                let path = PathBuf::from(ref_path);
                if path.exists() {
                    println!("cargo:rerun-if-changed={}", path.display());
                }
            }
        }
        if let Some(packed) = git(
            manifest_dir,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "packed-refs",
            ],
        ) {
            let path = PathBuf::from(packed);
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
    let sha = git(manifest_dir, &["rev-parse", "--short=12", "HEAD"]).filter(|s| !s.is_empty())?;
    let dirty = git(
        manifest_dir,
        &["status", "--porcelain", "--untracked-files=no"],
    )
    .is_some_and(|out| !out.is_empty());
    Some(if dirty { format!("{sha}-dirty") } else { sha })
}
