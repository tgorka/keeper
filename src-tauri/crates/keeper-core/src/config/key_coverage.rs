//! keeper-core's half of the settings-key registry's tests: the ones that read
//! keeper-core itself — the call-site scanner and the getters' spellings.
//! The registry's data and its own tests live in `keeper_settings_api::keys`
//! (story 121.1, DF/AD-3).

use keeper_settings_api::keys::{is_known, spec, KEYS};

#[test]
fn service_file_default_matches_registry_fallback() {
    let names: Vec<String> =
        serde_json::from_str(spec("notes.service_file_names").expect("key").default)
            .expect("names");
    assert_eq!(
        names,
        keeper_notes::service_files::DEFAULT_SERVICE_FILE_NAMES
    );
}

/// Coverage: every settings key the crates actually use is classified here.
///
/// These keys are `const` strings in function bodies and two of them are
/// built with `format!`, so no type can carry the accepted set. The honest
/// substitute is to read the source — the pattern
/// `src/test/command-registration.test.ts` and
/// `src/test/file-scheme-registration.test.ts` already set in this repo, both
/// of which exist because the alternative was a silent gap.
mod coverage {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};

    /// The crates whose `src/` may touch the `settings` table.
    const SCANNED_CRATES: &[&str] = &[
        "keeper-core",
        "keeper-notes",
        "keeper-agents",
        "keeper-recordings",
        "keeper-sessions",
        "keeper-hq-client",
        "keeper-matrix",
        "keeper-oidc",
        "keeper-telemetry",
        "keeper-document",
        "keeper-recorder",
        "keeper",
    ];

    /// The places a key is not knowable from the source, each with its reason.
    ///
    /// `import_config_file` writes whatever keys `config.json` holds — that is
    /// what AD-98 replaces, and until it is gone it is a real dynamic site.
    /// `apply_synced_setting` writes the keys a config-repository sync pulled
    /// (Epic 84); it refuses every key `settings_sync::synced_file` does not
    /// place in a synced file, so the set it can reach is exactly the keys
    /// `synced_file` classifies (Epic 85 adds the device-linked keys and the
    /// two credential-source families). The record path's table
    /// (`keeper/src/account_settings.rs`, story 121.1) writes the keys an
    /// account's settings records carry (it reads the table's own rows, never
    /// a layered value): a synced key goes through
    /// `apply_synced_setting` as above, and the one other key it writes is
    /// the device-local `account.<id>.restored` marker, whose account id is
    /// only known at runtime, and 121.2's `account.<id>.moved` marker. A
    /// further entry here
    /// needs its own reason, and adding one without writing it fails this
    /// test by name.
    const DYNAMIC_SITES: &[(&str, &str)] = &[
        ("keeper-core/src/registry.rs", "import_config_file"),
        ("keeper-core/src/registry.rs", "apply_synced_setting"),
        ("keeper/src/account_settings.rs", "set"),
    ];

    /// Classified keys that live only in `settings_values` records, never the
    /// local `settings` table, so they have no `get_setting`/`set_setting` call
    /// site to scan.
    const RECORD_ONLY: &[(&str, &str)] = &[
        (
            "drives.retired",
            "121.4: a settings record only, read and written through the records path, never the local settings table",
        ),
        (
            "drives.retired.ack",
            "121.4: a settings record only, read and written through the records path, never the local settings table",
        ),
        // E02 S3 (KD/AD-18): the socket's and the A2UI sync's session state
        // lives in `wire/state.db`, `keeper-daemon`'s store, in both modes;
        // `keeper.db`'s rows are read once by its migration, never through
        // `get_setting`. The specs stay: they classify the rows a `keeper.db`
        // still holds (never synced, never set by a file).
        ("wire.enabled", STATE_DB),
        ("wire.domains", STATE_DB),
        ("wire.group_domains", STATE_DB),
        ("wire.writes", STATE_DB),
        ("wire.vaults", STATE_DB),
        ("wire.surfaces", STATE_DB),
        ("wire.web", STATE_DB),
        ("a2ui.sync_target", STATE_DB),
        ("a2ui.sync_actions", STATE_DB),
        (
            "sessions.spaces_folded",
            "epic-threads 2.5: retired with the sessions board; keepers installed before still sync it, and a server refuses a key its contract does not name",
        ),
        // CO/AD-2 (story companion E01 S1): the companion's switch, kept
        // beside `wire.enabled` and read by keeper-daemon alone.
        ("companion.enabled", STATE_DB),
        ("device.share_figures", STATE_DB),
    ];

    const STATE_DB: &str =
        "E02 S3: kept in keeper-daemon's wire/state.db, migrated once from keeper.db, never read through get_setting";

    /// A resolved settings key at one call site.
    #[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum Site {
        /// A key the source names exactly.
        Key(String),
        /// A key family, named by its dotted prefix.
        Family(String),
        /// A key only known at runtime; must be in [`DYNAMIC_SITES`].
        Dynamic(String),
    }

    fn crates_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("keeper-core sits inside the crates directory")
            .to_path_buf()
    }

    /// Every production `.rs` file under a directory, recursively, skipping
    /// out-of-line `tests/` subdirectories (e.g. `keeper/src/ipc/tests/`).
    fn rust_files(dir: &Path, into: &mut Vec<PathBuf>) {
        let entries = std::fs::read_dir(dir)
            .unwrap_or_else(|error| panic!("read {}: {error}", dir.display()));
        for entry in entries {
            let path = entry.expect("a readable directory entry").path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name == "tests") {
                    continue;
                }
                rust_files(&path, into);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                into.push(path);
            }
        }
    }

    /// The production half of a source file: everything before its test
    /// module.
    ///
    /// Split on the sole `#[cfg(test)]\nmod tests` opener, the same marker
    /// `send.rs`'s source scan uses. Asserted to occur at most once, because a
    /// second one would make this silently truncate the scanned slice — and a
    /// scanner that quietly stops scanning is the failure mode this whole
    /// module exists to prevent.
    fn production(path: &Path, source: &str) -> String {
        const MARKER: &str = "#[cfg(test)]\nmod tests";
        assert!(
            source.matches(MARKER).count() <= 1,
            "{} has more than one `{MARKER}` opener; the production/test split \
                 in this scanner would truncate at the first one and hide call sites \
                 after it",
            path.display()
        );
        source
            .split(MARKER)
            .next()
            .expect("split always yields a first part")
            .to_owned()
    }

    /// The argument list of the call whose `(` is at `open`, split at depth 1.
    fn call_args(source: &str, open: usize) -> Vec<String> {
        let bytes: Vec<char> = source[open + 1..].chars().collect();
        let mut args = Vec::new();
        let mut current = String::new();
        let mut depth = 1usize;
        let mut in_string = false;
        let mut escaped = false;
        for ch in bytes {
            if in_string {
                current.push(ch);
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            match ch {
                '"' => {
                    in_string = true;
                    current.push(ch);
                }
                '(' | '[' | '{' => {
                    depth += 1;
                    current.push(ch);
                }
                ')' | ']' | '}' => {
                    depth -= 1;
                    if depth == 0 {
                        args.push(current.trim().to_owned());
                        return args;
                    }
                    current.push(ch);
                }
                ',' if depth == 1 => {
                    args.push(current.trim().to_owned());
                    current.clear();
                }
                _ => current.push(ch),
            }
        }
        panic!("unterminated call argument list at byte {open}");
    }

    /// The value of `const NAME: &str = "…";` in this file.
    fn const_value(source: &str, name: &str) -> Option<String> {
        let needle = format!("const {name}: &str = \"");
        let at = source.find(&needle)? + needle.len();
        let rest = &source[at..];
        let end = rest.find('"')?;
        Some(rest[..end].to_owned())
    }

    /// The first `format!("…")` literal inside `fn name`, with a leading
    /// `{CONST}` interpolation resolved and everything from the first
    /// remaining `{` dropped — which is exactly the family prefix.
    fn family_prefix(source: &str, name: &str) -> Option<String> {
        let at = source.find(&format!("fn {name}("))?;
        let body = &source[at..];
        let start = body.find("format!(\"")? + "format!(\"".len();
        let rest = &body[start..];
        let end = rest.find('"')?;
        let template = &rest[..end];

        let mut prefix = String::new();
        let mut remainder = template;
        if let Some(stripped) = remainder.strip_prefix('{') {
            let close = stripped.find('}')?;
            let ident = &stripped[..close];
            if ident.chars().all(|c| c.is_ascii_uppercase() || c == '_') {
                prefix.push_str(&const_value(source, ident)?);
                remainder = &stripped[close + 1..];
            }
        }
        let literal_end = remainder.find('{').unwrap_or(remainder.len());
        prefix.push_str(&remainder[..literal_end]);
        Some(prefix)
    }

    /// The name of the function a byte offset sits inside.
    fn enclosing_fn(source: &str, at: usize) -> String {
        let head = &source[..at];
        let mut best = String::from("<top level>");
        let mut cursor = 0usize;
        while let Some(found) = head[cursor..].find("fn ") {
            let start = cursor + found + "fn ".len();
            let name: String = head[start..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                best = name;
            }
            cursor = start;
        }
        best
    }

    /// Every settings-key call site in the workspace's production sources.
    fn scan() -> Vec<(String, usize, Site)> {
        let root = crates_dir();
        let mut files = Vec::new();
        for crate_name in SCANNED_CRATES {
            rust_files(&root.join(crate_name).join("src"), &mut files);
        }
        files.sort();

        let mut sites = Vec::new();
        for path in files {
            let relative = path
                .strip_prefix(&root)
                .expect("scanned files live under the crates directory")
                .to_string_lossy()
                .replace('\\', "/");
            let raw = std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("read {relative}: {error}"));
            let source = production(&path, &raw);

            for name in ["get_setting", "set_setting"] {
                let needle = format!("{name}(");
                let mut cursor = 0usize;
                while let Some(found) = source[cursor..].find(&needle) {
                    let at = cursor + found;
                    cursor = at + needle.len();
                    // The definitions of the two functions are not call sites.
                    if source[..at].ends_with("fn ") {
                        continue;
                    }
                    // `pub fn get_setting` also matches `notes_read_mark_get`
                    // style neighbours only by suffix; require a word boundary.
                    let preceding = source[..at].chars().next_back();
                    if preceding.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let args = call_args(&source, at + needle.len() - 1);
                    let Some(raw_key) = args.get(1) else {
                        continue;
                    };
                    let key_expr = raw_key.trim().trim_start_matches('&').trim();
                    let site = if let Some(literal) = key_expr
                        .strip_prefix('"')
                        .and_then(|rest| rest.split('"').next())
                    {
                        Site::Key(literal.to_owned())
                    } else if key_expr
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                        && !key_expr.is_empty()
                    {
                        match const_value(&source, key_expr) {
                            Some(value) => Site::Key(value),
                            None => Site::Dynamic(enclosing_fn(&source, at)),
                        }
                    } else if let Some(fn_name) = key_expr.split('(').next().filter(|n| {
                        !n.is_empty()
                            && n.chars()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                            && key_expr.contains('(')
                    }) {
                        match family_prefix(&source, fn_name) {
                            Some(prefix) => Site::Family(prefix),
                            None => Site::Dynamic(enclosing_fn(&source, at)),
                        }
                    } else {
                        Site::Dynamic(enclosing_fn(&source, at))
                    };
                    let line = source[..at].matches('\n').count() + 1;
                    sites.push((relative.clone(), line, site));
                }
            }
        }
        sites
    }

    #[test]
    fn the_scanner_actually_scans() {
        // A source-reading test that reads no source passes silently, which
        // would be the exact defect it exists to catch. Three anchors: a
        // floor on the call sites found, one key that only resolves if
        // `const` lookup works, and one family that only resolves if the
        // `format!` walk works.
        let sites = scan();
        assert!(
            sites.len() >= 60,
            "only {} settings call sites found; the scanner has stopped reading the sources",
            sites.len()
        );
        assert!(
            sites
                .iter()
                .any(|(_, _, site)| matches!(site, Site::Key(k) if k == "recording.fps")),
            "the `const` resolution path found nothing"
        );
        assert!(
            sites
                .iter()
                .any(|(_, _, site)| matches!(site, Site::Family(p) if p == "notes.read.")),
            "the key-family resolution path found nothing"
        );
    }

    #[test]
    fn every_settings_key_in_the_sources_is_classified() {
        let mut unclassified: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (file, line, site) in scan() {
            let key = match &site {
                Site::Key(key) => key.clone(),
                Site::Family(prefix) => format!("{prefix}<…>"),
                Site::Dynamic(_) => continue,
            };
            let known = match &site {
                Site::Key(key) => is_known(key),
                Site::Family(prefix) => KEYS
                    .iter()
                    .any(|spec| spec.family && spec.key == prefix.as_str()),
                Site::Dynamic(_) => true,
            };
            if !known {
                unclassified
                    .entry(key)
                    .or_default()
                    .push(format!("{file}:{line}"));
            }
        }
        assert!(
                unclassified.is_empty(),
                "these settings keys are used but not classified in `keeper_settings_api::keys::KEYS` — \
                 add a `KeySpec` saying what each one is, and if a file must never set it, \
                 say so with `Settable::Never` and a reason:\n{}",
                unclassified
                    .iter()
                    .map(|(key, sites)| format!("  {key}  ({})", sites.join(", ")))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
    }

    #[test]
    fn every_classified_key_is_still_used() {
        // The other direction. A registry that only grows becomes a list of
        // keys that used to exist, and a docs table of settings that do
        // nothing is worse than no table.
        let sites = scan();
        let mut orphans = Vec::new();
        for spec in KEYS {
            if RECORD_ONLY.iter().any(|(key, _)| *key == spec.key) {
                continue;
            }
            let used = sites.iter().any(|(_, _, site)| match site {
                Site::Key(key) => !spec.family && key == spec.key,
                Site::Family(prefix) => spec.family && prefix == spec.key,
                Site::Dynamic(_) => false,
            });
            if !used {
                orphans.push(spec.display_key());
            }
        }
        assert!(
            orphans.is_empty(),
            "these keys are classified but no longer read or written anywhere; \
                 delete their `KeySpec`: {orphans:?}"
        );
    }

    #[test]
    fn every_dynamic_call_site_is_declared_with_a_reason() {
        let found: BTreeSet<(String, String)> = scan()
            .into_iter()
            .filter_map(|(file, _, site)| match site {
                Site::Dynamic(function) => Some((file, function)),
                _ => None,
            })
            .collect();
        let declared: BTreeSet<(String, String)> = DYNAMIC_SITES
            .iter()
            .map(|(file, function)| ((*file).to_owned(), (*function).to_owned()))
            .collect();
        assert_eq!(
            found, declared,
            "a settings write whose key is only known at runtime cannot be covered by \
                 this test, so every one of them is listed in `DYNAMIC_SITES` with the \
                 reason it has to be dynamic. Left = found in the sources, right = declared."
        );
    }

    #[test]
    fn record_only_keys_are_classified() {
        let sites = scan();
        for &(key, reason) in RECORD_ONLY {
            assert!(
                !reason.is_empty(),
                "RECORD_ONLY key `{key}` must state why it has no local settings call site"
            );
            assert!(
                spec(key).is_some(),
                "RECORD_ONLY key `{key}` is not classified in `keeper_settings_api::keys::KEYS`"
            );
            let used = sites.iter().any(|(_, _, site)| match site {
                Site::Key(found) => found == key,
                Site::Family(prefix) => key.starts_with(prefix),
                Site::Dynamic(_) => false,
            });
            assert!(
                !used,
                "RECORD_ONLY key `{key}` is read or written through the local settings table; \
                 remove it from `RECORD_ONLY`"
            );
        }
    }
}

