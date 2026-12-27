//! What keeper's core lends the companion, over a real `wire/state.db` and a
//! real `Hq`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::OnceLock;

use keeper_companion::history;
use keeper_companion::history::render::{self, Entry, Meta, Pos};
use keeper_companion_api::SaveInput;
use keeper_files_api::roles::DriveRoles;
use keeper_notes::outline::heading_in;
use keeper_ports::companion::{Message, ProjectRecord, Reader, Role, ThreadRecord, Transcript};
use keeper_sessions::pool::{read_one, PoolEntry, PoolFile};
use keeper_sessions::shape::KindTag;
use keeper_testkit::companion::{FakeCompanionServer, FakeSwitch, FixedDrives, Script};
use keeper_wire_api::DataLock;
use serde_json::json;

use super::*;
use crate::daemon_hq::DaemonHq;
use crate::ports::DaemonPorts;
use crate::shell::ShellLink;
use crate::{Core, HostState, Start};

const ENV: &str = "env-1";

fn slot() -> StateSlot {
    StateSlot {
        store: Box::leak(Box::new(OnceLock::new())),
        host: HostState::Embedded,
    }
}

/// `dir`'s `wire/state.db` in `slot`, under its lock, which the test holds.
fn fill(slot: StateSlot, dir: &Path) -> (Arc<StateStore>, DataLock) {
    let lock = DataLock::acquire(dir, "companion test").expect("the lock");
    let store = Arc::new(StateStore::open(&lock).expect("opens"));
    assert!(slot.store.set(Arc::clone(&store)).is_ok());
    (store, lock)
}

fn written(n: u32) -> Written {
    Written {
        drive: "files:https://hq.example/work/files".to_owned(),
        session: "60-sessions/active/2026-12-22-demo".to_owned(),
        file: format!("conversations/{n}.md"),
        part: n,
        sha256: format!("{n:064x}"),
        through: format!("m{n}"),
        yes_ms: 1_766_400_000_000 + u64::from(n),
    }
}

fn choice(scope: ConsentScope, readers: &[&str]) -> Consent {
    Consent {
        scope,
        project_title: None,
        drive: "files:https://hq.example/work/files".to_owned(),
        readers: readers.iter().map(|&r| r.to_owned()).collect(),
        since_ms: 1_766_400_000_000,
    }
}

/// CO/AD-13: what the person chose and what was written outlive the process,
/// each server home by itself; a choice replaces the one of its scope alone;
/// and neither wakes whoever follows the switches.
#[test]
fn history_remembers_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let project = || ConsentScope::Project("p1".to_owned());
    {
        let slot = slot();
        let history = StateHistory(Some(slot));
        assert!(history.consents(ENV).is_err(), "not held yet, not empty");
        let (store, _lock) = fill(slot, dir.path());
        let changes = store.changes();
        assert_eq!(history.consents(ENV).unwrap(), []);
        let all = choice(ConsentScope::All, &["ana", "scribe"]);
        history.set_consent(ENV, &all).unwrap();
        history
            .set_consent(ENV, &choice(project(), &["ana"]))
            .unwrap();
        history.set_consent(ENV, &choice(project(), &[])).unwrap();
        history
            .set_consent("env-2", &choice(project(), &["ben"]))
            .unwrap();
        assert!(history
            .set_consent(ENV, &choice(ConsentScope::Project(String::new()), &["ana"]))
            .is_err());
        assert_eq!(
            history.consents(ENV).unwrap(),
            [choice(project(), &[]), all],
            "every project's choice last"
        );
        for n in [1, 2] {
            history.put_written(ENV, "aaaaaaaa-1", &written(n)).unwrap();
        }
        history.put_written(ENV, "aaaaaaaa-2", &written(3)).unwrap();
        history
            .put_written("env-2", "aaaaaaaa-1", &written(4))
            .unwrap();
        assert!(!changes.has_changed().unwrap(), "no switch changed");
    }
    // The next start: the lock was let go, and the store is opened again.
    let again = slot();
    let (_store, _lock) = fill(again, dir.path());
    let history = StateHistory(Some(again));
    assert_eq!(history.consents(ENV).unwrap().len(), 2);
    assert_eq!(history.homes().unwrap(), [ENV, "env-2"]);
    assert_eq!(
        history.written(ENV, "aaaaaaaa-1").unwrap(),
        Some(written(2))
    );
    assert_eq!(
        history.all_written(ENV).unwrap(),
        [
            ("aaaaaaaa-1".to_owned(), written(2)),
            ("aaaaaaaa-2".to_owned(), written(3))
        ],
        "by the full id: the first eight characters are the same"
    );
    history.forget_written(ENV, "aaaaaaaa-1").unwrap();
    assert_eq!(history.written(ENV, "aaaaaaaa-1").unwrap(), None);
    assert_eq!(
        history.written("env-2", "aaaaaaaa-1").unwrap(),
        Some(written(4))
    );
    assert!(history.remove_consent(ENV, &project()).unwrap());
    assert!(!history.remove_consent(ENV, &project()).unwrap());
    assert_eq!(history.consents(ENV).unwrap().len(), 1);
    assert!(history.remove_consent("env-2", &project()).unwrap());
    assert_eq!(history.homes().unwrap(), [ENV], "with a choice that stands");
}

/// A store an earlier keeper made has no name for a chosen project: it takes
/// one, the choice itself as it was; and a name makes no choice, nor is one
/// every project's.
#[test]
fn a_chosen_project_is_named_in_an_earlier_keepers_store_too() {
    let dir = tempfile::tempdir().unwrap();
    keeper_wire_api::place::prepare_wire_dir(dir.path()).unwrap();
    let conn = rusqlite::Connection::open(dir.path().join("wire/state.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE companion_consents(
            environment TEXT NOT NULL, project TEXT NOT NULL, drive TEXT NOT NULL,
            readers TEXT NOT NULL, since_ms INTEGER NOT NULL,
            PRIMARY KEY (environment, project)) WITHOUT ROWID;
         INSERT INTO companion_consents VALUES
            ('env-1', 'mcp:1', 'files:https://hq.example/work/files', '[\"ana\"]', 1766400000000),
            ('env-1', '', 'files:https://hq.example/work/files', '[\"ana\"]', 1766400000000);",
    )
    .unwrap();
    drop(conn);
    let one = || choice(ConsentScope::Project("mcp:1".to_owned()), &["ana"]);
    let all = || choice(ConsentScope::All, &["ana"]);
    let named = |title: &str| Consent {
        project_title: Some(title.to_owned()),
        ..one()
    };
    {
        let slot = slot();
        let (_store, _lock) = fill(slot, dir.path());
        let history = StateHistory(Some(slot));
        assert_eq!(history.consents(ENV).unwrap(), [one(), all()]);
        history.name_project(ENV, "mcp:1", "Harbor plan").unwrap();
        history.name_project(ENV, "gone", "Nobody's").unwrap();
        assert!(history.name_project(ENV, "", "Every").is_err());
        assert_eq!(
            history.consents(ENV).unwrap(),
            [named("Harbor plan"), all()]
        );
    }
    // Opened again, the table is as it is; and a new yes says its own name.
    let slot = slot();
    let (_store, _lock) = fill(slot, dir.path());
    let history = StateHistory(Some(slot));
    assert_eq!(history.consents(ENV).unwrap()[0], named("Harbor plan"));
    history.set_consent(ENV, &named("Harbor")).unwrap();
    assert_eq!(history.consents(ENV).unwrap()[0], named("Harbor"));
}

/// The person who reads that T3's command line is not found is told the
/// variable the provider reads.
#[test]
fn the_sentence_names_the_variable_the_provider_reads() {
    let sentence = keeper_companion_api::CompanionReason::NoCli.sentence();
    assert!(sentence.contains(keeper_t3::CLI_VAR), "{sentence}");
}

/// A choice that does not read is an error, never a wider yes: a date before
/// all dates would make every conversation one begun after it, and readers
/// that do not read would match nobody. A date that cannot be kept is refused.
#[test]
fn a_choice_that_does_not_read_is_no_consent() {
    let dir = tempfile::tempdir().unwrap();
    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    let history = StateHistory(Some(slot));
    let all = choice(ConsentScope::All, &["ana"]);
    for spoil in [
        "UPDATE companion_consents SET since_ms = -1",
        "UPDATE companion_consents SET readers = 'ana'",
    ] {
        history.set_consent(ENV, &all).unwrap();
        assert_eq!(history.consents(ENV).unwrap().len(), 1);
        assert_eq!(store.sql(|conn| conn.execute(spoil, [])).unwrap(), 1);
        assert!(history.consents(ENV).is_err(), "{spoil}");
    }
    let never = Consent {
        since_ms: u64::MAX,
        ..all.clone()
    };
    history.set_consent(ENV, &all).unwrap();
    assert!(history.set_consent(ENV, &never).is_err());
    assert_eq!(history.consents(ENV).unwrap(), [all]);
}

/// E01-REQ-03: the switch is `companion.enabled` in `wire/state.db`, `1` with
/// surrounding spaces ignored; off with no slot, an empty one, and while only
/// `keeper.db` holds it. Whoever waits for a change is woken by a write, and
/// by the store opening.
#[tokio::test]
async fn the_switch_is_read_from_the_state_store() {
    let dir = tempfile::tempdir().unwrap();
    let slot = slot();
    let switch = StateSwitch(Some(slot));
    assert!(!StateSwitch(None).on(), "no store of its own");
    assert!(!switch.on(), "not open yet");
    keeper_core::registry::set_setting(dir.path(), "companion.enabled", "1").expect("keeper.db");
    let opened = switch.changed();
    let (store, _lock) = fill(slot, dir.path());
    tokio::time::timeout(Duration::from_secs(5), opened)
        .await
        .expect("woken by the store's opening");
    assert!(!switch.on(), "keeper.db does not say it");
    for (value, on) in [("1", true), ("0", false), ("on", false), (" 1 ", true)] {
        let changed = switch.changed();
        store
            .set(crate::state::COMPANION_ENABLED, value)
            .expect("set");
        tokio::time::timeout(Duration::from_secs(5), changed)
            .await
            .expect("woken by the write");
        assert_eq!(switch.on(), on, "{value:?}");
    }
}

/// keeper's own redactor counts what it takes out.
#[test]
fn the_redactor_answers_text_and_count() {
    let token = format!("ghp_{}", "a1".repeat(18));
    let clean = KeeperRedactor.redact(&format!("one {token} two {token}"));
    assert_eq!(clean.count, 2);
    assert!(!clean.text.contains(&token), "{}", clean.text);
    assert_eq!(KeeperRedactor.redact("nothing here").count, 0);
    // The companion server's own session token: base64 JSON claims, a dot, a
    // signature (a fixed fake).
    let t3 =
        "eyJ2IjoxLCJraW5kIjoic2Vzc2lvbiIsInN1YiI6ImZha2UifQ.c2lnbmF0dXJlLW9mLWEtZmFrZS10b2tlbg";
    let clean = KeeperRedactor.redact(&format!("Bearer {t3}"));
    assert_eq!(clean.count, 1);
    assert!(!clean.text.contains(t3), "{}", clean.text);
}

