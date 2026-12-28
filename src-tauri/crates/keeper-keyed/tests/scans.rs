//! What the hook cannot see, found in the text of keeper's code.

use std::path::{Path, PathBuf};

fn crates() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crates")
        .to_owned()
}

/// Every Rust file below `dir`, by its path from there.
fn rust(dir: &Path, at: &Path, found: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).expect("lists") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name != "target") {
                rust(&path, at, found);
            }
        } else if path.extension().is_some_and(|ending| ending == "rs") {
            let name = path
                .strip_prefix(at)
                .expect("below")
                .display()
                .to_string()
                .replace('\\', "/");
            found.push((name, std::fs::read_to_string(&path).expect("reads")));
        }
    }
}

/// The code of what keeper builds for a person, without comments and tests.
fn shipped() -> Vec<(String, String)> {
    let mut found = Vec::new();
    rust(&crates(), &crates(), &mut found);
    let copy = crates().join("../../tools/syncular-client/src");
    rust(&copy, &copy, &mut found);
    assert!(found.len() > 300, "only {} files", found.len());
    found.retain(|(name, _)| {
        !name.contains("/tests") && !name.contains("test") && !name.contains("/examples/")
    });
    for (_, code) in &mut found {
        // A test module written out stands last in its file; one that is only
        // named may stand anywhere.
        let end = code
            .match_indices("#[cfg(test)]\nmod ")
            .find(|(at, found)| {
                let rest = &code[at + found.len()..];
                rest.lines().next().is_some_and(|line| line.ends_with('{'))
            })
            .map_or(code.len(), |(at, _)| at);
        *code = code[..end]
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
    }
    found
}

/// Whether `code` has `word` standing alone.
fn says(code: &str, word: &str) -> bool {
    let part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    code.match_indices(word).any(|(at, _)| {
        !code[..at].chars().next_back().is_some_and(part)
            && !code[at + word.len()..].chars().next().is_some_and(part)
    })
}

/// The files that say one of `words`, but for `allowed`.
fn naming(words: &[&str], allowed: &[&str]) -> Vec<String> {
    shipped()
        .into_iter()
        .filter(|(name, code)| {
            !allowed.contains(&name.as_str()) && words.iter().any(|word| says(code, word))
        })
        .map(|(name, _)| name)
        .collect()
}

/// Whether `code` runs `VACUUM INTO`, which attaches a second file inside SQLite.
fn vacuums_into(code: &str) -> bool {
    let words: Vec<_> = code.split_whitespace().collect();
    words.join(" ").to_ascii_uppercase().contains("VACUUM INTO")
}

/// Whether `code` attaches a database, however it is laid out.
fn attaches(code: &str) -> bool {
    let words: Vec<_> = code.split_whitespace().collect();
    let line = words.join(" ").to_ascii_uppercase();
    if says(code, "ATTACH") || line.contains("ATTACH DATABASE") {
        return true;
    }
    // Any-case `attach <expr> as <name>` without the optional `DATABASE` keyword.
    line.split(';').any(|stmt| {
        let tokens: Vec<&str> = stmt.split_whitespace().collect();
        tokens.iter().enumerate().any(|(i, token)| {
            let trimmed =
                token.trim_start_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            let is_attach = trimmed
                .trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                == "ATTACH"
                || trimmed.starts_with("ATTACH(");
            if !is_attach {
                return false;
            }
            // Skip Rust declarations (`let attach = ...`, `fn attach(...)`, `mod attach`).
            if i > 0
                && matches!(
                    tokens[i - 1].trim_matches(|c: char| !c.is_ascii_alphanumeric()),
                    "LET"
                        | "MUT"
                        | "FN"
                        | "MOD"
                        | "PUB"
                        | "USE"
                        | "STRUCT"
                        | "ENUM"
                        | "CONST"
                        | "STATIC"
                )
            {
                return false;
            }
            let operand_inline = trimmed.starts_with("ATTACH(");
            let before_attach = &token[..token.len() - trimmed.len()];
            // Skip Rust path prefixes before `attach` (`::attach`) and type
            // annotations (`attach: Foo`), without skipping `::` inside an
            // inline SQL operand like `attach($ns::path)`.
            if before_attach.contains("::") || (!operand_inline && token.trim_end().ends_with(':'))
            {
                return false;
            }
            let rest = &tokens[i + 1..];
            if rest
                .first()
                .is_some_and(|next| next.starts_with('=') || *next == ":" || next.starts_with("::"))
            {
                return false;
            }
            let skip = usize::from(!operand_inline);
            rest.iter().skip(skip).take(6).any(|next| {
                next.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_') == "AS"
            })
        })
    })
}