#[test]
fn a_layer_file_lands_each_boolean_in_the_spelling_its_own_getter_reads() {
    // The end of "every setting reaches the file". Reaching it is not
    // enough — it has to arrive in the spelling the getter compares
    // against, and three keys predate the `"1"`/`"0"` convention:
    // `honor_remote_deletions` and `sdk_encryption` are `"on"`/`"off"`
    // (archive/mod.rs, auth.rs), `favorites_collapsed` is
    // `"true"`/`"false"` (keeper/src/ipc.rs). A shape-blind boolean
    // mapping writes `"1"` for all of them, and `== Some("on")` then reads
    // the value a person set to `true` as FALSE. Silent, and inverted,
    // which is the worst pair.
    let parsed = crate::config::parse_layer_file(
        std::path::Path::new("/home/tester/.keeper/keeper.toml"),
        crate::config::LayerTier::UserGlobal,
        None,
        "[settings]\n\
             \"honor_remote_deletions\" = true\n\
             \"favorites_collapsed\" = true\n\
             \"debug.mode\" = true\n\
             \"recording.fps\" = 60\n",
    );
    assert!(
        parsed.faults.is_empty(),
        "nothing in that file is wrong: {:?}",
        parsed.faults
    );
    let stored = |key: &str| {
        parsed
            .settings
            .get(key)
            .unwrap_or_else(|| panic!("{key} resolved from the file"))
            .value
            .clone()
    };
    assert_eq!(stored("honor_remote_deletions"), "on");
    assert_eq!(stored("favorites_collapsed"), "true");
    assert_eq!(stored("debug.mode"), "1");
    assert_eq!(stored("recording.fps"), "60");
}
