//! The store ownership manifest (KD/AD-4, story E02 S2; E02-REQ-09): which
//! process owns each store of a data directory, `daemon` (`keeperd`, or the
//! embedded app as the core's host) or `shell` (keeper's window), and where
//! each module's handlers run. Moving a store is one line here plus its
//! module, in one rung (KD/AD-15).
//!
//! [`violations`] is the test that holds the shell to it: shell-crate code
//! that names a `daemon` store, or calls one of its openers, is a violation,
//! unless [`EMBEDDED_ONLY`] allows that file the store until a named rung
//! removes the allowance.

/// Which process owns a store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// The core's host: `keeperd` in daemon mode, the embedded app under
    /// `keeper.lock` otherwise.
    Daemon,
    /// keeper's window (under `shell.lock` in daemon mode).
    Shell,
}

/// One store of the data directory.
#[derive(Clone, Copy, Debug)]
pub struct Store {
    /// Its path under the data directory.
    pub path: &'static str,
    pub owner: Owner,
    /// The module that owns it; `None` for the shell's legacy stores, which
    /// no module of the catalogue owns yet.
    pub module: Option<&'static str>,
    /// The functions and types that open it: a call to one from the shell
    /// crate is an open.
    pub openers: &'static [&'static str],
    /// A directory of stores (`hq/`: the replicas, their `.jobs` queues and
    /// `.files` state, the graph's state), reached only through its openers:
    /// its name is never scanned for, since a short directory name (`hq`) is
    /// also every identifier of that name.
    pub directory: bool,
}

/// Every store of a data directory.
pub static STORES: &[Store] = &[
    Store {
        path: crate::state::STATE_DB,
        owner: Owner::Daemon,
        module: Some(keeper_daemon_api::MODULE),
        openers: &["StateStore"],
        directory: false,
    },
    Store {
        path: "wire/proposals.jsonl",
        owner: Owner::Daemon,
        module: Some(keeper_daemon_api::MODULE),
        openers: &[
            "record_path",
            "read_record",
            "record_proposal",
            "note_approval",
            "wire_proposals",
        ],
        directory: false,
    },
    Store {
        path: "a2ui/a2ui.db",
        owner: Owner::Daemon,
        module: Some("a2ui"),
        openers: &[
            "a2ui_store::open",
            "keeper_a2ui::compose",
            "LocalSqliteBackend",
        ],
        directory: false,
    },
    Store {
        path: "keeper.db",
        owner: Owner::Shell,
        module: None,
        openers: &[],
        directory: false,
    },
    Store {
        path: "archive.db",
        owner: Owner::Shell,
        module: None,
        openers: &[],
        directory: false,
    },
    Store {
        path: "matrix",
        owner: Owner::Shell,
        module: None,
        openers: &[],
        directory: true,
    },
    // CO/AD-8: the companion window's own web data (its sign-in), a directory a
    // connection, which keeper's window makes for that window's process and
    // removes when the person disconnects; which of them is in use; and how
    // that window stood last.
    Store {
        path: "companion/window",
        owner: Owner::Shell,
        module: None,
        openers: &[],
        directory: true,
    },
    Store {
        path: "companion/window.current",
        owner: Owner::Shell,
        module: None,
        openers: &[],
        directory: false,
    },
    Store {
        path: "companion/window.json",
        owner: Owner::Shell,
        module: None,
        openers: &[],
        directory: false,
    },
    // AA A4-REQ-01: digests of the agents' requests the person was told of.
    Store {
        path: "companion/told",
        owner: Owner::Shell,
        module: None,
        openers: &[],
        directory: false,
    },
    // Story E05 S1 (D-1): keeper-core's one `Hq` — every replica, its
    // Syncular link and the device credential — is `keeperd`'s in daemon
    // mode; the embedded app builds it under `keeper.lock` otherwise.
    Store {
        path: "hq",
        owner: Owner::Daemon,
        module: Some("hq"),
        // The `Hq`, its opener, a replica opened or named directly
        // (security review, finding 4), and the search index beside it.
        openers: &[
            "SyncularOpener",
            "Hq::new",
            "SyncularReplica::open",
            "open_pull_only",
            "databases::replica",
            "local_replica",
            "Indexes::open",
        ],
        directory: true,
    },
];

