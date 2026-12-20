//! Which commit a `keeper-cli` build names (story 117.3; `--version`), by
//! the app's own policy (`keeper/build.rs`, `build_sha`), so the command
//! line and the app's About can never disagree about the same tree.
//!
//! `build.rs` includes this file and `tests/build_identity.rs` tests it: the
//! script gathers the three inputs, this decides.
//!
//! Precedence: the app's `build-sha.txt` stamp (`file`), then
//! `KEEPER_BUILD_SHA` (`env`), then a `git` probe of THIS checkout (`git`),
//! and `unknown` (`none`) when all three are silent. One exception: where
//! the checkout's own `.git` answers, a stated sha that disagrees with it
//! loses. A stamp is written by one script run and then stays while the
//! checkout moves on; believed, it names a commit the binary was not built
//! from, and an installed client's ancestry check would read that commit.

/// Whether `value` has the shape of a sha a build could be of: 7 to 40
/// lowercase hex digits, optionally `-dirty`.
pub fn looks_like_sha(value: &str) -> bool {
    let hex = value.strip_suffix("-dirty").unwrap_or(value);
    (7..=40).contains(&hex.len())
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A build's identity: the sha, which input gave it, and what the build log
/// should say about the inputs it did not believe.
#[derive(Debug, PartialEq, Eq)]
pub struct Identity {
    pub sha: String,
    pub source: &'static str,
    pub warnings: Vec<String>,
}

/// The identity from the stamp's text (`file`), the environment's value
/// (`env`) and the probe of this checkout (`probed`, `None` where the
/// checkout has no `.git` of its own or `git` cannot say).
pub fn choose(file: Option<&str>, env: Option<&str>, probed: Option<&str>) -> Identity {
    let mut warnings = Vec::new();
    let mut stated = None;
    for (value, source) in [(file, "file"), (env, "env")] {
        let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
            continue;
        };
        if looks_like_sha(value) {
            stated = Some((value.to_owned(), source));
            break;
        }
        warnings.push(format!(
            "keeper-cli build sha: ignoring {source} value {value:?}; not a sha"
        ));
    }
    let (sha, source) = match (stated, probed) {
        (Some((stamp, _)), Some(git)) if stamp != git => {
            warnings.push(format!(
                "keeper-cli build sha: stamp {stamp} disagrees with git {git}; using git"
            ));
            (git.to_owned(), "git")
        }
        (Some(stated), _) => stated,
        (None, Some(git)) => (git.to_owned(), "git"),
        (None, None) => ("unknown".to_owned(), "none"),
    };
    Identity {
        sha,
        source,
        warnings,
    }
}