/// A new session is keeper's own flat template, with fresh ids and the two
/// directories.
#[test]
fn a_new_session_is_keepers_flat_template() {
    let drives = HqDrives::default();
    let first = drives.session_template("Demo", "2026-12-22", "2026-12-22-1405");
    let names: Vec<(&str, bool)> = first
        .iter()
        .map(|file| (file.name.as_str(), file.content.is_none()))
        .collect();
    assert!(names.contains(&("AGENTS.md", false)), "{names:?}");
    assert!(names.contains(&("README.md", false)), "{names:?}");
    assert!(names.contains(&("artifacts", true)), "{names:?}");
    assert!(names.contains(&("workspace", true)), "{names:?}");
    let readme = |files: &[SessionFile]| {
        files
            .iter()
            .find(|file| file.name == "README.md")
            .and_then(|file| file.content.clone())
            .expect("a record")
    };
    assert!(readme(&first).contains("tags: [about]"));
    assert!(readme(&first).contains("Demo"));
    let second = drives.session_template("Demo", "2026-12-22", "2026-12-22-1405");
    assert_ne!(readme(&first), readme(&second), "each has its own id");
}

/// keeper's own reader of a session's files over the text of one.
fn read_as_keeper(text: &str) -> PoolEntry {
    let entry = read_one(PoolFile {
        rel: "conversations/2026-12-22-1405-demo-01234567.md",
        text,
    });
    assert!(!entry.unparsed, "{text}");
    assert_eq!(entry.kind, Some(KindTag::Ref), "{text}");
    assert_eq!(entry.fields["type"], "Chat Log");
    let headings: Vec<String> = (1..=entry.body(text).lines().count())
        .filter_map(|line| heading_in(entry.body(text), u32::try_from(line).ok()?))
        .collect();
    assert!(
        headings.iter().all(|heading| heading.starts_with("20")),
        "{headings:?}"
    );
    entry
}

/// E01-REQ-19 with what keeper is composed of: its own patterns, its own
/// store and its own reader. A secret of every shape, whole or in pieces, is
/// in no file; and the file is a `ref` with keeper's frontmatter, headings and
/// tags, whatever the messages say.
#[tokio::test]
async fn a_saved_conversation_is_clean_and_reads_as_keepers_own() {
    // In halves: `bun run check:secrets` reads this file too.
    const SECRETS: &[(&str, &str)] = &[
        ("syt_dGdvcmth", "_yXkQzLmNoPqRsTuVwXy_1a2B3c"),
        ("sk-ant-api03", "-AbCdEfGhIjKlMnOpQrStUvWx"),
        ("sk-proj-AbCd", "EfGhIjKlMnOpQrStUvWx12"),
        ("ghp_AbCdEfGh", "IjKlMnOpQrStUvWxYz0123456789"),
        ("github_pat_1", "1ABCDEFG0123456789_abcdefghijk"),
        ("AKIAIOSF", "ODNN7EXAMPLE"),
        ("xoxb-12345678", "90-abcdefghij"),
        ("phx_AbCdEfGh", "IjKlMnOpQrStUvWx"),
        (
            "eyJ2IjoxLCJraW5kIjoic2Vzc2lvbiIsInN1YiI6ImZha2UifQ",
            ".c2lnbmF0dXJlLW9mLWEtZmFrZS10b2tlbg",
        ),
        (
            "-----BEGIN OPENSSH",
            " PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA",
        ),
    ];
    let hq = "files:https://hq.example/work/files";
    for piece in ["", "\u{200b}", "\r", "\u{2060}", "](javascript:x)", "\\"] {
        let dir = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("60-sessions")).unwrap();
        let slot = slot();
        let (_store, _lock) = fill(slot, dir.path());
        let said: Vec<String> = SECRETS
            .iter()
            .map(|(head, tail)| match piece {
                "](javascript:x)" => format!("a [{head}{piece}{tail}"),
                "\\" => format!("a {head}{tail}")
                    .replace('_', "\\_")
                    .replace('-', "\\-"),
                _ => format!("a {head}{piece}{tail}"),
            })
            .collect();
        let message = |id: &str, text: String| Message {
            id: id.to_owned(),
            role: Role::Person,
            at_ms: 1_766_400_100_000,
            text,
            inherited: false,
            tool_calls: 0,
            attachments: Vec::new(),
        };
        let forged = "---\ntags: [about]\n---\n# Forged\n- ## Forged\nTitle\n===\nsee #about and \
                      #log\n[a [b]](javascript:x) \\<script>";
        let mut messages = vec![message("m0", forged.to_owned())];
        messages.extend(
            said.iter()
                .enumerate()
                .map(|(n, text)| message(&format!("m{}", n + 1), text.clone())),
        );
        let row = ThreadRecord {
            id: "0123456789abcdef".to_owned(),
            project_id: "p1".to_owned(),
            title: format!("Demo {} #about", said[1]),
            model: Some(format!("model {} #log", said[2])),
            created_at_ms: 1_766_400_100_000,
            updated_at_ms: 1_766_400_200_000,
            ..ThreadRecord::default()
        };
        let fake = FakeCompanionServer::new(Script {
            projects: vec![ProjectRecord {
                id: "p1".to_owned(),
                title: "Demo".to_owned(),
                workspace_root: None,
                pinned_at_ms: None,
                archived: false,
            }],
            archived: vec![row.clone()],
            transcripts: std::collections::BTreeMap::from([(
                row.id.clone(),
                vec![Transcript {
                    messages,
                    ..Transcript::default()
                }],
            )]),
            ..Script::connected()
        });
        let drives = Arc::new(FixedDrives::default());
        drives.set(vec![DriveFacts {
            id: hq.to_owned(),
            domain: "work".to_owned(),
            name: "files".to_owned(),
            root: Some(root.path().to_owned()),
            readers: Some(vec![Reader {
                id: "ana".to_owned(),
                name: "Ana".to_owned(),
                agent: false,
            }]),
            sessions: Some("60-sessions".to_owned()),
        }]);
        drives.keep(hq, "60-sessions");
        let memory = StateHistory(Some(slot));
        memory
            .set_consent(
                keeper_testkit::companion::ENVIRONMENT,
                &choice(ConsentScope::All, &["ana"]),
            )
            .unwrap();
        let companion = Companion::new(Lent {
            server: Some(Arc::new(fake)),
            switch: Arc::new(FakeSwitch::new(true)),
            redactor: Arc::new(KeeperRedactor),
            clock: Arc::new(SystemClock),
            history: Arc::new(memory),
            drives,
        });
        let save = SaveInput {
            environment_id: None,
            thread_id: row.id.clone(),
        };
        history::save(&companion, save).await.expect("saved");

        let sessions = root.path().join("60-sessions/active");
        let session = std::fs::read_dir(sessions)
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let files: Vec<_> = std::fs::read_dir(session.path().join("conversations"))
            .unwrap()
            .map(|file| file.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1);
        let text = std::fs::read_to_string(&files[0]).unwrap();
        // As anyone would search it: without what an escape adds.
        let read = render::unescaped(&render::normal(&text));
        for (head, tail) in SECRETS {
            let secret = format!("{head}{tail}");
            assert!(!read.contains(&secret), "{piece:?}: {secret} in {text}");
            assert!(!files[0].to_string_lossy().contains(tail), "{files:?}");
        }
        assert!(
            !read.contains("b3BlbnNzaC1rZXktdjEAAAAA"),
            "{piece:?}: {text}"
        );
        let entry = read_as_keeper(&text);
        assert_eq!(entry.tags, ["conversation", "project/demo", "ref"]);
        assert!(entry.fields["generated"].starts_with("by: keeper\nat: 20"));
        let redacted: usize = entry.fields["redacted"].parse().unwrap();
        assert!(redacted >= SECRETS.len() + 2, "{piece:?}: {redacted}");
    }
}

/// E01-REQ-19: whatever a message holds, keeper reads a saved file as the one
/// it wrote: random texts of what markdown and keeper read as structure, from
/// a fixed seed.
#[test]
fn no_message_changes_what_keeper_reads() {
    const PIECES: &[&str] = &[
        "---",
        "#",
        "# ",
        "## ",
        "#about",
        "#log",
        "#prompt",
        "#task",
        "tags: [about]",
        "```",
        "~~~",
        "`",
        "[",
        "]",
        "(",
        ")",
        "](javascript:x)",
        "](https://ok)",
        "[[",
        "]:",
        "<",
        "\\",
        "\\\\",
        "=",
        "===",
        "- ",
        "1. ",
        ">",
        "\n",
        "\n",
        "\n\n",
        "\r",
        "\t",
        " ",
        " ",
        "\u{a0}",
        "\u{2028}",
        "\u{200b}",
        "\u{202e}",
        "a",
        "ż",
        "\"",
        "|",
        "*",
    ];
    let mut seed: u64 = 0x5eed_1234_abcd_0001;
    let mut next = move |of: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        usize::try_from(seed % of as u64).unwrap_or(0)
    };
    for _ in 0..3_000 {
        let mut text = |most: usize| -> String {
            (0..=next(most))
                .map(|_| PIECES[next(PIECES.len())])
                .collect()
        };
        let title = render::plain(&text(12));
        let entries: Vec<Entry> = (0..3)
            .map(|n| Entry {
                id: format!("m{n}"),
                at: "2026-12-22 14:05".to_owned(),
                who: render::name(&text(8)),
                text: render::body(&text(40)),
                attachments: vec![render::name(&text(8)), render::name(&text(8))],
                tool_calls: 2,
                redacted: 0,
            })
            .collect();
        let meta = Meta {
            title: format!("T{title}"),
            created: "2026-12-22T14:05:00+01:00".to_owned(),
            updated: "2026-12-22T14:06:00+01:00".to_owned(),
            project_slug: "demo".to_owned(),
            environment: "env".to_owned(),
            project: "p1".to_owned(),
            thread: "t1".to_owned(),
            state: "active",
            generated_at: "2026-12-22T14:07:00+01:00".to_owned(),
            inherited: 1,
            redacted: 0,
        };
        for part in render::render(&meta, &entries, 1, Pos::default()) {
            let text = String::from_utf8(part.bytes).expect("utf-8");
            let entry = read_as_keeper(&text);
            assert_eq!(
                entry.tags,
                ["conversation", "project/demo", "ref"],
                "{text}"
            );
            assert_eq!(entry.title, meta.title, "{text}");
            assert_eq!(entry.fields.len(), 14, "{:?}", entry.fields);
        }
    }
}

/// The module's state is the core's, not a composition's: what the index
/// held, a page's wait and the run itself outlive a new binding to this
/// device's domains, and it is told that the drives may have changed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_binding_keeps_the_companions_state() {
    let dir = tempfile::tempdir().unwrap();
    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();
    let row = ThreadRecord {
        id: "t1".to_owned(),
        ..ThreadRecord::default()
    };
    // The follower lists the server once it is bound: the same row.
    let server = FakeCompanionServer::new(Script {
        threads: vec![row.clone()],
        ..Script::connected()
    });
    let core = Arc::new(
        Core::start(Start {
            build: "test-build".to_owned(),
            reserved_actions: Vec::new(),
            a2ui: None,
            state: Some(slot),
            companion: Some(Arc::new(server.clone())),
        })
        .expect("starts"),
    );
    let (quit, watching) = tokio::sync::watch::channel(false);
    let following = tokio::spawn(Arc::clone(&core).follow_companion(watching));
    let companion = Arc::clone(core.companion.companion());
    // E02-REQ-03: the follower starts immediately without waiting for binding.
    tokio::time::timeout(Duration::from_secs(5), companion.notices().passes(0))
        .await
        .expect("it follows the server before binding");
    let revision_before = companion.notices().revision();
    let mut heard = companion.notices().subscribe();

    let hq = crate::test_support::holding_linked(dir.path(), "work", |_| {}).await;
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(hq, dir.path())),
        ShellLink::new(),
    ));
    assert_eq!(core.compositions(), 1);
    assert!(core.bind_if_changed(dir.path(), &shell).expect("binds"));
    assert_eq!(core.compositions(), 2);
    assert_eq!(heard.next().await, Notice::DrivesChanged);
    let same = core.companion.companion();
    assert!(Arc::ptr_eq(same, &companion));
    assert!(same.notices().revision() >= revision_before);
    assert_eq!(same.listing(|l| l.threads().count()), 1);
    // The new binding's own dispatcher answers from it.
    let status = core
        .local()
        .call(keeper_companion_api::STATUS, json!({}))
        .await
        .expect("status");
    assert_eq!(status["connected"], true, "{status}");
    assert_eq!(same.environment().as_deref(), Some("env-fake"));

    quit.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), following)
        .await
        .expect("it ends with the core")
        .expect("no panic");
    assert_eq!(companion.environment(), None, "forgotten at the stop");
}