/// Where a module's handlers run (KD/AD-5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hosting {
    /// In `keeperd` itself.
    Daemon,
    /// In keeper's window, proxied by `keeperd` over the shell channel.
    Shell,
}

/// Every module of keeper's catalogue, and where it runs in daemon mode.
pub static MODULES: &[(&str, Hosting)] = &[
    ("app", Hosting::Daemon),
    (keeper_daemon_api::MODULE, Hosting::Daemon),
    // Story E05 S1 (D-1): the modules bound over the `Hq`, run by
    // `keeperd` over its own (`crate::bound::DaemonBound`).
    ("files", Hosting::Daemon),
    ("graph", Hosting::Daemon),
    ("accounts", Hosting::Daemon),
    ("jobs", Hosting::Daemon),
    // D-62: the agenda files of the domains it holds, by day.
    (keeper_calendar_api::MODULE, Hosting::Daemon),
    // AD-56: vault IO is the window's; `keeperd` proxies it.
    ("notes", Hosting::Shell),
    ("sessions", Hosting::Daemon),
    (keeper_rooms_api::MODULE, Hosting::Daemon),
    ("agents", Hosting::Daemon),
    ("hq", Hosting::Daemon),
    ("a2ui", Hosting::Daemon),
    // KD/AD-8: `link.resolve` reads the bound domains, which `keeperd`'s
    // inner core holds.
    (keeper_link_api::MODULE, Hosting::Daemon),
    // CO/AD-3 (story companion E01 S1): the companion module runs in
    // keeperd's inner core, beside the switch it reads.
    (keeper_companion_api::MODULE, Hosting::Daemon),
    // D-53: a program's drafts wait beside the socket they came through.
    (keeper_messages_api::MODULE, Hosting::Daemon),
    // Story E05 S2 (D-1): the window's Hq-backed features over its pair,
    // keeperd's alone (`crate::window`).
    (keeper_daemon_api::window::WINDOW_MODULE, Hosting::Daemon),
];

/// A shell file allowed a `daemon` store because it opens it only as the
/// embedded core's host (under `keeper.lock`), and the shell-mode test that
/// proves daemon mode never reaches it.
#[derive(Clone, Copy, Debug)]
pub struct Allowance {
    /// The file, relative to the shell crate's `src/`.
    pub file: &'static str,
    pub store: &'static str,
    pub why: &'static str,
}

/// The test that proves keeper's window, attached to `keeperd`, opens none
/// of the daemon's stores: the real `keeperd`, launcher and shell, and the
/// stores each process holds open (`/proc/<pid>/fd`).
pub const SHELL_MODE_PROOF: &str = "keeperd/tests/shell_e2e.rs \
    `the_shell_attaches_and_opens_no_daemon_store`";

/// The allowances.
pub static EMBEDDED_ONLY: &[Allowance] = &[
    Allowance {
        file: "a2ui_store.rs",
        store: "a2ui/a2ui.db",
        why: "the embedded app opens the one A2UI store under keeper.lock (`wire::serve`); \
              in daemon mode the shell never calls it: keeperd/tests/shell_e2e.rs \
              `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "wire.rs",
        store: "wire/state.db",
        why: "the embedded app opens wire/state.db under keeper.lock (`wire::serve`); in daemon \
              mode the shell takes shell.lock and never runs it: keeperd/tests/shell_e2e.rs \
              `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "wire.rs",
        store: "a2ui/a2ui.db",
        why: "`wire::serve` opens the one A2UI store (`a2ui_store::open`) as the embedded \
              core's host, under keeper.lock; keeper's window attached to keeperd never runs \
              it: keeperd/tests/shell_e2e.rs `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "a2ui_store.rs",
        store: "wire/state.db",
        why: "the embedded A2UI store's tests read its sync target from wire/state.db opened \
              under keeper.lock, as the embedded app does; daemon mode never runs them: \
              keeperd/tests/shell_e2e.rs `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "core_ipc_tests.rs",
        store: "wire/state.db",
        why: "its daemon-mode test (story J2.4) plays keeperd itself: a real `Headless` under \
              keeper.lock over a temporary directory, whose state store it seeds; no code path of \
              keeper's window reaches it: keeperd/tests/shell_e2e.rs \
              `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "core_ipc_tests.rs",
        store: "a2ui/a2ui.db",
        why: "the embedded runtime's test opens the one A2UI store as its holder; in daemon mode \
              the shell's commands go over the pair: keeperd/tests/shell_e2e.rs \
              `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "launch.rs",
        store: "wire/state.db",
        why: "the launcher reads daemon.mode under keeper.lock and releases it before keeperd \
              or the app opens anything; keeper's window (started with its pair) never runs it: \
              keeperd/tests/shell_e2e.rs `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "hq_ipc.rs",
        store: "hq",
        why: "`hq_ipc::ensure` builds the embedded app's one `Hq` under keeper.lock; in daemon \
              mode `init` builds none (`builds_here`), every Hq-backed command answers \
              DAEMON_REFUSAL, and the window's fd table holds no file under hq/: \
              keeperd/tests/shell_e2e.rs `the_shell_attaches_and_opens_no_daemon_store`",
    },
    Allowance {
        file: "files_readonly_ipc.rs",
        store: "hq",
        why: "its tests build an `Hq` of their own over a temporary directory, as the embedded \
              app does; the window in daemon mode builds none: keeperd/tests/shell_e2e.rs \
              `the_shell_attaches_and_opens_no_daemon_store`",
    },
];