/// `ATTACH` calls no hook: from a connection without a key it makes a plain
/// file. The sole permitted site in shipped code is the migration exporter
/// (`keeper-migrate/src/db_copy.rs`, AD-2, Story 3.2). `VACUUM INTO` attaches
/// internally and is forbidden there, too. One file alone may use it: the copy
/// of the panels' store before a step of its schema (`keeper-a2ui`), which is
/// opened again and compared before it gets its name. Where the data is
/// protected that reading back asks for a key the plain copy does not have, so
/// it fails and the copy is taken away. Whoever switches protection on has to
/// give that copy another way first.
#[test]
fn nobody_attaches_a_database() {
    const ATTACH_ALLOWED: &[&str] = &["keeper-migrate/src/db_copy.rs"];
    const VACUUM_INTO_ALLOWED: &[&str] = &["keeper-a2ui/src/sqlite/copies.rs"];
    let files = shipped();
    assert!(
        files
            .iter()
            .any(|(name, _)| name == "keeper-migrate/src/db_copy.rs"),
        "expected keeper-migrate/src/db_copy.rs in shipped sources"
    );
    let found_attach: Vec<_> = files
        .iter()
        .filter(|(name, code)| !ATTACH_ALLOWED.contains(&name.as_str()) && attaches(code))
        .map(|(name, _)| name.clone())
        .collect();
    assert_eq!(found_attach, Vec::<String>::new());
    let found_vacuum_into: Vec<_> = files
        .iter()
        .filter(|(_, code)| vacuums_into(code))
        .map(|(name, _)| name.clone())
        .collect();
    assert_eq!(found_vacuum_into, VACUUM_INTO_ALLOWED);
    for code in [
        "ATTACH ?1 AS x",
        "attach ?1 as x",
        "attach :path as x",
        "attach @path as x",
        "attach $path as x",
        "attach($ns::path) as x",
        "\"attach 'other.db' as other\"",
        "attach\n  'a.db'\n  as other",
        "attach('a.db') as other",
        "attach  database 'x'",
    ] {
        assert!(attaches(code), "{code}");
    }
    assert!(vacuums_into("vacuum\n    into 'x'"));
    assert!(!vacuums_into("VACUUM; into()"));
    for code in [
        "ATTACHMENTS_DIR; let attach = 1; VACUUM; into()",
        "let attach = value as u8;",
        "let mut attach = value as u8;",
        "fn attach(x: u8) -> usize { x as usize }",
        "foo::attach(x) as u8",
        "::attach(x) as u8",
        "attach: Foo as u8",
    ] {
        assert!(!attaches(code), "{code}");
    }
}

/// No database asks SQLite for temporary files, and none goes by the shim.
#[test]
fn nobody_sends_sqlite_to_the_disk_or_by_the_shim() {
    for (name, code) in shipped() {
        for line in code.lines().filter(|line| line.contains("temp_store")) {
            assert!(line.contains("MEMORY"), "{name}: {line}");
        }
    }
    // Nor does an address bring a key of its own.
    let ways = [
        "open_with_flags_and_vfs",
        "open_with_vfs",
        "hexkey",
        "textkey",
        "cipher_default_compatibility",
    ];
    // The shim itself looks for a key in an address.
    let shim = ["keeper-keyed/src/shim.rs"];
    assert_eq!(naming(&ways, &shim), Vec::<String>::new());
    for (name, code) in shipped() {
        assert!(!code.contains("vfs="), "{name}");
        let address = |line: &&str| line.contains("file:");
        for line in code.lines().filter(address) {
            assert!(!line.contains("key="), "{name}: {line}");
        }
    }
}

#[test]
fn the_hook_is_this_crates_alone() {
    let words = [
        "auto_extension",
        "register_auto_extension",
        "cancel_auto_extension",
        "reset_auto_extension",
        "sqlite3_vfs_register",
        "sqlite3_vfs_unregister",
        "sqlite3_key",
        "sqlite3_rekey",
    ];
    let own = ["keeper-keyed/src/hook.rs", "keeper-keyed/src/shim.rs"];
    assert_eq!(naming(&words, &own), Vec::<String>::new());
}

/// The programs that open databases, and where each begins and tells.
const PROGRAMS: [&[&str]; 3] = [
    &["keeper/src/lib.rs", "keeper/src/ipc/state.rs"],
    &["keeperd/src/main.rs"],
    &["keeper-cli/src/state.rs"],
];