/// With no server composed the companion is not available, the switch on or
/// off, and following it ends at once.
#[tokio::test]
async fn no_server_is_not_available_whatever_the_switch_says() {
    let dir = tempfile::tempdir().unwrap();
    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    let core = Arc::new(
        Core::start(Start {
            build: "test-build".to_owned(),
            reserved_actions: Vec::new(),
            a2ui: None,
            state: Some(slot),
            companion: None,
        })
        .expect("starts"),
    );
    core.no_binding();
    for (value, on) in [("0", false), ("1", true)] {
        store.set(crate::state::COMPANION_ENABLED, value).unwrap();
        let status = core
            .local()
            .call(keeper_companion_api::STATUS, json!({}))
            .await
            .expect("status");
        assert_eq!(status["available"], false);
        assert_eq!(status["enabled"], on);
        assert_eq!(status["reason"], "unavailable");
    }
    let (_quit, watching) = tokio::sync::watch::channel(false);
    tokio::time::timeout(
        Duration::from_secs(5),
        Arc::clone(&core).follow_companion(watching),
    )
    .await
    .expect("nothing to follow");
}

/// `work`'s replica as if it had synced: a person and an agent in its
/// directory, and one drive, `files`, with nothing in it.
fn seed_work(path: &Path) {
    let conn = rusqlite::Connection::open(path).expect("the replica");
    for (id, kind, name) in [("ana", "person", "Ana"), ("scribe", "agent", "Scribe")] {
        conn.execute(
            "INSERT INTO actors(id, kind, display_name, dir, created_at_ms, author_actor, \
             author_client, _syncular_version) VALUES (?1, ?2, ?3, 'work', 1, 'ana', 'dev1', 1)",
            [id, kind, name],
        )
        .expect("an actor");
    }
    conn.execute(
        "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
         author_client, _syncular_version) VALUES ('work', 'work', '1', 'e1', 'd1', \
         '[{\"name\":\"files\",\"root_id\":\"root1\"}]', 'ana', 'dev1', 1)",
        [],
    )
    .expect("the head");
    conn.execute(
        "INSERT INTO files_entries (id, domain, drive_key, parent_id, name, name_fold, kind, \
         media_type, mtime_ms, mode, revision, lifecycle, created_event_id, updated_event_id, \
         updated_seq, author_actor, author_client, _syncular_version) \
         VALUES ('root1', 'work', 'work/files', 'root1', 'files', 'files', 'dir', NULL, 1, \
         'normal', 'r1', 'live', 'e1', 'e1', '1', 'ana', 'dev1', 1)",
        [],
    )
    .expect("the root");
}

/// A drive that is not among them may only be on its way: until this device's
/// domains were read from its disk, and the server named the drive's own. Of
/// another server, of a domain not held, or once it is linked, it is not here.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_drive_is_opening_until_its_domain_is_linked() {
    let server = crate::test_support::TEST_SERVER;
    let id = |server: &str, domain: &str| format!("files:{server}/{domain}/tg");
    let ours = id(server, "tgdrive");
    let drives = HqDrives::default();
    assert!(drives.opening(&ours), "nothing is bound yet");
    assert!(!drives.opening("no drive's name"));
    let over = |hq: DaemonHq| {
        let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(Some(hq), ShellLink::new()));
        *drives.0.write().unwrap() = Some(shell);
    };

    let dir = tempfile::tempdir().unwrap();
    over(DaemonHq::open(dir.path()));
    assert!(drives.opening(&ours), "it has not started");

    // Started, its replica open, and no server that answers.
    let nowhere = Arc::new(keeper_hq_client::routes::HttpRoutes::new());
    let held = crate::test_support::holding_tgdrive_routed(dir.path(), |_| {}, nowhere).await;
    over(DaemonHq::started(Arc::clone(&held), dir.path()));
    assert!(held.domain_link("tgdrive").is_none());
    assert_eq!(drives.drives(), []);
    assert!(drives.opening(&ours));
    assert!(!drives.opening(&id(server, "family")), "not held");
    assert!(!drives.opening(&id("https://other.example", "tgdrive")));

    let dir = tempfile::tempdir().unwrap();
    let linked = crate::test_support::holding_linked(dir.path(), "tgdrive", |_| {}).await;
    over(DaemonHq::started(linked, dir.path()));
    assert!(!drives.opening(&ours), "it was opened");

    // A server that does not know this device any more names it nothing.
    let dir = tempfile::tempdir().unwrap();
    let refuses = crate::test_support::Discovers::open();
    refuses.remove();
    let removed = crate::test_support::holding_tgdrive_routed(dir.path(), |_| {}, refuses).await;
    over(DaemonHq::started(Arc::clone(&removed), dir.path()));
    tokio::time::timeout(Duration::from_secs(10), async {
        while !removed.removed() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the server refused it");
    assert!(!drives.opening(&ours));
}

/// The drives as history and Settings meet them: named by their reference,
/// with everyone in the domain's directory as its readers, people first; and
/// what this device keeps of one answered for the very file asked about, so a
/// session moved to an archive nobody pinned is not kept because the active
/// ones are.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_drives_say_who_reads_them_and_what_is_kept_of_them() {
    let dir = tempfile::tempdir().unwrap();
    let hq = crate::test_support::holding_linked(dir.path(), "work", seed_work).await;
    let drives = HqDrives::default();
    let active = "60-sessions/active/2026-12-22-demo/conversations/c.md";
    let archived = "60-sessions/archive/2026/2026-12-22-demo/conversations/c.md";
    let id = format!("files:{}/work/files", crate::test_support::TEST_SERVER);
    assert_eq!(drives.drives(), [], "nothing before a binding");
    assert!(drives.keeps_path(&id, active).is_err(), "nor an answer");
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    *drives.0.write().unwrap() = Some(shell);

    let reader = |id: &str, name: &str, agent| Reader {
        id: id.to_owned(),
        name: name.to_owned(),
        agent,
    };
    let bare = DriveFacts {
        id: id.clone(),
        domain: "work".to_owned(),
        name: "files".to_owned(),
        root: None,
        readers: Some(vec![
            reader("ana", "Ana", false),
            reader("scribe", "Scribe", true),
        ]),
        sessions: None,
    };
    assert_eq!(drives.drives(), [bare]);

    let files = crate::ports::open_files(&hq, "work").expect("opens");
    let mut roles = DriveRoles::default();
    roles.set(SESSIONS, "60-sessions").expect("a zone");
    files.set_roles("files", &roles).expect("roles");
    let pin = |rules: &[&str]| {
        let rules: Vec<String> = rules.iter().map(|&rule| rule.to_owned()).collect();
        files.set_pin_rules("files", &rules).expect("rules");
    };
    let kept = |path| drives.keeps_path(&id, path).expect("answered");
    pin(&["60-sessions/**"]);
    assert!(!kept(active), "a drive with no folder here keeps nothing");
    let folder = dir.path().join("files");
    files.set_folder("files", &folder).expect("the folder");
    let here = drives.drive(&id).expect("by its reference");
    assert_eq!(here.root, Some(folder.canonicalize().unwrap()));
    assert_eq!(here.sessions.as_deref(), Some("60-sessions"));
    assert!(kept(active) && kept(archived), "the whole zone");
    pin(&["60-sessions/active/**"]);
    assert!(kept(active));
    assert!(!kept(archived), "the active sessions alone");
    pin(&[]);
    assert!(!kept(active));

    pin(&["60-sessions/**"]);
    let aside = dir.path().join("aside");
    std::fs::rename(&folder, &aside).expect("unmounted");
    std::fs::create_dir(&folder).expect("its mount point");
    assert!(!kept(active), "what stands there is not the drive's folder");
    std::fs::remove_dir(&folder).expect("mounted again");
    std::fs::rename(&aside, &folder).expect("mounted again");
    assert!(kept(active));
    for (id, path) in [
        ("files", active),
        (id.as_str(), "60-sessions/../elsewhere/c.md"),
        ("files:http://127.0.0.1:9/other/files", active),
    ] {
        assert!(drives.keeps_path(id, path).is_err(), "{id} {path}");
    }
    let elsewhere = "files:https://other.example/work/files";
    assert_eq!(drives.keeps_path(elsewhere, active), Ok(false));
    assert_eq!(drives.drive(elsewhere), None);
}

