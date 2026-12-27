use std::path::Path;
use std::process::Command;

fn assert_version_flag(flag: &str) {
    let out = crate::own_home::alone(Command::new(env!("CARGO_BIN_EXE_keeper-cli")))
        .arg(flag)
        .output()
        .expect("keeper-cli runs");
    assert!(
        out.status.success(),
        "{flag} failed: status={:?}, stderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr),
    );
    let stdout = String::from_utf8(out.stdout).expect("utf-8 stdout");
    assert!(
        stdout.starts_with("keeper-cli "),
        "{flag} stdout did not start with 'keeper-cli ': {stdout:?}",
    );
    assert!(
        stdout.ends_with(")\n"),
        "{flag} stdout did not end with ')\\n': {stdout:?}",
    );
    let open = stdout
        .find('(')
        .unwrap_or_else(|| panic!("{flag} stdout missing '(': {stdout:?}"));
    let close = stdout.len() - 2;
    let sha = &stdout[open + 1..close];
    assert!(!sha.is_empty(), "{flag} stdout has empty sha: {stdout:?}");
    // In a checkout with its own `.git` the build names that checkout's
    // head, whatever a stamp or an export says (`build_identity.rs`). The
    // `-dirty` suffix is the tree's state at build time, not compared.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    if root.join(".git").exists() {
        let head = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["rev-parse", "--short=12", "HEAD"])
            .output()
            .expect("git runs");
        let head = String::from_utf8(head.stdout).expect("utf-8 head");
        assert_eq!(
            sha.strip_suffix("-dirty").unwrap_or(sha),
            head.trim(),
            "{flag} names another commit than this checkout's head: {stdout:?}",
        );
    }
}

#[test]
fn version_long_flag_prints_version_and_sha() {
    assert_version_flag("--version");
}

#[test]
fn version_short_flag_prints_version_and_sha() {
    assert_version_flag("-V");
}