/// Shell code that reaches a `daemon` store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// The file, as handed to [`violations`].
    pub file: String,
    pub store: &'static str,
    /// What it names: the store's file name or one of its openers.
    pub token: String,
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} names `{}`, which opens {}, a store keeperd owns",
            self.file, self.token, self.store
        )
    }
}

/// Every place in `shell_src` (`(file, source)` pairs of the shell crate,
/// the file relative to its `src/`) that names a store `stores` gives the
/// daemon, by its file name or one of its openers, outside comments, and
/// that [`EMBEDDED_ONLY`] does not allow.
#[must_use]
pub fn violations(stores: &[Store], shell_src: &[(String, String)]) -> Vec<Violation> {
    violations_with(stores, EMBEDDED_ONLY, shell_src)
}

/// [`violations`] under `allowed` instead of [`EMBEDDED_ONLY`].
#[must_use]
pub fn violations_with(
    stores: &[Store],
    allowed: &[Allowance],
    shell_src: &[(String, String)],
) -> Vec<Violation> {
    let mut found = Vec::new();
    for store in stores.iter().filter(|store| store.owner == Owner::Daemon) {
        let name = store.path.rsplit('/').next().unwrap_or(store.path);
        let name = (!store.directory).then_some(name);
        let tokens = name.into_iter().chain(store.openers.iter().copied());
        let tokens: Vec<&str> = tokens.collect();
        for (file, source) in shell_src {
            let skip = allowed
                .iter()
                .any(|allowance| allowance.file == file && allowance.store == store.path);
            if skip {
                continue;
            }
            let code = without_comments(source);
            for token in &tokens {
                if names(&code, token) {
                    found.push(Violation {
                        file: file.clone(),
                        store: store.path,
                        token: (*token).to_owned(),
                    });
                }
            }
        }
    }
    found
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Whether `code` holds `token` as a whole name: no identifier character
/// right before or after it.
fn names(code: &str, token: &str) -> bool {
    let bytes = code.as_bytes();
    code.match_indices(token).any(|(at, _)| {
        let before = at.checked_sub(1).map(|i| bytes[i]);
        let after = bytes.get(at + token.len()).copied();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}

/// `source` with its `//` and `/* */` comments blanked; string literals kept.
fn without_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
        let rest = &source[i..];
        if in_string {
            if rest.starts_with("\\\"") || rest.starts_with("\\\\") {
                out.push_str(&rest[..2]);
                i += 2;
                continue;
            }
            if rest.starts_with('"') {
                in_string = false;
            }
        } else if rest.starts_with("//") {
            let end = rest.find('\n').unwrap_or(rest.len());
            i += end;
            continue;
        } else if rest.starts_with("/*") {
            let end = rest.find("*/").map_or(rest.len(), |at| at + 2);
            out.push(' ');
            i += end;
            continue;
        } else if rest.starts_with("'\"'") {
            // A `'"'` char literal opens no string.
            out.push_str("'\"'");
            i += 3;
            continue;
        } else if rest.starts_with('"') {
            in_string = true;
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