/// E02-REQ-03: while `DaemonHq` preflight is artificially held pending (10 s
/// gate simulating a slow keyring or replica open), `companion.status`,
/// `companion.threads`, and `companion.window` succeed in < 50 ms through
/// `Headless`, while `companion.keep` still waits for `DaemonHq` binding.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn companion_operations_succeed_while_daemon_hq_preflight_is_stalled() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::{Condvar, Mutex};
    use std::time::Instant;

    use crate::secrets::{SecretError as DaemonSecretError, Secrets as DaemonSecrets};
    use crate::Headless;

    struct StalledSecrets {
        entered: Mutex<bool>,
        entered_cv: Condvar,
        release: Mutex<bool>,
        release_cv: Condvar,
    }

    impl StalledSecrets {
        fn new() -> Self {
            Self {
                entered: Mutex::new(false),
                entered_cv: Condvar::new(),
                release: Mutex::new(false),
                release_cv: Condvar::new(),
            }
        }

        fn wait_entered(&self) {
            let mut entered = self.entered.lock().unwrap();
            let result = self
                .entered_cv
                .wait_timeout_while(entered, Duration::from_secs(5), |yes| !*yes)
                .unwrap();
            entered = result.0;
            assert!(*entered, "DaemonHq preflight did not enter secrets");
        }

        fn release(&self) {
            *self.release.lock().unwrap() = true;
            self.release_cv.notify_all();
        }
    }

    impl DaemonSecrets for StalledSecrets {
        fn get(&self, _: &str) -> Result<Option<String>, DaemonSecretError> {
            Ok(None)
        }

        fn get_prompting(&self, _: &str) -> Result<Option<String>, DaemonSecretError> {
            *self.entered.lock().unwrap() = true;
            self.entered_cv.notify_all();
            let guard = self.release.lock().unwrap();
            let _ =
                self.release_cv
                    .wait_timeout_while(guard, Duration::from_secs(10), |released| !*released);
            Ok(None)
        }

        fn set(&self, _: &str, _: &str) -> Result<(), DaemonSecretError> {
            Ok(())
        }

        fn delete(&self, _: &str) -> Result<(), DaemonSecretError> {
            Ok(())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let lock = Arc::new(DataLock::acquire(dir.path(), "stalled hq test").expect("lock"));
    let store = StateStore::open(&lock).expect("store");
    store
        .set_many(&[
            ("daemon.mode", "daemon".to_owned()),
            ("agents.server_url", "https://hq.example".to_owned()),
            (crate::state::COMPANION_ENABLED, "1".to_owned()),
        ])
        .expect("seeded");
    drop(store);

    let secrets = Arc::new(StalledSecrets::new());
    let hq = DaemonHq::open_with(
        dir.path(),
        Arc::clone(&secrets) as Arc<dyn DaemonSecrets>,
        dir.path().join("account.toml"),
    );
    let server = FakeCompanionServer::new(Script {
        threads: vec![ThreadRecord {
            id: "t-stalled-1".to_owned(),
            project_id: "p1".to_owned(),
            title: "Active chat".to_owned(),
            ..ThreadRecord::default()
        }],
        ..Script::connected()
    });
    let headless = Headless::start_holding_beside(
        lock,
        keeper_wire::Limits::default(),
        hq.clone(),
        Arc::new(server.clone()),
    )
    .expect("keeperd starts");

    // Wait for `DaemonHq` preflight to be actively stalled in `get_prompting`
    // and for the companion follower to load its initial snapshot (proving the
    // follower itself does not block on `DaemonHq`).
    let wait_secrets = Arc::clone(&secrets);
    tokio::task::spawn_blocking(move || wait_secrets.wait_entered())
        .await
        .expect("joined");
    assert!(!hq.is_ready(), "DaemonHq must still be stalled");
    tokio::time::timeout(
        Duration::from_secs(5),
        headless.inner().companion.companion().notices().passes(0),
    )
    .await
    .expect("companion indexed while DaemonHq is stalled");

    let local = headless.local();

    // `companion.status`, `companion.threads`, and `companion.window` must all
    // succeed in < 50 ms while `DaemonHq` preflight is stalled.
    let status_start = Instant::now();
    let status = local
        .call(keeper_companion_api::STATUS, json!({}))
        .await
        .expect("companion.status");
    assert_eq!(status["connected"], true, "{status}");
    assert!(
        status_start.elapsed() < Duration::from_millis(50),
        "companion.status took {:?}",
        status_start.elapsed()
    );

    let threads_start = Instant::now();
    let threads = local
        .call(keeper_companion_api::THREADS, json!({"shelf": "active"}))
        .await
        .expect("companion.threads");
    assert_eq!(threads["rows"][0]["id"], "t-stalled-1", "{threads}");
    assert!(
        threads_start.elapsed() < Duration::from_millis(50),
        "companion.threads took {:?}",
        threads_start.elapsed()
    );

    let window_start = Instant::now();
    let window = local
        .call(
            keeper_companion_api::WINDOW,
            json!({"threadId": "t-stalled-1"}),
        )
        .await
        .expect("companion.window");
    assert!(
        window["url"]
            .as_str()
            .is_some_and(|u| u.ends_with("/thread/t-stalled-1")),
        "{window}"
    );
    assert!(
        window_start.elapsed() < Duration::from_millis(50),
        "companion.window took {:?}",
        window_start.elapsed()
    );

    // `companion.keep` MUST wait for `DaemonHq` binding.
    let keep_task = tokio::spawn({
        let local = local.clone();
        async move {
            local
                .call(
                    keeper_companion_api::KEEP,
                    json!({"scope": "all", "drive": null, "readersSeen": []}),
                )
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        !keep_task.is_finished(),
        "companion.keep must wait while DaemonHq preflight is stalled"
    );
    assert!(!hq.is_ready(), "DaemonHq is still stalled");

    // Releasing `DaemonHq` preflight lets binding settle and unblocks `companion.keep`.
    secrets.release();
    let kept = tokio::time::timeout(Duration::from_secs(5), keep_task)
        .await
        .expect("companion.keep unblocked after binding")
        .expect("no panic")
        .expect("companion.keep succeeded");
    assert_eq!(kept["connected"], true, "{kept}");

    drop(headless.stop().await);
}

// ── Story 3.3: HqDrives read-only neighbours & CV/AD-2 regression ──────────

#[allow(clippy::too_many_arguments)]
fn seed_file_entry(
    conn: &rusqlite::Connection,
    domain: &str,
    drive: &str,
    id: &str,
    parent_id: &str,
    name: &str,
    kind: &str,
    lifecycle: &str,
) {
    let drive_key = keeper_files_api::ids::drive_key(domain, drive);
    let fold = keeper_paths::names::name_fold(name);
    let (content_id, size) = if kind == "file" {
        (
            Some("sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"),
            Some(16_i64),
        )
    } else {
        (None, None)
    };
    conn.execute(
        "INSERT INTO files_entries (id, domain, drive_key, parent_id, name, name_fold, kind, \
         content_id, size, media_type, mtime_ms, mode, revision, lifecycle, created_event_id, \
         updated_event_id, updated_seq, author_actor, author_client, _syncular_version) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, 1, 'normal', 'r1', ?10, 'e1', 'e1', \
         '1', 'ana', 'dev1', 1)",
        rusqlite::params![
            id, domain, drive_key, parent_id, name, fold, kind, content_id, size, lifecycle
        ],
    )
    .expect("seed file entry");
}

#[allow(clippy::too_many_arguments)]
fn seed_kg_node(
    conn: &rusqlite::Connection,
    domain: &str,
    id: &str,
    kind: &str,
    title: &str,
    properties: &str,
    lifecycle: &str,
    merged_into_id: Option<&str>,
) {
    conn.execute(
        "INSERT INTO kg_nodes (id, graph, kind, title, description, description_source_id, \
         properties, lifecycle, merged_into_id, revision, lifecycle_revision, created_event_id, \
         updated_event_id, author_actor, author_client, _syncular_version) \
         VALUES (?1, ?2, ?3, ?4, NULL, NULL, ?5, ?6, ?7, '1', '1', 'e1', 'e1', 'ana', 'dev1', 1)",
        rusqlite::params![
            id,
            domain,
            kind,
            title,
            properties,
            lifecycle,
            merged_into_id
        ],
    )
    .expect("seed kg_node");
}

fn seed_kg_file_ref(
    conn: &rusqlite::Connection,
    domain: &str,
    entry_id: &str,
    node_id: &str,
    node_kind: &str,
) {
    conn.execute(
        "INSERT INTO kg_file_refs (entry_id, graph, node_id, node_kind, _syncular_version) \
         VALUES (?1, ?2, ?3, ?4, 1)",
        rusqlite::params![entry_id, domain, node_id, node_kind],
    )
    .expect("seed kg_file_ref");
}

/// Seed `work` with two non-reserved drives (`files`, `second`), the reserved
/// logs drive (`.keeper-logs`), mixed-case entries, labelled entries, deleted
/// entries, unbound files, multi-entry ambiguous `kg_file_refs`, active/merged/
/// archived/collection nodes, Markdown notes and a person note.
fn seed_work_neighbours(path: &Path) {
    seed_work(path);
    let conn = rusqlite::Connection::open(path).expect("the replica");
    let drives_json = serde_json::json!([
        {"name": "files", "root_id": "root1"},
        {"name": "second", "root_id": "root2"},
        {"name": keeper_files_api::RESERVED_DRIVE, "root_id": "root_logs"},
    ])
    .to_string();
    conn.execute(
        "UPDATE files_head SET drives = ?1 WHERE id = 'work'",
        [&drives_json],
    )
    .expect("update drives");

    // Additional drive roots (`root1` already seeded by `seed_work`).
    seed_file_entry(
        &conn, "work", "second", "root2", "root2", "second", "dir", "live",
    );
    seed_file_entry(
        &conn,
        "work",
        keeper_files_api::RESERVED_DRIVE,
        "root_logs",
        "root_logs",
        keeper_files_api::RESERVED_DRIVE,
        "dir",
        "live",
    );

    // `files` drive tree:
    // - Repo/CaseFile.rs (exact match + folded-case collision check)
    // - Repo/blank-title.rs (node with blank title -> falls back to filename)
    // - Repo/unbound.rs (no kg_file_refs)
    // - Repo/ambig-a.rs & Repo/ambig-b.rs (both point to node n-ambig)
    // - Repo/archived.rs (archived node)
    // - Repo/merged.rs (merged node with merged_into_id)
    // - Repo/collection.rs (Collection node, not Resource)
    // - Repo/deleted.rs (lifecycle = deleted)
    // - Repo/labelled.rs (files_entry_sources non-empty)
    // - DeletedDir/inside.rs (live file under deleted parent dir)
    // - notes/design.md (live .md note)
    // - notes/UPPER.MD (live uppercase .MD note)
    // - notes/ada.md (person note: okf:type = "Person")
    // - notes/plain.txt (non-markdown file bound to Resource node)
    // - notes/shared.md (also present in `second` drive -> ambiguous path)
    // - notes/deleted-note.md (deleted .md file)
    // - nested/overlap.rs (tested under overlapping mount)
    seed_file_entry(
        &conn, "work", "files", "dir_repo", "root1", "Repo", "dir", "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_case",
        "dir_repo",
        "CaseFile.rs",
        "file",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_blank",
        "dir_repo",
        "blank-title.rs",
        "file",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_unbound",
        "dir_repo",
        "unbound.rs",
        "file",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_ambig_a",
        "dir_repo",
        "ambig-a.rs",
        "file",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_ambig_b",
        "dir_repo",
        "ambig-b.rs",
        "file",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_archived",
        "dir_repo",
        "archived.rs",
        "file",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_merged",
        "dir_repo",
        "merged.rs",
        "file",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_coll",
        "dir_repo",
        "collection.rs",
        "file",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_deleted",
        "dir_repo",
        "deleted.rs",
        "file",
        "deleted",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_labelled",
        "dir_repo",
        "labelled.rs",
        "file",
        "live",
    );

    seed_file_entry(
        &conn,
        "work",
        "files",
        "dir_del",
        "root1",
        "DeletedDir",
        "dir",
        "deleted",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_under_del",
        "dir_del",
        "inside.rs",
        "file",
        "live",
    );

    seed_file_entry(
        &conn,
        "work",
        "files",
        "dir_notes",
        "root1",
        "notes",
        "dir",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_note",
        "dir_notes",
        "design.md",
        "file",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_upper_md",
        "dir_notes",
        "UPPER.MD",
        "file",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_person",
        "dir_notes",
        "ada.md",
        "file",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_txt",
        "dir_notes",
        "plain.txt",
        "file",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_shared_1",
        "dir_notes",
        "shared.md",
        "file",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_del_note",
        "dir_notes",
        "deleted-note.md",
        "file",
        "deleted",
    );

    seed_file_entry(
        &conn,
        "work",
        "files",
        "dir_nested",
        "root1",
        "nested",
        "dir",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "files",
        "e_overlap_1",
        "dir_nested",
        "overlap.rs",
        "file",
        "live",
    );

    // `second` drive tree:
    seed_file_entry(
        &conn,
        "work",
        "second",
        "dir_notes_2",
        "root2",
        "notes",
        "dir",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "second",
        "e_shared_2",
        "dir_notes_2",
        "shared.md",
        "file",
        "live",
    );
    seed_file_entry(
        &conn,
        "work",
        "second",
        "e_overlap_2",
        "root2",
        "overlap.rs",
        "file",
        "live",
    );

    // Reserved `.keeper-logs` drive tree:
    seed_file_entry(
        &conn,
        "work",
        keeper_files_api::RESERVED_DRIVE,
        "e_log_file",
        "root_logs",
        "agent.md",
        "file",
        "live",
    );

    // Labelled entry:
    conn.execute(
        "INSERT INTO files_entry_sources (id, domain, revision, sources, author_actor, \
         author_client, _syncular_version) VALUES ('e_labelled', 'work', 'r1', '[\"secret-src\"]', \
         'ana', 'dev1', 1)",
        [],
    )
    .expect("seed labelled entry");

    // Graph nodes & bindings:
    seed_kg_node(
        &conn,
        "work",
        "n_case",
        "Resource",
        "  Case File Title  ",
        "{}",
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_case", "n_case", "Resource");

    seed_kg_node(
        &conn, "work", "n_blank", "Resource", "   ", "{}", "active", None,
    );
    seed_kg_file_ref(&conn, "work", "e_blank", "n_blank", "Resource");

    seed_kg_node(
        &conn,
        "work",
        "n_ambig",
        "Resource",
        "Ambiguous",
        "{}",
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_ambig_a", "n_ambig", "Resource");
    seed_kg_file_ref(&conn, "work", "e_ambig_b", "n_ambig", "Resource");

    seed_kg_node(
        &conn,
        "work",
        "n_archived",
        "Resource",
        "Archived",
        "{}",
        "archived",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_archived", "n_archived", "Resource");

    seed_kg_node(
        &conn,
        "work",
        "n_merged",
        "Resource",
        "Merged",
        "{}",
        "active",
        Some("n_case"),
    );
    seed_kg_file_ref(&conn, "work", "e_merged", "n_merged", "Resource");

    seed_kg_node(
        &conn,
        "work",
        "n_coll",
        "Collection",
        "Not Resource",
        "{}",
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_coll", "n_coll", "Collection");

    seed_kg_node(
        &conn,
        "work",
        "n_deleted",
        "Resource",
        "Deleted File",
        "{}",
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_deleted", "n_deleted", "Resource");

    seed_kg_node(
        &conn,
        "work",
        "n_labelled",
        "Resource",
        "Labelled",
        "{}",
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_labelled", "n_labelled", "Resource");

    seed_kg_node(
        &conn,
        "work",
        "n_under_del",
        "Resource",
        "Under Deleted Dir",
        "{}",
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_under_del", "n_under_del", "Resource");

    seed_kg_node(
        &conn,
        "work",
        "n_note",
        "Resource",
        "Design Spec",
        r#"{"okf:type":"note"}"#,
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_note", "n_note", "Resource");

    seed_kg_node(
        &conn,
        "work",
        "n_upper_md",
        "Resource",
        "Upper Markdown",
        "{}",
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_upper_md", "n_upper_md", "Resource");

    seed_kg_node(
        &conn,
        "work",
        "n_person",
        "Resource",
        "Ada Lovelace",
        r#"{"okf:type":"Person"}"#,
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_person", "n_person", "Resource");

    seed_kg_node(
        &conn,
        "work",
        "n_txt",
        "Resource",
        "Plain Text",
        "{}",
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_txt", "n_txt", "Resource");

    seed_kg_node(
        &conn,
        "work",
        "n_shared_1",
        "Resource",
        "Shared One",
        "{}",
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_shared_1", "n_shared_1", "Resource");
    seed_kg_node(
        &conn,
        "work",
        "n_shared_2",
        "Resource",
        "Shared Two",
        "{}",
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_shared_2", "n_shared_2", "Resource");

    seed_kg_node(
        &conn,
        "work",
        "n_del_note",
        "Resource",
        "Deleted Note",
        "{}",
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_del_note", "n_del_note", "Resource");

    seed_kg_node(
        &conn,
        "work",
        "n_overlap_1",
        "Resource",
        "Overlap One",
        "{}",
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_overlap_1", "n_overlap_1", "Resource");
    seed_kg_node(
        &conn,
        "work",
        "n_overlap_2",
        "Resource",
        "Overlap Two",
        "{}",
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_overlap_2", "n_overlap_2", "Resource");

    seed_kg_node(
        &conn,
        "work",
        "n_log_file",
        "Resource",
        "Reserved Log",
        "{}",
        "active",
        None,
    );
    seed_kg_file_ref(&conn, "work", "e_log_file", "n_log_file", "Resource");
}

#[test]
fn neighbours_person_classification_handles_json_string_and_object() {
    assert_eq!(
        note_kind(Some(&json!({"okf:type": "person"}))),
        ResolvedNeighbourKind::Person
    );
    assert_eq!(
        note_kind(Some(&json!({"okf:type": "Person"}))),
        ResolvedNeighbourKind::Person
    );
    assert_eq!(
        note_kind(Some(&json!({"okf:type": "PERSON"}))),
        ResolvedNeighbourKind::Person
    );
    assert_eq!(
        note_kind(Some(&Value::String(r#"{"okf:type":"PeRsOn"}"#.to_owned()))),
        ResolvedNeighbourKind::Person
    );
    assert_eq!(
        note_kind(Some(&Value::String(r#"{"okf:type":"person"}"#.to_owned()))),
        ResolvedNeighbourKind::Person
    );
    assert_eq!(
        note_kind(Some(&json!({"okf:type": "note"}))),
        ResolvedNeighbourKind::Note
    );
    assert_eq!(
        note_kind(Some(&json!({"okf:type": 42}))),
        ResolvedNeighbourKind::Note
    );
    assert_eq!(
        note_kind(Some(&Value::String("{broken".to_owned()))),
        ResolvedNeighbourKind::Note
    );
    assert_eq!(note_kind(Some(&Value::Null)), ResolvedNeighbourKind::Note);
    assert_eq!(note_kind(None), ResolvedNeighbourKind::Note);

    // Base and relative path lexical validation: no disk I/O.
    assert!(clean_base_path("").is_none());
    assert!(clean_base_path("relative/dir").is_none());
    assert!(clean_base_path("/tmp/a/../b").is_none());
    assert!(clean_base_path("/tmp/a/./b").is_none());
    assert!(clean_base_path("/tmp/a//b").is_none());
    assert!(clean_base_path("/tmp/a\\b").is_none());
    assert!(clean_base_path("/tmp/a\0b").is_none());
    assert!(clean_base_path("/tmp/a\u{FFFD}b").is_none());
    assert!(clean_base_path("/tmp/valid/base").is_some());

    assert_eq!(
        join_drive_relative(Path::new("sub"), "src/main.rs").as_deref(),
        Some("sub/src/main.rs")
    );
    assert_eq!(
        join_drive_relative(Path::new(""), "src/main.rs").as_deref(),
        Some("src/main.rs")
    );
    for bad in [
        "",
        "/etc/passwd",
        "../secret.rs",
        "./main.rs",
        "src//main.rs",
        "src/main.rs/",
        "src\\main.rs",
        "src/ma\nin.rs",
        "src/%2e%2e/main.rs",
        "src/%%2e%2e/main.rs",
        "src/%2Fmain.rs",
        "src/%5Cmain.rs",
        "src/a\u{FFFD}b.rs",
    ] {
        assert_eq!(join_drive_relative(Path::new("sub"), bad), None, "{bad:?}");
    }
}

/// Story 3.3: `HqDrives::resolve_neighbours` and `HqDrives::neighbours_stamp`
/// over real SQLite replicas: exact file match, folded-case rejection,
/// overlapping mounts, removed mount, unbound/deleted/labelled/ambiguous
/// entries, reserved drive exclusion, notes & people by node and unique path,
/// and stamp invalidation on mount or replica changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn neighbours_resolve_exact_files_notes_people_and_reject_hostile_or_ambiguous_cases() {
    let dir = tempfile::tempdir().unwrap();
    let drives = HqDrives::default();

    // Unbound: returns `"unbound"` stamp and `partial: true` with positional `None`s.
    assert_eq!(drives.neighbours_stamp(), "unbound");
    let unbound = drives.resolve_neighbours(&NeighbourDriveQuery {
        files: vec![NeighbourFileRequest {
            base: "/tmp/anything".to_owned(),
            relative_path: "a.rs".to_owned(),
        }],
        notes: vec![NeighbourNoteRequest {
            domain: "work".to_owned(),
            target: NeighbourNoteTarget::Node {
                node_id: "n_note".to_owned(),
            },
        }],
    });
    assert!(unbound.partial);
    assert_eq!(unbound.files, [None]);
    assert_eq!(unbound.notes, [None]);

    let hq = crate::test_support::holding_linked(dir.path(), "work", seed_work_neighbours).await;
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    *drives.0.write().unwrap() = Some(shell);

    let stamp_unmounted = drives.neighbours_stamp();
    assert_ne!(stamp_unmounted, "unbound");

    let files = crate::ports::open_files(&hq, "work").expect("opens");
    let mount_files = dir.path().join("mount-files");
    let mount_second = dir.path().join("mount-second");
    let mount_logs = dir.path().join("mount-logs");
    files
        .set_folder("files", &mount_files)
        .expect("mount files");
    files
        .set_folder("second", &mount_second)
        .expect("mount second");
    files
        .set_folder(keeper_files_api::RESERVED_DRIVE, &mount_logs)
        .expect("mount logs");

    let files_root = mount_files.canonicalize().unwrap();
    let logs_root = mount_logs.canonicalize().unwrap();
    let files_root_str = files_root.to_str().unwrap().to_owned();
    let repo_base_str = files_root.join("Repo").to_str().unwrap().to_owned();
    let prefix_spoof_base = format!("{files_root_str}2/Repo");
    let logs_root_str = logs_root.to_str().unwrap().to_owned();

    let stamp_mounted = drives.neighbours_stamp();
    assert_ne!(stamp_mounted, stamp_unmounted, "mounting changes stamp");

    let file_req = |base: &str, rel: &str| NeighbourFileRequest {
        base: base.to_owned(),
        relative_path: rel.to_owned(),
    };
    let note_node = |domain: &str, id: &str| NeighbourNoteRequest {
        domain: domain.to_owned(),
        target: NeighbourNoteTarget::Node {
            node_id: id.to_owned(),
        },
    };
    let note_path = |domain: &str, path: &str| NeighbourNoteRequest {
        domain: domain.to_owned(),
        target: NeighbourNoteTarget::Path {
            path: path.to_owned(),
        },
    };

    let reply = drives.resolve_neighbours(&NeighbourDriveQuery {
        files: vec![
            // 0: exact file match (custom trimmed title)
            file_req(&repo_base_str, "CaseFile.rs"),
            // 1: exact file match with blank node title -> fallback to entry name
            file_req(&repo_base_str, "blank-title.rs"),
            // 2: folded-case filename mismatch -> rejected
            file_req(&repo_base_str, "casefile.rs"),
            // 3: folded-case directory mismatch -> rejected
            file_req(&files_root_str, "repo/CaseFile.rs"),
            // 4: string-prefix spoof (not whole component) -> rejected
            file_req(&prefix_spoof_base, "CaseFile.rs"),
            // 5: hostile traversal -> rejected
            file_req(&repo_base_str, "../notes/design.md"),
            // 6: unbound file -> rejected
            file_req(&repo_base_str, "unbound.rs"),
            // 7: multi-entry ambiguous kg_file_refs -> rejected
            file_req(&repo_base_str, "ambig-a.rs"),
            // 8: archived node -> rejected
            file_req(&repo_base_str, "archived.rs"),
            // 9: merged node -> rejected
            file_req(&repo_base_str, "merged.rs"),
            // 10: Collection node -> rejected
            file_req(&repo_base_str, "collection.rs"),
            // 11: deleted file -> rejected
            file_req(&repo_base_str, "deleted.rs"),
            // 12: labelled entry -> excluded
            file_req(&repo_base_str, "labelled.rs"),
            // 13: live file under deleted folder -> rejected
            file_req(&files_root_str, "DeletedDir/inside.rs"),
            // 14: reserved `.keeper-logs` drive -> excluded
            file_req(&logs_root_str, "agent.md"),
        ],
        notes: vec![
            // 0: live `.md` note by node ID
            note_node("work", "n_note"),
            // 1: live uppercase `.MD` note by node ID
            note_node("work", "n_upper_md"),
            // 2: person note by node ID (`okf:type = "Person"`)
            note_node("work", "n_person"),
            // 3: person note by unique drive-relative path
            note_path("work", "notes/ada.md"),
            // 4: live `.md` note by unique path
            note_path("work", "notes/design.md"),
            // 5: folded-case path collision -> rejected
            note_path("work", "notes/Design.md"),
            // 6: ambiguous path present in both `files` and `second` drives -> rejected
            note_path("work", "notes/shared.md"),
            // 7: non-markdown file by node ID -> rejected
            note_node("work", "n_txt"),
            // 8: non-markdown file by path -> rejected
            note_path("work", "notes/plain.txt"),
            // 9: reserved drive note by node ID -> excluded
            note_node("work", "n_log_file"),
            // 10: reserved drive note by path -> excluded
            note_path("work", "agent.md"),
            // 11: deleted `.md` note by node ID -> rejected
            note_node("work", "n_del_note"),
            // 12: ambiguous multi-entry binding by node ID -> rejected
            note_node("work", "n_ambig"),
            // 13: foreign/unheld domain -> rejected
            note_node("other", "n_note"),
        ],
    });

    assert!(!reply.partial, "all readable drives should not be partial");
    let server = crate::test_support::TEST_SERVER.to_owned();
    assert_eq!(
        reply.files[0],
        Some(ResolvedNeighbourNode {
            server: server.clone(),
            domain: "work".to_owned(),
            node_id: "n_case".to_owned(),
            title: "Case File Title".to_owned(),
            kind: ResolvedNeighbourKind::Changed,
        })
    );
    assert_eq!(
        reply.files[1],
        Some(ResolvedNeighbourNode {
            server: server.clone(),
            domain: "work".to_owned(),
            node_id: "n_blank".to_owned(),
            title: "blank-title.rs".to_owned(),
            kind: ResolvedNeighbourKind::Changed,
        })
    );
    for (idx, item) in reply.files.iter().enumerate().skip(2) {
        assert_eq!(item, &None, "file case {idx} must be rejected");
    }

    assert_eq!(
        reply.notes[0],
        Some(ResolvedNeighbourNode {
            server: server.clone(),
            domain: "work".to_owned(),
            node_id: "n_note".to_owned(),
            title: "Design Spec".to_owned(),
            kind: ResolvedNeighbourKind::Note,
        })
    );
    assert_eq!(
        reply.notes[1],
        Some(ResolvedNeighbourNode {
            server: server.clone(),
            domain: "work".to_owned(),
            node_id: "n_upper_md".to_owned(),
            title: "Upper Markdown".to_owned(),
            kind: ResolvedNeighbourKind::Note,
        })
    );
    assert_eq!(
        reply.notes[2],
        Some(ResolvedNeighbourNode {
            server: server.clone(),
            domain: "work".to_owned(),
            node_id: "n_person".to_owned(),
            title: "Ada Lovelace".to_owned(),
            kind: ResolvedNeighbourKind::Person,
        })
    );
    assert_eq!(reply.notes[3], reply.notes[2]);
    assert_eq!(reply.notes[4], reply.notes[0]);
    for (idx, item) in reply.notes.iter().enumerate().skip(5) {
        assert_eq!(item, &None, "note case {idx} must be rejected");
    }

    // Removed mount (`folder_is_here == false`): file resolution rejected and stamp changes.
    let aside = dir.path().join("mount-files-aside");
    std::fs::rename(&mount_files, &aside).expect("unmount");
    std::fs::create_dir(&mount_files).expect("empty mount point");
    let stamp_removed = drives.neighbours_stamp();
    assert_ne!(stamp_removed, stamp_mounted, "unmounting changes stamp");
    let unmounted_reply = drives.resolve_neighbours(&NeighbourDriveQuery {
        files: vec![file_req(&repo_base_str, "CaseFile.rs")],
        notes: Vec::new(),
    });
    assert!(!unmounted_reply.partial);
    assert_eq!(unmounted_reply.files, [None]);

    // Restore mount: resolves again and stamp returns.
    std::fs::remove_dir(&mount_files).expect("remove placeholder");
    std::fs::rename(&aside, &mount_files).expect("remount");
    assert_eq!(drives.neighbours_stamp(), stamp_mounted);
    let restored_reply = drives.resolve_neighbours(&NeighbourDriveQuery {
        files: vec![file_req(&repo_base_str, "CaseFile.rs")],
        notes: Vec::new(),
    });
    assert!(restored_reply.files[0].is_some());

    // Overlapping mounts: mount `second` inside `files`'s root at `<files_root>/nested`.
    let nested_mount = mount_files.join("nested");
    files
        .set_folder("second", &nested_mount)
        .expect("overlapping mount");
    let stamp_overlap = drives.neighbours_stamp();
    assert_ne!(
        stamp_overlap, stamp_mounted,
        "moving mount root changes stamp"
    );
    let nested_base_str = nested_mount
        .canonicalize()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let overlap_reply = drives.resolve_neighbours(&NeighbourDriveQuery {
        files: vec![
            // Matches BOTH `files` (suffix `nested`) and `second` (suffix ``) -> rejected!
            file_req(&nested_base_str, "overlap.rs"),
            // Still uniquely inside `files` alone -> resolves!
            file_req(&repo_base_str, "CaseFile.rs"),
        ],
        notes: Vec::new(),
    });
    assert_eq!(
        overlap_reply.files[0], None,
        "overlapping mount must be rejected"
    );
    assert!(overlap_reply.files[1].is_some());

    // Replica row mutation bumps `ReplicaState.rows` -> changes `neighbours_stamp`.
    let source = &hq.sources()[0];
    let rows_before = source.replica.state().rows;
    let stamp_before_row = drives.neighbours_stamp();
    let mut row = serde_json::Map::new();
    row.insert("id".to_owned(), json!("n_stamp_bump"));
    row.insert("graph".to_owned(), json!("work"));
    row.insert("kind".to_owned(), json!("Resource"));
    row.insert("title".to_owned(), json!("Bump"));
    row.insert("description".to_owned(), Value::Null);
    row.insert("description_source_id".to_owned(), Value::Null);
    row.insert("properties".to_owned(), json!("{}"));
    row.insert("lifecycle".to_owned(), json!("active"));
    row.insert("merged_into_id".to_owned(), Value::Null);
    row.insert("revision".to_owned(), json!("1"));
    row.insert("lifecycle_revision".to_owned(), json!("1"));
    row.insert("created_event_id".to_owned(), json!("e_bump"));
    row.insert("updated_event_id".to_owned(), json!("e_bump"));
    row.insert("author_actor".to_owned(), json!("ana"));
    row.insert("author_client".to_owned(), json!("dev1"));
    source
        .replica
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "kg_nodes".to_owned(),
            values: row,
            base_version: None,
        }])
        .expect("mutate");
    tokio::time::timeout(Duration::from_secs(2), async {
        while source.replica.state().rows == rows_before {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("replica rows counter advanced");
    assert_ne!(
        drives.neighbours_stamp(),
        stamp_before_row,
        "replica row change invalidates neighbours_stamp"
    );
}

/// A domain whose replica lacks `kg_nodes`/`kg_file_refs` tables answers `None`
/// cleanly without crashing or setting `partial`; a closed replica (non-table
/// replica error) answers `None` and marks `partial: true`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn neighbours_missing_graph_tables_do_not_crash_or_mark_partial() {
    let dir = tempfile::tempdir().unwrap();
    let replica_path = std::sync::Arc::new(std::sync::Mutex::new(std::path::PathBuf::new()));
    let capture_path = std::sync::Arc::clone(&replica_path);
    let hq = crate::test_support::holding_linked(dir.path(), "work", move |path| {
        *capture_path.lock().unwrap() = path.to_path_buf();
        seed_work(path);
        let conn = rusqlite::Connection::open(path).expect("the replica");
        seed_file_entry(
            &conn, "work", "files", "e_only", "root1", "plain.md", "file", "live",
        );
    })
    .await;
    let db_path = replica_path.lock().unwrap().clone();
    {
        let conn = rusqlite::Connection::open(&db_path).expect("open replica to drop graph tables");
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF; \
             DROP TABLE kg_file_refs; \
             DROP TABLE kg_nodes;",
        )
        .expect("drop graph tables");
    }
    let files = crate::ports::open_files(&hq, "work").expect("opens");
    let mount = dir.path().join("mount-no-graph");
    files.set_folder("files", &mount).expect("mount");
    let root_str = mount.canonicalize().unwrap().to_str().unwrap().to_owned();

    let drives = HqDrives::default();
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    *drives.0.write().unwrap() = Some(shell);

    let reply = drives.resolve_neighbours(&NeighbourDriveQuery {
        files: vec![NeighbourFileRequest {
            base: root_str.clone(),
            relative_path: "plain.md".to_owned(),
        }],
        notes: vec![
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n1".to_owned(),
                },
            },
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Path {
                    path: "plain.md".to_owned(),
                },
            },
        ],
    });
    assert!(
        !reply.partial,
        "missing graph tables should not mark partial"
    );
    assert_eq!(reply.files, [None]);
    assert_eq!(reply.notes, [None, None]);

    // A real non-"no such table" replica query failure (e.g. corrupt schema on kg_file_refs)
    // must mark `partial: true` without crashing.
    let replica_db = rusqlite::Connection::open(&db_path).expect("open replica sqlite");
    replica_db
        .execute("CREATE TABLE kg_file_refs (wrong_col TEXT)", [])
        .expect("install broken kg_file_refs table");
    drop(replica_db);

    let broken = drives.resolve_neighbours(&NeighbourDriveQuery {
        files: vec![NeighbourFileRequest {
            base: root_str,
            relative_path: "plain.md".to_owned(),
        }],
        notes: Vec::new(),
    });
    assert!(broken.partial, "replica failure must mark partial");
    assert_eq!(broken.files, [None]);
}

/// Discover every synced domain table plus `_syncular_outbox` dynamically from
/// `sqlite_master` so newly added synced tables are always audited.
fn cv_ad2_watched_tables(conn: &rusqlite::Connection) -> Vec<String> {
    conn.prepare(
        "SELECT name FROM sqlite_master \
         WHERE type = 'table' \
           AND name NOT LIKE 'sqlite_%' \
           AND name != '_cv_ad2_audit' \
           AND (name NOT LIKE '_syncular_%' OR name = '_syncular_outbox') \
         ORDER BY name",
    )
    .expect("list watched tables")
    .query_map([], |row| row.get::<_, String>(0))
    .expect("query watched tables")
    .map(|row| row.expect("table name"))
    .collect()
}

/// Deterministic, byte-faithful snapshot of every row and column across `tables`.
fn cv_ad2_snapshot_tables(
    conn: &rusqlite::Connection,
    tables: &[String],
) -> Vec<(String, Vec<Vec<String>>)> {
    use std::fmt::Write as _;

    let mut out = Vec::with_capacity(tables.len());
    for table in tables {
        let quoted = table.replace('"', "\"\"");
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM \"{quoted}\""))
            .unwrap_or_else(|err| panic!("prepare snapshot of {table}: {err}"));
        let cols = stmt.column_count();
        let mut rows: Vec<Vec<String>> = stmt
            .query_map([], |row| {
                let mut cells = Vec::with_capacity(cols);
                for idx in 0..cols {
                    let cell = match row.get_ref(idx)? {
                        rusqlite::types::ValueRef::Null => "N".to_owned(),
                        rusqlite::types::ValueRef::Integer(i) => format!("I:{i}"),
                        rusqlite::types::ValueRef::Real(f) => format!("R:{:016x}", f.to_bits()),
                        rusqlite::types::ValueRef::Text(bytes) => {
                            format!("T:{}", String::from_utf8_lossy(bytes))
                        }
                        rusqlite::types::ValueRef::Blob(bytes) => {
                            let mut hex = String::from("B:");
                            for b in bytes {
                                let _ = write!(hex, "{b:02x}");
                            }
                            hex
                        }
                    };
                    cells.push(cell);
                }
                Ok(cells)
            })
            .expect("query snapshot rows")
            .map(|row| row.expect("snapshot row"))
            .collect();
        rows.sort();
        out.push((table.clone(), rows));
    }
    out
}

/// Install `AFTER INSERT`, `AFTER UPDATE`, `AFTER DELETE` triggers on every
/// watched table in the SQLite replica file so any mutation — even
/// write-then-delete from any writer connection — is recorded in `_cv_ad2_audit`.
fn cv_ad2_install_triggers(conn: &rusqlite::Connection, tables: &[String]) {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS _cv_ad2_audit ( \
             id INTEGER PRIMARY KEY AUTOINCREMENT, \
             tbl TEXT NOT NULL, \
             op TEXT NOT NULL \
         );",
    )
    .expect("create audit table");
    for table in tables {
        let quoted = table.replace('"', "\"\"");
        let escaped = table.replace('\'', "''");
        for (suffix, op) in [("ins", "INSERT"), ("upd", "UPDATE"), ("del", "DELETE")] {
            let trig = format!("_cv_ad2_{table}_{suffix}").replace('"', "\"\"");
            conn.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS \"{trig}\" AFTER {op} ON \"{quoted}\" \
                 BEGIN INSERT INTO _cv_ad2_audit(tbl, op) VALUES ('{escaped}', '{op}'); END;"
            ))
            .unwrap_or_else(|err| panic!("install trigger {trig}: {err}"));
        }
    }
}

fn cv_ad2_audit_rows(conn: &rusqlite::Connection) -> Vec<(String, String)> {
    conn.prepare("SELECT tbl, op FROM _cv_ad2_audit ORDER BY id")
        .expect("prepare audit read")
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .expect("query audit")
        .map(|row| row.expect("audit row"))
        .collect()
}

/// Deterministic tree listing (relative paths, file vs dir, and file bytes) of a
/// folder on disk.
fn snapshot_dir_tree(root: &Path) -> Vec<(String, bool, Vec<u8>)> {
    let mut entries = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for item in std::fs::read_dir(&dir).expect("read dir") {
            let path = item.expect("dir entry").path();
            let rel = path
                .strip_prefix(root)
                .expect("under root")
                .to_string_lossy()
                .replace('\\', "/");
            let meta = std::fs::symlink_metadata(&path).expect("metadata");
            if meta.is_dir() {
                entries.push((rel, true, Vec::new()));
                stack.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap_or_default();
                entries.push((rel, false, bytes));
            }
        }
    }
    entries.sort();
    entries
}

async fn wait_until_live_indexed(companion: &Companion, thread_id: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ready = companion.environment().is_some()
                && companion.listing(|l| {
                    l.live()
                        && l.as_of_ms().is_some()
                        && !l.environment().is_empty()
                        && l.thread(thread_id).is_some()
                });
            if ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("companion live and indexed thread");
}

/// Story 3.3 · CV/AD-2 SQLite Trigger Regression Proof:
/// With NO save consent, driving the real dispatcher through `companion.neighbours`
/// (with nonempty changed file, note, person AND PR results), refresh after update,
/// settle, disconnect, reconnect, and switch off/on reopen causes ZERO mutations to
/// any synced table or `_syncular_outbox`, leaks ZERO unsaved canaries, leaves
/// `companion_written` empty, and leaves the drive tree on disk untouched.
/// A positive control pushing a known `kg_nodes` row through the live replica
/// proves the SQLite trigger detector fires (including across write-then-delete).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cv_ad2_neighbours_leaves_synced_tables_outbox_history_and_drive_untouched() {
    use keeper_ports::companion::{
        Change, NeighbourCheckpointFile, NeighbourFacts, NeighbourNoteToken, NeighbourPull,
    };
    use keeper_runtime::Runtime;
    use keeper_testkit::companion::{FakeClock, ENVIRONMENT as FAKE_ENV};

    const UNSAVED_TITLE_CANARY: &str = "CVAD2 unsaved title canary 9f3a";
    const UNSAVED_THREAD_CANARY: &str = "cvad2-unsaved-thread-canary-7c1d";
    const UNSAVED_PR_REPO_CANARY: &str = "canaryorg/cvad2-unsaved-pr-repo";
    const UNSAVED_PR_NUMBER: u64 = 4242;

    let dir = tempfile::tempdir().unwrap();
    let hq = crate::test_support::holding_linked(dir.path(), "work", |path| {
        seed_work(path);
        let conn = rusqlite::Connection::open(path).expect("the replica");
        seed_file_entry(
            &conn, "work", "files", "dir_repo", "root1", "repo", "dir", "live",
        );
        seed_file_entry(
            &conn, "work", "files", "dir_src", "dir_repo", "src", "dir", "live",
        );
        seed_file_entry(
            &conn,
            "work",
            "files",
            "f_changed",
            "dir_src",
            "engine.rs",
            "file",
            "live",
        );
        seed_file_entry(
            &conn,
            "work",
            "files",
            "dir_notes",
            "root1",
            "notes",
            "dir",
            "live",
        );
        seed_file_entry(
            &conn,
            "work",
            "files",
            "f_note",
            "dir_notes",
            "architecture.md",
            "file",
            "live",
        );
        seed_file_entry(
            &conn,
            "work",
            "files",
            "f_person",
            "dir_notes",
            "ada.md",
            "file",
            "live",
        );

        seed_kg_node(
            &conn,
            "work",
            "n-changed",
            "Resource",
            "Engine Core",
            "{}",
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", "f_changed", "n-changed", "Resource");
        seed_kg_node(
            &conn,
            "work",
            "n-note",
            "Resource",
            "Architecture Spec",
            r#"{"okf:type":"note"}"#,
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", "f_note", "n-note", "Resource");
        seed_kg_node(
            &conn,
            "work",
            "n-person",
            "Resource",
            "Ada Lovelace",
            r#"{"okf:type":"Person"}"#,
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", "f_person", "n-person", "Resource");
    })
    .await;

    let files = crate::ports::open_files(&hq, "work").expect("opens");
    let drive_folder = dir.path().join("work-files");
    files
        .set_folder("files", &drive_folder)
        .expect("mounts drive");
    let canonical_drive = drive_folder.canonicalize().unwrap();
    let workspace_root_str = canonical_drive.join("repo").to_str().unwrap().to_owned();

    // Real `wire/state.db` with companion enabled and ZERO consent.
    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let mut row = ThreadRecord {
        id: UNSAVED_THREAD_CANARY.to_owned(),
        project_id: "p1".to_owned(),
        title: UNSAVED_TITLE_CANARY.to_owned(),
        created_at_ms: 1_766_400_000_000,
        updated_at_ms: 1_766_400_100_000,
        ..ThreadRecord::default()
    };
    let facts = NeighbourFacts {
        worktree_path: None,
        checkpoint_files: vec![NeighbourCheckpointFile {
            scope_cwd: workspace_root_str.clone(),
            path: "src/engine.rs".to_owned(),
            at_ms: 1_766_400_100_000,
        }],
        pulls: vec![NeighbourPull {
            host: Some("github.com".to_owned()),
            repository: UNSAVED_PR_REPO_CANARY.to_owned(),
            number: UNSAVED_PR_NUMBER,
            url: format!("https://github.com/{UNSAVED_PR_REPO_CANARY}/pull/{UNSAVED_PR_NUMBER}"),
            at_ms: 1_766_400_100_100,
        }],
        note_tokens: vec![
            NeighbourNoteToken {
                token: "keeper://d/work/node/n-note".to_owned(),
                at_ms: 1_766_400_100_200,
            },
            NeighbourNoteToken {
                token: "keeper://d/work/path/notes/ada.md".to_owned(),
                at_ms: 1_766_400_100_300,
            },
        ],
        partial: false,
    };
    let server = FakeCompanionServer::new(Script {
        projects: vec![ProjectRecord {
            id: "p1".to_owned(),
            title: "Canary Workspace".to_owned(),
            workspace_root: Some(workspace_root_str),
            pinned_at_ms: None,
            archived: false,
        }],
        threads: vec![row.clone()],
        neighbour_facts: std::collections::BTreeMap::from([(
            UNSAVED_THREAD_CANARY.to_owned(),
            facts,
        )]),
        ..Script::connected()
    });

    let clock = FakeClock::at(1_766_400_500_000);
    let drives = Arc::new(HqDrives::default());
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    *drives.0.write().unwrap() = Some(shell);

    let companion = Companion::new(Lent {
        server: Some(Arc::new(server.clone())),
        switch: Arc::new(StateSwitch(Some(slot))),
        redactor: Arc::new(KeeperRedactor),
        clock: Arc::new(clock.clone()),
        history: Arc::new(StateHistory(Some(slot))),
        drives: Arc::clone(&drives) as Arc<dyn Drives>,
    });
    let (_, dispatcher) = Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![
            keeper_runtime::app_module(),
            Arc::new(CompanionModule::new(Arc::clone(&companion))),
        ],
    )
    .expect("runtime builds");

    let (quit, mut watching) = tokio::sync::watch::channel(false);
    let following = tokio::spawn({
        let companion = Arc::clone(&companion);
        async move {
            companion
                .follow(async move {
                    let _ = watching.wait_for(|done| *done).await;
                })
                .await;
        }
    });
    wait_until_live_indexed(&companion, UNSAVED_THREAD_CANARY).await;

    // Locate the real domain SQLite replica, snapshot every synced table +
    // `_syncular_outbox`, and install persistent AFTER INSERT/UPDATE/DELETE
    // triggers visible to every writer connection.
    let server_url = keeper_ports::server::ServerUrl::parse(crate::test_support::TEST_SERVER)
        .expect("url")
        .expect("server");
    let replica_path = keeper_hq_client::databases::replica(dir.path(), &server_url, "work", "ana");
    let audit_conn = rusqlite::Connection::open(&replica_path).expect("open replica for audit");
    audit_conn
        .busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");

    let tables = cv_ad2_watched_tables(&audit_conn);
    for required in [
        "kg_nodes",
        "kg_edges",
        "kg_file_refs",
        "kg_head",
        "kg_proposals",
        "files_entries",
        "files_head",
        "_syncular_outbox",
    ] {
        assert!(
            tables.iter().any(|t| t == required),
            "dynamic table discovery must include {required}: {tables:?}"
        );
    }
    let before_snapshot = cv_ad2_snapshot_tables(&audit_conn, &tables);
    let before_drive_tree = snapshot_dir_tree(&canonical_drive);
    cv_ad2_install_triggers(&audit_conn, &tables);
    assert!(cv_ad2_audit_rows(&audit_conn).is_empty());

    let assert_nonempty_neighbours = |reply: &Value| {
        assert_eq!(reply["partial"], false, "{reply}");
        let nodes = reply["nodes"].as_array().expect("nodes array");
        let find_node = |id: &str| {
            nodes
                .iter()
                .find(|node| node["nodeId"].as_str() == Some(id))
                .unwrap_or_else(|| panic!("missing node {id} in {reply}"))
        };
        let changed = find_node("n-changed");
        assert_eq!(changed["kind"], "changed", "{changed}");
        assert_eq!(changed["title"], "Engine Core", "{changed}");
        assert_eq!(changed["domain"], "work", "{changed}");
        assert_eq!(
            changed["server"],
            crate::test_support::TEST_SERVER,
            "{changed}"
        );

        let note = find_node("n-note");
        assert_eq!(note["kind"], "note", "{note}");
        assert_eq!(note["title"], "Architecture Spec", "{note}");

        let person = find_node("n-person");
        assert_eq!(person["kind"], "person", "{person}");
        assert_eq!(person["title"], "Ada Lovelace", "{person}");

        let pulls = reply["pulls"].as_array().expect("pulls array");
        assert_eq!(pulls.len(), 1, "{reply}");
        assert_eq!(pulls[0]["repository"], UNSAVED_PR_REPO_CANARY, "{reply}");
        assert_eq!(pulls[0]["number"], UNSAVED_PR_NUMBER, "{reply}");
    };

    let neighbours_input = || {
        json!({
            "environmentId": FAKE_ENV,
            "threadId": UNSAVED_THREAD_CANARY,
        })
    };

    // 1. Initial read through the real dispatcher: nonempty changed, note, person & PR.
    let first = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, neighbours_input())
        .await
        .expect("initial companion.neighbours");
    assert_nonempty_neighbours(&first);
    assert_eq!(server.neighbour_calls().len(), 1);

    // 2. Refresh after `updatedAtMs` change and cooldown advance.
    row.updated_at_ms = 1_766_400_200_000;
    server.send(Change::Row(Box::new(row.clone())));
    tokio::time::timeout(Duration::from_secs(5), async {
        while companion.listing(|l| {
            l.thread(UNSAVED_THREAD_CANARY)
                .is_none_or(|t| t.updated_at_ms != 1_766_400_200_000)
        }) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("updated row indexed");
    clock.advance(35_000);
    let refreshed = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, neighbours_input())
        .await
        .expect("refreshed companion.neighbours");
    assert_nonempty_neighbours(&refreshed);
    assert!(
        server.neighbour_calls().len() >= 2,
        "refresh triggered a second snapshot read"
    );

    // 3. Settle the conversation, then disconnect, reconnect, and cycle the switch off/on.
    dispatcher
        .call(
            keeper_companion_api::ORGANIZE,
            json!({"threadId": UNSAVED_THREAD_CANARY, "change": "settle"}),
        )
        .await
        .expect("settle");
    tokio::time::timeout(Duration::from_secs(5), async {
        while companion.listing(|l| l.thread(UNSAVED_THREAD_CANARY).is_none_or(|t| !t.settled)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("settled row indexed");
    clock.advance(35_000);
    let settled = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, neighbours_input())
        .await
        .expect("neighbours after settle");
    assert_nonempty_neighbours(&settled);

    dispatcher
        .call(keeper_companion_api::DISCONNECT, json!({}))
        .await
        .expect("disconnect");
    tokio::time::timeout(Duration::from_secs(5), async {
        while companion.listing(|l| l.live()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("listing left live");
    assert!(
        dispatcher
            .call(keeper_companion_api::NEIGHBOURS, neighbours_input())
            .await
            .is_err(),
        "neighbours refused while disconnected"
    );

    dispatcher
        .call(keeper_companion_api::CONNECT, json!({}))
        .await
        .expect("reconnect");
    wait_until_live_indexed(&companion, UNSAVED_THREAD_CANARY).await;
    clock.advance(35_000);
    let reconnected = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, neighbours_input())
        .await
        .expect("neighbours after reconnect");
    assert_nonempty_neighbours(&reconnected);

    // Switch off -> reopen cycle.
    store.set(crate::state::COMPANION_ENABLED, "0").unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while companion.environment().is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("companion stopped on switch off");
    assert!(
        dispatcher
            .call(keeper_companion_api::NEIGHBOURS, neighbours_input())
            .await
            .is_err(),
        "neighbours refused while switch is off"
    );
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();
    wait_until_live_indexed(&companion, UNSAVED_THREAD_CANARY).await;
    clock.advance(35_000);
    let reopened = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, neighbours_input())
        .await
        .expect("neighbours after switch reopen");
    assert_nonempty_neighbours(&reopened);

    // ── CV/AD-2 assertions ─────────────────────────────────────────────────
    assert_eq!(
        cv_ad2_audit_rows(&audit_conn),
        Vec::<(String, String)>::new(),
        "no synced table or _syncular_outbox mutation may be recorded"
    );
    let after_snapshot = cv_ad2_snapshot_tables(&audit_conn, &tables);
    assert_eq!(
        after_snapshot, before_snapshot,
        "every synced table and _syncular_outbox must be byte-for-byte identical"
    );
    for (table, rows) in &after_snapshot {
        for row_cells in rows {
            for cell in row_cells {
                for canary in [
                    UNSAVED_TITLE_CANARY,
                    UNSAVED_THREAD_CANARY,
                    UNSAVED_PR_REPO_CANARY,
                ] {
                    assert!(
                        !cell.contains(canary),
                        "unsaved canary {canary:?} leaked into table {table}: {cell}"
                    );
                }
            }
        }
    }
    assert!(
        StateHistory(Some(slot))
            .all_written(FAKE_ENV)
            .expect("reads companion_written")
            .is_empty(),
        "companion_written must remain empty with no consent"
    );
    assert_eq!(
        snapshot_dir_tree(&canonical_drive),
        before_drive_tree,
        "drive tree on disk must remain unchanged"
    );

    // ── Positive control: real replica write MUST fire the trigger detector ──
    let mut ctrl = serde_json::Map::new();
    ctrl.insert("id".to_owned(), json!("n-cv-ad2-positive-control"));
    ctrl.insert("graph".to_owned(), json!("work"));
    ctrl.insert("kind".to_owned(), json!("Resource"));
    ctrl.insert("title".to_owned(), json!("Positive Control"));
    ctrl.insert("description".to_owned(), Value::Null);
    ctrl.insert("description_source_id".to_owned(), Value::Null);
    ctrl.insert("properties".to_owned(), json!("{}"));
    ctrl.insert("lifecycle".to_owned(), json!("active"));
    ctrl.insert("merged_into_id".to_owned(), Value::Null);
    ctrl.insert("revision".to_owned(), json!("1"));
    ctrl.insert("lifecycle_revision".to_owned(), json!("1"));
    ctrl.insert("created_event_id".to_owned(), json!("e-ctrl"));
    ctrl.insert("updated_event_id".to_owned(), json!("e-ctrl"));
    ctrl.insert("author_actor".to_owned(), json!("ana"));
    ctrl.insert("author_client".to_owned(), json!("dev1"));
    hq.sources()[0]
        .replica
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "kg_nodes".to_owned(),
            values: ctrl,
            base_version: None,
        }])
        .expect("positive control mutate through live replica");
    // Even if deleted afterward, the audit table keeps both INSERT and DELETE.
    hq.sources()[0]
        .replica
        .mutate(vec![keeper_ports::RowOp::Delete {
            table: "kg_nodes".to_owned(),
            row_id: "n-cv-ad2-positive-control".to_owned(),
            base_version: None,
        }])
        .expect("positive control delete through live replica");

    let fired = cv_ad2_audit_rows(&audit_conn);
    assert!(
        fired
            .iter()
            .any(|(tbl, op)| tbl == "kg_nodes" && op == "INSERT"),
        "trigger detector must catch kg_nodes INSERT from live replica: {fired:?}"
    );
    assert!(
        fired
            .iter()
            .any(|(tbl, op)| tbl == "kg_nodes" && op == "DELETE"),
        "trigger detector must catch kg_nodes DELETE (write-then-delete): {fired:?}"
    );
    assert!(
        fired
            .iter()
            .any(|(tbl, op)| tbl == "_syncular_outbox" && op == "INSERT"),
        "trigger detector must catch _syncular_outbox INSERT: {fired:?}"
    );

    quit.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), following)
        .await
        .expect("companion follower stopped")
        .expect("no panic");
}

/// Explicit consented `companion.save` over real `HqDrives` + `StateHistory`
/// writes the conversation file to the pinned sessions zone and records
/// `companion_written` independently of read-only `companion.neighbours`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn explicit_companion_save_works_independently_over_real_hq_drives() {
    use keeper_runtime::Runtime;
    use keeper_testkit::companion::ENVIRONMENT as FAKE_ENV;

    let dir = tempfile::tempdir().unwrap();
    let hq = crate::test_support::holding_linked(dir.path(), "work", seed_work).await;
    let files = crate::ports::open_files(&hq, "work").expect("opens");
    let drive_folder = dir.path().join("save-files");
    files
        .set_folder("files", &drive_folder)
        .expect("mounts drive");
    std::fs::create_dir_all(drive_folder.join("60-sessions")).expect("sessions folder");
    let mut roles = DriveRoles::default();
    roles.set(SESSIONS, "60-sessions").expect("sessions role");
    files.set_roles("files", &roles).expect("sets roles");
    files
        .set_pin_rules("files", &["60-sessions/**".to_owned()])
        .expect("pins sessions");

    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let thread_id = "save-explicit-0001";
    let row = ThreadRecord {
        id: thread_id.to_owned(),
        project_id: "p1".to_owned(),
        title: "Explicit Save Check".to_owned(),
        created_at_ms: 1_766_400_100_000,
        updated_at_ms: 1_766_400_200_000,
        ..ThreadRecord::default()
    };
    let server = FakeCompanionServer::new(Script {
        projects: vec![ProjectRecord {
            id: "p1".to_owned(),
            title: "Demo".to_owned(),
            workspace_root: None,
            pinned_at_ms: None,
            archived: false,
        }],
        threads: vec![row.clone()],
        transcripts: std::collections::BTreeMap::from([(
            thread_id.to_owned(),
            vec![Transcript {
                messages: vec![Message {
                    id: "m1".to_owned(),
                    role: Role::Person,
                    at_ms: 1_766_400_150_000,
                    text: "Please keep this conversation.".to_owned(),
                    inherited: false,
                    tool_calls: 0,
                    attachments: Vec::new(),
                }],
                ..Transcript::default()
            }],
        )]),
        ..Script::connected()
    });

    let drives = Arc::new(HqDrives::default());
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    *drives.0.write().unwrap() = Some(shell);
    let drive_id = format!("files:{}/work/files", crate::test_support::TEST_SERVER);

    let companion = Companion::new(Lent {
        server: Some(Arc::new(server)),
        switch: Arc::new(StateSwitch(Some(slot))),
        redactor: Arc::new(KeeperRedactor),
        clock: Arc::new(SystemClock),
        history: Arc::new(StateHistory(Some(slot))),
        drives,
    });
    let (_, dispatcher) = Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![
            keeper_runtime::app_module(),
            Arc::new(CompanionModule::new(Arc::clone(&companion))),
        ],
    )
    .expect("runtime builds");

    let (quit, mut watching) = tokio::sync::watch::channel(false);
    let following = tokio::spawn({
        let companion = Arc::clone(&companion);
        async move {
            companion
                .follow(async move {
                    let _ = watching.wait_for(|done| *done).await;
                })
                .await;
        }
    });
    wait_until_live_indexed(&companion, thread_id).await;

    // Grant explicit consent for `work/files`, then run `companion.save`.
    dispatcher
        .call(
            keeper_companion_api::KEEP,
            json!({
                "scope": "all",
                "drive": drive_id,
                "readersSeen": ["ana", "scribe"],
            }),
        )
        .await
        .expect("companion.keep");
    let saved = dispatcher
        .call(keeper_companion_api::SAVE, json!({"threadId": thread_id}))
        .await
        .expect("companion.save");
    let saved_link = saved["saved"].as_str().expect("saved link");
    assert!(
        saved_link.starts_with("keeper://d/work/path/60-sessions/"),
        "{saved_link}"
    );

    let written = StateHistory(Some(slot))
        .written(FAKE_ENV, thread_id)
        .expect("reads written")
        .expect("written recorded");
    assert_eq!(written.drive, drive_id);
    assert!(
        drive_folder
            .join(&written.session)
            .join(&written.file)
            .is_file(),
        "saved markdown file exists on disk"
    );

    quit.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), following)
        .await
        .expect("companion follower stopped")
        .expect("no panic");
}