/// They compare the lock's generation before and after an answer, so nothing read
/// before a lock is shown or kept after it, and ask `keeper_keyed` nothing else.
const COUNTS_LOCKS: [&str; 3] = [
    "keeper/src/account_ipc.rs",
    "keeper/src/hq_ipc.rs",
    "keeper-daemon/src/window/settings_preview.rs",
];

/// Every program tells; only the two hosts (`keeper` and `keeperd`) may hold a
/// vault key and unlock encrypted stores, and no program may bypass protection
/// with `never_protected`.
#[test]
fn every_program_tells_and_none_opens() {
    let mut all: Vec<&str> = PROGRAMS.concat();
    // They ask whether the data is protected, hold the protection handle for
    // shell mode, isolate the unlock window, or say that they made a file.
    all.extend([
        "keeper/src/launch.rs",
        "keeper/src/notes_vault.rs",
        "keeper/src/shell_mode.rs",
        "keeper/src/unlock_mode.rs",
        "keeper-cli/src/search.rs",
        "keeper-daemon/src/companion.rs",
        "keeper-daemon/src/daemon_hq.rs",
        "keeper-daemon/src/headless.rs",
        "keeper-daemon/src/search.rs",
        "keeper-daemon/src/state.rs",
    ]);
    all.extend(COUNTS_LOCKS);
    let elsewhere: Vec<_> = naming(&["keeper_keyed"], &all)
        .into_iter()
        .filter(|name| !name.starts_with("keeper-keyed/"))
        .collect();
    assert_eq!(elsewhere, Vec::<String>::new());

    // Only `keeper/src/lib.rs` and `keeperd/src/main.rs` may construct a
    // `keeper_keyed::Key` or choose `never_protected` (after inspecting).
    let privileged = ["keeper/src/lib.rs", "keeperd/src/main.rs"];
    let privileged_elsewhere: Vec<_> =
        naming(&["keeper_keyed::Key", "never_protected"], &privileged)
            .into_iter()
            .filter(|name| !name.starts_with("keeper-keyed/"))
            .collect();
    assert_eq!(privileged_elsewhere, Vec::<String>::new());

    let code = shipped();
    for files in PROGRAMS {
        let text: String = code
            .iter()
            .filter(|(name, _)| files.contains(&name.as_str()))
            .map(|(_, code)| code.as_str())
            .collect();
        assert!(text.contains("keeper_keyed::begin()"), "{files:?}");
        assert!(
            text.contains(".without_a_key(") || text.contains("keeper_keyed::inspect"),
            "{files:?}"
        );
    }

    for file in COUNTS_LOCKS {
        let text: String = code
            .iter()
            .filter(|(name, _)| name == file)
            .map(|(_, code)| code.as_str())
            .collect();
        let asked = text.matches("keeper_keyed").count();
        assert!(asked > 0, "{file} asks nothing: take it off the list");
        assert_eq!(
            asked,
            text.matches("keeper_keyed::generation()").count(),
            "{file} asks more than the generation"
        );
    }

    // Both hosts that can unlock or call `never_protected` must inspect first.
    for file in privileged {
        let text: String = code
            .iter()
            .filter(|(name, _)| name == file)
            .map(|(_, code)| code.as_str())
            .collect();
        assert!(text.contains("keeper_keyed::inspect"), "{file}");
    }

    // `keeper-cli` and the isolated unlock window stay keyless (`without_a_key`).
    for file in ["keeper-cli/src/state.rs", "keeper/src/unlock_mode.rs"] {
        let text: String = code
            .iter()
            .filter(|(name, _)| name == file)
            .map(|(_, code)| code.as_str())
            .collect();
        assert!(text.contains(".without_a_key("), "{file}");
        for word in [
            ".locked(",
            "unlock(",
            "never_protected(",
            "keeper_keyed::Key",
        ] {
            assert!(!text.contains(word), "{file} says {word}");
        }
    }
    for file in ["keeper/src/ipc/state.rs"] {
        let text: String = code
            .iter()
            .filter(|(name, _)| name == file)
            .map(|(_, code)| code.as_str())
            .collect();
        for word in [
            ".locked(",
            "unlock(",
            "never_protected(",
            "keeper_keyed::Key",
        ] {
            assert!(!text.contains(word), "{file} says {word}");
        }
    }
}

/// The shim reads the parameter as SQLite spells it, and nobody else spells it
/// out: every store takes it from keeper-paths.
#[test]
fn the_parameter_is_spelled_as_it_is_read() {
    let mut makers = naming(&[keeper_keyed::JUST_MADE], &[]);
    makers.sort();
    assert_eq!(
        makers,
        ["keeper-keyed/src/shim.rs", "keeper-paths/src/sqlite.rs"]
    );
}
