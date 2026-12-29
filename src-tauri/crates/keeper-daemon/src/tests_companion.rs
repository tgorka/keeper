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
use keeper_ports::companion::{
    Change, FinishedRun, Message, Pending, ProjectRecord, Reader, Role, ThreadRecord, Transcript,
};
use keeper_sessions::pool::{read_one, PoolEntry, PoolFile};
use keeper_sessions::shape::KindTag;
use keeper_testkit::companion::{FakeCompanionServer, FakeSwitch, FixedDrives, Script};
use keeper_wire_api::DataLock;
use serde_json::json;

use super::*;
use crate::daemon_hq::DaemonHq;
use crate::ports::DaemonPorts;
use crate::shell::ShellLink;
use crate::{Core, HostState, Start, StateSlot};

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
        let history = StateHistory(Some(StateHandle::Slot(slot)));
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
    let history = StateHistory(Some(StateHandle::Slot(again)));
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
        let history = StateHistory(Some(StateHandle::Slot(slot)));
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
    let history = StateHistory(Some(StateHandle::Slot(slot)));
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
    let history = StateHistory(Some(StateHandle::Slot(slot)));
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
    let switch = StateSwitch(Some(StateHandle::Slot(slot)));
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
            about_subject: None,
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
        let memory = StateHistory(Some(StateHandle::Slot(slot)));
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
                about_subject: None,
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
    for scopes in [
        r#"{"files_domain":"work"}"#,
        r#"{"files_drive":"work/files"}"#,
    ] {
        conn.execute(
            "INSERT OR REPLACE INTO _syncular_units(id, scopes, status, cursor) \
             VALUES (?1, ?1, 'active', NULL)",
            [scopes],
        )
        .expect("a drive unit");
    }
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
        drives.set_shell(shell);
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

    // A server that does not know this device now is asked again: nobody is told to
    // choose another drive meanwhile.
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
    assert!(drives.opening(&ours));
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
    drives.set_shell(shell);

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
    conn.execute(
        "INSERT OR REPLACE INTO _syncular_units(id, scopes, status, cursor) \
         VALUES (?1, ?1, 'active', NULL)",
        [r#"{"files_drive":"work/second"}"#],
    )
    .expect("second drive unit");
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
    let not_cancelled = AtomicBool::new(false);
    assert_eq!(
        drives.neighbours_stamp(&not_cancelled).as_deref(),
        Some("unbound")
    );
    let unbound = drives.resolve_neighbours(
        &NeighbourDriveQuery {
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
            subjects: Vec::new(),
        },
        "",
        &not_cancelled,
    );
    assert!(unbound.partial);
    assert!(!unbound.stale);
    assert_eq!(unbound.stamp_after, "unbound");
    assert_eq!(unbound.files, [None]);
    assert_eq!(unbound.notes, [None]);

    let hq = holding_without_rounds(dir.path(), "work", seed_work_neighbours).await;
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    drives.set_shell(Arc::clone(&shell));

    let stamp_unmounted = drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp_unmounted");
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

    let stamp_mounted = drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp_mounted");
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

    let reply = drives.resolve_neighbours(
        &NeighbourDriveQuery {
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
            subjects: Vec::new(),
        },
        &stamp_mounted,
        &not_cancelled,
    );

    assert!(!reply.partial, "all readable drives should not be partial");
    assert!(!reply.stale);
    assert_eq!(reply.stamp_after, stamp_mounted);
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

    // B2/S2: mismatched `expected_stamp` aborts immediately with `stale = true`,
    // and cooperative cancellation aborts with `stale = true` and cleared nodes.
    let single_query = NeighbourDriveQuery {
        files: vec![file_req(&repo_base_str, "CaseFile.rs")],
        notes: vec![note_node("work", "n_note")],
        subjects: Vec::new(),
    };
    let mismatched = drives.resolve_neighbours(&single_query, "bound:stale", &not_cancelled);
    assert!(mismatched.stale);
    assert_eq!(mismatched.stamp_after, stamp_mounted);
    assert_eq!(mismatched.files, [None]);
    assert_eq!(mismatched.notes, [None]);

    let cancelled = AtomicBool::new(true);
    assert_eq!(
        drives.neighbours_stamp(&cancelled),
        None,
        "cancelled neighbours_stamp must return None"
    );
    let aborted = drives.resolve_neighbours(&single_query, &stamp_mounted, &cancelled);
    assert!(aborted.stale);
    assert_eq!(aborted.files, [None]);
    assert_eq!(aborted.notes, [None]);

    // Removed mount (missing marker): file resolution rejected, partial coverage
    // reported (B1), and stamp changes.
    let aside = dir.path().join("mount-files-aside");
    std::fs::rename(&mount_files, &aside).expect("unmount");
    std::fs::create_dir(&mount_files).expect("empty mount point");
    let stamp_removed = drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp_removed");
    assert_ne!(stamp_removed, stamp_mounted, "unmounting changes stamp");
    let unmounted_reply = drives.resolve_neighbours(
        &NeighbourDriveQuery {
            files: vec![file_req(&repo_base_str, "CaseFile.rs")],
            notes: Vec::new(),
            subjects: Vec::new(),
        },
        &stamp_removed,
        &not_cancelled,
    );
    assert!(
        unmounted_reply.partial,
        "unavailable mount must report partial coverage"
    );
    assert!(!unmounted_reply.stale);
    assert_eq!(unmounted_reply.stamp_after, stamp_removed);
    assert_eq!(unmounted_reply.files, [None]);

    // Restore mount: resolves again and stamp returns.
    std::fs::remove_dir(&mount_files).expect("remove placeholder");
    std::fs::rename(&aside, &mount_files).expect("remount");
    assert_eq!(
        drives.neighbours_stamp(&not_cancelled).as_deref(),
        Some(stamp_mounted.as_str())
    );
    let restored_reply = drives.resolve_neighbours(
        &NeighbourDriveQuery {
            files: vec![file_req(&repo_base_str, "CaseFile.rs")],
            notes: Vec::new(),
            subjects: Vec::new(),
        },
        &stamp_mounted,
        &not_cancelled,
    );
    assert!(!restored_reply.partial);
    assert!(!restored_reply.stale);
    assert!(restored_reply.files[0].is_some());

    // B2: rebinding the same shell/path bumps `binding_gen` and invalidates the stamp.
    drives.set_shell(Arc::clone(&shell));
    let stamp_rebound_same = drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp_rebound_same");
    assert_ne!(
        stamp_rebound_same, stamp_mounted,
        "rebind to the same path must bump binding_gen and invalidate stamp"
    );

    // Overlapping mounts: mount `second` inside `files`'s root at `<files_root>/nested`.
    let nested_mount = mount_files.join("nested");
    files
        .set_folder("second", &nested_mount)
        .expect("overlapping mount");
    let stamp_overlap = drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp_overlap");
    assert_ne!(
        stamp_overlap, stamp_rebound_same,
        "moving mount root changes stamp"
    );
    let nested_base_str = nested_mount
        .canonicalize()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let overlap_reply = drives.resolve_neighbours(
        &NeighbourDriveQuery {
            files: vec![
                // Matches BOTH `files` (suffix `nested`) and `second` (suffix ``) -> rejected!
                file_req(&nested_base_str, "overlap.rs"),
                // Still uniquely inside `files` alone -> resolves!
                file_req(&repo_base_str, "CaseFile.rs"),
            ],
            notes: Vec::new(),
            subjects: Vec::new(),
        },
        &stamp_overlap,
        &not_cancelled,
    );
    assert_eq!(
        overlap_reply.files[0], None,
        "overlapping mount must be rejected"
    );
    assert!(overlap_reply.files[1].is_some());

    // Replica row mutation changes `neighbours_stamp`, from its answer on and
    // after `ReplicaState.rows` told of it.
    let source = &hq.sources()[0];
    let rows_before = source.replica.state().rows;
    let stamp_before_row = drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp_before_row");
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
    let stamp_after_row = drives.neighbours_stamp(&not_cancelled);
    assert!(
        stamp_after_row
            .as_ref()
            .is_some_and(|stamp| *stamp != stamp_before_row),
        "an answered write changes the stamp at once"
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while source.replica.state().rows == rows_before {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("replica rows counter advanced");
    assert_eq!(
        drives.neighbours_stamp(&not_cancelled),
        stamp_after_row,
        "its publication changes nothing more"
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
    let hq = holding_without_rounds(dir.path(), "work", move |path| {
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
    drives.set_shell(shell);

    let not_cancelled = AtomicBool::new(false);
    let reply = drives.resolve_neighbours(
        &NeighbourDriveQuery {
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
            subjects: Vec::new(),
        },
        "",
        &not_cancelled,
    );
    assert!(
        !reply.partial,
        "missing graph tables should not mark partial"
    );
    assert_eq!(reply.files, [None]);
    assert_eq!(reply.notes, [None, None]);

    // A real non-"no such table" replica query failure (e.g. corrupt schema on kg_file_refs)
    // must mark `partial: true` without crashing, and S8 requires fixed-code logging ONLY
    // (never domain, drive, raw SQLite error text, path, or title).
    let replica_db = rusqlite::Connection::open(&db_path).expect("open replica sqlite");
    replica_db
        .execute("CREATE TABLE kg_file_refs (wrong_col_canary TEXT)", [])
        .expect("install broken kg_file_refs table");
    drop(replica_db);

    struct LogCapture(Arc<std::sync::Mutex<Vec<String>>>);
    impl tracing::field::Visit for LogCapture {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.0
                .lock()
                .unwrap()
                .push(format!("{}={value:?}", field.name()));
        }
    }
    struct CaptureLayer(Arc<std::sync::Mutex<Vec<String>>>);
    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for CaptureLayer {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _ctx: tracing_subscriber::layer::Context<'_, S>,
        ) {
            let mut visitor = LogCapture(Arc::clone(&self.0));
            event.record(&mut visitor);
        }
    }
    use tracing_subscriber::layer::SubscriberExt as _;
    let captured = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let subscriber = tracing_subscriber::registry().with(CaptureLayer(Arc::clone(&captured)));
    let broken = tracing::subscriber::with_default(subscriber, || {
        drives.resolve_neighbours(
            &NeighbourDriveQuery {
                files: vec![NeighbourFileRequest {
                    base: root_str,
                    relative_path: "plain.md".to_owned(),
                }],
                notes: Vec::new(),
                subjects: Vec::new(),
            },
            "",
            &not_cancelled,
        )
    });
    assert!(broken.partial, "replica failure must mark partial");
    assert_eq!(broken.files, [None]);
    let logged = captured.lock().unwrap().join(" | ");
    assert!(
        logged.contains("code=\"neighbours_kg_refs_forward_error\""),
        "expected fixed code log entry, got: {logged}"
    );
    for forbidden in [
        "work",
        "files",
        "wrong_col_canary",
        "plain.md",
        "no such column",
    ] {
        assert!(
            !logged.contains(forbidden),
            "S8 violation: neighbour log leaked {forbidden:?} in: {logged}"
        );
    }
}

/// Story 3.3 · B1 Regression Proof:
/// An incomplete / pre-generation drive binding (missing marker identity, with a
/// sentinel `seen` row and markerless disk directory), a foreign/mismatched marker
/// on disk, and a `left` domain flag are NEVER adopted, cleared, or mutated by
/// `neighbours_stamp()`, ordinary `resolve_neighbours()`, or cached/busy
/// `companion.neighbours` calls.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn neighbours_does_not_adopt_or_mutate_incomplete_drive_binding() {
    use keeper_files::local::{LocalStore, Seen};
    use keeper_files::read_only::verified_drives;
    use keeper_ports::companion::{
        NeighbourCheckpointFile, NeighbourFacts, NeighbourNoteToken, WorktreeBase,
    };
    use keeper_runtime::Runtime;
    use keeper_testkit::companion::{FakeClock, ENVIRONMENT as FAKE_ENV};

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_without_rounds(dir.path(), "work", seed_work_neighbours).await;
    let (server, state_dir) = hq.files_state("work").expect("files_state");
    let layout = keeper_files::Layout::under(&state_dir);

    let incomplete_dir = dir.path().join("drive-incomplete");
    std::fs::create_dir_all(&incomplete_dir).expect("incomplete dir");
    let mismatched_dir = dir.path().join("drive-mismatched");
    std::fs::create_dir_all(&mismatched_dir).expect("mismatched dir");

    // Bind `second` cleanly first, then overwrite its marker file with a foreign
    // generation so verifying `second` hits the failed-marker path.
    {
        let files = crate::ports::open_files(&hq, "work").expect("opens");
        files
            .set_folder("second", &mismatched_dir)
            .expect("bind second");
    }
    let marker_dir = mismatched_dir.join(".keeper-sync");
    let mut replaced_marker = false;
    for entry in std::fs::read_dir(&marker_dir).expect("read marker dir") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            std::fs::write(&path, r#"{"generation":"foreign-wrong-generation"}"#)
                .expect("corrupt marker");
            replaced_marker = true;
        }
    }
    assert!(replaced_marker, "second's marker file must exist");

    // Seed an incomplete/pre-generation binding for `files` in `local_db`:
    // `drives.folder` + `meta` `folder_gen:...` WITHOUT `folder_marker:...`, plus a
    // sentinel row in `seen` that adoption would otherwise wipe!
    let gen_key = format!("folder_gen:{server}:work:files");
    let marker_key = format!("folder_marker:{server}:work:files");
    {
        let local_store =
            LocalStore::open(&layout.local_db, &server, "work").expect("open local_db");
        local_store
            .set_folder("files", &incomplete_dir)
            .expect("insert incomplete drive");
        assert!(
            local_store
                .adopt_generation("files", "pre-gen-0001")
                .expect("insert pre-gen"),
            "incomplete binding must record generation without marker"
        );
        assert!(
            local_store
                .set_seen(
                    &Seen {
                        entry_id: "e_case".to_owned(),
                        drive: "files".to_owned(),
                        path: "Repo/CaseFile.rs".to_owned(),
                        content_id: "sha256:sentinel-seen-baseline".to_owned(),
                        size: 16,
                        mtime_ns: 123_456_789,
                        inode: 424_242,
                    },
                    "pre-gen-0001",
                )
                .expect("insert seen sentinel"),
            "sentinel seen row must be inserted"
        );
    }

    let local_tables = vec!["drives".to_owned(), "meta".to_owned(), "seen".to_owned()];
    let snapshot_local = || {
        let conn = rusqlite::Connection::open_with_flags(
            &layout.local_db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("open local_db ro");
        cv_ad2_snapshot_tables(&conn, &local_tables)
    };
    let before_local = snapshot_local();
    let before_incomplete_tree = snapshot_dir_tree(&incomplete_dir);
    let before_mismatched_tree = snapshot_dir_tree(&mismatched_dir);
    assert!(
        before_incomplete_tree.is_empty(),
        "incomplete dir starts markerless"
    );

    let drives = Arc::new(HqDrives::default());
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    drives.set_shell(shell);

    let incomplete_repo_str = incomplete_dir
        .canonicalize()
        .unwrap()
        .join("Repo")
        .to_str()
        .unwrap()
        .to_owned();
    let mismatched_root_str = mismatched_dir
        .canonicalize()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let query = NeighbourDriveQuery {
        files: vec![
            NeighbourFileRequest {
                base: incomplete_repo_str.clone(),
                relative_path: "CaseFile.rs".to_owned(),
            },
            NeighbourFileRequest {
                base: mismatched_root_str,
                relative_path: "overlap.rs".to_owned(),
            },
        ],
        notes: vec![
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n_note".to_owned(),
                },
            },
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Path {
                    path: "notes/design.md".to_owned(),
                },
            },
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n_person".to_owned(),
                },
            },
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Path {
                    path: "notes/ada.md".to_owned(),
                },
            },
        ],
        subjects: Vec::new(),
    };

    // 1. Direct read-only helper, `neighbours_stamp()`, and ordinary `resolve_neighbours()`.
    let DomainBindings::Active(ro) =
        verified_drives(&layout, &server, "work").expect("verified_drives")
    else {
        panic!("expected active domain before departure");
    };
    assert!(ro.incomplete, "incomplete + foreign drives mark incomplete");
    assert!(
        ro.drives.is_empty(),
        "neither incomplete nor foreign verifies"
    );

    let not_cancelled = AtomicBool::new(false);
    let stamp = drives.neighbours_stamp(&not_cancelled).expect("stamp");
    assert_ne!(stamp, "unbound");
    let reply = drives.resolve_neighbours(&query, &stamp, &not_cancelled);
    assert!(reply.partial, "incomplete drive bindings must set partial");
    assert!(!reply.stale);
    assert_eq!(reply.files, [None, None]);
    assert!(
        reply.notes.iter().all(Option::is_some),
        "active domain notes and people (Node + Path) resolve while local drive bindings are incomplete: {:?}",
        reply.notes
    );

    // 2. Ordinary, cached hit, and busy/cooldown `companion.neighbours` calls through `Runtime`.
    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let row1 = ThreadRecord {
        id: "b1-thread-1".to_owned(),
        project_id: "p1".to_owned(),
        title: "B1 Incomplete Drive Check".to_owned(),
        created_at_ms: 1_766_400_000_000,
        updated_at_ms: 1_766_400_100_000,
        ..ThreadRecord::default()
    };
    let row2 = ThreadRecord {
        id: "b1-thread-2".to_owned(),
        project_id: "p1".to_owned(),
        title: "B1 Busy Cooldown Check".to_owned(),
        created_at_ms: 1_766_400_000_000,
        updated_at_ms: 1_766_400_100_000,
        ..ThreadRecord::default()
    };
    let facts1 = NeighbourFacts {
        worktree: WorktreeBase::Absent,
        checkpoint_files: vec![NeighbourCheckpointFile {
            scope_cwd: incomplete_repo_str,
            path: "CaseFile.rs".to_owned(),
            at_ms: 1_766_400_100_000,
        }],
        pulls: Vec::new(),
        note_tokens: vec![NeighbourNoteToken {
            token: "keeper://d/work/node/n_note".to_owned(),
            at_ms: 1_766_400_100_200,
        }],
        explicit_subjects: Vec::new(),
        subjects_partial: false,
        partial: false,
    };
    let fake_server = FakeCompanionServer::new(Script {
        projects: vec![ProjectRecord {
            id: "p1".to_owned(),
            title: "B1 Workspace".to_owned(),
            workspace_root: Some(
                incomplete_dir
                    .canonicalize()
                    .unwrap()
                    .join("Repo")
                    .to_str()
                    .unwrap()
                    .to_owned(),
            ),
            pinned_at_ms: None,
            archived: false,
        }],
        threads: vec![row1.clone(), row2.clone()],
        neighbour_facts: std::collections::BTreeMap::from([
            (row1.id.clone(), facts1),
            (row2.id.clone(), NeighbourFacts::default()),
        ]),
        ..Script::connected()
    });
    let clock = FakeClock::at(1_766_400_500_000);
    let companion = Companion::new(Lent {
        server: Some(Arc::new(fake_server)),
        switch: Arc::new(StateSwitch(Some(StateHandle::Slot(slot)))),
        redactor: Arc::new(KeeperRedactor),
        clock: Arc::new(clock),
        history: Arc::new(StateHistory(Some(StateHandle::Slot(slot)))),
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
    wait_until_live_indexed(&companion, &row1.id).await;

    // Ordinary miss:
    let first = dispatcher
        .call(
            keeper_companion_api::NEIGHBOURS,
            json!({"environmentId": FAKE_ENV, "threadId": row1.id}),
        )
        .await
        .expect("ordinary companion.neighbours");
    assert_eq!(first["partial"], true, "{first}");
    let nodes = first["nodes"].as_array().expect("nodes");
    assert!(
        nodes.iter().all(|n| n["kind"] != "changed"),
        "incomplete drive must resolve no changed file: {first}"
    );
    // Cached hit:
    let cached = dispatcher
        .call(
            keeper_companion_api::NEIGHBOURS,
            json!({"environmentId": FAKE_ENV, "threadId": row1.id}),
        )
        .await
        .expect("cached companion.neighbours");
    assert_eq!(cached, first);
    // Busy (global 5 s cooldown on second thread):
    let busy = dispatcher
        .call(
            keeper_companion_api::NEIGHBOURS,
            json!({"environmentId": FAKE_ENV, "threadId": row2.id}),
        )
        .await;
    assert!(busy.is_err(), "second thread within cooldown must be busy");

    quit.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), following)
        .await
        .expect("follower stopped")
        .expect("no panic");

    // Verify ZERO local DB or on-disk mutations occurred!
    assert_eq!(
        snapshot_local(),
        before_local,
        "local_db drives/meta/seen must be byte-for-byte identical"
    );
    assert_eq!(
        snapshot_dir_tree(&incomplete_dir),
        before_incomplete_tree,
        "incomplete directory must remain markerless on disk"
    );
    assert_eq!(
        snapshot_dir_tree(&mismatched_dir),
        before_mismatched_tree,
        "mismatched marker directory must remain untouched on disk"
    );

    // Explicitly verify sentinel `seen` row & pre-generation meta keys survived.
    {
        let conn = rusqlite::Connection::open_with_flags(
            &layout.local_db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("open ro");
        let seen_cid: String = conn
            .query_row(
                "SELECT content_id FROM seen WHERE server = ?1 AND domain = 'work' AND entry_id = 'e_case'",
                rusqlite::params![&server],
                |r| r.get(0),
            )
            .expect("sentinel seen row must survive");
        assert_eq!(seen_cid, "sha256:sentinel-seen-baseline");
        let gen: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                rusqlite::params![&gen_key],
                |r| r.get(0),
            )
            .optional()
            .expect("query gen");
        assert_eq!(gen.as_deref(), Some("pre-gen-0001"));
        let marker: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                rusqlite::params![&marker_key],
                |r| r.get(0),
            )
            .optional()
            .expect("query marker");
        assert_eq!(marker, None);
    }

    // 3. Test a `left` domain flag: must NOT be cleared by read-only neighbours calls
    //    AND must exclude changed files, notes (Node + Path), and people (Node + Path)!
    {
        let local_store =
            LocalStore::open(&layout.local_db, &server, "work").expect("open local store");
        local_store.mark_left().expect("mark left");
    }
    let before_left_local = snapshot_local();
    assert_eq!(
        verified_drives(&layout, &server, "work").expect("verified_drives when left"),
        DomainBindings::Left
    );

    let left_stamp = drives.neighbours_stamp(&not_cancelled).expect("left_stamp");
    assert_ne!(
        left_stamp, stamp,
        "marking a domain left must change neighbours_stamp"
    );
    let left_reply = drives.resolve_neighbours(&query, &left_stamp, &not_cancelled);
    assert!(!left_reply.stale);
    assert!(!left_reply.partial);
    assert_eq!(left_reply.files, [None, None]);
    assert_eq!(
        left_reply.notes,
        [None, None, None, None],
        "left domain must exclude both Node and Path lookups for notes and people"
    );
    assert_eq!(
        snapshot_local(),
        before_left_local,
        "left flag and local_db tables must remain byte-for-byte identical"
    );
    let left_key = format!("left:{server}:work");
    {
        let conn = rusqlite::Connection::open_with_flags(
            &layout.local_db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("open ro");
        let left_val: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                rusqlite::params![&left_key],
                |r| r.get(0),
            )
            .optional()
            .expect("query left");
        assert_eq!(
            left_val.as_deref(),
            Some("work"),
            "left flag must never be cleared by neighbours"
        );
    }
    assert_eq!(snapshot_dir_tree(&incomplete_dir), before_incomplete_tree);
    assert_eq!(snapshot_dir_tree(&mismatched_dir), before_mismatched_tree);
}

/// Story 3.3 · Permission Blocker Regression Proof:
/// A domain marked `left` (whose source is still held across the leave fence)
/// must contribute neither changed files nor notes (by Node or Path) nor people
/// (by Node or Path), must advance the stamp and binding revision, and must
/// invalidate a previously cached note in `Companion`, while an ordinary active
/// unmounted domain in the same `Hq` continues to resolve its notes and people.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn neighbours_left_domain_excludes_notes_people_while_active_unmounted_resolves() {
    use keeper_files::local::LocalStore;
    use keeper_files::read_only::verified_drives;
    use keeper_ports::companion::{
        NeighbourCheckpointFile, NeighbourFacts, NeighbourNoteToken, WorktreeBase,
    };
    use keeper_ports::Replica as _;
    use keeper_runtime::Runtime;
    use keeper_testkit::companion::{FakeClock, ENVIRONMENT as FAKE_ENV};

    let dir = tempfile::tempdir().unwrap();
    let server_url = keeper_ports::server::ServerUrl::parse(crate::test_support::TEST_SERVER)
        .expect("url")
        .expect("server");

    // Pre-seed a second ordinary active domain `kept` that is NEVER mounted on disk.
    let kept_replica_path =
        keeper_hq_client::databases::replica(dir.path(), &server_url, "kept", "ana");
    std::fs::create_dir_all(kept_replica_path.parent().expect("parent")).expect("dir");
    {
        let replica = keeper_replica::SyncularReplica::open(keeper_ports::ReplicaSpec {
            database: "kept".to_owned(),
            path: kept_replica_path.clone(),
            client_id: Some("dev1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("open kept replica");
        replica.close();
        replica.join();
    }
    {
        let conn = rusqlite::Connection::open(&kept_replica_path).expect("seed kept");
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
             author_client, _syncular_version) VALUES ('kept', 'kept', '1', 'e1', 'd1', \
             '[{\"name\":\"files\",\"root_id\":\"kept_root\"}]', 'ana', 'dev1', 1)",
            [],
        )
        .expect("kept head");
        seed_file_entry(
            &conn,
            "kept",
            "files",
            "kept_root",
            "kept_root",
            "files",
            "dir",
            "live",
        );
        seed_file_entry(
            &conn,
            "kept",
            "files",
            "kept_notes",
            "kept_root",
            "notes",
            "dir",
            "live",
        );
        seed_file_entry(
            &conn,
            "kept",
            "files",
            "e_kept_note",
            "kept_notes",
            "kept.md",
            "file",
            "live",
        );
        seed_file_entry(
            &conn,
            "kept",
            "files",
            "e_kept_person",
            "kept_notes",
            "grace.md",
            "file",
            "live",
        );
        seed_kg_node(
            &conn,
            "kept",
            "n_kept_note",
            "Resource",
            "Kept Spec",
            r#"{"okf:type":"note"}"#,
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "kept", "e_kept_note", "n_kept_note", "Resource");
        seed_kg_node(
            &conn,
            "kept",
            "n_kept_person",
            "Resource",
            "Grace Hopper",
            r#"{"okf:type":"Person"}"#,
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "kept", "e_kept_person", "n_kept_person", "Resource");
    }

    let routes = crate::test_support::Discovers::of_beside("work", "kept");
    let hq = crate::test_support::holding_opened(
        (crate::test_support::TEST_SERVER, "keeper-test"),
        dir.path(),
        "work",
        seed_work_neighbours,
        routes,
        Arc::new(NoRoundsOpener),
        Arc::new(keeper_hq_client::signin::NoAccount),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while hq.domain_link("work").is_none()
            || hq.domain_link("kept").is_none()
            || hq.sources().len() < 2
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("both work and kept linked");
    windows_set(&hq).await;

    // Mount `work/files`, leaving `kept` completely unmounted (no local_db at all).
    let work_mount = dir.path().join("work-files");
    {
        let files = crate::ports::open_files(&hq, "work").expect("open work files");
        files.set_folder("files", &work_mount).expect("mount work");
    }
    let work_repo_str = work_mount
        .canonicalize()
        .unwrap()
        .join("Repo")
        .to_str()
        .unwrap()
        .to_owned();

    let (server, work_state_dir) = hq.files_state("work").expect("work files_state");
    let work_layout = keeper_files::Layout::under(&work_state_dir);
    let (_, kept_state_dir) = hq.files_state("kept").expect("kept files_state");
    let kept_layout = keeper_files::Layout::under(&kept_state_dir);
    assert!(
        !kept_layout.local_db.exists(),
        "kept stays an ordinary active unmounted domain with no local_db"
    );

    let drives = Arc::new(HqDrives::default());
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    drives.set_shell(shell);

    let not_cancelled = AtomicBool::new(false);
    let query = NeighbourDriveQuery {
        files: vec![NeighbourFileRequest {
            base: work_repo_str.clone(),
            relative_path: "CaseFile.rs".to_owned(),
        }],
        notes: vec![
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n_note".to_owned(),
                },
            },
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Path {
                    path: "notes/design.md".to_owned(),
                },
            },
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n_person".to_owned(),
                },
            },
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Path {
                    path: "notes/ada.md".to_owned(),
                },
            },
            NeighbourNoteRequest {
                domain: "kept".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n_kept_note".to_owned(),
                },
            },
            NeighbourNoteRequest {
                domain: "kept".to_owned(),
                target: NeighbourNoteTarget::Path {
                    path: "notes/kept.md".to_owned(),
                },
            },
            NeighbourNoteRequest {
                domain: "kept".to_owned(),
                target: NeighbourNoteTarget::Path {
                    path: "notes/grace.md".to_owned(),
                },
            },
        ],
        subjects: Vec::new(),
    };

    let stamp_before = drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp_before");
    let rev_before = drives.binding_revision();
    let before = drives.resolve_neighbours(&query, &stamp_before, &not_cancelled);
    assert!(!before.stale && !before.partial, "{before:?}");
    assert!(before.files[0].is_some(), "work file resolves before leave");
    assert!(
        before.notes.iter().all(Option::is_some),
        "all work and kept notes/people resolve before leave: {:?}",
        before.notes
    );

    // Warm Companion's cache with a thread referencing both `work` and `kept`.
    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();
    let row = ThreadRecord {
        id: "left-perm-thread-1".to_owned(),
        project_id: "p1".to_owned(),
        title: "Left Domain Permission Check".to_owned(),
        created_at_ms: 1_766_400_000_000,
        updated_at_ms: 1_766_400_100_000,
        ..ThreadRecord::default()
    };
    let facts = NeighbourFacts {
        worktree: WorktreeBase::Absent,
        checkpoint_files: vec![NeighbourCheckpointFile {
            scope_cwd: work_repo_str.clone(),
            path: "CaseFile.rs".to_owned(),
            at_ms: 1_766_400_100_000,
        }],
        pulls: Vec::new(),
        note_tokens: vec![
            NeighbourNoteToken {
                token: "keeper://d/work/node/n_note".to_owned(),
                at_ms: 1_766_400_100_100,
            },
            NeighbourNoteToken {
                token: "keeper://d/work/path/notes/ada.md".to_owned(),
                at_ms: 1_766_400_100_200,
            },
            NeighbourNoteToken {
                token: "keeper://d/kept/node/n_kept_note".to_owned(),
                at_ms: 1_766_400_100_300,
            },
            NeighbourNoteToken {
                token: "keeper://d/kept/path/notes/grace.md".to_owned(),
                at_ms: 1_766_400_100_400,
            },
        ],
        explicit_subjects: Vec::new(),
        subjects_partial: false,
        partial: false,
    };
    let fake_server = FakeCompanionServer::new(Script {
        projects: vec![ProjectRecord {
            id: "p1".to_owned(),
            title: "Work".to_owned(),
            workspace_root: Some(work_repo_str),
            pinned_at_ms: None,
            archived: false,
        }],
        threads: vec![row.clone()],
        neighbour_facts: std::collections::BTreeMap::from([(row.id.clone(), facts)]),
        ..Script::connected()
    });
    let clock = FakeClock::at(1_766_400_500_000);
    let companion = Companion::new(Lent {
        server: Some(Arc::new(fake_server)),
        switch: Arc::new(StateSwitch(Some(StateHandle::Slot(slot)))),
        redactor: Arc::new(KeeperRedactor),
        clock: Arc::new(clock.clone()),
        history: Arc::new(StateHistory(Some(StateHandle::Slot(slot)))),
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
    wait_until_live_indexed(&companion, &row.id).await;

    let cached_before = dispatcher
        .call(
            keeper_companion_api::NEIGHBOURS,
            json!({"environmentId": FAKE_ENV, "threadId": row.id}),
        )
        .await
        .expect("initial companion.neighbours");
    let before_ids: Vec<&str> = cached_before["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .filter_map(|n| n["nodeId"].as_str())
        .collect();
    for expected_id in [
        "n_case",
        "n_note",
        "n_person",
        "n_kept_note",
        "n_kept_person",
    ] {
        assert!(
            before_ids.contains(&expected_id),
            "expected {expected_id} before departure, got: {before_ids:?}"
        );
    }

    // Mark `work` left while keeping its replica source held in `hq`.
    {
        let local =
            LocalStore::open(&work_layout.local_db, &server, "work").expect("open work store");
        local.mark_left().expect("mark work left");
    }

    assert_eq!(
        verified_drives(&work_layout, &server, "work").expect("work left"),
        DomainBindings::Left
    );
    assert_eq!(
        verified_drives(&kept_layout, &server, "kept").expect("kept active unmounted"),
        DomainBindings::Active(ReadOnlyDrives::default())
    );
    assert!(
        drives.binding_revision() > rev_before,
        "mark_left must advance binding_revision"
    );
    let stamp_after = drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp_after");
    assert_ne!(
        stamp_after, stamp_before,
        "departure must change neighbours_stamp"
    );

    let after = drives.resolve_neighbours(&query, &stamp_after, &not_cancelled);
    assert!(!after.stale);
    assert!(!after.partial);
    assert_eq!(after.files, [None], "left domain files excluded");
    assert_eq!(after.notes[0], None, "left domain Node note excluded");
    assert_eq!(after.notes[1], None, "left domain Path note excluded");
    assert_eq!(after.notes[2], None, "left domain Node person excluded");
    assert_eq!(after.notes[3], None, "left domain Path person excluded");
    assert_eq!(
        after.notes[4].as_ref().map(|n| n.node_id.as_str()),
        Some("n_kept_note"),
        "active unmounted domain Node note still resolves"
    );
    assert_eq!(
        after.notes[5].as_ref().map(|n| n.node_id.as_str()),
        Some("n_kept_note"),
        "active unmounted domain Path note still resolves"
    );
    assert_eq!(
        after.notes[6].as_ref().map(|n| n.node_id.as_str()),
        Some("n_kept_person"),
        "active unmounted domain Path person still resolves"
    );

    // Previously cached `work` nodes in `Companion` must be invalidated immediately.
    let immediate = dispatcher
        .call(
            keeper_companion_api::NEIGHBOURS,
            json!({"environmentId": FAKE_ENV, "threadId": row.id}),
        )
        .await;
    assert!(
        immediate.is_err(),
        "previously cached work note must be invalidated on departure, got: {immediate:?}"
    );

    clock.advance(35_000);
    let refreshed = dispatcher
        .call(
            keeper_companion_api::NEIGHBOURS,
            json!({"environmentId": FAKE_ENV, "threadId": row.id}),
        )
        .await
        .expect("fresh neighbour read after departure");
    assert_eq!(refreshed["partial"], false, "{refreshed}");
    let refreshed_nodes = refreshed["nodes"].as_array().expect("nodes");
    assert!(
        refreshed_nodes.iter().all(|n| n["domain"] != "work"),
        "left domain must contribute zero nodes after departure: {refreshed}"
    );
    let refreshed_ids: Vec<&str> = refreshed_nodes
        .iter()
        .filter_map(|n| n["nodeId"].as_str())
        .collect();
    assert!(
        refreshed_ids.contains(&"n_kept_note") && refreshed_ids.contains(&"n_kept_person"),
        "active unmounted domain must still resolve notes and people: {refreshed}"
    );

    quit.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), following)
        .await
        .expect("follower stopped")
        .expect("no panic");
}

/// Story 3.3 · B1 Strict Zero-Write Regression Proof:
/// A closed WAL `files.sqlite` created directly with `rusqlite` (bypassing
/// `LocalStore`, outside the in-memory bindings cache) with absent `-wal`/`-shm`
/// sidecars must cause ZERO filesystem writes (byte-for-byte identical
/// `state_dir`, ZERO new `-wal`/`-shm` files) across `verified_drives`,
/// `neighbours_stamp`, and `resolve_neighbours`, and `resolve_neighbours` must
/// fail closed (`partial = true`, zero files, zero notes). Once managed by
/// `LocalStore` and closed cleanly, subsequent reads serve from the in-memory
/// cache with ZERO sidecars created.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn neighbours_closed_wal_store_creates_zero_sidecars_and_fails_closed() {
    use keeper_files::read_only::verified_drives;

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_without_rounds(dir.path(), "work", seed_work_neighbours).await;
    let (server, state_dir) = hq.files_state("work").expect("files_state");
    let layout = keeper_files::Layout::under(&state_dir);
    std::fs::create_dir_all(&state_dir).expect("state_dir");

    let drive_dir = dir.path().join("drive-files");
    std::fs::create_dir_all(&drive_dir).expect("drive_dir");

    // Create a closed WAL `files.sqlite` directly with `rusqlite` (bypassing `LocalStore`).
    {
        let conn = rusqlite::Connection::open(&layout.local_db).expect("open raw local_db");
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE drives (
                 server TEXT NOT NULL,
                 domain TEXT NOT NULL,
                 drive TEXT NOT NULL,
                 folder TEXT,
                 release_setting TEXT,
                 release_ttl_ms INTEGER,
                 cursor TEXT,
                 last_scheduled_ms INTEGER,
                 PRIMARY KEY (server, domain, drive)
             );",
        )
        .expect("init raw WAL schema");
        conn.execute(
            "INSERT INTO drives (server, domain, drive, folder) VALUES (?1, 'work', 'files', ?2)",
            rusqlite::params![&server, drive_dir.to_str().unwrap()],
        )
        .expect("seed drive row");
    }

    let wal_path = {
        let mut os = layout.local_db.as_os_str().to_os_string();
        os.push("-wal");
        PathBuf::from(os)
    };
    let shm_path = {
        let mut os = layout.local_db.as_os_str().to_os_string();
        os.push("-shm");
        PathBuf::from(os)
    };
    assert!(!wal_path.exists(), "-wal must be absent after clean close");
    assert!(!shm_path.exists(), "-shm must be absent after clean close");

    let before_state_dir = snapshot_dir_tree(&state_dir);

    assert!(
        verified_drives(&layout, &server, "work").is_err(),
        "closed WAL store outside BindingsCache must fail without creating sidecars"
    );

    let drives = HqDrives::default();
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    drives.set_shell(shell);

    let not_cancelled = AtomicBool::new(false);
    let repo_base_str = drive_dir
        .canonicalize()
        .unwrap()
        .join("Repo")
        .to_str()
        .unwrap()
        .to_owned();
    let query = NeighbourDriveQuery {
        files: vec![NeighbourFileRequest {
            base: repo_base_str,
            relative_path: "CaseFile.rs".to_owned(),
        }],
        notes: vec![
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n_note".to_owned(),
                },
            },
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Path {
                    path: "notes/design.md".to_owned(),
                },
            },
        ],
        subjects: Vec::new(),
    };

    let stamp = drives.neighbours_stamp(&not_cancelled).expect("stamp");
    let reply = drives.resolve_neighbours(&query, &stamp, &not_cancelled);
    assert!(reply.partial, "unread local_db must mark partial");
    assert!(!reply.stale);
    assert_eq!(
        reply.files,
        [None],
        "unread local_db must fail closed on files"
    );
    assert_eq!(
        reply.notes,
        [None, None],
        "unread local_db must fail closed on notes when departure cannot be verified"
    );
    assert!(!wal_path.exists(), "zero -wal sidecar created");
    assert!(!shm_path.exists(), "zero -shm sidecar created");
    assert_eq!(
        snapshot_dir_tree(&state_dir),
        before_state_dir,
        "state_dir must remain byte-for-byte identical with zero sidecars created"
    );

    // Once `LocalStore` manages and cleanly closes the store, the in-memory
    // cache serves verified bindings with zero sidecar creation.
    {
        let files = crate::ports::open_files(&hq, "work").expect("open files");
        files.set_folder("files", &drive_dir).expect("bind drive");
    }
    assert!(!wal_path.exists(), "-wal unlinked on LocalStore drop");
    assert!(!shm_path.exists(), "-shm unlinked on LocalStore drop");
    let before_cached_state = snapshot_dir_tree(&state_dir);

    let DomainBindings::Active(ro) =
        verified_drives(&layout, &server, "work").expect("cached verified_drives")
    else {
        panic!("expected active domain");
    };
    assert!(!ro.incomplete);
    assert_eq!(ro.drives.len(), 1);

    let cached_stamp = drives
        .neighbours_stamp(&not_cancelled)
        .expect("cached_stamp");
    let cached_reply = drives.resolve_neighbours(&query, &cached_stamp, &not_cancelled);
    assert!(!cached_reply.partial && !cached_reply.stale);
    assert!(cached_reply.files[0].is_some());
    assert!(cached_reply.notes[0].is_some());
    assert!(cached_reply.notes[1].is_some());
    assert!(
        !wal_path.exists(),
        "cache hit must create zero -wal sidecar"
    );
    assert!(
        !shm_path.exists(),
        "cache hit must create zero -shm sidecar"
    );
    assert_eq!(
        snapshot_dir_tree(&state_dir),
        before_cached_state,
        "state_dir must stay byte-for-byte identical across cached read-only queries"
    );
}

/// Story 3.3 · B2 Regression Proof:
/// A rebind (both to a distinct shell/Hq and a same-path rebind to the same
/// shell), a replica mutation, or a local bindings mutation occurring during
/// the final stamp/marker read MUST cause `neighbours_stamp` to return `None`
/// and `resolve_neighbours` to return `stale = true` with zero published nodes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn neighbours_rebind_during_final_marker_read_returns_stale() {
    use std::sync::atomic::AtomicUsize;

    use keeper_files::local::LocalStore;

    let dir_a = tempfile::tempdir().unwrap();
    let hq_a = holding_without_rounds(dir_a.path(), "work", seed_work_neighbours).await;
    let mount_a = dir_a.path().join("mount-a");
    {
        let files = crate::ports::open_files(&hq_a, "work").expect("open work a");
        files.set_folder("files", &mount_a).expect("mount a");
    }
    let repo_a_str = mount_a
        .canonicalize()
        .unwrap()
        .join("Repo")
        .to_str()
        .unwrap()
        .to_owned();

    let dir_b = tempfile::tempdir().unwrap();
    let hq_b = holding_without_rounds(dir_b.path(), "work", seed_work_neighbours).await;

    let shell_a: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq_a), dir_a.path())),
        ShellLink::new(),
    ));
    let shell_b: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq_b), dir_b.path())),
        ShellLink::new(),
    ));

    let drives = Arc::new(HqDrives::default());
    drives.set_shell(Arc::clone(&shell_a));

    let query = NeighbourDriveQuery {
        files: vec![NeighbourFileRequest {
            base: repo_a_str,
            relative_path: "CaseFile.rs".to_owned(),
        }],
        notes: vec![NeighbourNoteRequest {
            domain: "work".to_owned(),
            target: NeighbourNoteTarget::Node {
                node_id: "n_note".to_owned(),
            },
        }],
        subjects: Vec::new(),
    };
    let not_cancelled = AtomicBool::new(false);

    // Baseline resolves cleanly when nothing moves.
    let stamp_a = drives.neighbours_stamp(&not_cancelled).expect("stamp_a");
    let baseline = drives.resolve_neighbours(&query, &stamp_a, &not_cancelled);
    assert!(!baseline.stale && !baseline.partial);
    assert!(baseline.files[0].is_some() && baseline.notes[0].is_some());

    // 1. Distinct rebind (shell_a -> shell_b) during `neighbours_stamp` returns `None`.
    {
        let fired = Arc::new(AtomicBool::new(false));
        let drives_hook = Arc::clone(&drives);
        let target = Arc::clone(&shell_b);
        drives.set_after_marker_hook(Some(Arc::new(move || {
            if !fired.swap(true, Ordering::SeqCst) {
                drives_hook.set_shell(Arc::clone(&target));
            }
        })));
        assert_eq!(
            drives.neighbours_stamp(&not_cancelled),
            None,
            "distinct rebind during stamp marker read must return None"
        );
        drives.set_after_marker_hook(None);
    }

    // 2. Distinct rebind (shell_a -> shell_b) during the FINAL marker read of
    //    `resolve_neighbours` returns `stale = true` and publishes nothing.
    {
        drives.set_shell(Arc::clone(&shell_a));
        let stamp_start = drives
            .neighbours_stamp(&not_cancelled)
            .expect("stamp_start");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_hook = Arc::clone(&calls);
        let drives_hook = Arc::clone(&drives);
        let target = Arc::clone(&shell_b);
        drives.set_after_marker_hook(Some(Arc::new(move || {
            if calls_hook.fetch_add(1, Ordering::SeqCst) == 1 {
                drives_hook.set_shell(Arc::clone(&target));
            }
        })));
        let reply = drives.resolve_neighbours(&query, &stamp_start, &not_cancelled);
        drives.set_after_marker_hook(None);
        assert_eq!(calls.load(Ordering::SeqCst), 2, "hook fired on final read");
        assert!(
            reply.stale,
            "distinct rebind during final read must be stale"
        );
        assert_eq!(reply.files, [None]);
        assert_eq!(reply.notes, [None]);
    }

    // 3. Same-path rebind (shell_a -> shell_a) during `neighbours_stamp` AND
    //    during the FINAL marker read of `resolve_neighbours`.
    {
        drives.set_shell(Arc::clone(&shell_a));
        let fired = Arc::new(AtomicBool::new(false));
        let drives_hook = Arc::clone(&drives);
        let same_shell = Arc::clone(&shell_a);
        drives.set_after_marker_hook(Some(Arc::new(move || {
            if !fired.swap(true, Ordering::SeqCst) {
                drives_hook.set_shell(Arc::clone(&same_shell));
            }
        })));
        assert_eq!(
            drives.neighbours_stamp(&not_cancelled),
            None,
            "same-path rebind during stamp marker read must return None"
        );
        drives.set_after_marker_hook(None);

        let stamp_same = drives.neighbours_stamp(&not_cancelled).expect("stamp_same");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_hook = Arc::clone(&calls);
        let drives_hook = Arc::clone(&drives);
        let same_shell = Arc::clone(&shell_a);
        drives.set_after_marker_hook(Some(Arc::new(move || {
            if calls_hook.fetch_add(1, Ordering::SeqCst) == 1 {
                drives_hook.set_shell(Arc::clone(&same_shell));
            }
        })));
        let reply = drives.resolve_neighbours(&query, &stamp_same, &not_cancelled);
        drives.set_after_marker_hook(None);
        assert_eq!(calls.load(Ordering::SeqCst), 2, "hook fired on final read");
        assert!(
            reply.stale,
            "same-path rebind during final marker read must be stale"
        );
        assert_eq!(reply.files, [None]);
        assert_eq!(reply.notes, [None]);
    }

    // 4. Replica row mutation during the FINAL marker read of `resolve_neighbours`.
    {
        drives.set_shell(Arc::clone(&shell_a));
        let stamp_row = drives.neighbours_stamp(&not_cancelled).expect("stamp_row");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_hook = Arc::clone(&calls);
        let source = hq_a.sources()[0].clone();
        drives.set_after_marker_hook(Some(Arc::new(move || {
            if calls_hook.fetch_add(1, Ordering::SeqCst) == 1 {
                let rows_before = source.replica.state().rows;
                let mut row = serde_json::Map::new();
                row.insert("id".to_owned(), json!("n_b2_final_race"));
                row.insert("graph".to_owned(), json!("work"));
                row.insert("kind".to_owned(), json!("Resource"));
                row.insert("title".to_owned(), json!("Race Node"));
                row.insert("description".to_owned(), Value::Null);
                row.insert("description_source_id".to_owned(), Value::Null);
                row.insert("properties".to_owned(), json!("{}"));
                row.insert("lifecycle".to_owned(), json!("active"));
                row.insert("merged_into_id".to_owned(), Value::Null);
                row.insert("revision".to_owned(), json!("1"));
                row.insert("lifecycle_revision".to_owned(), json!("1"));
                row.insert("created_event_id".to_owned(), json!("e_race"));
                row.insert("updated_event_id".to_owned(), json!("e_race"));
                row.insert("author_actor".to_owned(), json!("ana"));
                row.insert("author_client".to_owned(), json!("dev1"));
                source
                    .replica
                    .mutate(vec![keeper_ports::RowOp::Upsert {
                        table: "kg_nodes".to_owned(),
                        values: row,
                        base_version: None,
                    }])
                    .expect("mutate replica during final read");
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                while source.replica.state().rows == rows_before
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        })));
        let drives_run = Arc::clone(&drives);
        let query_run = query.clone();
        let reply = tokio::task::spawn_blocking(move || {
            drives_run.resolve_neighbours(&query_run, &stamp_row, &AtomicBool::new(false))
        })
        .await
        .expect("joined");
        drives.set_after_marker_hook(None);
        assert_eq!(calls.load(Ordering::SeqCst), 2, "hook fired on final read");
        assert!(
            reply.stale,
            "replica row mutation during final marker read must be stale"
        );
        assert_eq!(reply.files, [None]);
        assert_eq!(reply.notes, [None]);
    }

    // 5. LocalStore binding mutation during `neighbours_stamp` returns `None`.
    {
        let (server_a, state_dir_a) = hq_a.files_state("work").expect("files_state a");
        let layout_a = keeper_files::Layout::under(&state_dir_a);
        let fired = Arc::new(AtomicBool::new(false));
        drives.set_after_marker_hook(Some(Arc::new(move || {
            if !fired.swap(true, Ordering::SeqCst) {
                let store =
                    LocalStore::open(&layout_a.local_db, &server_a, "work").expect("open store");
                store
                    .set_volume("files", "vol-b2-race")
                    .expect("mutate binding");
            }
        })));
        assert_eq!(
            drives.neighbours_stamp(&not_cancelled),
            None,
            "local bindings mutation during stamp marker read must return None"
        );
        drives.set_after_marker_hook(None);
    }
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
/// folder on disk. Panics if any entry cannot be read.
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
                let bytes = std::fs::read(&path)
                    .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
                entries.push((rel, false, bytes));
            }
        }
    }
    entries.sort();
    entries
}

fn is_queue_file_name(name: &str) -> bool {
    name.ends_with(".graph-queue")
        || name.ends_with(".graph-queue-wal")
        || name.ends_with(".graph-queue-shm")
        || name.ends_with(".graph-queue-journal")
        || name.ends_with(".graph-queue.tmp")
}

/// Deterministic snapshot of only `*.graph-queue` files and known SQLite/temp
/// sidecars under `root`: filters by exact suffix BEFORE reading so unrelated
/// live SQLite files are never touched, returns empty only when `root` is
/// absent (`NotFound`), and panics on any other metadata or read error.
fn snapshot_queue_tree(root: &Path) -> Vec<(String, Vec<u8>)> {
    match std::fs::symlink_metadata(root) {
        Ok(meta) => {
            assert!(
                meta.is_dir(),
                "queue root {} is not a directory",
                root.display()
            );
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(err) => panic!("queue root metadata {}: {err}", root.display()),
    }
    let mut entries = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for item in std::fs::read_dir(&dir).expect("read queue dir") {
            let path = item.expect("queue dir entry").path();
            let meta = std::fs::symlink_metadata(&path).expect("queue metadata");
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            let is_queue = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(is_queue_file_name);
            if !is_queue {
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .expect("queue under root")
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = std::fs::read(&path)
                .unwrap_or_else(|err| panic!("read queue file {}: {err}", path.display()));
            entries.push((rel, bytes));
        }
    }
    entries.sort();
    entries
}

/// Read an optional queue file: returns `None` only on `NotFound` and panics on
/// any other I/O error so unreadable queues can never pass silently.
fn read_optional_queue(path: &Path) -> Option<Vec<u8>> {
    match std::fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => panic!("read queue file {}: {err}", path.display()),
    }
}

async fn wait_until_live_indexed(companion: &Companion, thread_id: &str) {
    tokio::time::timeout(Duration::from_secs(10), async {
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

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn hex_encode_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Scan every `TEXT` and raw `BLOB` cell across `tables` for raw UTF-8 canary
/// bytes AND lowercase hex-encoded canary strings (zero BLOB blind spot, S9).
fn cv_ad2_assert_no_canaries(conn: &rusqlite::Connection, tables: &[String], canaries: &[&str]) {
    let encoded: Vec<(&str, &[u8], String)> = canaries
        .iter()
        .map(|&c| (c, c.as_bytes(), hex_encode_lower(c.as_bytes())))
        .collect();
    for table in tables {
        let quoted = table.replace('"', "\"\"");
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM \"{quoted}\""))
            .unwrap_or_else(|err| panic!("prepare canary scan of {table}: {err}"));
        let cols = stmt.column_count();
        let mut rows = stmt.query([]).expect("query canary scan");
        while let Some(row) = rows.next().expect("canary row") {
            for idx in 0..cols {
                match row.get_ref(idx).expect("cell ref") {
                    rusqlite::types::ValueRef::Text(bytes) => {
                        let lower_text = String::from_utf8_lossy(bytes).to_ascii_lowercase();
                        for &(canary, raw, ref hex_needle) in &encoded {
                            assert!(
                                !contains_subslice(bytes, raw)
                                    && !lower_text.contains(hex_needle.as_str()),
                                "unsaved canary {canary:?} leaked into TEXT cell of {table}"
                            );
                        }
                    }
                    rusqlite::types::ValueRef::Blob(bytes) => {
                        let blob_hex = hex_encode_lower(bytes);
                        let lower_bytes = bytes.to_ascii_lowercase();
                        for &(canary, raw, ref hex_needle) in &encoded {
                            assert!(
                                !contains_subslice(bytes, raw)
                                    && !blob_hex.contains(hex_needle.as_str())
                                    && !contains_subslice(&lower_bytes, hex_needle.as_bytes()),
                                "unsaved canary {canary:?} leaked into BLOB cell of {table}"
                            );
                        }
                    }
                    rusqlite::types::ValueRef::Null
                    | rusqlite::types::ValueRef::Integer(_)
                    | rusqlite::types::ValueRef::Real(_) => {}
                }
            }
        }
    }
}

/// RFC 6455 §1.3 `Sec-WebSocket-Accept` computation (pure safe Rust SHA-1).
fn ws_accept_key(client_key: &str) -> String {
    use base64::Engine as _;

    const GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    let mut msg = Vec::with_capacity(client_key.len() + GUID.len());
    msg.extend_from_slice(client_key.as_bytes());
    msg.extend_from_slice(GUID);
    let bit_len = (msg.len() as u64) * 8;
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (slot, word) in w[..16].iter_mut().zip(chunk.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k): (u32, u32) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut digest = [0u8; 20];
    digest[0..4].copy_from_slice(&h0.to_be_bytes());
    digest[4..8].copy_from_slice(&h1.to_be_bytes());
    digest[8..12].copy_from_slice(&h2.to_be_bytes());
    digest[12..16].copy_from_slice(&h3.to_be_bytes());
    digest[16..20].copy_from_slice(&h4.to_be_bytes());
    base64::engine::general_purpose::STANDARD.encode(digest)
}

fn try_parse_ws_frame(buf: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    if buf.len() < 2 {
        return None;
    }
    let opcode = buf[0] & 0x0F;
    let masked = (buf[1] & 0x80) != 0;
    let len7 = buf[1] & 0x7F;
    let mut offset = 2usize;
    let payload_len = match len7 {
        0..=125 => usize::from(len7),
        126 => {
            if buf.len() < 4 {
                return None;
            }
            offset = 4;
            usize::from(u16::from_be_bytes([buf[2], buf[3]]))
        }
        127 => {
            if buf.len() < 10 {
                return None;
            }
            offset = 10;
            let raw = u64::from_be_bytes([
                buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8], buf[9],
            ]);
            usize::try_from(raw).ok()?
        }
        _ => return None,
    };
    let mask = if masked {
        if buf.len() < offset + 4 {
            return None;
        }
        let m = [
            buf[offset],
            buf[offset + 1],
            buf[offset + 2],
            buf[offset + 3],
        ];
        offset += 4;
        Some(m)
    } else {
        None
    };
    let total = offset.checked_add(payload_len)?;
    if buf.len() < total {
        return None;
    }
    let mut payload = buf[offset..total].to_vec();
    if let Some(m) = mask {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= m[i % 4];
        }
    }
    buf.drain(..total);
    Some((opcode, payload))
}

async fn ws_next_frame(
    stream: &mut tokio::net::TcpStream,
    buf: &mut Vec<u8>,
) -> Option<(u8, Vec<u8>)> {
    use tokio::io::AsyncReadExt as _;
    loop {
        if let Some(frame) = try_parse_ws_frame(buf) {
            return Some(frame);
        }
        let read = stream.read_buf(buf).await.ok()?;
        if read == 0 {
            return None;
        }
    }
}

async fn ws_write_frame(
    stream: &mut tokio::net::TcpStream,
    opcode: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt as _;
    let mut frame = Vec::with_capacity(payload.len() + 10);
    frame.push(0x80 | (opcode & 0x0F));
    if payload.len() < 126 {
        frame.push(u8::try_from(payload.len()).unwrap_or(0));
    } else if payload.len() <= usize::from(u16::MAX) {
        frame.push(126);
        let len = u16::try_from(payload.len()).unwrap_or(u16::MAX);
        frame.extend_from_slice(&len.to_be_bytes());
    } else {
        frame.push(127);
        let len = u64::try_from(payload.len()).unwrap_or(u64::MAX);
        frame.extend_from_slice(&len.to_be_bytes());
    }
    frame.extend_from_slice(payload);
    stream.write_all(&frame).await?;
    stream.flush().await
}

fn iso_utc_ms(ms: u64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(i64::try_from(ms).unwrap_or(0))
        .expect("timestamp")
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

struct ScriptedThreadData {
    sequence: u64,
    updated_at_ms: u64,
    settled: bool,
    settled_at_ms: Option<u64>,
}

struct ScriptedT3State {
    env_id: String,
    thread_id: String,
    title: String,
    main_workspace: String,
    worktree_root: String,
    pr_repo: String,
    pr_number: u64,
    about_target_uri: Option<String>,
    inner: std::sync::Mutex<ScriptedThreadData>,
    events: tokio::sync::broadcast::Sender<Value>,
    subscribe_thread_calls: std::sync::atomic::AtomicUsize,
    http_transcript_calls: std::sync::atomic::AtomicUsize,
}

impl ScriptedT3State {
    fn thread_json(&self, data: &ScriptedThreadData) -> Value {
        json!({
            "id": self.thread_id,
            "projectId": "p1",
            "title": self.title,
            "status": "idle",
            "createdAt": iso_utc_ms(1_766_400_000_000),
            "updatedAt": iso_utc_ms(data.updated_at_ms),
            "archivedAt": null,
            "settledOverride": if data.settled { Value::String("settled".to_owned()) } else { Value::Null },
            "settledAt": data.settled_at_ms.map(iso_utc_ms),
            "snoozedUntil": null,
            "pinnedAt": null,
            "worktreePath": self.worktree_root,
            "lineage": { "parentThreadId": null, "relationshipToParent": null },
        })
    }

    fn shell_snapshot(&self) -> Value {
        let data = self.inner.lock().unwrap();
        json!({
            "snapshotSequence": data.sequence,
            "projects": [{
                "id": "p1",
                "title": "Canary Workspace",
                "workspaceRoot": self.main_workspace,
                "pinnedAt": null,
                "archivedAt": null,
            }],
            "threads": [self.thread_json(&data)],
            "olderSettled": { "before": null, "counts": [] },
        })
    }

    fn thread_snapshot(&self) -> Value {
        let data = self.inner.lock().unwrap();
        let pr_url = format!(
            "https://github.com/{}/pull/{}",
            self.pr_repo, self.pr_number
        );
        json!({
            "kind": "snapshot",
            "snapshotSequence": data.sequence,
            "projection": {
                "thread": {
                    "id": self.thread_id,
                    "projectId": "p1",
                    "title": self.title,
                    "worktreePath": self.worktree_root,
                    "linkedPullRequest": null,
                    "pullRequests": [{
                        "host": "github.com",
                        "repository": self.pr_repo,
                        "number": self.pr_number,
                        "url": pr_url,
                        "source": "manual",
                        "linkedAt": "2026-12-26T23:37:35.768Z",
                        "snapshot": null,
                    }],
                },
                "checkpointScopes": [{
                    "id": "scope-root-1",
                    "threadId": self.thread_id,
                    "runId": "run-1",
                    "kind": "root_run",
                    "cwd": self.worktree_root,
                }],
                "checkpoints": [{
                    "id": "cp-1",
                    "threadId": self.thread_id,
                    "scopeId": "scope-root-1",
                    "runId": "run-1",
                    "status": "ready",
                    "capturedAt": "2026-12-26T23:37:35.385Z",
                    "filesTotal": 1,
                    "filesOmitted": false,
                    "files": [{ "path": "src/engine.rs", "kind": "modified" }],
                }],
                "visibleTurnItems": [
                    {
                        "position": 0,
                        "visibility": "local",
                        "sourceThreadId": self.thread_id,
                        "item": {
                            "id": "ti-user-1",
                            "threadId": self.thread_id,
                            "runId": "run-1",
                            "type": "user_message",
                            "status": "completed",
                            "createdBy": "user",
                            "creationSource": "web",
                            "createdAt": "2026-12-26T23:37:34.404Z",
                            "completedAt": "2026-12-26T23:37:34.404Z",
                            "text": match &self.about_target_uri {
                            Some(uri) => format!(
                                "About \"CVAD2 Subject Target\" ({uri}):\n\nReview keeper://d/work/node/n-note and keeper://d/work/path/notes/ada.md"
                            ),
                            None => "Review keeper://d/work/node/n-note and keeper://d/work/path/notes/ada.md".to_owned(),
                        },
                        },
                    },
                    {
                        "position": 1,
                        "visibility": "local",
                        "sourceThreadId": self.thread_id,
                        "item": {
                            "id": "ti-cp-1",
                            "threadId": self.thread_id,
                            "runId": "run-1",
                            "type": "checkpoint",
                            "status": "completed",
                            "checkpointId": "cp-1",
                            "scopeId": "scope-root-1",
                            "createdAt": "2026-12-26T23:37:35.385Z",
                            "completedAt": "2026-12-26T23:37:35.385Z",
                            "filesTotal": 1,
                            "filesOmitted": false,
                            "files": [{ "path": "src/engine.rs", "kind": "modified" }],
                        },
                    },
                ],
            },
        })
    }

    fn sequence(&self) -> u64 {
        self.inner.lock().unwrap().sequence
    }

    fn bump_updated_at(&self, updated_at_ms: u64) {
        let mut data = self.inner.lock().unwrap();
        data.sequence += 1;
        data.updated_at_ms = updated_at_ms;
        let event = json!({
            "kind": "thread.updated",
            "location": "active",
            "sequence": data.sequence,
            "thread": self.thread_json(&data),
        });
        drop(data);
        let _ = self.events.send(event);
    }

    fn apply_command(&self, payload: &Value) -> u64 {
        let mut data = self.inner.lock().unwrap();
        data.sequence += 1;
        let seq = data.sequence;
        if payload.get("type").and_then(Value::as_str) == Some("thread.settle") {
            data.settled = true;
            data.settled_at_ms = Some(1_766_400_300_000);
            data.updated_at_ms = 1_766_400_300_000;
            let event = json!({
                "kind": "thread.updated",
                "location": "active",
                "sequence": seq,
                "thread": self.thread_json(&data),
            });
            drop(data);
            let _ = self.events.send(event);
        }
        seq
    }
}

async fn write_http_json(stream: &mut tokio::net::TcpStream, status: u16, body: &Value) {
    use tokio::io::AsyncWriteExt as _;
    let bytes = body.to_string().into_bytes();
    let reason = match status {
        200 => "OK",
        401 => "Unauthorized",
        _ => "Not Found",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&bytes).await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
}

async fn handle_scripted_t3_conn(mut stream: tokio::net::TcpStream, state: Arc<ScriptedT3State>) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let mut buf = Vec::with_capacity(4096);
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 32 * 1024 {
            return;
        }
        let Ok(n) = stream.read_buf(&mut buf).await else {
            return;
        };
        if n == 0 {
            return;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut leftover = buf.split_off(head_end);
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let target = request_line.split(' ').nth(1).unwrap_or_default();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let header = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    let authorized = header("authorization").is_some_and(|v| v.starts_with("Bearer "));

    if header("upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket")) {
        if !authorized {
            write_http_json(
                &mut stream,
                401,
                &json!({"credentialFailureReason": "missing"}),
            )
            .await;
            return;
        }
        let Some(ws_key) = header("sec-websocket-key") else {
            return;
        };
        let accept = ws_accept_key(ws_key);
        let upgrade_reply = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        if stream.write_all(upgrade_reply.as_bytes()).await.is_err()
            || stream.flush().await.is_err()
        {
            return;
        }
        let mut rx = state.events.subscribe();
        let mut shell_sub_id: Option<String> = None;
        loop {
            tokio::select! {
                biased;
                event = rx.recv(), if shell_sub_id.is_some() => {
                    match event {
                        Ok(ev) => {
                            if let Some(ref id) = shell_sub_id {
                                let chunk = json!({
                                    "_tag": "Chunk",
                                    "requestId": id,
                                    "values": [ev],
                                });
                                if ws_write_frame(&mut stream, 0x1, chunk.to_string().as_bytes()).await.is_err() {
                                    break;
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                frame = ws_next_frame(&mut stream, &mut leftover) => {
                    let Some((opcode, payload)) = frame else {
                        break;
                    };
                    match opcode {
                        0x8 => {
                            let _ = ws_write_frame(&mut stream, 0x8, &[]).await;
                            break;
                        }
                        0x9 => {
                            if ws_write_frame(&mut stream, 0xA, &payload).await.is_err() {
                                break;
                            }
                        }
                        0x1 => {
                            let Ok(req) = serde_json::from_slice::<Value>(&payload) else {
                                continue;
                            };
                            if req.get("_tag").and_then(Value::as_str) != Some("Request") {
                                continue;
                            }
                            let id = req.get("id").cloned().unwrap_or(Value::Null);
                            let tag = req.get("tag").and_then(Value::as_str).unwrap_or_default();
                            match tag {
                                "orchestration.subscribeShell" => {
                                    shell_sub_id = id.as_str().map(str::to_owned);
                                    let chunk = json!({
                                        "_tag": "Chunk",
                                        "requestId": id,
                                        "values": [{ "kind": "synchronized" }],
                                    });
                                    if ws_write_frame(&mut stream, 0x1, chunk.to_string().as_bytes()).await.is_err() {
                                        break;
                                    }
                                }
                                "orchestration.subscribeThread" => {
                                    state.subscribe_thread_calls.fetch_add(1, Ordering::SeqCst);
                                    let chunk = json!({
                                        "_tag": "Chunk",
                                        "requestId": id,
                                        "values": [state.thread_snapshot()],
                                    });
                                    if ws_write_frame(&mut stream, 0x1, chunk.to_string().as_bytes()).await.is_err() {
                                        break;
                                    }
                                }
                                "orchestration.getArchivedShellSnapshot" => {
                                    let exit = json!({
                                        "_tag": "Exit",
                                        "requestId": id,
                                        "exit": {
                                            "_tag": "Success",
                                            "value": {
                                                "snapshotSequence": state.sequence(),
                                                "projects": [],
                                                "threads": [],
                                            }
                                        }
                                    });
                                    if ws_write_frame(&mut stream, 0x1, exit.to_string().as_bytes()).await.is_err() {
                                        break;
                                    }
                                }
                                "orchestration.dispatchCommand" => {
                                    let seq = state.apply_command(&req["payload"]);
                                    let exit = json!({
                                        "_tag": "Exit",
                                        "requestId": id,
                                        "exit": { "_tag": "Success", "value": { "sequence": seq } }
                                    });
                                    if ws_write_frame(&mut stream, 0x1, exit.to_string().as_bytes()).await.is_err() {
                                        break;
                                    }
                                }
                                "peerLinks.names" => {
                                    let exit = json!({
                                        "_tag": "Exit",
                                        "requestId": id,
                                        "exit": { "_tag": "Success", "value": { "links": [] } }
                                    });
                                    if ws_write_frame(&mut stream, 0x1, exit.to_string().as_bytes()).await.is_err() {
                                        break;
                                    }
                                }
                                _ => {
                                    let exit = json!({
                                        "_tag": "Exit",
                                        "requestId": id,
                                        "exit": {
                                            "_tag": "Failure",
                                            "cause": [{ "_tag": "Die", "defect": "Unknown tag" }]
                                        }
                                    });
                                    if ws_write_frame(&mut stream, 0x1, exit.to_string().as_bytes()).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        return;
    }

    let path = target.split('?').next().unwrap_or_default();
    if path == "/.well-known/t3/environment" {
        write_http_json(
            &mut stream,
            200,
            &json!({
                "environmentId": state.env_id,
                "serverVersion": "0.1.17",
                "orchestrationProtocolVersion": 2,
                "capabilities": {
                    "threadSettlement": true,
                    "threadSnooze": true,
                    "threadPinning": true,
                    "shellOlderSettled": true,
                },
            }),
        )
        .await;
        return;
    }
    if !authorized {
        write_http_json(
            &mut stream,
            401,
            &json!({"credentialFailureReason": "missing"}),
        )
        .await;
        return;
    }
    if path == "/api/auth/session" {
        write_http_json(
            &mut stream,
            200,
            &json!({
                "authenticated": true,
                "expiresAt": "2030-01-01T00:00:00.000Z",
            }),
        )
        .await;
    } else if path == "/api/orchestration/shell" {
        write_http_json(&mut stream, 200, &state.shell_snapshot()).await;
    } else if path.contains("transcript") || path.contains("threads") {
        state.http_transcript_calls.fetch_add(1, Ordering::SeqCst);
        write_http_json(&mut stream, 404, &json!({})).await;
    } else {
        write_http_json(&mut stream, 404, &json!({})).await;
    }
}

/// Story 3.3 · Upgraded CV/AD-2 SQLite Trigger & Real Isolated Wire Regression Proof:
/// Seeds domain data and mounts the drive FIRST, arms every synced table plus
/// `_syncular_outbox` with persistent SQLite audit triggers and snapshots the local
/// `files.sqlite` ledger BEFORE starting `follow_companion`, drives a REAL isolated
/// loopback scripted T3 server through `keeper_t3::server(...)` + `Companion` +
/// `Runtime` + `LocalDispatcher` (initial `companion.neighbours` with nonempty
/// changed file, note, person AND PR results, live `thread.updated` refresh,
/// `organize(settle)`, `disconnect`, `connect`, and switch off/on reopen), shuts
/// down `follow_companion` COMPLETELY before checking the negative audit (zero
/// audit rows, byte-identical synced tables + outbox, text + raw BLOB + hex canary
/// scan, empty `companion_written`, untouched `local_db` and disk tree), and finally
/// runs an isolated positive control verifying triggers catch `Upsert` + `Delete`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cv_ad2_neighbours_leaves_synced_tables_outbox_history_and_drive_untouched() {
    use std::os::unix::fs::PermissionsExt as _;

    use keeper_runtime::Runtime;
    use keeper_testkit::companion::{FakeClock, MemorySecrets};

    // Sanity-check our pure-Rust RFC 6455 Sec-WebSocket-Accept key derivation.
    assert_eq!(
        ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );

    const CV_AD2_ENV: &str = "20000000-0000-4000-8000-000000000099";
    const UNSAVED_TITLE_CANARY: &str = "CVAD2 unsaved title canary 9f3a";
    const UNSAVED_THREAD_CANARY: &str = "cvad2-unsaved-thread-canary-7c1d";
    const UNSAVED_PR_REPO_CANARY: &str = "canaryorg/cvad2-unsaved-pr-repo";
    const UNSAVED_PR_NUMBER: u64 = 4242;
    const ABOUT_TARGET_NODE: &str = "01JF0000000000000000000001";
    const ABOUT_TARGET_ENTRY: &str = "01JF0000000000000000000101";
    const SAVED_ABOUT_NODE: &str = "01JF0000000000000000000002";
    const SAVED_ABOUT_ENTRY: &str = "01JF0000000000000000000102";
    const SAVED_LINK_NODE: &str = "01JF0000000000000000000003";
    const SAVED_LINK_ENTRY: &str = "01JF0000000000000000000103";
    let about_target_uri = keeper_link_api::node_link("work", ABOUT_TARGET_NODE);

    // 1. Seed ALL domain data AND mount the drive cleanly BEFORE arming or starting follow.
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
        seed_file_entry(
            &conn,
            "work",
            "files",
            ABOUT_TARGET_ENTRY,
            "dir_notes",
            "subject-target.md",
            "file",
            "live",
        );
        seed_file_entry(
            &conn,
            "work",
            "files",
            SAVED_ABOUT_ENTRY,
            "dir_notes",
            "saved-about.md",
            "file",
            "live",
        );
        seed_file_entry(
            &conn,
            "work",
            "files",
            SAVED_LINK_ENTRY,
            "dir_notes",
            "saved-link.md",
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

        let target_props = json!({
            "okf:type": "note",
            "$locator": {"kind": "internal", "locator": format!("files:work/{ABOUT_TARGET_ENTRY}")},
        })
        .to_string();
        seed_kg_node(
            &conn,
            "work",
            ABOUT_TARGET_NODE,
            "Resource",
            "CVAD2 Subject Target",
            &target_props,
            "active",
            None,
        );
        seed_kg_file_ref(
            &conn,
            "work",
            ABOUT_TARGET_ENTRY,
            ABOUT_TARGET_NODE,
            "Resource",
        );

        let saved_about_props = json!({
            "okf:type": "Chat Log",
            "$locator": {"kind": "internal", "locator": format!("files:work/{SAVED_ABOUT_ENTRY}")},
            "okf:extra": {
                "t3_environment": "env-saved-ctrl",
                "t3_project": "org/ctrl",
                "t3_thread": "thread-saved-about-ctrl",
                "part": 1,
                "t3_about": [keeper_link_api::node_link("work", ABOUT_TARGET_NODE)],
            },
        })
        .to_string();
        seed_kg_node(
            &conn,
            "work",
            SAVED_ABOUT_NODE,
            "Resource",
            "Saved About Control",
            &saved_about_props,
            "active",
            None,
        );
        seed_kg_file_ref(
            &conn,
            "work",
            SAVED_ABOUT_ENTRY,
            SAVED_ABOUT_NODE,
            "Resource",
        );

        let saved_link_props = json!({
            "okf:type": "Chat Log",
            "$locator": {"kind": "internal", "locator": format!("files:work/{SAVED_LINK_ENTRY}")},
            "okf:extra": {
                "t3_environment": "env-saved-ctrl",
                "t3_project": "org/ctrl",
                "t3_thread": "thread-saved-link-ctrl",
                "part": 1,
            },
        })
        .to_string();
        seed_kg_node(
            &conn,
            "work",
            SAVED_LINK_NODE,
            "Resource",
            "Saved Link Control",
            &saved_link_props,
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", SAVED_LINK_ENTRY, SAVED_LINK_NODE, "Resource");
        conn.execute(
            "INSERT INTO kg_edges (id, graph, from_id, to_id, type, properties, lifecycle, \
             revision, created_event_id, updated_event_id, author_actor, author_client, \
             _syncular_version) VALUES ('01JF0000000000000000000201', 'work', ?1, ?2, \
             'okf:links_to', '{}', 'active', '1', 'e1', 'e1', 'ana', 'dev1', 1)",
            rusqlite::params![SAVED_LINK_NODE, ABOUT_TARGET_NODE],
        )
        .expect("seed okf:links_to edge");
    })
    .await;

    let drive_folder = dir.path().join("work-files");
    {
        let files = crate::ports::open_files(&hq, "work").expect("opens");
        files
            .set_folder("files", &drive_folder)
            .expect("mounts drive");
    }
    let canonical_drive = drive_folder.canonicalize().unwrap();
    let main_workspace_str = canonical_drive.join("main").to_str().unwrap().to_owned();
    let worktree_root_str = canonical_drive.join("repo").to_str().unwrap().to_owned();

    // 2. Snapshot EVERY synced table + `_syncular_outbox`, install persistent
    //    `AFTER INSERT/UPDATE/DELETE` audit triggers, AND snapshot `local_db` and
    //    the drive directory tree BEFORE starting `follow_companion`!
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
    let graph_queue_path =
        keeper_hq_client::databases::graph_queue(dir.path(), &server_url, "work", "ana");
    let before_graph_queue_exists = graph_queue_path.exists();
    let before_graph_queue_bytes = read_optional_queue(&graph_queue_path);
    let servers_root = dir.path().join("hq").join("servers");
    let before_graph_queues = snapshot_queue_tree(&servers_root);
    let collect_paths = |root: &Path| -> Vec<String> {
        let mut paths = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(cur) = stack.pop() {
            if let Ok(read) = std::fs::read_dir(&cur) {
                for entry in read.flatten() {
                    let p = entry.path();
                    let rel = p
                        .strip_prefix(root)
                        .expect("under root")
                        .to_string_lossy()
                        .replace('\\', "/");
                    paths.push(rel);
                    if p.is_dir() {
                        stack.push(p);
                    }
                }
            }
        }
        paths.sort();
        paths
    };
    let before_hq_store_paths = collect_paths(&servers_root);
    let marker_dir_before = snapshot_dir_tree(&canonical_drive.join(".keeper-sync"));
    cv_ad2_install_triggers(&audit_conn, &tables);
    assert!(cv_ad2_audit_rows(&audit_conn).is_empty());

    let (_, state_dir) = hq.files_state("work").expect("files_state");
    let local_db_path = keeper_files::Layout::under(&state_dir).local_db;
    let before_state_dir_paths = collect_paths(&state_dir);
    let local_tables = vec!["drives".to_owned(), "meta".to_owned(), "seen".to_owned()];
    let snapshot_local_db = || {
        let uri = format!(
            "file:{}?mode=ro&immutable=1",
            local_db_path.to_str().expect("utf8 local_db path")
        );
        let conn = rusqlite::Connection::open_with_flags(
            &uri,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
        )
        .expect("open local_db ro immutable");
        cv_ad2_snapshot_tables(&conn, &local_tables)
    };
    let before_local_db = snapshot_local_db();
    assert_eq!(
        collect_paths(&state_dir),
        before_state_dir_paths,
        "immutable local_db snapshot itself must not create WAL/SHM sidecars"
    );

    // 3. Start a real isolated loopback HTTP+WS scripted T3 server with a trusted
    //    `T3_HOME` + fake CLI script (outside world-writable `/tmp`), wired into
    //    real `keeper_t3::server(...)` with `MemorySecrets` holding the token and
    //    ZERO consent.
    let exe_dir = std::env::current_exe()
        .expect("test exe")
        .parent()
        .expect("exe parent")
        .canonicalize()
        .expect("canonical exe dir");
    let t3_dir = tempfile::Builder::new()
        .prefix("keeper-daemon-t3-")
        .tempdir_in(&exe_dir)
        .expect("trusted t3 scratch dir");
    let t3_home = t3_dir.path().join("home");
    let t3_userdata = t3_home.join("userdata");
    let t3_bin = t3_dir.path().join("bin");
    std::fs::create_dir_all(&t3_userdata).expect("userdata");
    std::fs::create_dir_all(&t3_bin).expect("bin");
    let cli_path = t3_bin.join("t3");
    let cli_script = r#"#!/bin/sh
case "$1 $2 $3" in
  "auth session issue")
    printf '%s\n' '{"token":"cvad2-reconnected-token","sessionId":"20000000-0000-4000-8000-000000000044","scopes":["orchestration:read","orchestration:operate"],"expiresAt":"2030-01-01T00:00:00.000Z","client":{"label":"keeper"}}'
    ;;
  "auth session list")
    printf '[]\n'
    ;;
  "auth session revoke")
    exit 0
    ;;
  *)
    exit 0
    ;;
esac
"#;
    std::fs::write(&cli_path, cli_script).expect("write fake cli");
    for path in [t3_dir.path(), &t3_home, &t3_userdata, &t3_bin, &cli_path] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).expect("chmod 700");
    }

    let (events_tx, _) = tokio::sync::broadcast::channel::<Value>(32);
    let t3_state = Arc::new(ScriptedT3State {
        env_id: CV_AD2_ENV.to_owned(),
        thread_id: UNSAVED_THREAD_CANARY.to_owned(),
        title: UNSAVED_TITLE_CANARY.to_owned(),
        main_workspace: main_workspace_str,
        worktree_root: worktree_root_str,
        pr_repo: UNSAVED_PR_REPO_CANARY.to_owned(),
        pr_number: UNSAVED_PR_NUMBER,
        about_target_uri: Some(about_target_uri),
        inner: std::sync::Mutex::new(ScriptedThreadData {
            sequence: 10,
            updated_at_ms: 1_766_400_100_000,
            settled: false,
            settled_at_ms: None,
        }),
        events: events_tx,
        subscribe_thread_calls: std::sync::atomic::AtomicUsize::new(0),
        http_transcript_calls: std::sync::atomic::AtomicUsize::new(0),
    });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback T3 listener");
    let t3_port = listener.local_addr().expect("local addr").port();
    let runtime_file = t3_userdata.join("server-runtime.json");
    std::fs::write(
        &runtime_file,
        json!({
            "pid": std::process::id(),
            "host": "127.0.0.1",
            "port": t3_port,
            "origin": format!("http://127.0.0.1:{t3_port}"),
        })
        .to_string(),
    )
    .expect("write server-runtime.json");
    std::fs::set_permissions(&runtime_file, std::fs::Permissions::from_mode(0o600))
        .expect("chmod 600");

    let (t3_stop_tx, mut t3_stop_rx) = tokio::sync::watch::channel(false);
    let t3_server_task = tokio::spawn({
        let state = Arc::clone(&t3_state);
        async move {
            loop {
                tokio::select! {
                    biased;
                    _ = t3_stop_rx.changed() => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break; };
                        let state = Arc::clone(&state);
                        let mut conn_stop = t3_stop_rx.clone();
                        tokio::spawn(async move {
                            tokio::select! {
                                _ = conn_stop.changed() => {}
                                _ = handle_scripted_t3_conn(stream, state) => {}
                            }
                        });
                    }
                }
            }
        }
    });

    let secrets = Arc::new(MemorySecrets::default());
    secrets
        .set(
            &format!("companion/{CV_AD2_ENV}"),
            &json!({
                "token": "cvad2-initial-token",
                "sessionId": "20000000-0000-4000-8000-000000000043",
                "scopes": ["orchestration:read", "orchestration:operate"],
                "expiresAtMs": 1_893_456_000_000_u64,
                "window": null,
                "revoked": false,
                "owed": [],
            })
            .to_string(),
        )
        .expect("seed MemorySecrets");

    let clock = FakeClock::at(1_766_400_500_000);
    let t3_provider = keeper_t3::server(keeper_t3::Config {
        environment: keeper_t3::Environment {
            cli: Some(cli_path),
            home: Some(t3_home),
            t3_home: None,
            user_home: None,
            path: None,
        },
        secrets: Arc::clone(&secrets) as Arc<dyn Secrets>,
        clock: Arc::new(clock.clone()),
    });

    // Real `wire/state.db` with companion enabled and ZERO consent.
    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();
    let snapshot_state_db_settings = || {
        store
            .sql(|conn| {
                let mut stmt = conn.prepare("SELECT key, value FROM settings ORDER BY key")?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .expect("snapshot wire_settings")
    };
    let before_state_settings = snapshot_state_db_settings();

    let drives = Arc::new(HqDrives::default());
    {
        let c = clock.clone();
        drives.set_about_clock(Some(Arc::new(move || c.now_ms())));
    }
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    drives.set_shell(shell);

    let companion = Companion::new(Lent {
        server: t3_provider,
        switch: Arc::new(StateSwitch(Some(StateHandle::Slot(slot)))),
        redactor: Arc::new(KeeperRedactor),
        clock: Arc::new(clock.clone()),
        history: Arc::new(StateHistory(Some(StateHandle::Slot(slot)))),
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

    // 4. Start `follow_companion` AFTER triggers and snapshots are armed!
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
            "environmentId": CV_AD2_ENV,
            "threadId": UNSAVED_THREAD_CANARY,
        })
    };

    // `holding_linked` runs a live `SyncularReplica` against unreachable
    // `TEST_SERVER`: its periodic offline backoff round writes its status and
    // so advances `source_write_gen`, legitimately returning `neighbours_busy`
    // if it falls into the WS round-trip. `replica.state().rows` tells of it
    // only once the round is over. Retry ONLY when the source was written
    // during the call, once that round is over, and assert exact per-attempt wire subscription deltas.
    let was_written =
        |gen_before: u64, gen_after: u64| gen_after != gen_before || (gen_before & 1) != 0;
    let work_replica = hq.replica("work").expect("work replica");
    let call_neighbours = |label: &'static str| {
        let dispatcher = &dispatcher;
        let clock = clock.clone();
        let input = neighbours_input();
        let t3_state = Arc::clone(&t3_state);
        let work_replica = Arc::clone(&work_replica);
        async move {
            for attempt in 0..3 {
                let gen_before = work_replica.source_write_gen();
                let calls_before = t3_state.subscribe_thread_calls.load(Ordering::SeqCst);
                match dispatcher
                    .call(keeper_companion_api::NEIGHBOURS, input.clone())
                    .await
                {
                    Ok(reply) => {
                        let calls_delta =
                            t3_state.subscribe_thread_calls.load(Ordering::SeqCst) - calls_before;
                        assert_eq!(
                            calls_delta, 1,
                            "{label}: a successful cold lookup must issue exactly one subscribeThread read"
                        );
                        return reply;
                    }
                    Err(err) if err.reason == "neighbours_busy" && attempt < 2 => {
                        let calls_delta =
                            t3_state.subscribe_thread_calls.load(Ordering::SeqCst) - calls_before;
                        assert!(
                            calls_delta <= 1,
                            "{label}: a busy attempt must issue at most one subscribeThread read"
                        );
                        let gen_after = work_replica.source_write_gen();
                        assert!(
                            was_written(gen_before, gen_after),
                            "{label}: unexpected neighbours_busy while nothing wrote the source (generation {gen_before})"
                        );
                        round_over(&work_replica).await;
                        clock.advance(35_000);
                    }
                    Err(err) => panic!("{label}: {err:?}"),
                }
            }
            unreachable!("bounded retry loop returns or panics");
        }
    };

    let about_input = || {
        json!({
            "server": crate::test_support::TEST_SERVER,
            "domain": "work",
            "nodeId": ABOUT_TARGET_NODE,
        })
    };
    let last_about_gen = Arc::new(std::sync::atomic::AtomicU64::new(
        work_replica.source_write_gen(),
    ));
    let call_about_node = |label: &'static str| {
        let dispatcher = &dispatcher;
        let clock = clock.clone();
        let input = about_input();
        let t3_state = Arc::clone(&t3_state);
        let work_replica = Arc::clone(&work_replica);
        let last_about_gen = Arc::clone(&last_about_gen);
        async move {
            for attempt in 0..4 {
                let gen_before = work_replica.source_write_gen();
                let prev_gen = last_about_gen.load(Ordering::SeqCst);
                if gen_before != prev_gen {
                    // `holding_linked`'s offline backoff wrote the source; advance
                    // the deterministic clock past the 5 s `t3_about` rebuild
                    // cooldown so saved controls are not transiently partial.
                    clock.advance(5_100);
                }
                let sub_before = t3_state.subscribe_thread_calls.load(Ordering::SeqCst);
                let http_before = t3_state.http_transcript_calls.load(Ordering::SeqCst);
                match dispatcher
                    .call(keeper_companion_api::ABOUT_NODE, input.clone())
                    .await
                {
                    Ok(reply) => {
                        assert_eq!(
                            t3_state.subscribe_thread_calls.load(Ordering::SeqCst),
                            sub_before,
                            "{label}: companion.about_node must make ZERO subscribeThread calls"
                        );
                        assert_eq!(
                            t3_state.http_transcript_calls.load(Ordering::SeqCst),
                            http_before,
                            "{label}: companion.about_node must make ZERO HTTP transcript calls"
                        );
                        let gen_after = work_replica.source_write_gen();
                        last_about_gen.store(gen_after, Ordering::SeqCst);
                        if reply["partial"] == true
                            && was_written(gen_before, gen_after)
                            && attempt < 3
                        {
                            clock.advance(5_100);
                            continue;
                        }
                        return reply;
                    }
                    Err(err) if err.reason == "neighbours_busy" && attempt < 3 => {
                        assert_eq!(
                            t3_state.subscribe_thread_calls.load(Ordering::SeqCst),
                            sub_before,
                            "{label}: busy about_node must make ZERO subscribeThread calls"
                        );
                        let gen_after = work_replica.source_write_gen();
                        assert!(
                            was_written(gen_before, gen_after),
                            "{label}: unexpected neighbours_busy while nothing wrote the source (generation {gen_before})"
                        );
                        round_over(&work_replica).await;
                        last_about_gen.store(gen_after, Ordering::SeqCst);
                        clock.advance(5_100);
                    }
                    Err(err) => panic!("{label}: {err:?}"),
                }
            }
            unreachable!("bounded retry loop returns or panics");
        }
    };

    // 5a. Initial read through the real wire -> `keeper-t3` -> `Companion` -> `HqDrives`.
    let first = call_neighbours("initial companion.neighbours").await;
    assert_nonempty_neighbours(&first);
    let calls_after_initial = t3_state.subscribe_thread_calls.load(Ordering::SeqCst);
    assert!(
        calls_after_initial >= 1,
        "opening wire subscribeThread snapshot must be read"
    );

    // 5a-ii. Reverse `companion.about_node` on `ABOUT_TARGET_NODE` sees the
    //        positive unsaved subject canary AND both saved control rows with ZERO T3 calls!
    let about_connected = call_about_node("initial companion.about_node").await;
    let about_rows = about_connected["rows"].as_array().expect("about rows");
    assert!(
        about_rows.iter().any(|r| {
            r["environmentId"] == CV_AD2_ENV
                && r["threadId"] == UNSAVED_THREAD_CANARY
                && r["title"] == UNSAVED_TITLE_CANARY
                && r["relation"] == "about"
                && r["savedNodeId"].is_null()
                && r["live"].is_object()
        }),
        "connected about_node must include positive unsaved live subject canary: {about_connected}"
    );
    assert!(
        about_rows.iter().any(|r| {
            r["threadId"] == "thread-saved-about-ctrl"
                && r["relation"] == "about"
                && r["savedNodeId"] == SAVED_ABOUT_NODE
                && r["live"].is_null()
        }),
        "connected about_node must include saved t3_about control: {about_connected}"
    );
    assert!(
        about_rows.iter().any(|r| {
            r["threadId"] == "thread-saved-link-ctrl"
                && r["relation"] == "links_here"
                && r["savedNodeId"] == SAVED_LINK_NODE
                && r["live"].is_null()
        }),
        "connected about_node must include saved okf:links_to control: {about_connected}"
    );

    // Repeat `companion.about_node` after 250 ms cooldown: still zero T3 calls!
    clock.advance(500);
    let about_repeat = call_about_node("repeat companion.about_node").await;
    assert_eq!(about_repeat["rows"], about_connected["rows"]);

    // 5b. Refresh after live `thread.updated` over WS and cooldown advance.
    t3_state.bump_updated_at(1_766_400_200_000);
    tokio::time::timeout(Duration::from_secs(5), async {
        while companion.listing(|l| {
            l.thread(UNSAVED_THREAD_CANARY)
                .is_none_or(|t| t.updated_at_ms != 1_766_400_200_000)
        }) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("updated row indexed over live WS");
    // The conversation went on: the unsaved subject stays, and stands as its row
    // does now, without anything read again over the wire!
    clock.advance(500);
    let about_after_update = call_about_node("about_node after thread.updated").await;
    assert!(
        about_after_update["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .any(|r| r["threadId"] == UNSAVED_THREAD_CANARY
                && r["live"]["updatedAtMs"] == 1_766_400_200_000_u64),
        "thread.updated must keep the unsaved subject and show its row: {about_after_update}"
    );
    assert_eq!(
        t3_state.subscribe_thread_calls.load(Ordering::SeqCst),
        calls_after_initial
    );

    clock.advance(35_000);
    let refreshed = call_neighbours("refreshed companion.neighbours").await;
    assert_nonempty_neighbours(&refreshed);
    assert!(
        t3_state.subscribe_thread_calls.load(Ordering::SeqCst) > calls_after_initial,
        "refresh triggered a subsequent wire subscribeThread snapshot read"
    );

    // 5c. Settle over real WS `orchestration.dispatchCommand`, then re-read neighbours.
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
    let settled = call_neighbours("neighbours after settle").await;
    assert_nonempty_neighbours(&settled);

    // 5d. Disconnect (real CLI revoke) -> neighbours refused, while about_node
    //     permits a fresh saved-only read with zero live unsaved canary -> reconnect -> resolves.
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
    clock.advance(500);
    let about_disconnected = call_about_node("about_node saved-only while disconnected").await;
    let disc_rows = about_disconnected["rows"].as_array().expect("disc rows");
    assert_eq!(
        disc_rows.len(),
        2,
        "only saved controls while disconnected: {about_disconnected}"
    );
    assert!(
        disc_rows
            .iter()
            .all(|r| r["live"].is_null() && r["threadId"] != UNSAVED_THREAD_CANARY),
        "disconnected about_node must omit live unsaved canary: {about_disconnected}"
    );

    dispatcher
        .call(keeper_companion_api::CONNECT, json!({}))
        .await
        .expect("reconnect");
    wait_until_live_indexed(&companion, UNSAVED_THREAD_CANARY).await;
    clock.advance(35_000);
    let reconnected = call_neighbours("neighbours after reconnect").await;
    assert_nonempty_neighbours(&reconnected);

    // 5e. Switch off -> both neighbours and about_node refused -> reopen -> both resolve.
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
    assert_eq!(
        dispatcher
            .call(keeper_companion_api::ABOUT_NODE, about_input())
            .await
            .expect_err("about_node refused while switch is off")
            .reason,
        "off"
    );
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();
    wait_until_live_indexed(&companion, UNSAVED_THREAD_CANARY).await;
    clock.advance(35_000);
    let reopened = call_neighbours("neighbours after switch reopen").await;
    assert_nonempty_neighbours(&reopened);
    clock.advance(500);
    let about_reopened = call_about_node("about_node after switch reopen").await;
    assert!(
        about_reopened["rows"]
            .as_array()
            .expect("reopened rows")
            .iter()
            .any(|r| r["threadId"] == UNSAVED_THREAD_CANARY && r["live"].is_object()),
        "reopened about_node must include rechecked live subject: {about_reopened}"
    );

    // 6. Shut down `follow_companion` COMPLETELY BEFORE running negative CV/AD-2 assertions!
    quit.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), following)
        .await
        .expect("companion follower stopped")
        .expect("no panic");

    // ── CV/AD-2 negative audit assertions ──────────────────────────────────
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
    cv_ad2_assert_no_canaries(
        &audit_conn,
        &tables,
        &[
            UNSAVED_TITLE_CANARY,
            UNSAVED_THREAD_CANARY,
            UNSAVED_PR_REPO_CANARY,
        ],
    );
    assert!(
        StateHistory(Some(StateHandle::Slot(slot)))
            .all_written(CV_AD2_ENV)
            .expect("reads companion_written")
            .is_empty(),
        "companion_written must remain empty with no consent"
    );
    assert_eq!(
        snapshot_local_db(),
        before_local_db,
        "local files.sqlite (drives/meta/seen) must remain byte-for-byte identical"
    );
    assert_eq!(
        snapshot_dir_tree(&canonical_drive),
        before_drive_tree,
        "drive tree on disk must remain unchanged"
    );
    assert_eq!(
        graph_queue_path.exists(),
        before_graph_queue_exists,
        "standalone graph intent queue existence beside the replica must be unchanged"
    );
    assert_eq!(
        read_optional_queue(&graph_queue_path),
        before_graph_queue_bytes,
        "standalone graph intent queue bytes beside the replica must be unchanged"
    );
    assert_eq!(
        snapshot_queue_tree(&servers_root),
        before_graph_queues,
        "all *.graph-queue files under hq/servers/ must remain byte-for-byte identical"
    );
    assert_eq!(
        snapshot_state_db_settings(),
        before_state_settings,
        "wire/state.db settings must remain identical"
    );
    assert!(
        StateHistory(Some(StateHandle::Slot(slot)))
            .consents(CV_AD2_ENV)
            .expect("reads companion_consents")
            .is_empty(),
        "companion_consents must remain empty"
    );
    assert_eq!(
        collect_paths(&servers_root),
        before_hq_store_paths,
        "hq/servers/ store paths and WAL/SHM inventory must remain identical"
    );
    assert_eq!(
        collect_paths(&state_dir),
        before_state_dir_paths,
        "files state_dir store paths and WAL/SHM inventory must remain identical"
    );
    assert_eq!(
        snapshot_dir_tree(&canonical_drive.join(".keeper-sync")),
        marker_dir_before,
        ".keeper-sync marker inventory must remain byte-for-byte identical"
    );
    assert_eq!(
        t3_state.http_transcript_calls.load(Ordering::SeqCst),
        0,
        "zero HTTP transcript calls across the entire run"
    );

    // ── Isolated positive control (AFTER negative audit): real replica write
    //    MUST fire the trigger detector (including write-then-delete) ────────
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

    t3_stop_tx.send_replace(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), t3_server_task).await;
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
                    about_subject: None,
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
    drives.set_shell(shell);
    let drive_id = format!("files:{}/work/files", crate::test_support::TEST_SERVER);

    let companion = Companion::new(Lent {
        server: Some(Arc::new(server)),
        switch: Arc::new(StateSwitch(Some(StateHandle::Slot(slot)))),
        redactor: Arc::new(KeeperRedactor),
        clock: Arc::new(SystemClock),
        history: Arc::new(StateHistory(Some(StateHandle::Slot(slot)))),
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

    let written = StateHistory(Some(StateHandle::Slot(slot)))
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

/// Story 3.3 · B1 Keyed-Lock / Ownership-Loss Cache Invalidation Proof:
/// Clearing the read-only bindings cache (simulating keyed lock or loss of
/// store ownership) and invalidating one store path must both force
/// `resolve_neighbours` to fail closed (`partial = true`, zero files, zero
/// notes) with zero `-wal`/`-shm` sidecars created, and must advance
/// `neighbours_stamp`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn neighbours_clear_bindings_cache_fails_closed_with_zero_sidecars_and_updates_stamp() {
    use keeper_files::local::LocalStore;
    use keeper_files::read_only::{clear_bindings_cache, invalidate_bindings};

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_without_rounds(dir.path(), "work", seed_work_neighbours).await;
    let (server, state_dir) = hq.files_state("work").expect("files_state");
    let layout = keeper_files::Layout::under(&state_dir);

    let drive_dir = dir.path().join("drive-files");
    {
        let files = crate::ports::open_files(&hq, "work").expect("open files");
        files.set_folder("files", &drive_dir).expect("bind drive");
    }

    let wal_path = {
        let mut os = layout.local_db.as_os_str().to_os_string();
        os.push("-wal");
        PathBuf::from(os)
    };
    let shm_path = {
        let mut os = layout.local_db.as_os_str().to_os_string();
        os.push("-shm");
        PathBuf::from(os)
    };
    assert!(!wal_path.exists(), "-wal unlinked on LocalStore drop");
    assert!(!shm_path.exists(), "-shm unlinked on LocalStore drop");

    let drives = HqDrives::default();
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    drives.set_shell(shell);

    let not_cancelled = AtomicBool::new(false);
    let repo_base_str = drive_dir
        .canonicalize()
        .unwrap()
        .join("Repo")
        .to_str()
        .unwrap()
        .to_owned();
    let query = NeighbourDriveQuery {
        files: vec![NeighbourFileRequest {
            base: repo_base_str,
            relative_path: "CaseFile.rs".to_owned(),
        }],
        notes: vec![
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n_note".to_owned(),
                },
            },
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Path {
                    path: "notes/design.md".to_owned(),
                },
            },
        ],
        subjects: Vec::new(),
    };

    let stamp_before = drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp_before");
    let rev_before = drives.binding_revision();
    let baseline = drives.resolve_neighbours(&query, &stamp_before, &not_cancelled);
    assert!(!baseline.partial && !baseline.stale);
    assert!(baseline.files[0].is_some());
    assert!(baseline.notes[0].is_some());
    assert!(baseline.notes[1].is_some());

    let before_state_dir = snapshot_dir_tree(&state_dir);

    // 1. Whole-cache clear (keyed lock transition) fails closed with zero sidecars.
    clear_bindings_cache();
    assert!(
        drives.binding_revision() > rev_before,
        "clearing bindings cache must advance binding_revision"
    );
    let stamp_after_clear = drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp_after_clear");
    assert_ne!(
        stamp_after_clear, stamp_before,
        "clearing bindings cache must change neighbours_stamp"
    );
    let reply_after_clear = drives.resolve_neighbours(&query, &stamp_after_clear, &not_cancelled);
    assert!(
        reply_after_clear.partial && !reply_after_clear.stale,
        "cleared bindings cache must fail closed as partial: {reply_after_clear:?}"
    );
    assert_eq!(reply_after_clear.files, [None]);
    assert_eq!(reply_after_clear.notes, [None, None]);
    assert!(!wal_path.exists(), "zero -wal sidecar created after clear");
    assert!(!shm_path.exists(), "zero -shm sidecar created after clear");
    assert_eq!(
        snapshot_dir_tree(&state_dir),
        before_state_dir,
        "state_dir must stay byte-for-byte identical after clear"
    );

    // 2. Re-opening and closing `LocalStore` republishes the snapshot; per-path
    //    `invalidate_bindings` then fails closed with zero sidecars as well.
    {
        let _store = LocalStore::open(&layout.local_db, &server, "work").expect("reopen store");
    }
    assert!(!wal_path.exists() && !shm_path.exists());
    let before_reopened_state = snapshot_dir_tree(&state_dir);
    let rev_reopened = drives.binding_revision();
    let written = || hq.sources()[0].replica.source_write_gen();
    let gen_reopened = written();
    let stamp_reopened = drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp_reopened");
    let reopened = drives.resolve_neighbours(&query, &stamp_reopened, &not_cancelled);
    assert!(
        !reopened.partial && !reopened.stale,
        "written {gen_reopened} -> {}: {reopened:?}",
        written()
    );
    assert!(reopened.files[0].is_some());
    assert!(reopened.notes[0].is_some());

    invalidate_bindings(&layout.local_db);
    assert!(
        drives.binding_revision() > rev_reopened,
        "invalidate_bindings must advance binding_revision"
    );
    let stamp_after_inv = drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp_after_inv");
    assert_ne!(
        stamp_after_inv, stamp_reopened,
        "invalidate_bindings must change neighbours_stamp"
    );
    let reply_after_inv = drives.resolve_neighbours(&query, &stamp_after_inv, &not_cancelled);
    assert!(reply_after_inv.partial && !reply_after_inv.stale);
    assert_eq!(reply_after_inv.files, [None]);
    assert_eq!(reply_after_inv.notes, [None, None]);
    assert!(!wal_path.exists() && !shm_path.exists());
    assert_eq!(snapshot_dir_tree(&state_dir), before_reopened_state);
}

/// Story 3.3 · B2/M2 Replica File-Visibility Watcher Proof (parent lifecycle):
/// A replica-only `files_entries` parent lifecycle change (with zero
/// `held_drives` change and zero `kg_nodes` change) MUST bump
/// `companion.notices().drives_revision()` and invalidate cached neighbours,
/// while an unrelated table mutation (`actors`) does not spuriously bump
/// `drives_revision()`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watch_drives_bumps_drives_revision_on_parent_lifecycle_and_ignores_unrelated_rows() {
    use keeper_ports::companion::{NeighbourCheckpointFile, NeighbourFacts, WorktreeBase};
    use keeper_runtime::Runtime;
    use keeper_testkit::companion::ENVIRONMENT as FAKE_ENV;

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_without_rounds(dir.path(), "work", seed_work_neighbours).await;
    let drive_dir = dir.path().join("watch-files");
    {
        let files = crate::ports::open_files(&hq, "work").expect("open files");
        files.set_folder("files", &drive_dir).expect("bind drive");
    }
    let repo_base_str = drive_dir
        .canonicalize()
        .unwrap()
        .join("Repo")
        .to_str()
        .unwrap()
        .to_owned();

    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let thread_id = "watch-parent-lifecycle-1";
    let row = ThreadRecord {
        id: thread_id.to_owned(),
        project_id: "p1".to_owned(),
        title: "Parent Lifecycle Watch".to_owned(),
        created_at_ms: 1_766_400_000_000,
        updated_at_ms: 1_766_400_100_000,
        ..ThreadRecord::default()
    };
    let facts = NeighbourFacts {
        worktree: WorktreeBase::Absent,
        checkpoint_files: vec![NeighbourCheckpointFile {
            scope_cwd: repo_base_str.clone(),
            path: "CaseFile.rs".to_owned(),
            at_ms: 1_766_400_100_000,
        }],
        pulls: Vec::new(),
        note_tokens: Vec::new(),
        explicit_subjects: Vec::new(),
        subjects_partial: false,
        partial: false,
    };
    let server = FakeCompanionServer::new(Script {
        projects: vec![ProjectRecord {
            id: "p1".to_owned(),
            title: "Work".to_owned(),
            workspace_root: Some(repo_base_str.clone()),
            pinned_at_ms: None,
            archived: false,
        }],
        threads: vec![row.clone()],
        neighbour_facts: std::collections::BTreeMap::from([(row.id.clone(), facts)]),
        ..Script::connected()
    });

    let host = Arc::new(CompanionHost::new(
        Some(StateHandle::Slot(slot)),
        Some(Arc::new(server)),
    ));
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    host.bound(&shell);

    let (_, dispatcher) = Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![keeper_runtime::app_module(), host.module()],
    )
    .expect("runtime builds");

    let (quit, watching) = tokio::sync::watch::channel(false);
    let follow_task = tokio::spawn({
        let companion = Arc::clone(host.companion());
        let mut stop = watching.clone();
        async move {
            companion
                .follow(async move {
                    let _ = stop.wait_for(|done| *done).await;
                })
                .await;
        }
    });
    let mut synced = host.watch_synced();
    let watch_task = tokio::spawn({
        let host = Arc::clone(&host);
        async move { host.watch_drives(watching).await }
    });

    tokio::time::timeout(Duration::from_secs(5), synced.wait_for(|&n| n >= 1))
        .await
        .expect("initial watch_drives pass completed")
        .expect("watch_synced alive");
    wait_until_live_indexed(host.companion(), thread_id).await;

    let rev_before = host.companion().notices().drives_revision();
    let synced_before = *synced.borrow();

    // Negative control: an unrelated `actors` mutation triggers `hq.changes()`
    // and runs `watch_drives`, yet must NOT bump `drives_revision()`.
    let source = hq.sources()[0].clone();
    let mut actor_row = serde_json::Map::new();
    actor_row.insert("id".to_owned(), json!("unrelated_person"));
    actor_row.insert("kind".to_owned(), json!("person"));
    actor_row.insert("display_name".to_owned(), json!("Unrelated"));
    actor_row.insert("family".to_owned(), Value::Null);
    actor_row.insert("dir".to_owned(), json!("work"));
    actor_row.insert("created_at_ms".to_owned(), json!(2));
    actor_row.insert("author_actor".to_owned(), json!("ana"));
    actor_row.insert("author_client".to_owned(), json!("dev1"));
    source
        .replica
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "actors".to_owned(),
            values: actor_row,
            base_version: None,
        }])
        .expect("mutate unrelated actors row");
    tokio::time::timeout(
        Duration::from_secs(5),
        synced.wait_for(|&n| n > synced_before),
    )
    .await
    .expect("watch_drives processed actors tick")
    .expect("watch_synced alive");
    assert_eq!(
        host.companion().notices().drives_revision(),
        rev_before,
        "unrelated actors mutation must not spuriously bump drives_revision"
    );

    // Warm `companion.neighbours` and verify cache hit returns `n_case`.
    let input = json!({"environmentId": FAKE_ENV, "threadId": thread_id});
    let first = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input.clone())
        .await
        .expect("initial companion.neighbours");
    assert!(
        first["nodes"]
            .as_array()
            .expect("nodes")
            .iter()
            .any(|n| n["nodeId"] == "n_case"),
        "expected n_case before parent deletion: {first}"
    );
    let cached = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input.clone())
        .await
        .expect("warm cache hit");
    assert_eq!(cached, first);

    // Replica-only `files_entries` parent lifecycle change (`dir_repo` -> deleted)
    // with ZERO `held_drives` change and ZERO `kg_nodes` change!
    let mut deleted_dir = serde_json::Map::new();
    deleted_dir.insert("id".to_owned(), json!("dir_repo"));
    deleted_dir.insert("domain".to_owned(), json!("work"));
    deleted_dir.insert("drive_key".to_owned(), json!("work/files"));
    deleted_dir.insert("parent_id".to_owned(), json!("root1"));
    deleted_dir.insert("name".to_owned(), json!("Repo"));
    deleted_dir.insert("name_fold".to_owned(), json!("repo"));
    deleted_dir.insert("kind".to_owned(), json!("dir"));
    deleted_dir.insert("content_id".to_owned(), Value::Null);
    deleted_dir.insert("size".to_owned(), Value::Null);
    deleted_dir.insert("media_type".to_owned(), Value::Null);
    deleted_dir.insert("mtime_ms".to_owned(), json!(1));
    deleted_dir.insert("mode".to_owned(), json!("normal"));
    deleted_dir.insert("revision".to_owned(), json!("r2"));
    deleted_dir.insert("lifecycle".to_owned(), json!("deleted"));
    deleted_dir.insert("created_event_id".to_owned(), json!("e1"));
    deleted_dir.insert("updated_event_id".to_owned(), json!("e2"));
    deleted_dir.insert("updated_seq".to_owned(), json!("2"));
    deleted_dir.insert("author_actor".to_owned(), json!("ana"));
    deleted_dir.insert("author_client".to_owned(), json!("dev1"));
    source
        .replica
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "files_entries".to_owned(),
            values: deleted_dir,
            base_version: None,
        }])
        .expect("delete dir_repo in replica");

    tokio::time::timeout(Duration::from_secs(5), async {
        while host.companion().notices().drives_revision() <= rev_before {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("parent lifecycle change must bump drives_revision");

    // Cached neighbour entry must be invalidated immediately (no stale cache hit).
    let after = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input)
        .await;
    assert!(
        after.is_err(),
        "cached neighbours must be invalidated after parent lifecycle change: {after:?}"
    );

    let not_cancelled = AtomicBool::new(false);
    let stamp = host
        .drives
        .neighbours_stamp(&not_cancelled)
        .expect("fresh stamp");
    let query = NeighbourDriveQuery {
        files: vec![NeighbourFileRequest {
            base: repo_base_str,
            relative_path: "CaseFile.rs".to_owned(),
        }],
        notes: Vec::new(),
        subjects: Vec::new(),
    };
    let resolved = host
        .drives
        .resolve_neighbours(&query, &stamp, &not_cancelled);
    assert!(!resolved.stale && !resolved.partial);
    assert_eq!(
        resolved.files,
        [None],
        "file under deleted parent dir must no longer resolve"
    );

    quit.send_replace(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), follow_task).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), watch_task).await;
}

/// Story 3.3 · B2/M2 Replica File-Visibility Watcher Proof (`files_entry_sources`):
/// A replica-only `files_entry_sources` label insertion MUST bump
/// `companion.notices().drives_revision()` and invalidate cached neighbours.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watch_drives_bumps_drives_revision_on_files_entry_sources_label_insert() {
    use keeper_ports::companion::{NeighbourFacts, NeighbourNoteToken, WorktreeBase};
    use keeper_runtime::Runtime;
    use keeper_testkit::companion::ENVIRONMENT as FAKE_ENV;

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_without_rounds(dir.path(), "work", seed_work_neighbours).await;

    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let thread_id = "watch-source-label-1";
    let row = ThreadRecord {
        id: thread_id.to_owned(),
        project_id: "p1".to_owned(),
        title: "Source Label Watch".to_owned(),
        created_at_ms: 1_766_400_000_000,
        updated_at_ms: 1_766_400_100_000,
        ..ThreadRecord::default()
    };
    let facts = NeighbourFacts {
        worktree: WorktreeBase::Absent,
        checkpoint_files: Vec::new(),
        pulls: Vec::new(),
        note_tokens: vec![NeighbourNoteToken {
            token: "keeper://d/work/node/n_note".to_owned(),
            at_ms: 1_766_400_100_000,
        }],
        explicit_subjects: Vec::new(),
        subjects_partial: false,
        partial: false,
    };
    let server = FakeCompanionServer::new(Script {
        projects: vec![ProjectRecord {
            id: "p1".to_owned(),
            title: "Work".to_owned(),
            workspace_root: None,
            pinned_at_ms: None,
            archived: false,
        }],
        threads: vec![row.clone()],
        neighbour_facts: std::collections::BTreeMap::from([(row.id.clone(), facts)]),
        ..Script::connected()
    });

    let host = Arc::new(CompanionHost::new(
        Some(StateHandle::Slot(slot)),
        Some(Arc::new(server)),
    ));
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    host.bound(&shell);

    let (_, dispatcher) = Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![keeper_runtime::app_module(), host.module()],
    )
    .expect("runtime builds");

    let (quit, watching) = tokio::sync::watch::channel(false);
    let follow_task = tokio::spawn({
        let companion = Arc::clone(host.companion());
        let mut stop = watching.clone();
        async move {
            companion
                .follow(async move {
                    let _ = stop.wait_for(|done| *done).await;
                })
                .await;
        }
    });
    let mut synced = host.watch_synced();
    let watch_task = tokio::spawn({
        let host = Arc::clone(&host);
        async move { host.watch_drives(watching).await }
    });

    tokio::time::timeout(Duration::from_secs(5), synced.wait_for(|&n| n >= 1))
        .await
        .expect("initial watch_drives pass completed")
        .expect("watch_synced alive");
    wait_until_live_indexed(host.companion(), thread_id).await;

    let input = json!({"environmentId": FAKE_ENV, "threadId": thread_id});
    let first = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input.clone())
        .await
        .expect("initial companion.neighbours");
    assert!(
        first["nodes"]
            .as_array()
            .expect("nodes")
            .iter()
            .any(|n| n["nodeId"] == "n_note"),
        "expected n_note before label insertion: {first}"
    );
    let cached = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input.clone())
        .await
        .expect("warm cache hit");
    assert_eq!(cached, first);

    let rev_before = host.companion().notices().drives_revision();

    // Insert a `files_entry_sources` label for `e_note` (`notes/design.md`).
    let source = hq.sources()[0].clone();
    let mut label_row = serde_json::Map::new();
    label_row.insert("id".to_owned(), json!("e_note"));
    label_row.insert("domain".to_owned(), json!("work"));
    label_row.insert("revision".to_owned(), json!("r2"));
    label_row.insert("sources".to_owned(), json!("[\"classified\"]"));
    label_row.insert("author_actor".to_owned(), json!("ana"));
    label_row.insert("author_client".to_owned(), json!("dev1"));
    source
        .replica
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "files_entry_sources".to_owned(),
            values: label_row,
            base_version: None,
        }])
        .expect("insert files_entry_sources label");

    tokio::time::timeout(Duration::from_secs(5), async {
        while host.companion().notices().drives_revision() <= rev_before {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("files_entry_sources insert must bump drives_revision");

    let after = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input)
        .await;
    assert!(
        after.is_err(),
        "cached neighbours must be invalidated after label insertion: {after:?}"
    );

    let not_cancelled = AtomicBool::new(false);
    let stamp = host
        .drives
        .neighbours_stamp(&not_cancelled)
        .expect("fresh stamp");
    let query = NeighbourDriveQuery {
        files: Vec::new(),
        notes: vec![NeighbourNoteRequest {
            domain: "work".to_owned(),
            target: NeighbourNoteTarget::Node {
                node_id: "n_note".to_owned(),
            },
        }],
        subjects: Vec::new(),
    };
    let resolved = host
        .drives
        .resolve_neighbours(&query, &stamp, &not_cancelled);
    assert!(!resolved.stale && !resolved.partial);
    assert_eq!(
        resolved.notes,
        [None],
        "labelled note must no longer resolve"
    );

    quit.send_replace(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), follow_task).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), watch_task).await;
}

/// Story 3.3 · B2/M2 Newly-Held Domain Watcher Proof:
/// Both a newly held domain appearing inside an already-bound `Hq` that
/// previously held 0 domains AND `CompanionHost::bound` transitioning from
/// 0 domains to a held domain MUST bump `companion.notices().drives_revision()`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watch_drives_bumps_drives_revision_when_newly_held_domain_appears() {
    use keeper_hq_client::pairing::PairingCode;
    use keeper_hq_client::push::{PushTarget, PushedItem};
    use keeper_hq_client::routes::{
        Answer, Attested, AuthConfig, Discovery, Enrolled, Enrolment, Issued, Redeemed, Routes,
    };
    use keeper_ports::server::ServerUrl;

    struct ToggleRoutes {
        show_domain: AtomicBool,
        empty: Arc<crate::test_support::Discovers>,
        full: Arc<crate::test_support::Discovers>,
    }

    impl Routes for ToggleRoutes {
        fn discover<'a>(&'a self, server: &'a ServerUrl, token: &'a str) -> Answer<'a, Discovery> {
            if self.show_domain.load(Ordering::SeqCst) {
                self.full.discover(server, token)
            } else {
                self.empty.discover(server, token)
            }
        }
        fn redeem<'a>(
            &'a self,
            server: &'a ServerUrl,
            code: &'a PairingCode,
            host: &'a str,
            name: &'a str,
        ) -> Answer<'a, Redeemed> {
            self.full.redeem(server, code, host, name)
        }
        fn start<'a>(&'a self, server: &'a ServerUrl, token: &'a str) -> Answer<'a, Issued> {
            self.full.start(server, token)
        }
        fn revoke<'a>(
            &'a self,
            server: &'a ServerUrl,
            token: &'a str,
            client_id: &'a str,
        ) -> Answer<'a, ()> {
            self.full.revoke(server, token, client_id)
        }
        fn set_push_target<'a>(
            &'a self,
            server: &'a ServerUrl,
            token: &'a str,
            target: Option<&'a PushTarget>,
        ) -> Answer<'a, ()> {
            self.full.set_push_target(server, token, target)
        }
        fn push_item<'a>(
            &'a self,
            server: &'a ServerUrl,
            token: &'a str,
            item: &'a PushedItem,
        ) -> Answer<'a, Vec<u8>> {
            self.full.push_item(server, token, item)
        }
        fn auth_config<'a>(&'a self, server: &'a ServerUrl) -> Answer<'a, AuthConfig> {
            self.full.auth_config(server)
        }
        fn enroll<'a>(
            &'a self,
            server: &'a ServerUrl,
            id_token: &'a str,
            host: &'a str,
            name: &'a str,
            adopt: Option<&'a str>,
        ) -> Answer<'a, Enrolled> {
            self.full.enroll(server, id_token, host, name, adopt)
        }
        fn attest<'a>(
            &'a self,
            server: &'a ServerUrl,
            token: &'a str,
            id_token: &'a str,
        ) -> Answer<'a, Attested> {
            self.full.attest(server, token, id_token)
        }
        fn enrolments<'a>(
            &'a self,
            server: &'a ServerUrl,
            token: &'a str,
        ) -> Answer<'a, Vec<Enrolment>> {
            self.full.enrolments(server, token)
        }
    }

    // Part A: An already-bound `Hq` starts with 0 held domains; then discovery
    // introduces `work` on the same `Hq` with no second `bound()` call.
    let dir = tempfile::tempdir().unwrap();
    let server_url = ServerUrl::parse(crate::test_support::TEST_SERVER)
        .expect("url")
        .expect("server");
    keeper_core::registry::set_agents_server_url(dir.path(), Some(&server_url)).expect("server");

    let empty = crate::test_support::Discovers::of("work");
    empty.leave();
    let full = crate::test_support::Discovers::of("work");
    let routes = Arc::new(ToggleRoutes {
        show_domain: AtomicBool::new(false),
        empty,
        full,
    });
    let device = crate::test_support::Paired {
        dir: dir.path().to_path_buf(),
        key: format!("agents-server/{}", server_url.as_str()),
        item: json!({"token": "keeper-test", "actorId": "ana", "clientId": "dev1", "name": "x"})
            .to_string()
            .into(),
    };
    let hq = Hq::new(
        Arc::new(device),
        Arc::new(NoRoundsOpener),
        Arc::clone(&routes) as Arc<dyn Routes>,
        Arc::new(keeper_hq_client::signin::NoAccount),
        "keeper on test".to_owned(),
        || keeper_hq_client::DeviceHosts::same("test"),
    );
    hq.start().await.expect("starts with zero domains");
    assert!(
        hq.sources().is_empty(),
        "hq starts with 0 held domains: {:?}",
        hq.sources().len()
    );

    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let host = Arc::new(CompanionHost::new(Some(StateHandle::Slot(slot)), None));
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    host.bound(&shell);

    let (quit, watching) = tokio::sync::watch::channel(false);
    let mut synced = host.watch_synced();
    let watch_task = tokio::spawn({
        let host = Arc::clone(&host);
        async move { host.watch_drives(watching).await }
    });
    tokio::time::timeout(Duration::from_secs(5), synced.wait_for(|&n| n >= 1))
        .await
        .expect("initial 0-domain watch pass")
        .expect("watch_synced alive");

    let rev_zero_domains = host.companion().notices().drives_revision();

    // Now reveal `work` in discovery on the SAME `Hq` (zero extra `bound()` calls).
    routes.show_domain.store(true, Ordering::SeqCst);
    hq.set_server(crate::test_support::TEST_SERVER)
        .await
        .expect("rediscover newly held domain");
    tokio::time::timeout(Duration::from_secs(10), async {
        while !hq.sources().iter().any(|s| s.database == "work") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("work domain opened on hq");
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.companion().notices().drives_revision() <= rev_zero_domains {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("newly held domain must bump drives_revision");

    quit.send_replace(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), watch_task).await;

    // Part B: Unbound `CompanionHost` (0 domains) transitions via `bound()` to
    // holding `work`, bumping `drives_revision()`.
    let unbound_host = Arc::new(CompanionHost::new(Some(StateHandle::Slot(slot)), None));
    let (quit_b, watching_b) = tokio::sync::watch::channel(false);
    let mut synced_b = unbound_host.watch_synced();
    let watch_b = tokio::spawn({
        let host = Arc::clone(&unbound_host);
        async move { host.watch_drives(watching_b).await }
    });
    tokio::time::timeout(Duration::from_secs(5), synced_b.wait_for(|&n| n >= 1))
        .await
        .expect("unbound watch pass")
        .expect("watch_synced_b alive");

    let rev_unbound = unbound_host.companion().notices().drives_revision();
    unbound_host.bound(&shell);
    assert!(
        unbound_host.companion().notices().drives_revision() > rev_unbound,
        "bound() with newly held domain must bump drives_revision"
    );

    quit_b.send_replace(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), watch_b).await;
    hq.shutdown().await;
}

async fn assert_no_drives_changed_notice(notices: &mut keeper_companion::Subscriber) {
    while let Ok(notice) = tokio::time::timeout(Duration::from_millis(25), notices.next()).await {
        assert_ne!(
            notice,
            Notice::DrivesChanged,
            "pure replica visibility change must not emit Notice::DrivesChanged"
        );
    }
}

/// Story 3.3 · Exact Per-Row Visibility Hashing Proof:
/// 1. Renaming `Repo/CaseFile.rs` -> `Repo/CaneFile.rs` (same length 11, diff
///    at position 3) MUST advance `drives_revision`, invalidate cached
///    neighbours, stop resolving the old path, and NOT emit
///    `Notice::DrivesChanged`.
/// 2. Swapping `[]` and `["src"]` between two existing ASCII ids in
///    `files_entry_sources` in ONE batch MUST advance `drives_revision`, flip
///    visibility of both files, and NOT emit `Notice::DrivesChanged`.
/// 3. An unrelated `actors` mutation MUST NOT advance `drives_revision`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watch_drives_detects_same_length_position_3_rename_and_single_batch_label_swap() {
    use keeper_ports::companion::{NeighbourCheckpointFile, NeighbourFacts, WorktreeBase};
    use keeper_runtime::Runtime;
    use keeper_testkit::companion::ENVIRONMENT as FAKE_ENV;

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_without_rounds(dir.path(), "work", |path| {
        seed_work_neighbours(path);
        let conn = rusqlite::Connection::open(path).expect("open seeded replica");
        conn.execute(
            "UPDATE files_entry_sources SET sources = '[\"src\"]' WHERE id = 'e_labelled'",
            [],
        )
        .expect("update e_labelled sources");
        conn.execute(
            "INSERT INTO files_entry_sources (id, domain, revision, sources, author_actor, \
             author_client, _syncular_version) VALUES ('e_blank', 'work', 'r1', '[]', 'ana', \
             'dev1', 1)",
            [],
        )
        .expect("seed e_blank empty sources");
    })
    .await;

    let drive_dir = dir.path().join("watch-exact-files");
    {
        let files = crate::ports::open_files(&hq, "work").expect("open files");
        files.set_folder("files", &drive_dir).expect("bind drive");
    }
    let repo_base_str = drive_dir
        .canonicalize()
        .unwrap()
        .join("Repo")
        .to_str()
        .unwrap()
        .to_owned();

    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let thread_id = "watch-rename-label-swap-1";
    let row = ThreadRecord {
        id: thread_id.to_owned(),
        project_id: "p1".to_owned(),
        title: "Rename and Label Swap".to_owned(),
        created_at_ms: 1_766_400_000_000,
        updated_at_ms: 1_766_400_100_000,
        ..ThreadRecord::default()
    };
    let facts = NeighbourFacts {
        worktree: WorktreeBase::Absent,
        checkpoint_files: vec![NeighbourCheckpointFile {
            scope_cwd: repo_base_str.clone(),
            path: "CaseFile.rs".to_owned(),
            at_ms: 1_766_400_100_000,
        }],
        pulls: Vec::new(),
        note_tokens: Vec::new(),
        explicit_subjects: Vec::new(),
        subjects_partial: false,
        partial: false,
    };
    let server = FakeCompanionServer::new(Script {
        projects: vec![ProjectRecord {
            id: "p1".to_owned(),
            title: "Work".to_owned(),
            workspace_root: Some(repo_base_str.clone()),
            pinned_at_ms: None,
            archived: false,
        }],
        threads: vec![row.clone()],
        neighbour_facts: std::collections::BTreeMap::from([(row.id.clone(), facts)]),
        ..Script::connected()
    });

    let host = Arc::new(CompanionHost::new(
        Some(StateHandle::Slot(slot)),
        Some(Arc::new(server)),
    ));
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    host.bound(&shell);

    let (_, dispatcher) = Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![keeper_runtime::app_module(), host.module()],
    )
    .expect("runtime builds");

    let (quit, watching) = tokio::sync::watch::channel(false);
    let follow_task = tokio::spawn({
        let companion = Arc::clone(host.companion());
        let mut stop = watching.clone();
        async move {
            companion
                .follow(async move {
                    let _ = stop.wait_for(|done| *done).await;
                })
                .await;
        }
    });
    let mut synced = host.watch_synced();
    let watch_task = tokio::spawn({
        let host = Arc::clone(&host);
        async move { host.watch_drives(watching).await }
    });

    tokio::time::timeout(Duration::from_secs(5), synced.wait_for(|&n| n >= 1))
        .await
        .expect("initial watch_drives pass completed")
        .expect("watch_synced alive");
    wait_until_live_indexed(host.companion(), thread_id).await;

    // Warm `companion.neighbours` on `Repo/CaseFile.rs` -> `n_case`.
    let input = json!({"environmentId": FAKE_ENV, "threadId": thread_id});
    let first = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input.clone())
        .await
        .expect("initial companion.neighbours");
    assert!(
        first["nodes"]
            .as_array()
            .expect("nodes")
            .iter()
            .any(|n| n["nodeId"] == "n_case"),
        "expected n_case before rename: {first}"
    );
    let cached = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input.clone())
        .await
        .expect("warm cache hit");
    assert_eq!(cached, first);

    let mut notices = host.companion().notices().subscribe();
    let source = hq.sources()[0].clone();

    // 1. Same-length rename with diff at 1-based position 3 (`CaseFile.rs` -> `CaneFile.rs`),
    //    leaving graph rows and local bindings completely untouched.
    let rev_before_rename = host.companion().notices().drives_revision();
    let synced_before_rename = *synced.borrow();
    let mut renamed = serde_json::Map::new();
    renamed.insert("id".to_owned(), json!("e_case"));
    renamed.insert("domain".to_owned(), json!("work"));
    renamed.insert("drive_key".to_owned(), json!("work/files"));
    renamed.insert("parent_id".to_owned(), json!("dir_repo"));
    renamed.insert("name".to_owned(), json!("CaneFile.rs"));
    renamed.insert("name_fold".to_owned(), json!("canefile.rs"));
    renamed.insert("kind".to_owned(), json!("file"));
    renamed.insert(
        "content_id".to_owned(),
        json!("sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"),
    );
    renamed.insert("size".to_owned(), json!(16));
    renamed.insert("media_type".to_owned(), Value::Null);
    renamed.insert("mtime_ms".to_owned(), json!(1));
    renamed.insert("mode".to_owned(), json!("normal"));
    renamed.insert("revision".to_owned(), json!("r2"));
    renamed.insert("lifecycle".to_owned(), json!("live"));
    renamed.insert("created_event_id".to_owned(), json!("e1"));
    renamed.insert("updated_event_id".to_owned(), json!("e2"));
    renamed.insert("updated_seq".to_owned(), json!("2"));
    renamed.insert("author_actor".to_owned(), json!("ana"));
    renamed.insert("author_client".to_owned(), json!("dev1"));
    source
        .replica
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "files_entries".to_owned(),
            values: renamed,
            base_version: None,
        }])
        .expect("rename CaseFile.rs to CaneFile.rs");

    tokio::time::timeout(
        Duration::from_secs(5),
        synced.wait_for(|&n| n > synced_before_rename),
    )
    .await
    .expect("watch_drives processed rename tick")
    .expect("watch_synced alive");
    assert!(
        host.companion().notices().drives_revision() > rev_before_rename,
        "same-length position-3 rename must advance drives_revision"
    );
    assert_no_drives_changed_notice(&mut notices).await;

    let after_rename = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input)
        .await;
    assert!(
        after_rename.is_err(),
        "cached neighbours must be invalidated after rename: {after_rename:?}"
    );

    let not_cancelled = AtomicBool::new(false);
    let stamp_after_rename = host
        .drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp after rename");
    let rename_query = NeighbourDriveQuery {
        files: vec![
            NeighbourFileRequest {
                base: repo_base_str.clone(),
                relative_path: "CaseFile.rs".to_owned(),
            },
            NeighbourFileRequest {
                base: repo_base_str.clone(),
                relative_path: "CaneFile.rs".to_owned(),
            },
        ],
        notes: Vec::new(),
        subjects: Vec::new(),
    };
    let rename_resolved =
        host.drives
            .resolve_neighbours(&rename_query, &stamp_after_rename, &not_cancelled);
    assert!(!rename_resolved.stale && !rename_resolved.partial);
    assert_eq!(
        rename_resolved.files[0], None,
        "old CaseFile.rs must no longer resolve"
    );
    assert_eq!(
        rename_resolved.files[1]
            .as_ref()
            .map(|node| node.node_id.as_str()),
        Some("n_case"),
        "renamed CaneFile.rs must resolve to n_case"
    );

    // 2. Single-batch label swap between two existing ASCII ids (`e_blank` and `e_labelled`):
    //    before swap, `blank-title.rs` is visible (`[]`) and `labelled.rs` is excluded (`["src"]`).
    let swap_query = NeighbourDriveQuery {
        files: vec![
            NeighbourFileRequest {
                base: repo_base_str.clone(),
                relative_path: "blank-title.rs".to_owned(),
            },
            NeighbourFileRequest {
                base: repo_base_str,
                relative_path: "labelled.rs".to_owned(),
            },
        ],
        notes: Vec::new(),
        subjects: Vec::new(),
    };
    let before_swap =
        host.drives
            .resolve_neighbours(&swap_query, &stamp_after_rename, &not_cancelled);
    assert!(!before_swap.stale && !before_swap.partial);
    assert_eq!(
        before_swap.files[0]
            .as_ref()
            .map(|node| node.node_id.as_str()),
        Some("n_blank")
    );
    assert_eq!(before_swap.files[1], None);

    let rev_before_swap = host.companion().notices().drives_revision();
    let synced_before_swap = *synced.borrow();
    let mut blank_labelled = serde_json::Map::new();
    blank_labelled.insert("id".to_owned(), json!("e_blank"));
    blank_labelled.insert("domain".to_owned(), json!("work"));
    blank_labelled.insert("revision".to_owned(), json!("r1"));
    blank_labelled.insert("sources".to_owned(), json!("[\"src\"]"));
    blank_labelled.insert("author_actor".to_owned(), json!("ana"));
    blank_labelled.insert("author_client".to_owned(), json!("dev1"));

    let mut unlabelled = serde_json::Map::new();
    unlabelled.insert("id".to_owned(), json!("e_labelled"));
    unlabelled.insert("domain".to_owned(), json!("work"));
    unlabelled.insert("revision".to_owned(), json!("r1"));
    unlabelled.insert("sources".to_owned(), json!("[]"));
    unlabelled.insert("author_actor".to_owned(), json!("ana"));
    unlabelled.insert("author_client".to_owned(), json!("dev1"));

    source
        .replica
        .mutate(vec![
            keeper_ports::RowOp::Upsert {
                table: "files_entry_sources".to_owned(),
                values: blank_labelled,
                base_version: None,
            },
            keeper_ports::RowOp::Upsert {
                table: "files_entry_sources".to_owned(),
                values: unlabelled,
                base_version: None,
            },
        ])
        .expect("single-batch label swap");

    tokio::time::timeout(
        Duration::from_secs(5),
        synced.wait_for(|&n| n > synced_before_swap),
    )
    .await
    .expect("watch_drives processed label swap tick")
    .expect("watch_synced alive");
    assert!(
        host.companion().notices().drives_revision() > rev_before_swap,
        "single-batch label swap must advance drives_revision"
    );
    assert_no_drives_changed_notice(&mut notices).await;

    let stamp_after_swap = host
        .drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp after swap");
    let after_swap = host
        .drives
        .resolve_neighbours(&swap_query, &stamp_after_swap, &not_cancelled);
    assert!(!after_swap.stale && !after_swap.partial);
    assert_eq!(
        after_swap.files[0], None,
        "newly labelled blank-title.rs must be excluded"
    );
    assert_eq!(
        after_swap.files[1]
            .as_ref()
            .map(|node| node.node_id.as_str()),
        Some("n_labelled"),
        "newly unlabelled labelled.rs must become visible"
    );

    // 3. Negative control: unrelated `actors` mutation must NOT move `drives_revision`.
    let rev_before_actor = host.companion().notices().drives_revision();
    let synced_before_actor = *synced.borrow();
    let mut actor_row = serde_json::Map::new();
    actor_row.insert("id".to_owned(), json!("unrelated_person_exact"));
    actor_row.insert("kind".to_owned(), json!("person"));
    actor_row.insert("display_name".to_owned(), json!("Unrelated"));
    actor_row.insert("family".to_owned(), Value::Null);
    actor_row.insert("dir".to_owned(), json!("work"));
    actor_row.insert("created_at_ms".to_owned(), json!(2));
    actor_row.insert("author_actor".to_owned(), json!("ana"));
    actor_row.insert("author_client".to_owned(), json!("dev1"));
    source
        .replica
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "actors".to_owned(),
            values: actor_row,
            base_version: None,
        }])
        .expect("mutate unrelated actors row");
    tokio::time::timeout(
        Duration::from_secs(5),
        synced.wait_for(|&n| n > synced_before_actor),
    )
    .await
    .expect("watch_drives processed actors tick")
    .expect("watch_synced alive");
    assert_eq!(
        host.companion().notices().drives_revision(),
        rev_before_actor,
        "unrelated actors mutation must not move drives_revision"
    );
    assert_no_drives_changed_notice(&mut notices).await;

    quit.send_replace(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), follow_task).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), watch_task).await;
}

/// Story 3.3 · Direct Local Binding Wakeup Proof:
/// With `watch_drives` running and ZERO HQ tick (`hq.changes()` and
/// `hq.domains()` untouched), `LocalStore::set_volume` and
/// `keeper_files::read_only::clear_bindings_cache` MUST wake `watch_drives`
/// promptly via `subscribe_bindings_revision()` (well before
/// `EXTERNAL_BINDINGS_POLL`) and advance `drives_revision`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watch_drives_wakes_on_local_only_invalidation_without_hq_tick() {
    use keeper_files::local::LocalStore;

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_without_rounds(dir.path(), "work", seed_work_neighbours).await;
    let drive_dir = dir.path().join("watch-local-wake");
    {
        let files = crate::ports::open_files(&hq, "work").expect("open files");
        files.set_folder("files", &drive_dir).expect("bind drive");
    }
    let (server, state_dir) = hq.files_state("work").expect("files_state");
    let layout = keeper_files::Layout::under(&state_dir);
    let local = LocalStore::open(&layout.local_db, &server, "work").expect("open LocalStore");

    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let host = Arc::new(CompanionHost::new(Some(StateHandle::Slot(slot)), None));
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    host.bound(&shell);

    let (quit, watching) = tokio::sync::watch::channel(false);
    let mut synced = host.watch_synced();
    let watch_task = tokio::spawn({
        let host = Arc::clone(&host);
        async move { host.watch_drives(watching).await }
    });

    tokio::time::timeout(Duration::from_secs(5), synced.wait_for(|&n| n >= 1))
        .await
        .expect("initial baseline sync")
        .expect("watch_synced alive");

    let mut hq_changes = hq.changes();
    let mut hq_domains = hq.domains();
    hq_changes.mark_unchanged();
    hq_domains.mark_unchanged();
    let mut notices = host.companion().notices().subscribe();

    // 1. Local volume binding mutation on an open `LocalStore` (zero HQ tick).
    let rev_before_vol = host.companion().notices().drives_revision();
    let synced_before_vol = *synced.borrow();
    local
        .set_volume("files", "vol-local-test")
        .expect("set_volume");
    tokio::time::timeout(
        Duration::from_secs(2),
        synced.wait_for(|&n| n > synced_before_vol),
    )
    .await
    .expect("watch_drives must wake promptly on set_volume")
    .expect("watch_synced alive");
    assert!(
        host.companion().notices().drives_revision() > rev_before_vol,
        "set_volume must advance drives_revision"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), notices.next())
            .await
            .expect("DrivesChanged notice on set_volume"),
        Notice::DrivesChanged
    );
    assert!(
        !hq_changes.has_changed().unwrap(),
        "hq.changes() must remain untouched"
    );
    assert!(
        !hq_domains.has_changed().unwrap(),
        "hq.domains() must remain untouched"
    );

    // 2. Local bindings cache invalidation (zero HQ tick).
    let rev_before_clear = host.companion().notices().drives_revision();
    let synced_before_clear = *synced.borrow();
    keeper_files::read_only::clear_bindings_cache();
    tokio::time::timeout(
        Duration::from_secs(2),
        synced.wait_for(|&n| n > synced_before_clear),
    )
    .await
    .expect("watch_drives must wake promptly on clear_bindings_cache")
    .expect("watch_synced alive");
    assert!(
        host.companion().notices().drives_revision() > rev_before_clear,
        "clear_bindings_cache must advance drives_revision"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), notices.next())
            .await
            .expect("DrivesChanged notice on clear_bindings_cache"),
        Notice::DrivesChanged
    );
    assert!(
        !hq_changes.has_changed().unwrap(),
        "hq.changes() must remain untouched"
    );
    assert!(
        !hq_domains.has_changed().unwrap(),
        "hq.domains() must remain untouched"
    );

    quit.send_replace(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), watch_task).await;
    drop(local);
}

/// Story 3.3 · Switch Suspension & Baseline-on-Enable Proof:
/// When Companion is OFF, `watch_drives` suspends completely (zero SQL passes
/// and `drives_revision` stays `0` across replica mutations). Turning the
/// switch ON establishes a fresh baseline without a spurious bump, and a
/// subsequent `files_entries` mutation then advances `drives_revision`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watch_drives_suspends_when_companion_is_off_and_baselines_on_enable() {
    let dir = tempfile::tempdir().unwrap();
    let hq = holding_without_rounds(dir.path(), "work", seed_work_neighbours).await;

    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "0").unwrap();

    let host = Arc::new(CompanionHost::new(Some(StateHandle::Slot(slot)), None));
    assert!(!host.companion().switched_on());
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    host.drives.set_shell(shell);

    let (quit, watching) = tokio::sync::watch::channel(false);
    let mut synced = host.watch_synced();
    let watch_task = tokio::spawn({
        let host = Arc::clone(&host);
        async move { host.watch_drives(watching).await }
    });

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(*synced.borrow(), 0, "no watch pass while switched off");
    assert_eq!(host.companion().notices().drives_revision(), 0);

    // Mutate `files_entries` while Companion is OFF: watcher must stay suspended.
    let source = hq.sources()[0].clone();
    let rename_case = |name: &str, fold: &str, rev: &str, seq: &str| {
        let mut row = serde_json::Map::new();
        row.insert("id".to_owned(), json!("e_case"));
        row.insert("domain".to_owned(), json!("work"));
        row.insert("drive_key".to_owned(), json!("work/files"));
        row.insert("parent_id".to_owned(), json!("dir_repo"));
        row.insert("name".to_owned(), json!(name));
        row.insert("name_fold".to_owned(), json!(fold));
        row.insert("kind".to_owned(), json!("file"));
        row.insert(
            "content_id".to_owned(),
            json!("sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"),
        );
        row.insert("size".to_owned(), json!(16));
        row.insert("media_type".to_owned(), Value::Null);
        row.insert("mtime_ms".to_owned(), json!(1));
        row.insert("mode".to_owned(), json!("normal"));
        row.insert("revision".to_owned(), json!(rev));
        row.insert("lifecycle".to_owned(), json!("live"));
        row.insert("created_event_id".to_owned(), json!("e1"));
        row.insert("updated_event_id".to_owned(), json!(format!("e{seq}")));
        row.insert("updated_seq".to_owned(), json!(seq));
        row.insert("author_actor".to_owned(), json!("ana"));
        row.insert("author_client".to_owned(), json!("dev1"));
        row
    };
    source
        .replica
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "files_entries".to_owned(),
            values: rename_case("OffEdit01.rs", "offedit01.rs", "r2", "2"),
            base_version: None,
        }])
        .expect("mutate files_entries while off");

    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        *synced.borrow(),
        0,
        "watcher must perform zero passes while switched off"
    );
    assert_eq!(
        host.companion().notices().drives_revision(),
        0,
        "drives_revision must stay 0 while switched off"
    );

    // Turn Companion ON: establishes fresh baseline without a spurious bump.
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();
    tokio::time::timeout(Duration::from_secs(5), synced.wait_for(|&n| n >= 1))
        .await
        .expect("baseline sync after enable")
        .expect("watch_synced alive");
    assert_eq!(
        host.companion().notices().drives_revision(),
        0,
        "establishing baseline on enable must not spuriously bump drives_revision"
    );

    // Mutate `files_entries` while Companion is ON: must advance `drives_revision`
    // without emitting `Notice::DrivesChanged`.
    let mut notices = host.companion().notices().subscribe();
    let synced_after_enable = *synced.borrow();
    source
        .replica
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "files_entries".to_owned(),
            values: rename_case("OnEdit002.rs", "onedit002.rs", "r3", "3"),
            base_version: None,
        }])
        .expect("mutate files_entries while on");

    tokio::time::timeout(
        Duration::from_secs(5),
        synced.wait_for(|&n| n > synced_after_enable),
    )
    .await
    .expect("watch_drives processed on-state mutation")
    .expect("watch_synced alive");
    assert!(
        host.companion().notices().drives_revision() > 0,
        "mutation while enabled must advance drives_revision"
    );
    assert_no_drives_changed_notice(&mut notices).await;

    // Turning Companion back OFF suspends the watcher again.
    store.set(crate::state::COMPANION_ENABLED, "0").unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let rev_after_off = host.companion().notices().drives_revision();
    let synced_after_off = *synced.borrow();
    source
        .replica
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "files_entries".to_owned(),
            values: rename_case("OffEdit03.rs", "offedit03.rs", "r4", "4"),
            base_version: None,
        }])
        .expect("mutate files_entries after disable");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        *synced.borrow(),
        synced_after_off,
        "watcher must suspend again after switch turns off"
    );
    assert_eq!(
        host.companion().notices().drives_revision(),
        rev_after_off,
        "drives_revision must stay unchanged after switch turns off"
    );

    quit.send_replace(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), watch_task).await;
}

/// Story 3.3 · B2/M2 Physical Mount / Marker Regression Proof:
/// Moving a mounted drive folder aside (leaving an empty directory at the exact
/// same canonical path), restoring it, or overwriting its `.keeper-sync` marker
/// with a foreign generation MUST advance `drives_revision` and invalidate
/// cached neighbours on the watcher's periodic poll without any database write,
/// replica tick, or explicit lookup, while intervening stable polls keep
/// `drives_revision` unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watch_drives_detects_physical_mount_removal_and_restoration_without_lookup() {
    use keeper_files::local::LocalStore;
    use keeper_ports::companion::{
        NeighbourCheckpointFile, NeighbourFacts, ProjectRecord, ThreadRecord, WorktreeBase,
    };
    use keeper_runtime::Runtime;
    use keeper_runtime_api::ErrorCode;
    use keeper_testkit::companion::{FakeCompanionServer, Script, ENVIRONMENT as FAKE_ENV};

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_without_rounds(dir.path(), "work", seed_work_neighbours).await;
    let (server, state_dir) = hq.files_state("work").expect("files_state");
    let layout = keeper_files::Layout::under(&state_dir);

    let drive_dir = dir.path().join("drive-files");
    std::fs::create_dir_all(&drive_dir).expect("drive_dir");
    {
        let files = crate::ports::open_files(&hq, "work").expect("open files");
        files.set_folder("files", &drive_dir).expect("bind files");
    }
    // Keep the authorized local store open and completely quiet throughout the
    // physical unmount/restore transitions.
    let _held_store = LocalStore::open(&layout.local_db, &server, "work").expect("keep store open");

    let canonical_repo = drive_dir
        .canonicalize()
        .unwrap()
        .join("Repo")
        .to_str()
        .unwrap()
        .to_owned();
    let query = NeighbourDriveQuery {
        files: vec![NeighbourFileRequest {
            base: canonical_repo.clone(),
            relative_path: "CaseFile.rs".to_owned(),
        }],
        notes: Vec::new(),
        subjects: Vec::new(),
    };

    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let thread_id = "watch-physical-mount-1";
    let row = ThreadRecord {
        id: thread_id.to_owned(),
        project_id: "p1".to_owned(),
        title: "Physical Mount Watch".to_owned(),
        created_at_ms: 1_766_400_000_000,
        updated_at_ms: 1_766_400_100_000,
        ..ThreadRecord::default()
    };
    let facts = NeighbourFacts {
        worktree: WorktreeBase::Absent,
        checkpoint_files: vec![NeighbourCheckpointFile {
            scope_cwd: canonical_repo.clone(),
            path: "CaseFile.rs".to_owned(),
            at_ms: 1_766_400_100_000,
        }],
        pulls: Vec::new(),
        note_tokens: Vec::new(),
        explicit_subjects: Vec::new(),
        subjects_partial: false,
        partial: false,
    };
    let fake_server = FakeCompanionServer::new(Script {
        projects: vec![ProjectRecord {
            id: "p1".to_owned(),
            title: "Work".to_owned(),
            workspace_root: Some(canonical_repo),
            pinned_at_ms: None,
            archived: false,
        }],
        threads: vec![row.clone()],
        neighbour_facts: std::collections::BTreeMap::from([(row.id.clone(), facts)]),
        ..Script::connected()
    });

    let host = Arc::new(CompanionHost::new(
        Some(StateHandle::Slot(slot)),
        Some(Arc::new(fake_server)),
    ));
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    host.bound(&shell);

    let (_, dispatcher) = Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![keeper_runtime::app_module(), host.module()],
    )
    .expect("runtime builds");

    let (quit, quit_rx) = tokio::sync::watch::channel(false);
    let follow_task = tokio::spawn({
        let companion = Arc::clone(host.companion());
        let mut stop = quit_rx.clone();
        async move {
            companion
                .follow(async move {
                    let _ = stop.wait_for(|done| *done).await;
                })
                .await;
        }
    });
    let mut synced = host.watch_synced();
    let watch_task = tokio::spawn({
        let host = Arc::clone(&host);
        async move {
            host.watch_drives_with_poll(quit_rx, Duration::from_millis(50))
                .await;
        }
    });

    // Wait for baseline pass and live index.
    tokio::time::timeout(Duration::from_secs(5), synced.wait_for(|&n| n >= 1))
        .await
        .expect("baseline watch sync")
        .expect("watch_synced alive");
    wait_until_live_indexed(host.companion(), thread_id).await;

    // Warm `companion.neighbours` on `Repo/CaseFile.rs` -> `n_case` and confirm
    // warm cache hit.
    let input = json!({"environmentId": FAKE_ENV, "threadId": thread_id});
    let first = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input.clone())
        .await
        .expect("initial companion.neighbours");
    assert!(
        first["nodes"]
            .as_array()
            .expect("nodes")
            .iter()
            .any(|n| n["nodeId"] == "n_case"),
        "expected n_case before unmount: {first}"
    );
    let warm_hit = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input.clone())
        .await
        .expect("warm cache hit");
    assert_eq!(warm_hit, first);

    let not_cancelled = AtomicBool::new(false);
    let warm_stamp = host
        .drives
        .neighbours_stamp(&not_cancelled)
        .expect("warm stamp");

    // Intervening stable polls while mount is intact must NOT bump drives_revision.
    let rev_baseline = host.companion().notices().drives_revision();
    let synced_baseline = *synced.borrow();
    tokio::time::timeout(
        Duration::from_secs(5),
        synced.wait_for(|&n| n >= synced_baseline + 2),
    )
    .await
    .expect("stable intervening polls")
    .expect("watch_synced alive");
    assert_eq!(
        host.companion().notices().drives_revision(),
        rev_baseline,
        "stable intervening polls must keep drives_revision unchanged"
    );

    // Transition 1: physical unmount — move mounted folder aside and create an
    // empty placeholder at the exact same absolute path (zero DB/WAL/replica
    // writes, zero lookup calls).
    let aside_dir = dir.path().join("drive-files-aside");
    std::fs::rename(&drive_dir, &aside_dir).expect("move mounted folder aside");
    std::fs::create_dir_all(&drive_dir).expect("create empty placeholder dir");

    tokio::time::timeout(Duration::from_secs(5), async {
        while host.companion().notices().drives_revision() <= rev_baseline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("physical unmount must advance drives_revision without lookup or store write");

    // Calling `companion.neighbours` immediately during cooldown must NOT return
    // the stale cached `n_case` link; it must fail with `neighbours_busy`.
    let during_cooldown = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input.clone())
        .await
        .expect_err("unmount must evict warm cache rather than return stale Changed link");
    assert_eq!(during_cooldown.code, ErrorCode::Refused);
    assert_eq!(during_cooldown.reason, "neighbours_busy");

    let rev_after_unmount = host.companion().notices().drives_revision();
    let unmounted_stamp = host
        .drives
        .neighbours_stamp(&not_cancelled)
        .expect("unmounted stamp");
    assert_ne!(unmounted_stamp, warm_stamp);
    let unmounted_reply = host
        .drives
        .resolve_neighbours(&query, &unmounted_stamp, &not_cancelled);
    assert!(!unmounted_reply.stale && unmounted_reply.partial);
    assert_eq!(
        unmounted_reply.files,
        [None],
        "unmounted folder must reject old Changed link"
    );

    // Intervening stable polls while unmounted must NOT bump drives_revision.
    let synced_unmounted = *synced.borrow();
    tokio::time::timeout(
        Duration::from_secs(5),
        synced.wait_for(|&n| n >= synced_unmounted + 2),
    )
    .await
    .expect("stable unmounted polls")
    .expect("watch_synced alive");
    assert_eq!(
        host.companion().notices().drives_revision(),
        rev_after_unmount,
        "stable unmounted polls must keep drives_revision unchanged"
    );

    // Transition 2: physical mount restoration — remove empty placeholder and
    // restore original mounted folder with its marker.
    std::fs::remove_dir(&drive_dir).expect("remove placeholder dir");
    std::fs::rename(&aside_dir, &drive_dir).expect("restore mounted folder");

    tokio::time::timeout(Duration::from_secs(5), async {
        while host.companion().notices().drives_revision() <= rev_after_unmount {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("physical mount restoration must advance drives_revision");

    let rev_after_restore = host.companion().notices().drives_revision();
    let restored_stamp = host
        .drives
        .neighbours_stamp(&not_cancelled)
        .expect("restored stamp");
    let restored_reply = host
        .drives
        .resolve_neighbours(&query, &restored_stamp, &not_cancelled);
    assert!(!restored_reply.stale && !restored_reply.partial);
    assert_eq!(
        restored_reply.files[0].as_ref().map(|n| n.node_id.as_str()),
        Some("n_case"),
        "restored mount must resolve Changed link again"
    );

    // Intervening stable polls while restored must NOT bump drives_revision.
    let synced_restored = *synced.borrow();
    tokio::time::timeout(
        Duration::from_secs(5),
        synced.wait_for(|&n| n >= synced_restored + 2),
    )
    .await
    .expect("stable restored polls")
    .expect("watch_synced alive");
    assert_eq!(
        host.companion().notices().drives_revision(),
        rev_after_restore,
        "stable restored polls must keep drives_revision unchanged"
    );

    // Transition 3: overwriting ONLY the content of the existing `.keeper-sync`
    // marker file in place (preserving the file inode/identity) with a foreign
    // generation must advance `drives_revision` and reject the link.
    let marker_dir = drive_dir.join(".keeper-sync");
    let marker_path = std::fs::read_dir(&marker_dir)
        .expect("read marker dir")
        .filter_map(|entry| Some(entry.ok()?.path()))
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .expect("expected marker json file");
    let saved_marker_path = dir.path().join("saved-marker-original.json");
    let original_marker_bytes = std::fs::read(&marker_path).expect("read original marker");
    #[cfg(unix)]
    let original_marker_ino = {
        use std::os::unix::fs::MetadataExt as _;
        std::fs::metadata(&marker_path).expect("marker meta").ino()
    };
    std::fs::write(&marker_path, r#"{"generation":"foreign-wrong-generation"}"#)
        .expect("overwrite foreign marker in place");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        assert_eq!(
            std::fs::metadata(&marker_path).expect("marker meta").ino(),
            original_marker_ino,
            "in-place overwrite must isolate content validation from file identity"
        );
    }

    tokio::time::timeout(Duration::from_secs(5), async {
        while host.companion().notices().drives_revision() <= rev_after_restore {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("foreign marker overwrite must advance drives_revision");

    let foreign_stamp = host
        .drives
        .neighbours_stamp(&not_cancelled)
        .expect("foreign stamp");
    let foreign_reply = host
        .drives
        .resolve_neighbours(&query, &foreign_stamp, &not_cancelled);
    assert!(!foreign_reply.stale && foreign_reply.partial);
    assert_eq!(
        foreign_reply.files,
        [None],
        "foreign marker must reject Changed link"
    );

    // Restore original marker bytes in place (same inode) so Transition 4 starts
    // from a verified mount.
    let rev_before_malformed_restore = host.companion().notices().drives_revision();
    std::fs::write(&marker_path, &original_marker_bytes)
        .expect("restore original marker bytes in place");
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.companion().notices().drives_revision() <= rev_before_malformed_restore {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("restoring original marker bytes in place must advance drives_revision");

    // Transition 4: overwriting the existing marker file in place with malformed
    // non-JSON bytes (same inode) must advance drives_revision and reject.
    let rev_before_malformed = host.companion().notices().drives_revision();
    std::fs::write(&marker_path, b"{not valid json").expect("write malformed marker in place");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        assert_eq!(
            std::fs::metadata(&marker_path).expect("marker meta").ino(),
            original_marker_ino,
            "malformed overwrite must keep inode unchanged"
        );
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.companion().notices().drives_revision() <= rev_before_malformed {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("malformed marker bytes must advance drives_revision");
    let malformed_stamp = host
        .drives
        .neighbours_stamp(&not_cancelled)
        .expect("malformed stamp");
    let malformed_reply = host
        .drives
        .resolve_neighbours(&query, &malformed_stamp, &not_cancelled);
    assert!(!malformed_reply.stale && malformed_reply.partial);
    assert_eq!(malformed_reply.files, [None]);

    // Restore original marker bytes in place again, then test Transition 5:
    // replacing the marker with a brand-new file holding the EXACT same
    // generation JSON (distinct file identity while original inode stays held).
    let rev_before_identity_restore = host.companion().notices().drives_revision();
    std::fs::write(&marker_path, &original_marker_bytes)
        .expect("restore original marker bytes before identity swap");
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.companion().notices().drives_revision() <= rev_before_identity_restore {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("restoring original marker before identity swap must advance drives_revision");

    let rev_before_identity_swap = host.companion().notices().drives_revision();
    std::fs::rename(&marker_path, &saved_marker_path)
        .expect("hold original marker inode aside so OS cannot reuse it");
    std::fs::write(&marker_path, &original_marker_bytes)
        .expect("write fresh file with identical generation JSON");
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.companion().notices().drives_revision() <= rev_before_identity_swap {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("same-generation replacement file identity must advance drives_revision");
    let replaced_stamp = host
        .drives
        .neighbours_stamp(&not_cancelled)
        .expect("replaced identity stamp");
    let replaced_reply = host
        .drives
        .resolve_neighbours(&query, &replaced_stamp, &not_cancelled);
    assert!(!replaced_reply.stale && replaced_reply.partial);
    assert_eq!(
        replaced_reply.files,
        [None],
        "same-generation marker with different file identity must reject Changed link"
    );

    quit.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), watch_task)
        .await
        .expect("watch_task timed out")
        .expect("watch_task join");
    tokio::time::timeout(Duration::from_secs(5), follow_task)
        .await
        .expect("follow_task timed out")
        .expect("follow_task join");
}

/// A row of the replica that no lookup and no visibility scan reads.
fn unseen_row(id: &str) -> Vec<keeper_ports::RowOp> {
    let Value::Object(values) = json!({
        "id": id, "kind": "person", "display_name": "Unseen", "family": null, "dir": "work",
        "created_at_ms": 2, "author_actor": "ana", "author_client": "dev1",
    }) else {
        unreachable!("literal object");
    };
    vec![keeper_ports::RowOp::Upsert {
        table: "actors".to_owned(),
        values,
        base_version: None,
    }]
}

/// Wait until `synced` counts `more` watcher passes from now on.
async fn passes(synced: &mut tokio::sync::watch::Receiver<u64>, more: u64) {
    let from = *synced.borrow();
    tokio::time::timeout(
        Duration::from_secs(10),
        synced.wait_for(|&n| n >= from + more),
    )
    .await
    .expect("the watcher goes on")
    .expect("watch_synced alive");
}

/// keeper over the real replicas of two domains, `work` with two drives and
/// `kept` beside it, whose drives it watches; and a companion with one
/// conversation, in which the person wrote of one note of `work`.
struct AskedAbout {
    dir: tempfile::TempDir,
    hq: Arc<Hq>,
    host: Arc<CompanionHost>,
    dispatcher: keeper_runtime::LocalDispatcher,
    fake: FakeCompanionServer,
    clock: keeper_testkit::companion::FakeClock,
    synced: tokio::sync::watch::Receiver<u64>,
    quit: tokio::sync::watch::Sender<bool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    _state: (tempfile::TempDir, DataLock),
}

impl AskedAbout {
    const THREAD: &str = "t-found";

    /// The drive's root, the note's file, the note, a saved conversation's
    /// file, its node, and the edge from it to the note.
    fn ids() -> [String; 6] {
        [760, 761, 762, 763, 764, 765].map(about_ulid)
    }
    /// A folder of the same drive whose content is kept from the person.
    fn hidden_folder() -> String {
        about_ulid(766)
    }
    /// Another node of the same graph, of no file.
    fn other_node() -> String {
        about_ulid(767)
    }
    /// A file of the second drive, and one of the second domain and its node.
    fn elsewhere() -> [String; 3] {
        [768, 769, 770].map(about_ulid)
    }

    fn seed_work(path: &Path) {
        let ids = Self::ids();
        let [second_file, ..] = Self::elsewhere();
        story_3_4_dual_recipient_harness::seed_edge_only_replica(
            path, &ids[0], &ids[1], &ids[2], &ids[3], &ids[4], &ids[5],
        );
        let conn = rusqlite::Connection::open(path).expect("the replica");
        for scopes in [
            r#"{"files_domain":"work"}"#,
            r#"{"files_drive":"work/files"}"#,
            r#"{"files_drive":"work/second"}"#,
        ] {
            conn.execute(
                "INSERT OR REPLACE INTO _syncular_units(id, scopes, status, cursor) \
                 VALUES (?1, ?1, 'active', NULL)",
                [scopes],
            )
            .expect("a drive unit");
        }
        let second = about_ulid(771);
        conn.execute(
            "UPDATE files_head SET drives = ?1 WHERE id = 'work'",
            [json!([
                {"name": "files", "root_id": ids[0]},
                {"name": "second", "root_id": second},
            ])
            .to_string()],
        )
        .expect("two drives");
        for (drive, id, parent, name, kind) in [
            ("files", &Self::hidden_folder(), &ids[0], "hidden", "dir"),
            ("second", &second, &second, "second", "dir"),
            ("second", &second_file, &second, "second.md", "file"),
        ] {
            seed_file_entry(&conn, "work", drive, id, parent, name, kind, "live");
        }
        for (id, sources) in [(&ids[1], "[]"), (&Self::hidden_folder(), "[\"hidden\"]")] {
            conn.execute(
                "INSERT INTO files_entry_sources (id, domain, revision, sources, author_actor, \
                 author_client, _syncular_version) VALUES (?1, 'work', 'r1', ?2, 'ana', 'dev1', 1)",
                [id.as_str(), sources],
            )
            .expect("where an entry is from");
        }
        let other = Self::other_node();
        seed_kg_node(
            &conn, "work", &other, "Concept", "Other", "{}", "active", None,
        );
        mirror_base(&conn);
    }

    fn seed_kept(path: &Path) {
        let conn = rusqlite::Connection::open(path).expect("the replica");
        let [_, file, node] = Self::elsewhere();
        let root = about_ulid(772);
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
             author_client, _syncular_version) VALUES ('kept', 'kept', '1', 'e1', 'd1', ?1, \
             'ana', 'dev1', 1)",
            [json!([{"name": "files", "root_id": root}]).to_string()],
        )
        .expect("a drive");
        for (id, parent, name, kind) in [
            (&root, &root, "files", "dir"),
            (&file, &root, "kept.md", "file"),
        ] {
            seed_file_entry(&conn, "kept", "files", id, parent, name, kind, "live");
        }
        seed_kg_node(
            &conn, "kept", &node, "Resource", "Kept", "{}", "active", None,
        );
        mirror_base(&conn);
    }

    fn row() -> ThreadRecord {
        ThreadRecord {
            id: Self::THREAD.to_owned(),
            project_id: "p1".to_owned(),
            title: "Found".to_owned(),
            created_at_ms: 1_766_400_000_000,
            updated_at_ms: 1_766_400_100_000,
            ..ThreadRecord::default()
        }
    }

    async fn new() -> Self {
        use keeper_ports::companion::{AboutSubjectLink, NeighbourFacts};
        use keeper_ports::Replica as _;

        let dir = tempfile::tempdir().unwrap();
        let url = keeper_ports::server::ServerUrl::parse(crate::test_support::TEST_SERVER)
            .expect("url")
            .expect("server");
        let kept = keeper_hq_client::databases::replica(dir.path(), &url, "kept", "ana");
        std::fs::create_dir_all(kept.parent().expect("parent")).expect("dir");
        let replica = keeper_replica::SyncularReplica::open(keeper_ports::ReplicaSpec {
            database: "kept".to_owned(),
            path: kept.clone(),
            client_id: Some("dev1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("the second domain's replica");
        replica.close();
        replica.join();
        Self::seed_kept(&kept);
        let hq = crate::test_support::holding_opened(
            (crate::test_support::TEST_SERVER, "keeper-test"),
            dir.path(),
            "work",
            Self::seed_work,
            crate::test_support::Discovers::of_beside("work", "kept"),
            Arc::new(NoRoundsOpener),
            Arc::new(keeper_hq_client::signin::NoAccount),
        )
        .await;
        tokio::time::timeout(Duration::from_secs(10), async {
            while hq.domain_link("work").is_none()
                || hq.domain_link("kept").is_none()
                || hq.sources().len() < 2
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("both domains are held");
        windows_set(&hq).await;
        crate::ports::open_files(&hq, "work")
            .expect("open files")
            .set_folder("files", &dir.path().join("drive-files"))
            .expect("bind files");

        let note = &Self::ids()[2];
        let fake = FakeCompanionServer::new(Script {
            projects: vec![ProjectRecord {
                id: "p1".to_owned(),
                title: "Work".to_owned(),
                ..ProjectRecord::default()
            }],
            threads: vec![Self::row()],
            neighbour_facts: std::collections::BTreeMap::from([(
                Self::THREAD.to_owned(),
                NeighbourFacts {
                    explicit_subjects: vec![AboutSubjectLink {
                        domain: "work".to_owned(),
                        node_id: note.clone(),
                        uri: keeper_link_api::node_link("work", note),
                    }],
                    ..NeighbourFacts::default()
                },
            )]),
            ..Script::connected()
        });
        let state = tempfile::tempdir().unwrap();
        let slot = slot();
        let (store, lock) = fill(slot, state.path());
        store.set(crate::state::COMPANION_ENABLED, "1").unwrap();
        let clock = keeper_testkit::companion::FakeClock::at(1_766_400_200_000);
        let host = Arc::new(CompanionHost::at_clock(
            Some(StateHandle::Slot(slot)),
            Some(Arc::new(fake.clone())),
            Arc::new(clock.clone()),
        ));
        let reads = clock.clone();
        host.drives
            .set_about_clock(Some(Arc::new(move || Clock::now_ms(&reads))));
        let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
            Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
            ShellLink::new(),
        ));
        host.bound(&shell);
        let (_, dispatcher) = keeper_runtime::Runtime::build(
            crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
            vec![keeper_runtime::app_module(), host.module()],
        )
        .expect("runtime builds");
        let (quit, quit_rx) = tokio::sync::watch::channel(false);
        let synced = host.watch_synced();
        let follow = tokio::spawn({
            let companion = Arc::clone(host.companion());
            let mut stop = quit_rx.clone();
            async move {
                companion
                    .follow(async move {
                        let _ = stop.wait_for(|done| *done).await;
                    })
                    .await;
            }
        });
        let watch = tokio::spawn({
            let host = Arc::clone(&host);
            async move {
                host.watch_drives_with_poll(quit_rx, Duration::from_millis(20))
                    .await;
            }
        });
        let mut this = Self {
            dir,
            hq,
            host,
            dispatcher,
            fake,
            clock,
            synced,
            quit,
            tasks: vec![watch, follow],
            _state: (state, lock),
        };
        this.passes(1).await;
        wait_until_live_indexed(this.host.companion(), Self::THREAD).await;
        this
    }

    async fn passes(&mut self, more: u64) {
        passes(&mut self.synced, more).await;
    }

    fn revision(&self) -> u64 {
        self.host.companion().notices().drives_revision()
    }

    /// Wait until the change made since `from` is told, and the passes it asks
    /// for are over.
    async fn told_since(&mut self, from: u64) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while self.revision() == from {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the change is told");
        self.passes(2).await;
    }

    /// Ask, and ask again while something moves, as the page does.
    async fn ask(&self, id: &str, input: Value, pause_ms: u64) -> Result<Value, String> {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            self.clock.advance(pause_ms);
            match self.dispatcher.call(id, input.clone()).await {
                Err(refused)
                    if refused.reason == keeper_companion_api::NEIGHBOURS_BUSY
                        && Instant::now() < until =>
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                answer => return answer.map_err(|refused| refused.reason.to_string()),
            }
        }
    }

    /// Open the conversation: its links are read, unless they are kept.
    async fn open(&self) -> Value {
        let input = json!({
            "environmentId": keeper_testkit::companion::ENVIRONMENT, "threadId": Self::THREAD,
        });
        self.ask(keeper_companion_api::NEIGHBOURS, input, 0)
            .await
            .expect("the links around it")
    }

    /// Open it after so long that its links may be read again.
    async fn open_later(&self) {
        self.clock
            .advance(keeper_companion::neighbours::IDENTITY_COOLDOWN_MS + 1);
        let _ = self.open().await;
    }

    async fn answer_about(&self, node: &str) -> Result<Value, String> {
        let input = json!({
            "server": crate::test_support::TEST_SERVER, "domain": "work", "nodeId": node,
        });
        let pause_ms = keeper_companion::about_node::COOLDOWN_MS + 1;
        self.ask(keeper_companion_api::ABOUT_NODE, input, pause_ms)
            .await
    }

    async fn rows_about(&self, node: &str) -> Result<Value, String> {
        let found = self.answer_about(node).await?;
        Ok(found["rows"].clone())
    }

    /// How those conversations stand, as the answer about `node` says it: the
    /// state, what is asked of the person, and the title.
    async fn standing(&self, node: &str) -> Vec<(String, Value, String)> {
        let rows = self.rows_about(node).await.expect("the note is there");
        let rows = rows.as_array().expect("rows");
        let live = rows.iter().filter(|row| row["live"].is_object());
        let text = |value: &Value| value.as_str().expect("a word").to_owned();
        live.map(|row| {
            let live = &row["live"];
            (
                text(&live["state"]),
                live["needs"].clone(),
                text(&row["title"]),
            )
        })
        .collect()
    }

    /// The server tells of a change, and it is taken in.
    async fn told_by_server(&self, change: Change) {
        let notices = self.host.companion().notices();
        let from = notices.revision();
        self.fake.send(change);
        tokio::time::timeout(Duration::from_secs(10), async {
            while notices.revision() == from {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("the change is taken in");
    }

    /// The conversation's row is now `change` of what it is.
    async fn step(&self, change: impl FnOnce(&mut ThreadRecord)) {
        let row = self
            .host
            .companion()
            .listing(|listing| listing.thread(Self::THREAD).cloned());
        let mut row = row.unwrap_or_else(Self::row);
        change(&mut row);
        self.told_by_server(Change::Row(Box::new(row))).await;
    }

    /// Which conversations of the connected server are said to be about `node`.
    async fn about(&self, node: &str) -> Result<Vec<String>, String> {
        let rows = self.rows_about(node).await?;
        let rows = rows.as_array().expect("rows");
        let live = rows.iter().filter(|row| row["live"].is_object());
        Ok(live
            .filter_map(|row| row["threadId"].as_str().map(str::to_owned))
            .collect())
    }

    /// Somebody changes a row of `domain`.
    async fn change(&mut self, domain: &str, op: keeper_ports::RowOp) {
        let sources = self.hq.sources();
        let source = sources
            .iter()
            .find(|source| source.database == domain)
            .expect("the domain");
        let from = self.revision();
        source.replica.mutate(vec![op]).expect("written");
        self.told_since(from).await;
    }

    async fn end(self) {
        self.quit.send_replace(true);
        for task in self.tasks {
            tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .expect("it ends")
                .expect("joined");
        }
    }
}

/// Give a seeded replica the server's own copy of each row, as a pull leaves it.
fn mirror_base(conn: &rusqlite::Connection) {
    for table in [
        "files_head",
        "files_entries",
        "files_entry_sources",
        "kg_nodes",
        "kg_file_refs",
    ] {
        conn.execute_batch(&format!(
            "INSERT OR REPLACE INTO \"_syncular_base_{table}\" SELECT * FROM \"{table}\""
        ))
        .expect("the server's copy");
    }
}

/// `values` of one row of `table`, changed.
fn patched(table: &str, values: Value) -> keeper_ports::RowOp {
    let Value::Object(values) = values else {
        unreachable!("literal object");
    };
    keeper_ports::RowOp::Patch {
        table: table.to_owned(),
        values,
        base_version: None,
    }
}

/// keeper opens a drive's own store again and again while it is idle: after a
/// round with the server every half minute, for a sweep, for a view. That
/// moves the time stamps of the store's files and may write what no lookup
/// reads, and it changes nothing anybody sees: what was found stays found. A
/// store that another program changed is still noticed, and once it is read
/// again, that is too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_was_found_stays_while_the_store_is_only_worked_in() {
    use keeper_files::local::LocalStore;

    let mut k = AskedAbout::new().await;
    let note = &AskedAbout::ids()[2];
    let (server, state_dir) = k.hq.files_state("work").expect("files_state");
    let local_db = keeper_files::Layout::under(&state_dir).local_db;
    // Somebody holds the store, as a view does, so its log stays on the disk.
    let held = LocalStore::open(&local_db, &server, "work").expect("the held store");
    k.passes(2).await;

    // Found once: the conversation is about the node.
    let links = k.open().await;
    let asked = k.fake.neighbour_calls().len();
    assert_eq!(k.about(note).await, Ok(vec![AskedAbout::THREAD.to_owned()]));
    let found = k.rows_about(note).await;
    k.passes(2).await;
    let before = k.revision();

    let stamps = || {
        let of = |path: &Path| {
            std::fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok()
        };
        (of(&local_db), of(&sidecar_path(&local_db, "-wal")))
    };
    for round in 0..3 {
        // Opened and closed, nothing written: what a round mostly is.
        let was = stamps();
        let files = crate::ports::open_files(&k.hq, "work").expect("a round opens it");
        let _ = files.on_round();
        drop(files);
        assert_ne!(stamps(), was, "the files' time stamps moved");
        k.passes(2).await;
        // And written, as a scheduled drive or a waiting put does.
        held.set_last_scheduled("files", round)
            .expect("written beside the bindings");
        k.passes(2).await;
    }
    assert_eq!(k.revision(), before, "nothing visible changed");
    assert_eq!(k.rows_about(note).await, found, "what was found stays");
    assert_eq!(k.open().await, links, "the links are kept");
    assert_eq!(
        k.fake.neighbour_calls().len(),
        asked,
        "and nothing is asked again"
    );

    // Another program writes into the store: what is known of it does not fit
    // any more, which is said once.
    let foreign = rusqlite::Connection::open(&local_db).expect("another program");
    foreign
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('foreign', '1')",
            [],
        )
        .expect("it writes");
    k.told_since(before).await;
    let unread = k.revision();
    k.passes(3).await;
    assert_eq!(k.revision(), unread, "an unreadable store is told once");
    drop(foreign);
    drop(LocalStore::open(&local_db, &server, "work").expect("keeper opens it again"));
    k.told_since(unread).await;
    let read = k.revision();
    k.passes(3).await;
    assert_eq!(k.revision(), read);
    k.end().await;
}

/// What a conversation is about stands in the person's own message. A row that
/// changes, of the same drive, of another or of another domain, or of the note
/// itself, makes it no less true: the conversation is found without anybody
/// opening it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_was_found_stays_when_rows_change() {
    let mut k = AskedAbout::new().await;
    let [_, _, note, same_drive, _, _] = AskedAbout::ids();
    let [other_drive, other_domain, its_node] = AskedAbout::elsewhere();
    let found = Ok(vec![AskedAbout::THREAD.to_owned()]);
    let _ = k.open().await;
    let asked = k.fake.neighbour_calls().len();
    assert_eq!(k.about(&note).await, found);

    let edited = |id: &str| {
        let values = json!({"id": id, "revision": "r2", "updated_seq": "2"});
        patched("files_entries", values)
    };
    let named = |id: &str| patched("kg_nodes", json!({"id": id, "title": "Said otherwise"}));
    for (what, domain, change) in [
        ("a file of the same drive", "work", edited(&same_drive)),
        ("a file of another drive", "work", edited(&other_drive)),
        ("a file of another domain", "kept", edited(&other_domain)),
        ("a node of another domain", "kept", named(&its_node)),
        ("the note itself", "work", named(&note)),
    ] {
        k.change(domain, change).await;
        assert_eq!(k.about(&note).await, found, "{what} changed");
    }
    assert_eq!(
        k.fake.neighbour_calls().len(),
        asked,
        "and nobody opened the conversation"
    );
    k.end().await;
}

/// What was found of a node is told only while the node is there and the person
/// may see it, which every question asks anew; and where another node took its
/// place, the conversation is not said to be about that one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_was_found_tells_nothing_of_a_node_that_is_gone() {
    let mut k = AskedAbout::new().await;
    let [root, file, note, ..] = AskedAbout::ids();
    let other = AskedAbout::other_node();
    let found = Ok(vec![AskedAbout::THREAD.to_owned()]);
    let gone = Err(keeper_companion_api::ABOUT_NODE_UNAVAILABLE.to_owned());
    let _ = k.open().await;
    let asked = k.fake.neighbour_calls().len();
    assert_eq!(k.about(&note).await, found);

    let hidden = AskedAbout::hidden_folder();
    for (what, table, id, field, value, back) in [
        (
            "archived",
            "kg_nodes",
            &note,
            "lifecycle",
            json!("archived"),
            json!("active"),
        ),
        (
            "merged",
            "kg_nodes",
            &note,
            "merged_into_id",
            json!(other),
            Value::Null,
        ),
        (
            "deleted",
            "files_entries",
            &file,
            "lifecycle",
            json!("deleted"),
            json!("live"),
        ),
        (
            "made private",
            "files_entry_sources",
            &file,
            "sources",
            json!("[\"hidden\"]"),
            json!("[]"),
        ),
        (
            "moved out of sight",
            "files_entries",
            &file,
            "parent_id",
            json!(hidden),
            json!(root),
        ),
    ] {
        let set = |value: Value| patched(table, json!({"id": id, field: value}));
        k.change("work", set(value)).await;
        assert_eq!(k.about(&note).await, gone, "{what}");
        assert_eq!(k.about(&other).await, Ok(Vec::new()), "{what}");
        k.change("work", set(back)).await;
        assert_eq!(k.about(&note).await, found, "no longer {what}");
    }
    assert_eq!(k.fake.neighbour_calls().len(), asked);

    let row = keeper_ports::RowOp::Delete {
        table: "kg_nodes".to_owned(),
        row_id: note.clone(),
        base_version: None,
    };
    k.change("work", row).await;
    assert_eq!(k.about(&note).await, gone, "its row is gone");
    k.end().await;
}

/// What was found was checked against the drives as they were bound: once a
/// folder is taken out, let go or chosen anew, or the domain is left and joined
/// again, it is forgotten until the conversation is opened again; and of a
/// domain that is left or shut nothing is told.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_was_found_is_forgotten_when_the_drives_change() {
    use keeper_files::local::{clear_left, LocalStore};

    let mut k = AskedAbout::new().await;
    let note = &AskedAbout::ids()[2];
    let found = Ok(vec![AskedAbout::THREAD.to_owned()]);
    let gone = Err(keeper_companion_api::ABOUT_NODE_UNAVAILABLE.to_owned());
    let hq = Arc::clone(&k.hq);
    let (server, state_dir) = hq.files_state("work").expect("files_state");
    let layout = keeper_files::Layout::under(&state_dir);
    let files = || crate::ports::open_files(&hq, "work").expect("open files");
    let _ = k.open().await;
    assert_eq!(k.about(note).await, found);

    // Its disk is taken out: no binding is written anew for that.
    let (folder, aside) = (k.dir.path().join("drive-files"), k.dir.path().join("aside"));
    let bound = keeper_files::read_only::bindings_revision();
    let from = k.revision();
    std::fs::rename(&folder, &aside).expect("taken out");
    k.told_since(from).await;
    assert_eq!(k.about(note).await, gone, "its folder is not here");
    let from = k.revision();
    std::fs::rename(&aside, &folder).expect("put back");
    k.told_since(from).await;
    assert_eq!(k.about(note).await, Ok(Vec::new()), "and here again");
    assert_eq!(keeper_files::read_only::bindings_revision(), bound);
    k.open_later().await;
    assert_eq!(k.about(note).await, found);

    let from = k.revision();
    LocalStore::open(&layout.local_db, &server, "work")
        .expect("the store")
        .unbind_folder("files")
        .expect("let go");
    k.told_since(from).await;
    assert_eq!(k.about(note).await, Ok(Vec::new()), "its folder is let go");
    k.open_later().await;
    assert_eq!(k.about(note).await, found);

    let from = k.revision();
    files()
        .set_folder("files", &k.dir.path().join("elsewhere"))
        .expect("bound anew");
    k.told_since(from).await;
    assert_eq!(k.about(note).await, Ok(Vec::new()), "another folder");
    k.open_later().await;
    assert_eq!(k.about(note).await, found);

    let from = k.revision();
    files().leave().expect("left");
    k.told_since(from).await;
    assert_eq!(k.about(note).await, gone, "the domain is left");
    let from = k.revision();
    clear_left(&layout, &server, "work").expect("joined again");
    files()
        .set_folder("files", &k.dir.path().join("elsewhere"))
        .expect("and its folder is bound again");
    k.told_since(from).await;
    assert_eq!(k.about(note).await, Ok(Vec::new()), "and joined again");
    k.open_later().await;
    assert_eq!(k.about(note).await, found);

    let from = k.revision();
    let device = keeper_keyed::Device::new(k.dir.path(), &["keeper.db"]);
    let _keyed = keeper_keyed::begin()
        .expect("begin")
        .locked(&device)
        .expect("locked");
    assert_eq!(k.about(note).await, gone, "the domain is shut");
    k.told_since(from).await;
    assert_eq!(k.about(note).await, gone, "and stays so");
    k.end().await;
}

/// Rows and bindings that change between two passes of the watcher are told as a
/// change of the bindings, which forgets what was found.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_was_found_is_forgotten_when_drives_and_rows_change_at_once() {
    let mut k = AskedAbout::new().await;
    let [_, _, note, same_drive, _, _] = AskedAbout::ids();
    let folder = k.dir.path().join("kept-files");
    let from = k.revision();
    crate::ports::open_files(&k.hq, "kept")
        .expect("open files")
        .set_folder("files", &folder)
        .expect("bound");
    k.told_since(from).await;
    let _ = k.open().await;
    assert_eq!(
        k.about(&note).await,
        Ok(vec![AskedAbout::THREAD.to_owned()])
    );

    // No pass falls between the two: the disk of the other domain is taken out,
    // and a file of this one is edited.
    let passes = Arc::clone(&k.host.watch_worker_permit);
    let held = passes.acquire_owned().await.expect("no pass goes on");
    let from = k.revision();
    std::fs::rename(&folder, k.dir.path().join("aside")).expect("taken out");
    let edited = json!({"id": same_drive, "revision": "r2", "updated_seq": "2"});
    let work = k.hq.sources().into_iter().find(|s| s.database == "work");
    work.expect("the domain")
        .replica
        .mutate(vec![patched("files_entries", edited)])
        .expect("written");
    drop(held);
    k.told_since(from).await;
    assert_eq!(k.revision(), from + 1, "told once, by one pass");
    assert_eq!(k.about(&note).await, Ok(Vec::new()));
    k.end().await;
}

/// The person asks about a note, puts the conversation away and comes back to
/// the note: the conversation is found at every step its agent made meanwhile,
/// without anybody opening it, and stands there as it stands now.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_was_found_stays_while_the_agent_works() {
    let k = AskedAbout::new().await;
    let note = &AskedAbout::ids()[2];
    let _ = k.open().await;
    let asked = k.fake.neighbour_calls().len();
    let stands =
        |state: &str, needs: Value, title: &str| vec![(state.to_owned(), needs, title.to_owned())];
    assert_eq!(k.standing(note).await, stands("idle", Value::Null, "Found"));

    let run = |id: &str| {
        Some(FinishedRun {
            id: id.to_owned(),
            ended_at_ms: 1_766_400_101_000,
        })
    };
    k.step(|row| {
        row.active = true;
        row.updated_at_ms += 1_000;
    })
    .await;
    assert_eq!(
        k.standing(note).await,
        stands("working", Value::Null, "Found")
    );
    k.step(|row| {
        row.title = "Named by the server".to_owned();
        row.updated_at_ms += 1_000;
    })
    .await;
    let named = "Named by the server";
    assert_eq!(
        k.standing(note).await,
        stands("working", Value::Null, named)
    );
    k.step(|row| {
        row.pending = Some(Pending::Question);
        row.updated_at_ms += 1_000;
    })
    .await;
    let question = json!("question");
    assert_eq!(k.standing(note).await, stands("needs_you", question, named));
    // Answered and finished, in the same millisecond as far as the row says.
    k.step(|row| {
        row.pending = None;
        row.active = false;
        row.finished = run("run-1");
    })
    .await;
    assert_eq!(k.standing(note).await, stands("idle", Value::Null, named));
    k.step(|row| {
        row.active = true;
        row.finished = None;
        row.updated_at_ms += 60_000;
    })
    .await;
    assert_eq!(
        k.standing(note).await,
        stands("working", Value::Null, named)
    );
    k.step(|row| {
        row.active = false;
        row.finished = run("run-2");
        row.settled = true;
        row.updated_at_ms += 1_000;
    })
    .await;
    assert_eq!(
        k.standing(note).await,
        stands("settled", Value::Null, named)
    );
    assert_eq!(k.fake.neighbour_calls().len(), asked, "nobody opened it");
    k.end().await;
}

/// A conversation that did not just go on is found no more until it is opened
/// again: one moved to another project, whose time went back, that was archived,
/// or of a server the person disconnected.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_was_found_is_forgotten_with_the_conversation() {
    let k = AskedAbout::new().await;
    let note = &AskedAbout::ids()[2];
    let found = Ok(vec![AskedAbout::THREAD.to_owned()]);
    k.told_by_server(Change::Project(ProjectRecord {
        id: "p2".to_owned(),
        title: "Elsewhere".to_owned(),
        ..ProjectRecord::default()
    }))
    .await;
    let _ = k.open().await;
    assert_eq!(k.about(note).await, found);

    k.step(|row| {
        row.project_id = "p2".to_owned();
        row.updated_at_ms += 1_000;
    })
    .await;
    assert_eq!(k.about(note).await, Ok(Vec::new()), "in another project");
    k.open_later().await;
    assert_eq!(k.about(note).await, found);

    k.step(|row| row.updated_at_ms -= 500).await;
    assert_eq!(k.about(note).await, Ok(Vec::new()), "its time went back");
    k.open_later().await;
    assert_eq!(k.about(note).await, found);

    let row = k
        .host
        .companion()
        .listing(|listing| listing.thread(AskedAbout::THREAD).cloned())
        .expect("its row");
    k.fake.script(|script| {
        script.archived = vec![ThreadRecord {
            archived_at_ms: Some(row.updated_at_ms + 1),
            ..row.clone()
        }];
    });
    k.told_by_server(Change::RowGone(AskedAbout::THREAD.to_owned()))
        .await;
    assert_eq!(k.about(note).await, Ok(Vec::new()), "archived");
    k.fake.script(|script| script.archived.clear());
    k.told_by_server(Change::Row(Box::new(row))).await;
    assert_eq!(k.about(note).await, Ok(Vec::new()), "and taken from there");
    k.open_later().await;
    assert_eq!(k.about(note).await, found);

    let _ = keeper_companion::connect::disconnect(k.host.companion()).await;
    assert_eq!(k.about(note).await, Ok(Vec::new()), "disconnected");
    k.end().await;
}

/// The person asks, sees the agent begin and puts the conversation away: its
/// links were read just once, and the agent went on in the midst of it. They
/// are of a moment that passed and nobody is given them; what the message named
/// is known.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_the_only_reading_named_is_found_though_the_agent_went_on() {
    let k = AskedAbout::new().await;
    let note = &AskedAbout::ids()[2];
    let held = k.fake.hold("neighbour_facts");
    let input = json!({
        "environmentId": keeper_testkit::companion::ENVIRONMENT,
        "threadId": AskedAbout::THREAD,
    });
    let (links, ()) = tokio::join!(
        k.dispatcher.call(keeper_companion_api::NEIGHBOURS, input),
        async {
            k.fake.called("neighbour_facts", 1).await;
            k.step(|row| {
                row.active = true;
                row.updated_at_ms += 1_000;
            })
            .await;
            held.release();
        }
    );
    assert_eq!(
        links.expect_err("of a moment that passed").reason,
        keeper_companion_api::NEIGHBOURS_BUSY
    );
    assert_eq!(
        k.standing(note).await,
        [("working".to_owned(), Value::Null, "Found".to_owned())]
    );
    assert_eq!(k.fake.neighbour_calls().len(), 1);
    k.end().await;
}

/// A conversation of which a message of the person's was not read may be about
/// any note, which is said until it is read whole, or gone. How many of its links
/// were read is no matter here: a long conversation makes no other answer
/// incomplete.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_not_known_of_a_conversation_ends_with_a_reading_or_with_it() {
    let mut k = AskedAbout::new().await;
    let [_, _, note, same_drive, _, _] = AskedAbout::ids();
    let read_whole = |k: &AskedAbout, read: bool| {
        k.fake.script(|script| {
            let facts = script.neighbour_facts.get_mut(AskedAbout::THREAD);
            let facts = facts.expect("its facts");
            facts.explicit_subjects.clear();
            facts.partial = true;
            facts.subjects_partial = !read;
        });
    };
    let partial =
        |answer: Result<Value, String>| answer.expect("the note is there")["partial"].clone();
    // Past the pause in which saved copies are not looked through again, which
    // makes an answer incomplete by itself.
    let later = |k: &AskedAbout| k.clock.advance(6_000);

    read_whole(&k, false);
    let _ = k.open().await;
    assert_eq!(partial(k.answer_about(&note).await), true);
    let edited = json!({"id": same_drive, "revision": "r2", "updated_seq": "2"});
    k.change("work", patched("files_entries", edited)).await;
    k.step(|row| row.updated_at_ms += 1_000).await;
    later(&k);
    assert_eq!(
        partial(k.answer_about(&note).await),
        true,
        "still not known"
    );
    read_whole(&k, true);
    k.open_later().await;
    assert_eq!(partial(k.answer_about(&note).await), false, "it names none");

    read_whole(&k, false);
    k.open_later().await;
    assert_eq!(partial(k.answer_about(&note).await), true);
    k.told_by_server(Change::RowGone(AskedAbout::THREAD.to_owned()))
        .await;
    later(&k);
    assert_eq!(partial(k.answer_about(&note).await), false, "it is gone");
    k.end().await;
}

/// A row that comes in the midst of a visibility scan leaves its answer as it
/// is, unless the scan itself read something else than before: the next pass,
/// which that row asks for, sees the rest.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_row_that_comes_during_a_scan_is_no_visible_change() {
    struct ResetVisHook;
    impl Drop for ResetVisHook {
        fn drop(&mut self) {
            set_vis_query_hook(None);
        }
    }
    let _reset = ResetVisHook;

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_without_rounds(dir.path(), "work", seed_work_neighbours).await;
    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();
    let host = Arc::new(CompanionHost::new(Some(StateHandle::Slot(slot)), None));
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    host.bound(&shell);
    let (quit, quit_rx) = tokio::sync::watch::channel(false);
    let mut synced = host.watch_synced();
    let watch_task = tokio::spawn({
        let host = Arc::clone(&host);
        async move {
            host.watch_drives_with_poll(quit_rx, Duration::from_millis(20))
                .await;
        }
    });
    passes(&mut synced, 3).await;
    let before = host.companion().notices().drives_revision();

    // The next scan is begun by one such row and meets another.
    let replica = Arc::clone(&hq.sources()[0].replica);
    let met = Arc::new(AtomicBool::new(false));
    set_vis_query_hook(Some(Arc::new({
        let (replica, met) = (Arc::clone(&replica), Arc::clone(&met));
        move |table| {
            if table != "files_entries" || met.swap(true, Ordering::SeqCst) {
                return;
            }
            let rows = replica.state().rows;
            replica
                .mutate(unseen_row("unseen_2"))
                .expect("a row comes during the scan");
            let until = Instant::now() + Duration::from_secs(10);
            while replica.state().rows == rows && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_ne!(
                replica.state().rows,
                rows,
                "it is published within the scan"
            );
        }
    })));
    replica
        .mutate(unseen_row("unseen_1"))
        .expect("a row comes before it");
    tokio::time::timeout(Duration::from_secs(10), async {
        while !met.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the scan met the row");
    passes(&mut synced, 3).await;
    assert_eq!(
        host.companion().notices().drives_revision(),
        before,
        "nothing visible changed"
    );

    quit.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), watch_task)
        .await
        .expect("it ends")
        .expect("joined");
}

/// Story 3.3 · B2/M2 Transient ABA Mount & Pre-Baseline Regression Proof:
/// Proves that a foreground lookup observing a different mount state between
/// two watcher passes — or before the watcher's very first baseline — cannot
/// leave a stale Changed link or stale partial result displayed when the mount
/// reverts before the next watcher pass, while steady passes stay flat.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watch_drives_invalidates_transient_foreground_mount_aba_and_pre_baseline() {
    use keeper_files::local::LocalStore;
    use keeper_ports::companion::{
        NeighbourCheckpointFile, NeighbourFacts, ProjectRecord, ThreadRecord, WorktreeBase,
    };
    use keeper_runtime::Runtime;
    use keeper_runtime_api::ErrorCode;
    use keeper_testkit::companion::{FakeCompanionServer, Script, ENVIRONMENT as FAKE_ENV};

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_without_rounds(dir.path(), "work", seed_work_neighbours).await;
    let (server, state_dir) = hq.files_state("work").expect("files_state");
    let layout = keeper_files::Layout::under(&state_dir);

    let drive_dir = dir.path().join("drive-files");
    std::fs::create_dir_all(&drive_dir).expect("drive_dir");
    {
        let files = crate::ports::open_files(&hq, "work").expect("open files");
        files.set_folder("files", &drive_dir).expect("bind files");
    }
    let _held_store = LocalStore::open(&layout.local_db, &server, "work").expect("keep store open");

    let marker_dir = drive_dir.join(".keeper-sync");
    let marker_path = std::fs::read_dir(&marker_dir)
        .expect("read marker dir")
        .filter_map(|entry| Some(entry.ok()?.path()))
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .expect("expected marker json file");
    let marker_aside = dir.path().join("marker-aside.json");

    let canonical_repo = drive_dir
        .canonicalize()
        .unwrap()
        .join("Repo")
        .to_str()
        .unwrap()
        .to_owned();

    let thread_aba_present = "t_aba_present";
    let thread_aba_partial = "t_aba_partial";
    let thread_pre_baseline = "t_pre_baseline";
    let make_script = || {
        let mut threads = Vec::new();
        let mut neighbour_facts = std::collections::BTreeMap::new();
        for (idx, tid) in [thread_aba_present, thread_aba_partial, thread_pre_baseline]
            .into_iter()
            .enumerate()
        {
            threads.push(ThreadRecord {
                id: tid.to_owned(),
                project_id: "p1".to_owned(),
                title: format!("ABA check {idx}"),
                created_at_ms: 1_766_400_000_000,
                updated_at_ms: 1_766_400_100_000 + u64::try_from(idx).unwrap_or(0),
                ..ThreadRecord::default()
            });
            neighbour_facts.insert(
                tid.to_owned(),
                NeighbourFacts {
                    worktree: WorktreeBase::Absent,
                    checkpoint_files: vec![NeighbourCheckpointFile {
                        scope_cwd: canonical_repo.clone(),
                        path: "CaseFile.rs".to_owned(),
                        at_ms: 1_766_400_100_000,
                    }],
                    pulls: Vec::new(),
                    note_tokens: Vec::new(),
                    explicit_subjects: Vec::new(),
                    subjects_partial: false,
                    partial: false,
                },
            );
        }
        Script {
            projects: vec![ProjectRecord {
                id: "p1".to_owned(),
                title: "Work".to_owned(),
                workspace_root: Some(canonical_repo.clone()),
                pinned_at_ms: None,
                archived: false,
            }],
            threads,
            neighbour_facts,
            ..Script::connected()
        }
    };

    let query = NeighbourDriveQuery {
        files: vec![NeighbourFileRequest {
            base: canonical_repo.clone(),
            relative_path: "CaseFile.rs".to_owned(),
        }],
        notes: Vec::new(),
        subjects: Vec::new(),
    };
    let not_cancelled = AtomicBool::new(false);

    // --- Sequence A & B: ABA in both directions between controlled watch passes ---
    let fake = FakeCompanionServer::new(make_script());
    let slot_a = slot();
    let (store_a, _lock_a) = fill(slot_a, dir.path());
    store_a.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let host = Arc::new(CompanionHost::new(
        Some(StateHandle::Slot(slot_a)),
        Some(Arc::new(fake)),
    ));
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    host.bound(&shell);

    let (_, dispatcher) = Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![keeper_runtime::app_module(), host.module()],
    )
    .expect("runtime builds");

    // Start with marker removed (unavailable baseline) and a deterministic
    // pass gate so no background wake can slip a watch pass in between our
    // controlled ABA steps.
    std::fs::rename(&marker_path, &marker_aside).expect("remove marker before baseline");
    let pass_gate = host.enable_watch_pass_gate();

    let (quit, quit_rx) = tokio::sync::watch::channel(false);
    let follow_task = tokio::spawn({
        let companion = Arc::clone(host.companion());
        let mut stop = quit_rx.clone();
        async move {
            companion
                .follow(async move {
                    let _ = stop.wait_for(|done| *done).await;
                })
                .await;
        }
    });
    let mut synced = host.watch_synced();
    let watch_task = tokio::spawn({
        let host = Arc::clone(&host);
        async move {
            host.watch_drives_with_poll(quit_rx, Duration::from_secs(300))
                .await;
        }
    });

    // Wait for baseline pass 1 (unavailable) and live index.
    tokio::time::timeout(Duration::from_secs(5), synced.wait_for(|&n| n >= 1))
        .await
        .expect("unavailable baseline pass")
        .expect("watch_synced alive");
    wait_until_live_indexed(host.companion(), thread_aba_present).await;
    let rev_before_aba_a = host.companion().notices().drives_revision();

    // Sequence A: put original marker back verbatim, run foreground lookup that
    // legitimately resolves & caches `n_case`, then remove marker again BEFORE
    // releasing pass 2.
    std::fs::rename(&marker_aside, &marker_path).expect("temporarily restore marker");
    let input_a = json!({"environmentId": FAKE_ENV, "threadId": thread_aba_present});
    let res_a = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input_a.clone())
        .await
        .expect("foreground lookup during temporary restore");
    assert!(
        res_a["nodes"]
            .as_array()
            .expect("nodes")
            .iter()
            .any(|n| n["nodeId"] == "n_case"),
        "foreground lookup must see n_case while marker is restored: {res_a}"
    );
    std::fs::rename(&marker_path, &marker_aside)
        .expect("remove marker again before next watcher pass");

    // Release pass 2 without calling any further lookup.
    let synced_before_a = *synced.borrow();
    pass_gate.notify_one();
    tokio::time::timeout(
        Duration::from_secs(5),
        synced.wait_for(|&n| n > synced_before_a),
    )
    .await
    .expect("pass 2 after ABA removal")
    .expect("watch_synced alive");
    let rev_after_aba_a = host.companion().notices().drives_revision();
    assert!(
        rev_after_aba_a > rev_before_aba_a,
        "watcher must advance drives_revision after transient ABA restore+loss before any lookup"
    );

    // Immediate lookup during cooldown must NOT return stale cached `n_case`.
    let busy_a = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input_a)
        .await
        .expect_err("ABA invalidation must evict cached n_case");
    assert_eq!(busy_a.code, ErrorCode::Refused);
    assert_eq!(busy_a.reason, "neighbours_busy");

    let unmounted_stamp = host
        .drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp after ABA A");
    let unmounted_reply = host
        .drives
        .resolve_neighbours(&query, &unmounted_stamp, &not_cancelled);
    assert!(!unmounted_reply.stale && unmounted_reply.partial);
    assert_eq!(unmounted_reply.files, [None]);

    // Subsequent stable passes while still unavailable must stay flat.
    for _ in 0..2 {
        let before = *synced.borrow();
        pass_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), synced.wait_for(|&n| n > before))
            .await
            .expect("stable pass after ABA A")
            .expect("watch_synced alive");
        assert_eq!(
            host.companion().notices().drives_revision(),
            rev_after_aba_a,
            "stable passes after ABA A must keep drives_revision flat"
        );
    }

    quit.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), watch_task)
        .await
        .expect("watch_task timed out")
        .expect("watch_task join");
    tokio::time::timeout(Duration::from_secs(5), follow_task)
        .await
        .expect("follow_task timed out")
        .expect("follow_task join");
    drop(_lock_a);

    // --- Sequence B (Reverse ABA): settle watcher baseline with marker PRESENT,
    // remove marker for a foreground lookup that caches a partial result, then
    // restore marker verbatim BEFORE releasing the next watcher pass.
    std::fs::rename(&marker_aside, &marker_path).expect("restore marker for reverse ABA baseline");
    let fake_b = FakeCompanionServer::new(make_script());
    let slot_b = slot();
    let (store_b, _lock_b) = fill(slot_b, dir.path());
    store_b.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let host_b = Arc::new(CompanionHost::new(
        Some(StateHandle::Slot(slot_b)),
        Some(Arc::new(fake_b)),
    ));
    let shell_b: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    host_b.bound(&shell_b);
    let (_, dispatcher_b) = Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![keeper_runtime::app_module(), host_b.module()],
    )
    .expect("runtime builds");

    let pass_gate_b = host_b.enable_watch_pass_gate();
    let (quit_b, quit_b_rx) = tokio::sync::watch::channel(false);
    let follow_b = tokio::spawn({
        let companion = Arc::clone(host_b.companion());
        let mut stop = quit_b_rx.clone();
        async move {
            companion
                .follow(async move {
                    let _ = stop.wait_for(|done| *done).await;
                })
                .await;
        }
    });
    let mut synced_b = host_b.watch_synced();
    let watch_b = tokio::spawn({
        let host = Arc::clone(&host_b);
        async move {
            host.watch_drives_with_poll(quit_b_rx, Duration::from_secs(300))
                .await;
        }
    });
    tokio::time::timeout(Duration::from_secs(5), synced_b.wait_for(|&n| n >= 1))
        .await
        .expect("present baseline pass")
        .expect("watch_synced_b alive");
    wait_until_live_indexed(host_b.companion(), thread_aba_partial).await;
    let rev_present_baseline = host_b.companion().notices().drives_revision();

    std::fs::rename(&marker_path, &marker_aside).expect("temporarily remove marker");
    let input_b = json!({"environmentId": FAKE_ENV, "threadId": thread_aba_partial});
    let res_b = dispatcher_b
        .call(keeper_companion_api::NEIGHBOURS, input_b.clone())
        .await
        .expect("foreground lookup during temporary removal");
    assert_eq!(res_b["partial"], json!(true));
    assert!(
        !res_b["nodes"]
            .as_array()
            .expect("nodes")
            .iter()
            .any(|n| n["nodeId"] == "n_case"),
        "temporary removal must cache partial result without n_case: {res_b}"
    );
    std::fs::rename(&marker_aside, &marker_path)
        .expect("restore original marker before next watcher pass");

    let synced_before_b = *synced_b.borrow();
    pass_gate_b.notify_one();
    tokio::time::timeout(
        Duration::from_secs(5),
        synced_b.wait_for(|&n| n > synced_before_b),
    )
    .await
    .expect("pass after reverse ABA restore")
    .expect("watch_synced_b alive");
    let rev_after_aba_b = host_b.companion().notices().drives_revision();
    assert!(
        rev_after_aba_b > rev_present_baseline,
        "watcher must advance drives_revision after reverse ABA loss+restore so partial result recovers"
    );

    let busy_b = dispatcher_b
        .call(keeper_companion_api::NEIGHBOURS, input_b)
        .await
        .expect_err("reverse ABA invalidation must evict cached partial result");
    assert_eq!(busy_b.code, ErrorCode::Refused);
    assert_eq!(busy_b.reason, "neighbours_busy");

    let restored_stamp = host_b
        .drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp after reverse ABA");
    let restored_reply = host_b
        .drives
        .resolve_neighbours(&query, &restored_stamp, &not_cancelled);
    assert!(!restored_reply.stale && !restored_reply.partial);
    assert_eq!(
        restored_reply.files[0].as_ref().map(|n| n.node_id.as_str()),
        Some("n_case")
    );

    for _ in 0..2 {
        let before = *synced_b.borrow();
        pass_gate_b.notify_one();
        tokio::time::timeout(Duration::from_secs(5), synced_b.wait_for(|&n| n > before))
            .await
            .expect("stable pass after reverse ABA")
            .expect("watch_synced_b alive");
        assert_eq!(
            host_b.companion().notices().drives_revision(),
            rev_after_aba_b,
            "stable passes after reverse ABA must keep drives_revision flat"
        );
    }

    quit_b.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), watch_b)
        .await
        .expect("watch_b timed out")
        .expect("watch_b join");
    tokio::time::timeout(Duration::from_secs(5), follow_b)
        .await
        .expect("follow_b timed out")
        .expect("follow_b join");
    drop(_lock_b);

    // --- Sequence C: Foreground lookup BEFORE watcher's first baseline completes ---
    let fake_c = FakeCompanionServer::new(make_script());
    let slot_c = slot();
    let (store_c, _lock_c) = fill(slot_c, dir.path());
    store_c.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let host_c = Arc::new(CompanionHost::new(
        Some(StateHandle::Slot(slot_c)),
        Some(Arc::new(fake_c)),
    ));
    let shell_c: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    host_c.bound(&shell_c);

    let (_, dispatcher_c) = Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![keeper_runtime::app_module(), host_c.module()],
    )
    .expect("runtime builds");

    let (quit_c, quit_c_rx) = tokio::sync::watch::channel(false);
    let follow_c = tokio::spawn({
        let companion = Arc::clone(host_c.companion());
        let mut stop = quit_c_rx.clone();
        async move {
            companion
                .follow(async move {
                    let _ = stop.wait_for(|done| *done).await;
                })
                .await;
        }
    });
    wait_until_live_indexed(host_c.companion(), thread_pre_baseline).await;

    // Marker is PRESENT; run foreground lookup BEFORE starting `watch_drives`.
    let input_c = json!({"environmentId": FAKE_ENV, "threadId": thread_pre_baseline});
    let res_c = dispatcher_c
        .call(keeper_companion_api::NEIGHBOURS, input_c.clone())
        .await
        .expect("pre-baseline foreground lookup");
    assert!(
        res_c["nodes"]
            .as_array()
            .expect("nodes")
            .iter()
            .any(|n| n["nodeId"] == "n_case"),
        "pre-baseline foreground lookup must resolve n_case: {res_c}"
    );
    let rev_before_first_watch = host_c.companion().notices().drives_revision();

    // Remove marker BEFORE watcher's very first baseline runs.
    std::fs::rename(&marker_path, &marker_aside).expect("remove marker before first watch pass");

    let pass_gate_c = host_c.enable_watch_pass_gate();
    let mut synced_c = host_c.watch_synced();
    let watch_c = tokio::spawn({
        let host = Arc::clone(&host_c);
        async move {
            host.watch_drives_with_poll(quit_c_rx, Duration::from_secs(300))
                .await;
        }
    });
    tokio::time::timeout(Duration::from_secs(5), synced_c.wait_for(|&n| n >= 1))
        .await
        .expect("first watcher pass after pre-baseline foreground lookup")
        .expect("watch_synced_c alive");

    let rev_after_first_watch = host_c.companion().notices().drives_revision();
    assert!(
        rev_after_first_watch > rev_before_first_watch,
        "watcher's first baseline must invalidate a pre-baseline foreground lookup whose mount disappeared"
    );
    let busy_c = dispatcher_c
        .call(keeper_companion_api::NEIGHBOURS, input_c)
        .await
        .expect_err("first baseline must evict stale pre-baseline cached n_case");
    assert_eq!(busy_c.code, ErrorCode::Refused);
    assert_eq!(busy_c.reason, "neighbours_busy");

    // Second stable pass stays flat.
    let before_c2 = *synced_c.borrow();
    pass_gate_c.notify_one();
    tokio::time::timeout(
        Duration::from_secs(5),
        synced_c.wait_for(|&n| n > before_c2),
    )
    .await
    .expect("second pass stays flat")
    .expect("watch_synced_c alive");
    assert_eq!(
        host_c.companion().notices().drives_revision(),
        rev_after_first_watch
    );

    quit_c.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), watch_c)
        .await
        .expect("watch_c timed out")
        .expect("watch_c join");
    tokio::time::timeout(Duration::from_secs(5), follow_c)
        .await
        .expect("follow_c timed out")
        .expect("follow_c join");
}

/// Story 3.3 · Switch-Off Mid-Scan Cancellation Regression Proof:
/// Turning Companion off while a visibility scan is paused after its first table
/// query MUST ignore unrelated settings writes, cooperatively cancel the
/// in-progress scan on OFF, prevent any overlapping second worker if toggled
/// back ON while the first worker is still paused, release the single-worker
/// permit cleanly, and keep `drives_revision` unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watch_drives_cancels_in_progress_scan_on_switch_off() {
    struct ResetVisHook;
    impl Drop for ResetVisHook {
        fn drop(&mut self) {
            set_vis_query_hook(None);
        }
    }
    struct ReleaseGateOnDrop(Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);
    impl Drop for ReleaseGateOnDrop {
        fn drop(&mut self) {
            let (lock, cvar) = &*self.0;
            *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
            cvar.notify_all();
        }
    }
    let _reset_hook = ResetVisHook;

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_without_rounds(dir.path(), "work", seed_work_neighbours).await;

    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let host = Arc::new(CompanionHost::new(Some(StateHandle::Slot(slot)), None));
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    host.bound(&shell);

    let entered_tx = Arc::new(std::sync::Mutex::new(
        None::<tokio::sync::oneshot::Sender<()>>,
    ));
    let (tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
    *entered_tx.lock().unwrap() = Some(tx);

    let gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let _release_on_drop = ReleaseGateOnDrop(Arc::clone(&gate));
    let queries_run = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    {
        let entered_tx = Arc::clone(&entered_tx);
        let gate = Arc::clone(&gate);
        let queries_run = Arc::clone(&queries_run);
        set_vis_query_hook(Some(Arc::new(move |_table| {
            let n = queries_run.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                if let Some(tx) = entered_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let (lock, cvar) = &*gate;
                let mut released = lock.lock().unwrap_or_else(PoisonError::into_inner);
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while !*released {
                    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    let (next, _) = cvar
                        .wait_timeout(released, remaining)
                        .unwrap_or_else(PoisonError::into_inner);
                    released = next;
                }
            }
        })));
    }

    let rev_before = host.companion().notices().drives_revision();
    let mut cancelled_rx = host.watch_cancelled();
    let mut resubscribed_rx = host.watch_switch_resubscribed();
    let mut permit_wait_rx = host.watch_permit_waiting();
    let (quit, quit_rx) = tokio::sync::watch::channel(false);
    let watch_task = tokio::spawn({
        let host = Arc::clone(&host);
        async move {
            host.watch_drives(quit_rx).await;
        }
    });

    // Wait until BOTH the first visibility query is paused inside the worker
    // AND the watcher has established its first in-scan `switch_changed`
    // subscription, so the upcoming unrelated write cannot precede it.
    tokio::time::timeout(Duration::from_secs(5), entered_rx)
        .await
        .expect("first visibility query entered")
        .expect("entered channel open");
    tokio::time::timeout(
        Duration::from_secs(5),
        resubscribed_rx.wait_for(|&n| n >= 1),
    )
    .await
    .expect("watch_drives must create initial in-scan switch subscription")
    .expect("watch_switch_resubscribed alive");
    assert_eq!(
        host.watch_worker_permit.available_permits(),
        0,
        "single-worker permit must be held while scan is in progress"
    );

    // An unrelated settings write must wake the switch select, re-create the
    // in-scan switch subscription (count >= 2), and NOT cancel the scan.
    store.set("unrelated.test.setting", "1").unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        resubscribed_rx.wait_for(|&n| n >= 2),
    )
    .await
    .expect("watch_drives must process unrelated settings write and re-subscribe")
    .expect("watch_switch_resubscribed alive");
    assert_eq!(
        *cancelled_rx.borrow(),
        0,
        "unrelated settings write must not cancel in-progress scan"
    );

    // Disable Companion while the scan is paused and await explicit
    // cancellation acknowledgement.
    store.set(crate::state::COMPANION_ENABLED, "0").unwrap();
    tokio::time::timeout(Duration::from_secs(5), cancelled_rx.wait_for(|&n| n >= 1))
        .await
        .expect("watch_drives must explicitly acknowledge OFF cancellation")
        .expect("watch_cancelled alive");

    // Toggling Companion back ON while worker #1 is still paused must re-enter
    // permit acquisition and block without spawning a second overlapping worker.
    let permit_wait_before = *permit_wait_rx.borrow();
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        permit_wait_rx.wait_for(|&n| n > permit_wait_before),
    )
    .await
    .expect("watch_drives must reach permit wait after ON toggle")
    .expect("watch_permit_waiting alive");
    assert_eq!(
        host.watch_worker_permit.available_permits(),
        0,
        "single-worker permit must remain held by paused worker #1"
    );
    assert_eq!(
        queries_run.load(Ordering::SeqCst),
        1,
        "toggling ON while worker #1 is paused must not spawn an overlapping second worker"
    );

    // Switch back OFF before releasing worker #1 so the watcher parks cleanly
    // once worker #1 exits and releases the permit.
    store.set(crate::state::COMPANION_ENABLED, "0").unwrap();
    {
        let (lock, cvar) = &*gate;
        *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
        cvar.notify_all();
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.watch_worker_permit.available_permits() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cancelled worker must release its single-worker permit");

    assert_eq!(
        queries_run.load(Ordering::SeqCst),
        1,
        "cooperative cancellation must stop after the first query without scanning remaining tables"
    );
    assert_eq!(
        host.companion().notices().drives_revision(),
        rev_before,
        "cancelled scan must not publish a drives_revision bump"
    );

    quit.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), watch_task)
        .await
        .expect("watch_task timed out")
        .expect("watch_task join");
}

/// Story 3.3 · Round-6 Cancelled Foreground Stamp Regression Proof:
/// A cold foreground stamp paused AFTER all `snapshot_state` post-checks and
/// immediately BEFORE `record_foreground_mount` — then cancelled by a newer
/// watcher observation that restores the marker — MUST fail, MUST NOT overwrite
/// the watcher's settled mount observation or set `pending_foreground_change`,
/// and MUST leave a subsequent fresh lookup's warm cache and `drives_revision`
/// completely intact across later unchanged watcher passes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn watch_drives_cancelled_foreground_stamp_does_not_overwrite_settled_mount() {
    use keeper_files::local::LocalStore;
    use keeper_ports::companion::{
        NeighbourCheckpointFile, NeighbourFacts, ProjectRecord, ThreadRecord, WorktreeBase,
    };
    use keeper_runtime::Runtime;
    use keeper_runtime_api::ErrorCode;
    use keeper_testkit::companion::{FakeCompanionServer, Script, ENVIRONMENT as FAKE_ENV};

    struct ReleaseGateOnDrop(Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);
    impl Drop for ReleaseGateOnDrop {
        fn drop(&mut self) {
            let (lock, cvar) = &*self.0;
            *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
            cvar.notify_all();
        }
    }

    let dir = tempfile::tempdir().unwrap();
    // Real SQLite Syncular replica with transport disabled (`link: None`) so
    // background unreachable-endpoint retries cannot advance `replica.state().rows`
    // and race the strict warm-cache assertion below.
    let hq = crate::test_support::holding_opened(
        (crate::test_support::TEST_SERVER, "keeper-test"),
        dir.path(),
        "work",
        seed_work_neighbours,
        crate::test_support::Discovers::of("work"),
        Arc::new(NoRoundsOpener),
        Arc::new(keeper_hq_client::signin::NoAccount),
    )
    .await;
    let link_deadline = std::time::Instant::now() + Duration::from_secs(10);
    while hq.domain_link("work").is_none() {
        assert!(
            std::time::Instant::now() < link_deadline,
            "work was not linked"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (server, state_dir) = hq.files_state("work").expect("files_state");
    let layout = keeper_files::Layout::under(&state_dir);

    let drive_dir = dir.path().join("drive-files");
    std::fs::create_dir_all(&drive_dir).expect("drive_dir");
    {
        let files = crate::ports::open_files(&hq, "work").expect("open files");
        files.set_folder("files", &drive_dir).expect("bind files");
    }
    let _held_store = LocalStore::open(&layout.local_db, &server, "work").expect("keep store open");

    let marker_dir = drive_dir.join(".keeper-sync");
    let marker_path = std::fs::read_dir(&marker_dir)
        .expect("read marker dir")
        .filter_map(|entry| Some(entry.ok()?.path()))
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .expect("expected marker json file");
    let marker_aside = dir.path().join("marker-aside-cancel-race.json");

    let canonical_repo = drive_dir
        .canonicalize()
        .unwrap()
        .join("Repo")
        .to_str()
        .unwrap()
        .to_owned();
    let thread_id = "t_cancelled_stamp_race";
    let row = ThreadRecord {
        id: thread_id.to_owned(),
        project_id: "p1".to_owned(),
        title: "Cancelled Stamp Race".to_owned(),
        created_at_ms: 1_766_400_000_000,
        updated_at_ms: 1_766_400_100_000,
        ..ThreadRecord::default()
    };
    let facts = NeighbourFacts {
        worktree: WorktreeBase::Absent,
        checkpoint_files: vec![NeighbourCheckpointFile {
            scope_cwd: canonical_repo.clone(),
            path: "CaseFile.rs".to_owned(),
            at_ms: 1_766_400_100_000,
        }],
        pulls: Vec::new(),
        note_tokens: Vec::new(),
        explicit_subjects: Vec::new(),
        subjects_partial: false,
        partial: false,
    };
    let fake_server = FakeCompanionServer::new(Script {
        projects: vec![ProjectRecord {
            id: "p1".to_owned(),
            title: "Work".to_owned(),
            workspace_root: Some(canonical_repo),
            pinned_at_ms: None,
            archived: false,
        }],
        threads: vec![row.clone()],
        neighbour_facts: std::collections::BTreeMap::from([(row.id.clone(), facts)]),
        ..Script::connected()
    });

    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let host = Arc::new(CompanionHost::new(
        Some(StateHandle::Slot(slot)),
        Some(Arc::new(fake_server)),
    ));
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    host.bound(&shell);

    let (_, dispatcher) = Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![keeper_runtime::app_module(), host.module()],
    )
    .expect("runtime builds");

    // 1. Baseline watcher with marker ABSENT and deterministic pass gate.
    std::fs::rename(&marker_path, &marker_aside).expect("remove marker for absent baseline");
    let pass_gate = host.enable_watch_pass_gate();
    let (quit, quit_rx) = tokio::sync::watch::channel(false);
    let follow_task = tokio::spawn({
        let companion = Arc::clone(host.companion());
        let mut stop = quit_rx.clone();
        async move {
            companion
                .follow(async move {
                    let _ = stop.wait_for(|done| *done).await;
                })
                .await;
        }
    });
    let mut synced = host.watch_synced();
    let watch_task = tokio::spawn({
        let host = Arc::clone(&host);
        async move {
            host.watch_drives_with_poll(quit_rx, Duration::from_secs(300))
                .await;
        }
    });

    tokio::time::timeout(Duration::from_secs(5), synced.wait_for(|&n| n >= 1))
        .await
        .expect("absent baseline pass")
        .expect("watch_synced alive");
    wait_until_live_indexed(host.companion(), thread_id).await;

    // 2. Arm `before_record_mount_hook` (runs AFTER all `snapshot_state` post-checks,
    //    immediately BEFORE `record_foreground_mount`) with bounded wait and drop guard.
    let hook_entered_tx = Arc::new(std::sync::Mutex::new(
        None::<tokio::sync::oneshot::Sender<()>>,
    ));
    let (tx, hook_entered_rx) = tokio::sync::oneshot::channel::<()>();
    *hook_entered_tx.lock().unwrap() = Some(tx);
    let hook_gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let _release_on_drop = ReleaseGateOnDrop(Arc::clone(&hook_gate));

    struct ResetBeforeRecordHook(Arc<HqDrives>);
    impl Drop for ResetBeforeRecordHook {
        fn drop(&mut self) {
            self.0.set_before_record_mount_hook(None);
        }
    }
    let _reset_hook = ResetBeforeRecordHook(Arc::clone(&host.drives));
    {
        let entered_tx = Arc::clone(&hook_entered_tx);
        let gate = Arc::clone(&hook_gate);
        host.drives
            .set_before_record_mount_hook(Some(Arc::new(move || {
                if let Some(tx) = entered_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                    let (lock, cvar) = &*gate;
                    let mut released = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    let deadline = std::time::Instant::now() + Duration::from_secs(10);
                    while !*released {
                        let remaining =
                            deadline.saturating_duration_since(std::time::Instant::now());
                        if remaining.is_zero() {
                            break;
                        }
                        let (next, _) = cvar
                            .wait_timeout(released, remaining)
                            .unwrap_or_else(PoisonError::into_inner);
                        released = next;
                    }
                }
            })));
    }

    let mut record_attempts = host.drives.mount_record_attempts();
    let attempts_before = *record_attempts.borrow();
    let input = json!({"environmentId": FAKE_ENV, "threadId": thread_id});

    // 3. Start cold foreground lookup, wait until its stamp worker pauses right
    //    before `record_foreground_mount`, then restore the marker and let the
    //    watcher settle PRESENT and cancel the cold stamp.
    let cold_fut = dispatcher.call(keeper_companion_api::NEIGHBOURS, input.clone());
    let drive_watcher = async {
        tokio::time::timeout(Duration::from_secs(5), hook_entered_rx)
            .await
            .expect("cold stamp reached before_record_mount_hook")
            .expect("hook_entered channel open");
        host.drives.set_before_record_mount_hook(None);

        std::fs::rename(&marker_aside, &marker_path).expect("restore marker verbatim");
        let synced_before = *synced.borrow();
        let rev_before = host.companion().notices().drives_revision();
        pass_gate.notify_one();
        tokio::time::timeout(
            Duration::from_secs(5),
            synced.wait_for(|&n| n > synced_before),
        )
        .await
        .expect("watcher pass 2 settled PRESENT")
        .expect("watch_synced alive");
        let rev_after_restore = host.companion().notices().drives_revision();
        assert!(
            rev_after_restore > rev_before,
            "restoring marker must advance drives_revision"
        );
        let settled_obs = host.drives.mount_observation_snapshot();
        assert!(settled_obs.0.is_some());
        assert!(
            !settled_obs.2,
            "watcher pass must leave pending_foreground_change false"
        );
        (rev_after_restore, settled_obs)
    };
    let (cold_res, (rev_after_restore, settled_obs)) = tokio::join!(cold_fut, drive_watcher);
    let cold_err = cold_res.expect_err("cancelled cold stamp call must fail");
    assert_eq!(cold_err.code, ErrorCode::Refused);
    assert_eq!(cold_err.reason, "neighbours_busy");

    // 4. Release the cancelled stamp worker and wait until it completes its
    //    `record_foreground_mount` call: tracker MUST remain unchanged.
    {
        let (lock, cvar) = &*hook_gate;
        *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
        cvar.notify_all();
    }
    tokio::time::timeout(
        Duration::from_secs(5),
        record_attempts.wait_for(|&n| n > attempts_before),
    )
    .await
    .expect("cancelled stamp worker finished record_foreground_mount attempt")
    .expect("mount_record_attempts alive");

    assert_eq!(
        host.drives.mount_observation_snapshot(),
        settled_obs,
        "cancelled foreground stamp must not overwrite watcher's settled digest, sequence, or pending flag"
    );

    // 5. Once the cancelled worker finishes releasing its permit, a fresh lookup
    //    resolves and caches `n_case` cleanly.
    let fresh = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match dispatcher
                .call(keeper_companion_api::NEIGHBOURS, input.clone())
                .await
            {
                Ok(reply) => break reply,
                Err(err) if err.reason == "neighbours_busy" => {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Err(err) => panic!("fresh lookup after cancelled stamp failed: {err:?}"),
            }
        }
    })
    .await
    .expect("fresh lookup resolved after cancelled worker released permit");
    assert!(
        fresh["nodes"]
            .as_array()
            .expect("nodes")
            .iter()
            .any(|n| n["nodeId"] == "n_case"),
        "fresh lookup must resolve restored n_case: {fresh}"
    );
    assert_eq!(
        host.drives.mount_observation_snapshot(),
        settled_obs,
        "fresh lookup matching settled PRESENT digest must keep tracker unchanged"
    );

    // 6. Next two unchanged watcher passes MUST leave `drives_revision` flat
    //    and keep the warm cache hit intact.
    for _ in 0..2 {
        let before = *synced.borrow();
        pass_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), synced.wait_for(|&n| n > before))
            .await
            .expect("stable pass after fresh lookup")
            .expect("watch_synced alive");
        assert_eq!(
            host.companion().notices().drives_revision(),
            rev_after_restore,
            "unchanged watcher passes must not emit a second drives_revision"
        );
    }
    let warm_hit = dispatcher
        .call(keeper_companion_api::NEIGHBOURS, input)
        .await
        .expect("warm cache hit must remain intact across stable passes");
    assert_eq!(warm_hit, fresh);

    // 7. Directly verify the pre-notification `watcher_commit_seq` guard: even
    //    while `cancelled == false`, a stale `watcher_seq_before` cannot
    //    overwrite the watcher's settled digest, sequence, or pending bit.
    let stale_seq = host.drives.current_watcher_commit_seq().wrapping_sub(1);
    let not_cancelled = AtomicBool::new(false);
    let (cur_gen, Some((_, cur_hq))) = host.drives.shell_state() else {
        panic!("expected bound hq");
    };
    assert!(
        !host.drives.record_foreground_mount(
            cur_gen,
            &cur_hq,
            [0xAA; 32],
            stale_seq,
            &not_cancelled,
        ),
        "stale watcher_commit_seq must reject foreground overwrite even when cancelled is still false"
    );
    assert_eq!(
        host.drives.mount_observation_snapshot(),
        settled_obs,
        "rejected stale-sequence write must leave settled mount observation untouched"
    );

    quit.send_replace(true);
    tokio::time::timeout(Duration::from_secs(5), watch_task)
        .await
        .expect("watch_task timed out")
        .expect("watch_task join");
    tokio::time::timeout(Duration::from_secs(5), follow_task)
        .await
        .expect("follow_task timed out")
        .expect("follow_task join");
}

// ── Story 3.4 · `HqDrives::about_node` & end-to-end daemon proofs ──────────────

/// Deterministic valid Crockford Base32 ULID ordered lexicographically by `n`.
fn about_ulid(n: u64) -> String {
    let id = format!("01JF00000000000000{n:08X}");
    assert!(keeper_graph::protocol::is_ulid(&id), "{id}");
    id
}

fn seed_kg_edge(
    conn: &rusqlite::Connection,
    domain: &str,
    id: &str,
    from_id: &str,
    to_id: &str,
    edge_type: &str,
    lifecycle: &str,
) {
    conn.execute(
        "INSERT INTO kg_edges (id, graph, from_id, to_id, type, properties, lifecycle, \
         revision, created_event_id, updated_event_id, author_actor, author_client, \
         _syncular_version) VALUES (?1, ?2, ?3, ?4, ?5, '{}', ?6, '1', 'e1', 'e1', 'ana', \
         'dev1', 1)",
        rusqlite::params![id, domain, from_id, to_id, edge_type, lifecycle],
    )
    .expect("seed kg_edge");
}

#[allow(clippy::too_many_arguments)]
fn seed_saved_chat_node(
    conn: &rusqlite::Connection,
    domain: &str,
    drive: &str,
    parent_id: &str,
    entry_id: &str,
    file_name: &str,
    node_id: &str,
    title: &str,
    env: &str,
    project: &str,
    thread: &str,
    part: Option<u32>,
    about_uris: &[String],
) {
    seed_file_entry(
        conn, domain, drive, entry_id, parent_id, file_name, "file", "live",
    );
    let mut extra = serde_json::Map::new();
    extra.insert("t3_environment".to_owned(), json!(env));
    extra.insert("t3_project".to_owned(), json!(project));
    extra.insert("t3_thread".to_owned(), json!(thread));
    if let Some(p) = part {
        extra.insert("part".to_owned(), json!(p));
    }
    if !about_uris.is_empty() {
        extra.insert("t3_about".to_owned(), json!(about_uris));
    }
    let props = json!({
        "okf:type": "Chat Log",
        "$locator": {"kind": "internal", "locator": format!("files:{domain}/{entry_id}")},
        "okf:extra": Value::Object(extra),
    })
    .to_string();
    seed_kg_node(
        conn, domain, node_id, "Resource", title, &props, "active", None,
    );
    seed_kg_file_ref(conn, domain, entry_id, node_id, "Resource");
}

/// Opens the real replica without its network: a server that does not answer
/// has every retried round write its status, and each such write refuses a
/// lookup it falls into. A test about anything else needs a source that is
/// written only by the test.
struct NoRoundsOpener;

impl keeper_ports::Opener for NoRoundsOpener {
    fn open(
        &self,
        spec: keeper_ports::ReplicaSpec,
    ) -> Result<Arc<dyn keeper_ports::Replica>, keeper_ports::ReplicaError> {
        keeper_replica::SyncularOpener.open(keeper_ports::ReplicaSpec { link: None, ..spec })
    }

    fn remove(&self, replica: &Path) -> std::io::Result<()> {
        keeper_replica::SyncularOpener.remove(replica)
    }
}

/// Wait until the round `replica` is in, if any, is over: its owner answers
/// nobody within one.
async fn round_over(replica: &Arc<dyn keeper_ports::Replica>) {
    let replica = Arc::clone(replica);
    tokio::task::spawn_blocking(move || replica.blob_cache_bytes())
        .await
        .expect("joined")
        .expect("the owner answers");
}

/// Wait until `replica` did all it was asked before this: one more round, which
/// the server counts in `rounds`, was begun after it and is over.
async fn rounds_settled(
    replica: &Arc<dyn keeper_ports::Replica>,
    rounds: &std::sync::atomic::AtomicUsize,
) {
    let seen = rounds.load(Ordering::SeqCst);
    replica.sync_now();
    tokio::time::timeout(Duration::from_secs(10), async {
        while rounds.load(Ordering::SeqCst) == seen {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("the round asked for began");
    round_over(replica).await;
}

/// An `Hq` holding `domain` as [`crate::test_support::holding_linked`], its
/// replica written only by the test ([`NoRoundsOpener`]).
async fn holding_without_rounds(dir: &Path, domain: &str, seed: impl FnOnce(&Path)) -> Arc<Hq> {
    let server = crate::test_support::TEST_SERVER;
    holding_opened_linked_at(server, dir, domain, seed, Arc::new(NoRoundsOpener)).await
}

/// Real SQLite Syncular replica opener with network transport disabled so
/// background offline-backoff retries cannot tick `replica.state().rows`
/// during deterministic stamp / cache-reuse / cooldown assertions.
struct QuietAboutOpener;

impl keeper_ports::Opener for QuietAboutOpener {
    fn open(
        &self,
        spec: keeper_ports::ReplicaSpec,
    ) -> Result<Arc<dyn keeper_ports::Replica>, keeper_ports::ReplicaError> {
        let had_units = !spec.units.is_empty();
        let replica = keeper_replica::SyncularOpener
            .open(keeper_ports::ReplicaSpec { link: None, ..spec })?;
        if had_units {
            // Drain the initial `subscribe_many` change batch before returning
            // so a later `set_window` from `Hq::follow_windows` cannot bump
            // `replica.state().rows` from 0 -> 1 mid-lookup.
            replica.sync_now();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while replica.state().rows == 0 && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        Ok(replica)
    }

    fn remove(&self, replica: &Path) -> std::io::Result<()> {
        keeper_replica::SyncularOpener.remove(replica)
    }
}

async fn holding_quiet_linked_at(
    server: &str,
    dir: &Path,
    domain: &str,
    seed: impl FnOnce(&Path),
) -> Arc<Hq> {
    holding_opened_linked_at(server, dir, domain, seed, Arc::new(QuietAboutOpener)).await
}

/// [`holding_quiet_linked_at`], its replicas opened by `opener`.
async fn holding_opened_linked_at(
    server: &str,
    dir: &Path,
    domain: &str,
    seed: impl FnOnce(&Path),
    opener: Arc<dyn keeper_ports::Opener>,
) -> Arc<Hq> {
    let hq = crate::test_support::holding_opened(
        (server, "keeper-test"),
        dir,
        domain,
        seed,
        crate::test_support::Discovers::of(domain),
        opener,
        Arc::new(keeper_hq_client::signin::NoAccount),
    )
    .await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while hq.domain_link(domain).is_none()
        || !hq
            .status()
            .borrow()
            .databases
            .iter()
            .any(|db| db.name == domain)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "{domain} was not linked"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    windows_set(&hq).await;
    hq
}

/// Wait until `hq` has written into its replicas what it writes by itself once
/// they are open: which sessions they are to hold, and the grants it asks for
/// again. It does so beside whoever opened it, and a lookup that write falls
/// into is refused. What is set here leaves it nothing to write.
async fn windows_set(hq: &Arc<Hq>) {
    let setting = Arc::clone(hq);
    tokio::task::spawn_blocking(move || setting.reconcile_windows())
        .await
        .expect("joined");
    for source in hq.sources() {
        round_over(&source.replica).await;
    }
}

async fn holding_quiet_linked(dir: &Path, domain: &str, seed: impl FnOnce(&Path)) -> Arc<Hq> {
    holding_quiet_linked_at(crate::test_support::TEST_SERVER, dir, domain, seed).await
}

/// A real replica behind a relay that counts the bytes it answers and, where a
/// test asks, keeps back what the replica publishes ([`LateState`]).
struct RelayReplica {
    inner: Arc<dyn keeper_ports::Replica>,
    bytes: Arc<std::sync::atomic::AtomicUsize>,
    late: LateState,
}

impl keeper_ports::Replica for RelayReplica {
    fn mutate(&self, ops: Vec<keeper_ports::RowOp>) -> Result<String, keeper_ports::ReplicaError> {
        self.inner.mutate(ops)
    }
    fn query(
        &self,
        sql: &str,
        params: &[serde_json::Value],
    ) -> Result<Vec<serde_json::Map<String, serde_json::Value>>, keeper_ports::ReplicaError> {
        self.late.asked(sql)?;
        let rows = self.inner.query(sql, params)?;
        let encoded = serde_json::to_vec(&rows).unwrap().len();
        self.bytes.fetch_add(encoded, Ordering::SeqCst);
        Ok(rows)
    }
    fn query_covered(
        &self,
        sql: &str,
        params: &[serde_json::Value],
        base: &keeper_ports::WindowBase,
        units: &[String],
    ) -> Result<keeper_ports::Covered, keeper_ports::ReplicaError> {
        self.inner.query_covered(sql, params, base, units)
    }
    fn subscribe(&self, unit: keeper_ports::Unit) -> Result<(), keeper_ports::ReplicaError> {
        self.inner.subscribe(unit)
    }
    fn set_window(
        &self,
        base: &keeper_ports::WindowBase,
        units: &[String],
    ) -> Result<(), keeper_ports::ReplicaError> {
        self.inner.set_window(base, units)
    }
    fn window_state(
        &self,
        base: &keeper_ports::WindowBase,
    ) -> Result<keeper_ports::WindowState, keeper_ports::ReplicaError> {
        self.inner.window_state(base)
    }
    fn set_presence(
        &self,
        scope_key: &str,
        doc: Option<serde_json::Value>,
    ) -> Result<(), keeper_ports::ReplicaError> {
        self.inner.set_presence(scope_key, doc)
    }
    fn presence(
        &self,
        scope_key: &str,
    ) -> Result<Vec<keeper_ports::Peer>, keeper_ports::ReplicaError> {
        self.inner.presence(scope_key)
    }
    fn commit_with_blobs(
        &self,
        blobs: Vec<keeper_ports::BlobBody>,
        ops: Vec<keeper_ports::RowOp>,
    ) -> Result<String, keeper_ports::ReplicaError> {
        self.inner.commit_with_blobs(blobs, ops)
    }
    fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
        self.inner.fetch_blob(blob)
    }
    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
        self.inner.cached_blob(blob)
    }
    fn delivery(
        &self,
        commit_id: &str,
    ) -> Result<keeper_ports::Delivery, keeper_ports::ReplicaError> {
        self.inner.delivery(commit_id)
    }
    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<keeper_ports::RowWrites, keeper_ports::ReplicaError> {
        self.inner.row_writes(table, row_id, field)
    }
    fn refused_commits(
        &self,
        table: &str,
    ) -> Result<Vec<keeper_ports::RefusedCommit>, keeper_ports::ReplicaError> {
        self.inner.refused_commits(table)
    }
    fn granted(
        &self,
        table: &str,
        variable: &str,
    ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
        self.inner.granted(table, variable)
    }
    fn revoked_units(
        &self,
        base: &keeper_ports::WindowBase,
    ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
        self.inner.revoked_units(base)
    }
    fn upload_refusals(&self) -> Vec<keeper_ports::UploadRefusal> {
        self.inner.upload_refusals()
    }
    fn blob_cache_bytes(&self) -> Result<u64, keeper_ports::ReplicaError> {
        self.inner.blob_cache_bytes()
    }
    fn mutate_superseding(
        &self,
        ops: Vec<keeper_ports::RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, keeper_ports::ReplicaError> {
        self.inner.mutate_superseding(ops, earlier)
    }
    fn remote_query(
        &self,
        operation_id: &str,
        params: serde_json::Value,
    ) -> Result<Vec<serde_json::Map<String, serde_json::Value>>, keeper_ports::ReplicaError> {
        self.inner.remote_query(operation_id, params)
    }
    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: serde_json::Value,
    ) -> Result<keeper_ports::CommandResult, keeper_ports::ReplicaError> {
        self.inner.remote_command(operation_id, request_id, params)
    }
    fn sync_now(&self) {
        self.inner.sync_now();
    }
    fn source_write_gen(&self) -> u64 {
        self.inner.source_write_gen()
    }
    fn state(&self) -> keeper_ports::ReplicaState {
        self.late.held().unwrap_or_else(|| self.inner.state())
    }
    fn watch(&self) -> tokio::sync::watch::Receiver<keeper_ports::ReplicaState> {
        self.inner.watch()
    }
    fn close(&self) {
        self.inner.close();
    }
    fn join(&self) -> bool {
        self.inner.join()
    }
}

/// What a replica published, kept back from its readers while a test holds it.
/// The owner answers a write first and publishes the new `rows` after it, a
/// whole round later when it syncs, so a reader may meet any order of the two.
/// Beside it stands what a test does as a query comes, before it is answered.
#[derive(Clone, Default)]
struct LateState(
    Arc<std::sync::Mutex<Option<keeper_ports::ReplicaState>>>,
    Arc<std::sync::Mutex<Option<BeforeQuery>>>,
);

/// Told the statement of a query; an error of its is the query's answer.
type BeforeQuery = Box<dyn FnMut(&str) -> Result<(), keeper_ports::ReplicaError> + Send>;

impl LateState {
    fn before_query(&self, act: Option<BeforeQuery>) {
        *self.1.lock().unwrap_or_else(PoisonError::into_inner) = act;
    }

    fn asked(&self, sql: &str) -> Result<(), keeper_ports::ReplicaError> {
        match &mut *self.1.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(act) => act(sql),
            None => Ok(()),
        }
    }

    fn held(&self) -> Option<keeper_ports::ReplicaState> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Write `ops`, answered and committed, with the state before them still
    /// the published one.
    fn write_unpublished(
        &self,
        replica: &Arc<dyn keeper_ports::Replica>,
        ops: Vec<keeper_ports::RowOp>,
    ) {
        let (before, write_gen) = (replica.state(), replica.source_write_gen());
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(before);
        replica.mutate(ops).expect("the write is answered");
        assert_ne!(
            replica.source_write_gen(),
            write_gen,
            "an answered write moved the generation"
        );
        assert_eq!(replica.state(), before, "its state is not published yet");
    }

    /// Let the replica's own state be read again, once it tells of the write.
    fn publish(&self, replica: &Arc<dyn keeper_ports::Replica>) {
        let write_gen = replica.source_write_gen();
        let Some(before) = self.held() else { return };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
            if replica.state().rows != before.rows {
                break;
            }
            assert!(Instant::now() < deadline, "the write was never published");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            replica.source_write_gen(),
            write_gen,
            "publishing writes nothing"
        );
    }
}

/// Opens replicas that run no rounds ([`NoRoundsOpener`]) behind a [`RelayReplica`].
struct LateOpener(LateState);

impl keeper_ports::Opener for LateOpener {
    fn open(
        &self,
        spec: keeper_ports::ReplicaSpec,
    ) -> Result<Arc<dyn keeper_ports::Replica>, keeper_ports::ReplicaError> {
        Ok(Arc::new(RelayReplica {
            inner: NoRoundsOpener.open(spec)?,
            bytes: Arc::default(),
            late: self.0.clone(),
        }))
    }

    fn remove(&self, replica: &Path) -> std::io::Result<()> {
        NoRoundsOpener.remove(replica)
    }
}

/// A node no lookup of these tests asks about.
fn unrelated_node(id: &str) -> Vec<keeper_ports::RowOp> {
    let Value::Object(values) = json!({
        "id": id, "graph": "work", "kind": "Resource", "title": "Unrelated",
        "description": null, "description_source_id": null, "properties": "{}",
        "lifecycle": "active", "merged_into_id": null, "revision": "1",
        "lifecycle_revision": "1", "created_event_id": "e_unrelated",
        "updated_event_id": "e_unrelated", "author_actor": "ana", "author_client": "dev1",
    }) else {
        unreachable!("literal object");
    };
    vec![keeper_ports::RowOp::Upsert {
        table: "kg_nodes".to_owned(),
        values,
        base_version: None,
    }]
}

/// A held domain with one mounted drive, over a replica whose publications a
/// test holds back, and a lookup that finds one file and one note in it.
struct LateNeighbours {
    drives: Arc<HqDrives>,
    late: LateState,
    replica: Arc<dyn keeper_ports::Replica>,
    query: NeighbourDriveQuery,
    _hq: Arc<Hq>,
    _dir: tempfile::TempDir,
}

impl LateNeighbours {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let late = LateState::default();
        let hq = holding_opened_linked_at(
            crate::test_support::TEST_SERVER,
            dir.path(),
            "work",
            seed_work_neighbours,
            Arc::new(LateOpener(late.clone())),
        )
        .await;
        let drives = Arc::new(HqDrives::default());
        drives.set_shell(Arc::new(DaemonPorts::new(
            Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
            ShellLink::new(),
        )));
        let mount = dir.path().join("mount-files");
        crate::ports::open_files(&hq, "work")
            .expect("opens")
            .set_folder("files", &mount)
            .expect("mount files");
        let base = mount.canonicalize().unwrap().join("Repo");
        let query = NeighbourDriveQuery {
            files: vec![NeighbourFileRequest {
                base: base.to_str().unwrap().to_owned(),
                relative_path: "CaseFile.rs".to_owned(),
            }],
            notes: vec![NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n_note".to_owned(),
                },
            }],
            subjects: Vec::new(),
        };
        let replica = hq.sources()[0].replica.clone();
        Self {
            drives,
            late,
            replica,
            query,
            _hq: hq,
            _dir: dir,
        }
    }

    fn stamp(&self) -> Option<String> {
        self.drives.neighbours_stamp(&AtomicBool::new(false))
    }

    fn resolve(&self, stamp: &str) -> NeighbourDriveReply {
        self.drives
            .resolve_neighbours(&self.query, stamp, &AtomicBool::new(false))
    }

    #[track_caller]
    fn assert_found(&self, reply: &NeighbourDriveReply, stamp: &str) {
        assert!(!reply.stale, "nothing was written since the stamp");
        assert!(!reply.partial);
        assert_eq!(reply.stamp_after, stamp);
        assert!(reply.files[0].is_some());
        assert!(reply.notes[0].is_some());
    }
}

/// A write is in the stamp from its answer on. That its state is published only
/// afterwards is no second change: a lookup begun in between is answered, and
/// only a further write refuses it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn neighbours_stamp_outlives_the_late_publication_of_an_answered_write() {
    let n = LateNeighbours::new().await;
    let before = n.stamp().expect("a stamp before the write");

    n.late
        .write_unpublished(&n.replica, unrelated_node("n_unrelated_1"));
    let stamp = n.stamp().expect("a stamp after the write's answer");
    assert_ne!(stamp, before, "the write is seen before it is published");
    assert!(n.resolve(&before).stale, "what was read before it is stale");
    n.assert_found(&n.resolve(&stamp), &stamp);

    n.late.publish(&n.replica);
    n.assert_found(&n.resolve(&stamp), &stamp);

    n.late
        .write_unpublished(&n.replica, unrelated_node("n_unrelated_2"));
    assert!(
        n.resolve(&stamp).stale,
        "a further write refuses it, published or not"
    );
}

/// The publication of an answered write that falls within one read of the
/// stamp, or within one lookup, refuses neither.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn neighbours_read_survives_a_late_publication_in_its_midst() {
    let n = LateNeighbours::new().await;
    let publish_within = |n: &LateNeighbours| {
        let (late, replica) = (n.late.clone(), Arc::clone(&n.replica));
        n.drives
            .set_after_marker_hook(Some(Arc::new(move || late.publish(&replica))));
    };

    n.late
        .write_unpublished(&n.replica, unrelated_node("n_unrelated_1"));
    publish_within(&n);
    let stamp = n.stamp();
    n.drives.set_after_marker_hook(None);
    assert!(
        n.late.held().is_none(),
        "the publication fell within the read"
    );
    assert!(stamp.is_some(), "nothing was written during the read");

    n.late
        .write_unpublished(&n.replica, unrelated_node("n_unrelated_2"));
    let stamp = n.stamp().expect("a stamp after the write's answer");
    publish_within(&n);
    let reply = n.resolve(&stamp);
    n.drives.set_after_marker_hook(None);
    assert!(n.late.held().is_none());
    n.assert_found(&reply, &stamp);
}

/// `about_node` answers when an earlier write is published while it reads, and
/// its source stays fresh until the next write, published or not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn about_node_survives_a_late_publication_in_its_midst() {
    use keeper_ports::companion::AboutDriveTarget;

    let ids: Vec<String> = (730..736).map(about_ulid).collect();
    let dir = tempfile::tempdir().unwrap();
    let late = LateState::default();
    let hq = holding_opened_linked_at(
        crate::test_support::TEST_SERVER,
        dir.path(),
        "work",
        |path| {
            story_3_4_dual_recipient_harness::seed_edge_only_replica(
                path, &ids[0], &ids[1], &ids[2], &ids[3], &ids[4], &ids[5],
            );
        },
        Arc::new(LateOpener(late.clone())),
    )
    .await;
    let drives = HqDrives::default();
    drives.set_shell(Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    )));
    let replica = hq.sources()[0].replica.clone();

    late.write_unpublished(&replica, unrelated_node(&about_ulid(740)));
    {
        let (late, replica) = (late.clone(), Arc::clone(&replica));
        drives.set_about_after_scan_hook(Some(Arc::new(move || late.publish(&replica))));
    }
    let reply = drives.about_node(
        &AboutDriveTarget {
            server: crate::test_support::TEST_SERVER.to_owned(),
            domain: "work".to_owned(),
            node_id: ids[2].clone(),
        },
        &AtomicBool::new(false),
    );
    drives.set_about_after_scan_hook(None);
    assert!(
        late.held().is_none(),
        "the publication fell within the read"
    );
    let reply = reply.expect("nothing was written during the read");
    assert_eq!(reply.candidates.len(), 1);
    let fresh = reply.source_freshness.expect("its source's freshness");
    assert!(fresh.is_still_fresh());

    late.write_unpublished(&replica, unrelated_node(&about_ulid(741)));
    assert!(
        !fresh.is_still_fresh(),
        "a write ends it before its publication"
    );
}

/// A node is called missing only by what was read of a source that stood still.
/// One that is written while it is looked at, a read that fails and a store
/// another program just wrote into say nothing of it: it is asked for again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_is_not_called_missing_while_something_is_written() {
    use keeper_files::local::LocalStore;
    use keeper_ports::companion::AboutDriveTarget;

    let ids: Vec<String> = (770..776).map(about_ulid).collect();
    let dir = tempfile::tempdir().unwrap();
    let late = LateState::default();
    let hq = holding_opened_linked_at(
        crate::test_support::TEST_SERVER,
        dir.path(),
        "work",
        |path| {
            story_3_4_dual_recipient_harness::seed_edge_only_replica(
                path, &ids[0], &ids[1], &ids[2], &ids[3], &ids[4], &ids[5],
            );
        },
        Arc::new(LateOpener(late.clone())),
    )
    .await;
    crate::ports::open_files(&hq, "work")
        .expect("open files")
        .set_folder("files", &dir.path().join("drive-files"))
        .expect("bind files");
    let drives = HqDrives::default();
    drives.set_shell(Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    )));
    let ask = |node_id: &str| {
        drives
            .about_node(
                &AboutDriveTarget {
                    server: crate::test_support::TEST_SERVER.to_owned(),
                    domain: "work".to_owned(),
                    node_id: node_id.to_owned(),
                },
                &AtomicBool::new(false),
            )
            .map(|reply| reply.candidates.len())
    };
    let node = &ids[2];
    assert_eq!(ask(node), Ok(1), "it is there");
    let missing = about_ulid(779);
    assert_eq!(ask(&missing), Err(AboutDriveError::Unavailable));

    // Its row is written as it is about to be read.
    let replica = Arc::clone(&hq.sources()[0].replica);
    let write = {
        let (replica, node) = (Arc::clone(&replica), node.clone());
        let locator = json!({
            "$locator": {"kind": "internal", "locator": format!("files:work/{}", ids[1])}
        });
        move |lifecycle: &str| {
            let Value::Object(values) = json!({
                "id": node, "graph": "work", "kind": "Resource", "title": "Spec Note",
                "description": null, "description_source_id": null,
                "properties": locator.to_string(), "lifecycle": lifecycle,
                "merged_into_id": null, "revision": "2", "lifecycle_revision": "2",
                "created_event_id": "e1", "updated_event_id": "e2", "author_actor": "ana",
                "author_client": "dev1",
            }) else {
                unreachable!("literal object");
            };
            replica
                .mutate(vec![keeper_ports::RowOp::Upsert {
                    table: "kg_nodes".to_owned(),
                    values,
                    base_version: None,
                }])
                .expect("written");
        }
    };
    let of_target = |sql: &str| sql.contains("FROM kg_nodes WHERE graph = ?1 AND id = ?2");
    late.before_query(Some(Box::new({
        let (write, mut met) = (write.clone(), false);
        move |sql| {
            if of_target(sql) && !std::mem::replace(&mut met, true) {
                write("archived");
            }
            Ok(())
        }
    })));
    assert_eq!(
        ask(node),
        Err(AboutDriveError::Stale),
        "what was read while it was written says nothing"
    );
    late.before_query(None);
    assert_eq!(
        ask(node),
        Err(AboutDriveError::Unavailable),
        "archived, and nothing moves"
    );
    write("active");
    assert_eq!(ask(node), Ok(1), "it is there again");

    // Every single read of the lookup may fail once.
    let failing = |at: usize| {
        let mut seen = 0;
        late.before_query(Some(Box::new(move |_| {
            seen += 1;
            if seen == at {
                return Err(keeper_ports::ReplicaError::Client("cut off".to_owned()));
            }
            Ok(())
        })));
        let answer = ask(node);
        late.before_query(None);
        answer
    };
    let mut failed = 0;
    for at in 1..=40 {
        match failing(at) {
            Ok(found) => assert_eq!(found, 1),
            answer => {
                assert_eq!(answer, Err(AboutDriveError::Stale), "its read {at} fails");
                failed += 1;
            }
        }
    }
    assert!(failed >= 5, "the lookup's reads were met: {failed}");
    assert_eq!(ask(node), Ok(1));

    // Another program writes into the drives' own store.
    let (server, state_dir) = hq.files_state("work").expect("files_state");
    let local_db = keeper_files::Layout::under(&state_dir).local_db;
    let held = LocalStore::open(&local_db, &server, "work").expect("the held store");
    assert_eq!(ask(node), Ok(1));
    rusqlite::Connection::open(&local_db)
        .expect("another program")
        .execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('foreign', '1')",
            [],
        )
        .expect("it writes");
    assert_eq!(
        ask(node),
        Err(AboutDriveError::Stale),
        "its drives are unread, not the node missing"
    );
    drop(LocalStore::open(&local_db, &server, "work").expect("keeper reads it again"));
    assert_eq!(ask(node), Ok(1));
    drop(held);
}

/// Story 3.4: `HqDrives::about_node` over a real SQLite replica verifies:
/// - same-drive vs cross-drive saved Chat Logs (`t3_about` + `okf:links_to`,
///   preferring `About` when both match, excluding self and extracting `target_saved`)
/// - directory targets (`Collection` with `okf:directory` + `kg_file_refs`, both
///   nested folder and drive root)
/// - genuine graph-only targets (`Concept`, external `$locator` `Resource`, and
///   unbound `Collection`) admitting same-graph saved Chat Logs across drives
/// - strict rejection of broken file/folder bindings (NEVER downgraded to graph-only),
///   non-ULID ids, deleted/labelled/reserved/cyclic entries, non-Markdown candidates,
///   archived/non-`okf:links_to`/outgoing edges.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn about_node_drives_physical_drives_directories_graph_only_and_broken_bindings() {
    let server = crate::test_support::TEST_SERVER;

    let root1_id = about_ulid(10);
    let root2_id = about_ulid(11);
    let root_logs_id = about_ulid(12);
    let dir_notes_1 = about_ulid(20);
    let dir_notes_2 = about_ulid(21);
    let dir_del = about_ulid(22);
    let dir_cyc_a = about_ulid(23);
    let dir_cyc_b = about_ulid(24);

    // Entry IDs
    let e_target_file = about_ulid(100);
    let e_target_saved_self = about_ulid(101);
    let e_saved_about_d1 = about_ulid(102);
    let e_saved_link_d1 = about_ulid(103);
    let e_saved_both_d1 = about_ulid(104);
    let e_saved_other_drive = about_ulid(105);
    let e_saved_non_md = about_ulid(106);
    let e_saved_deleted = about_ulid(107);
    let e_saved_labelled = about_ulid(108);
    let e_saved_reserved = about_ulid(109);
    let e_target_deleted = about_ulid(110);
    let e_target_labelled = about_ulid(111);
    let e_target_reserved = about_ulid(112);
    let e_target_under_del = about_ulid(113);
    let e_target_cyclic = about_ulid(114);
    let e_target_ambig_a = about_ulid(115);
    let e_target_ambig_b = about_ulid(116);
    let e_target_no_ref = about_ulid(117);
    let e_target_no_loc = about_ulid(118);

    // Node IDs
    let n_target_file = about_ulid(200);
    let n_target_dir = about_ulid(201);
    let n_target_root_dir = about_ulid(202);
    let n_target_graph_only = about_ulid(203);
    let n_target_external = about_ulid(204);
    let n_target_pure_coll = about_ulid(205);
    let n_target_saved_self = about_ulid(206);

    let n_saved_about_d1 = about_ulid(300);
    let n_saved_link_d1 = about_ulid(301);
    let n_saved_both_d1 = about_ulid(302);
    let n_saved_other_drive = about_ulid(303);
    let n_saved_non_md = about_ulid(304);
    let n_saved_deleted = about_ulid(305);
    let n_saved_labelled = about_ulid(306);
    let n_saved_reserved = about_ulid(307);
    let n_saved_archived_edge = about_ulid(308);
    let n_saved_other_edge = about_ulid(309);
    let e_saved_archived_edge = about_ulid(120);
    let e_saved_other_edge = about_ulid(121);

    // Broken target node IDs
    let n_broken_missing_ref = about_ulid(400);
    let n_broken_missing_loc = about_ulid(401);
    let n_broken_res_to_dir = about_ulid(402);
    let n_broken_coll_to_file = about_ulid(403);
    let n_broken_root_profile_dir = about_ulid(404);
    let n_broken_bad_files_prefix = about_ulid(405);
    let n_broken_wrong_domain_loc = about_ulid(406);
    let n_broken_deleted = about_ulid(407);
    let n_broken_labelled = about_ulid(408);
    let n_broken_reserved = about_ulid(409);
    let n_broken_under_del = about_ulid(410);
    let n_broken_cyclic = about_ulid(411);
    let n_broken_ambig = about_ulid(412);
    let n_archived_target = about_ulid(413);
    let n_merged_target = about_ulid(414);

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_quiet_linked(dir.path(), "work", |path| {
        let conn = rusqlite::Connection::open(path).expect("the replica");
        let drives_json = json!([
            {"name": "files", "root_id": &root1_id},
            {"name": "second", "root_id": &root2_id},
            {"name": keeper_files_api::RESERVED_DRIVE, "root_id": &root_logs_id},
        ])
        .to_string();
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
             author_client, _syncular_version) VALUES ('work', 'work', '1', 'e1', 'd1', ?1, \
             'ana', 'dev1', 1)",
            [&drives_json],
        )
        .expect("files_head");

        // Roots & directories
        seed_file_entry(
            &conn, "work", "files", &root1_id, &root1_id, "files", "dir", "live",
        );
        seed_file_entry(
            &conn, "work", "second", &root2_id, &root2_id, "second", "dir", "live",
        );
        seed_file_entry(
            &conn,
            "work",
            keeper_files_api::RESERVED_DRIVE,
            &root_logs_id,
            &root_logs_id,
            keeper_files_api::RESERVED_DRIVE,
            "dir",
            "live",
        );
        seed_file_entry(
            &conn, "work", "files", &dir_notes_1, &root1_id, "notes", "dir", "live",
        );
        seed_file_entry(
            &conn, "work", "second", &dir_notes_2, &root2_id, "notes", "dir", "live",
        );
        seed_file_entry(
            &conn, "work", "files", &dir_del, &root1_id, "deleted-dir", "dir", "deleted",
        );
        // Cyclic directory pair (`dir_cyc_a <-> dir_cyc_b`)
        seed_file_entry(
            &conn, "work", "files", &dir_cyc_a, &dir_cyc_b, "cyc-a", "dir", "live",
        );
        seed_file_entry(
            &conn, "work", "files", &dir_cyc_b, &dir_cyc_a, "cyc-b", "dir", "live",
        );

        // Target file node on `files`
        seed_file_entry(
            &conn,
            "work",
            "files",
            &e_target_file,
            &dir_notes_1,
            "target.md",
            "file",
            "live",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_target_file,
            "Resource",
            "Target Note",
            &json!({
                "okf:type": "note",
                "$locator": {"kind": "internal", "locator": format!("files:work/{e_target_file}")},
            })
            .to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", &e_target_file, &n_target_file, "Resource");

        // Directory target (`dir_notes_1`) + drive root target (`root1_id`)
        seed_kg_node(
            &conn,
            "work",
            &n_target_dir,
            "Collection",
            "Notes Folder",
            &json!({"okf:directory": format!("files:work/{dir_notes_1}")}).to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", &dir_notes_1, &n_target_dir, "Collection");

        seed_kg_node(
            &conn,
            "work",
            &n_target_root_dir,
            "Collection",
            "Files Root",
            &json!({"okf:directory": format!("files:work/{root1_id}")}).to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", &root1_id, &n_target_root_dir, "Collection");

        // Genuine graph-only targets
        seed_kg_node(
            &conn,
            "work",
            &n_target_graph_only,
            "Concept",
            "Graph Concept",
            "{}",
            "active",
            None,
        );
        seed_kg_node(
            &conn,
            "work",
            &n_target_external,
            "Resource",
            "External Web Spec",
            &json!({"$locator": {"kind": "external", "locator": "https://example.org/spec"}})
                .to_string(),
            "active",
            None,
        );
        seed_kg_node(
            &conn,
            "work",
            &n_target_pure_coll,
            "Collection",
            "Topic Collection",
            "{}",
            "active",
            None,
        );

        // Saved Chat Log target (to test self-exclusion + `target_saved`)
        let uri_self = keeper_link_api::node_link("work", &n_target_saved_self);
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &dir_notes_1,
            &e_target_saved_self,
            "self-chat.md",
            &n_target_saved_self,
            "Self Chat Log",
            "env-1",
            "proj-self",
            "thread-self",
            Some(1),
            std::slice::from_ref(&uri_self),
        );
        // Self-loop edge too — must never appear in candidates!
        seed_kg_edge(
            &conn,
            "work",
            &about_ulid(900),
            &n_target_saved_self,
            &n_target_saved_self,
            "okf:links_to",
            "active",
        );

        // Saved Chat Logs referencing our targets
        let uri_file = keeper_link_api::node_link("work", &n_target_file);
        let uri_dir = keeper_link_api::node_link("work", &n_target_dir);
        let uri_root = keeper_link_api::node_link("work", &n_target_root_dir);
        let uri_graph = keeper_link_api::node_link("work", &n_target_graph_only);
        let uri_ext = keeper_link_api::node_link("work", &n_target_external);
        let uri_coll = keeper_link_api::node_link("work", &n_target_pure_coll);

        // 1. Saved Chat Log on `files` via `t3_about` -> references file, dir, root, graph-only, ext, coll
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &dir_notes_1,
            &e_saved_about_d1,
            "chat-about.md",
            &n_saved_about_d1,
            "About Chat D1",
            "env-1",
            "p1",
            "t-about-d1",
            Some(1),
            &[
                uri_file.clone(),
                uri_dir.clone(),
                uri_root.clone(),
                uri_graph.clone(),
                uri_ext.clone(),
                uri_coll.clone(),
            ],
        );

        // 2. Saved Chat Log on `files` via `okf:links_to` ONLY (no `t3_about`)
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &dir_notes_1,
            &e_saved_link_d1,
            "chat-link.md",
            &n_saved_link_d1,
            "Link Chat D1",
            "env-1",
            "p1",
            "t-link-d1",
            Some(2),
            &[],
        );
        seed_kg_edge(
            &conn,
            "work",
            &about_ulid(901),
            &n_saved_link_d1,
            &n_target_file,
            "okf:links_to",
            "active",
        );

        // 3. Saved Chat Log on `files` with BOTH `t3_about` AND `okf:links_to` -> prefers `About`!
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &dir_notes_1,
            &e_saved_both_d1,
            "chat-both.md",
            &n_saved_both_d1,
            "Both Chat D1",
            "env-1",
            "p1",
            "t-both-d1",
            Some(1),
            std::slice::from_ref(&uri_file),
        );
        seed_kg_edge(
            &conn,
            "work",
            &about_ulid(902),
            &n_saved_both_d1,
            &n_target_file,
            "okf:links_to",
            "active",
        );

        // 4. Saved Chat Log on `second` physical drive -> excluded for `files` targets,
        //    admitted for graph-only targets!
        seed_saved_chat_node(
            &conn,
            "work",
            "second",
            &dir_notes_2,
            &e_saved_other_drive,
            "chat-second.md",
            &n_saved_other_drive,
            "Other Drive Chat",
            "env-2",
            "p2",
            "t-other-drive",
            Some(1),
            &[
                uri_file.clone(),
                uri_dir.clone(),
                uri_graph.clone(),
            ],
        );
        seed_kg_edge(
            &conn,
            "work",
            &about_ulid(903),
            &n_saved_other_drive,
            &n_target_file,
            "okf:links_to",
            "active",
        );

        // 5. Invalid candidate controls (non-Markdown, deleted, labelled, reserved, archived edge, non-links_to edge, inverse outgoing edge)
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &dir_notes_1,
            &e_saved_non_md,
            "chat.txt",
            &n_saved_non_md,
            "Non Markdown",
            "env-1",
            "p1",
            "t-non-md",
            Some(1),
            std::slice::from_ref(&uri_file),
        );
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &dir_notes_1,
            &e_saved_deleted,
            "deleted-chat.md",
            &n_saved_deleted,
            "Deleted Chat",
            "env-1",
            "p1",
            "t-deleted",
            Some(1),
            std::slice::from_ref(&uri_file),
        );
        conn.execute(
            "UPDATE files_entries SET lifecycle = 'deleted' WHERE id = ?1",
            [&e_saved_deleted],
        )
        .unwrap();

        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &dir_notes_1,
            &e_saved_labelled,
            "labelled-chat.md",
            &n_saved_labelled,
            "Labelled Chat",
            "env-1",
            "p1",
            "t-labelled",
            Some(1),
            std::slice::from_ref(&uri_file),
        );
        conn.execute(
            "INSERT INTO files_entry_sources (id, domain, revision, sources, author_actor, \
             author_client, _syncular_version) VALUES (?1, 'work', 'r1', '[\"src\"]', 'ana', \
             'dev1', 1)",
            [&e_saved_labelled],
        )
        .unwrap();

        seed_saved_chat_node(
            &conn,
            "work",
            keeper_files_api::RESERVED_DRIVE,
            &root_logs_id,
            &e_saved_reserved,
            "reserved-chat.md",
            &n_saved_reserved,
            "Reserved Chat",
            "env-1",
            "p1",
            "t-reserved",
            Some(1),
            std::slice::from_ref(&uri_file),
        );

        // Archived edge + non-`okf:links_to` edge + inverse outgoing edge
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &dir_notes_1,
            &e_saved_archived_edge,
            "archived-edge.md",
            &n_saved_archived_edge,
            "Archived Edge Chat",
            "env-1",
            "p1",
            "t-arch-edge",
            Some(1),
            &[],
        );
        seed_kg_edge(
            &conn,
            "work",
            &about_ulid(904),
            &n_saved_archived_edge,
            &n_target_file,
            "okf:links_to",
            "archived",
        );

        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &dir_notes_1,
            &e_saved_other_edge,
            "other-edge.md",
            &n_saved_other_edge,
            "Other Edge Chat",
            "env-1",
            "p1",
            "t-other-edge",
            Some(1),
            &[],
        );
        seed_kg_edge(
            &conn,
            "work",
            &about_ulid(905),
            &n_saved_other_edge,
            &n_target_file,
            "contains",
            "active",
        );
        // Inverse edge (target -> saved): must NOT qualify!
        seed_kg_edge(
            &conn,
            "work",
            &about_ulid(906),
            &n_target_file,
            &n_saved_other_edge,
            "okf:links_to",
            "active",
        );

        // ── Broken file/folder target controls (MUST NEVER downgrade to graph-only!) ──
        // 1. `$locator` present, `kg_file_refs` missing
        seed_file_entry(
            &conn,
            "work",
            "files",
            &e_target_no_ref,
            &dir_notes_1,
            "no-ref.md",
            "file",
            "live",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_broken_missing_ref,
            "Resource",
            "Missing Ref",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{e_target_no_ref}")}}).to_string(),
            "active",
            None,
        );

        // 2. `kg_file_refs` present, `$locator` missing
        seed_file_entry(
            &conn,
            "work",
            "files",
            &e_target_no_loc,
            &dir_notes_1,
            "no-loc.md",
            "file",
            "live",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_broken_missing_loc,
            "Resource",
            "Missing Loc",
            "{}",
            "active",
            None,
        );
        seed_kg_file_ref(
            &conn,
            "work",
            &e_target_no_loc,
            &n_broken_missing_loc,
            "Resource",
        );

        // 3. `Resource` pointing at a `dir` entry
        seed_kg_node(
            &conn,
            "work",
            &n_broken_res_to_dir,
            "Resource",
            "Resource To Dir",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{dir_notes_2}")}}).to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(
            &conn,
            "work",
            &dir_notes_2,
            &n_broken_res_to_dir,
            "Resource",
        );

        // 4. `Collection` with `okf:directory` pointing at a `file` entry
        seed_kg_node(
            &conn,
            "work",
            &n_broken_coll_to_file,
            "Collection",
            "Coll To File",
            &json!({"okf:directory": format!("files:work/{e_target_no_ref}")}).to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(
            &conn,
            "work",
            &e_target_no_ref,
            &n_broken_coll_to_file,
            "Collection",
        );

        // 5. Root Collection carrying BOTH `okf:profile_version` and `okf:directory`
        seed_kg_node(
            &conn,
            "work",
            &n_broken_root_profile_dir,
            "Collection",
            "Root With Dir",
            &json!({
                "okf:profile_version": 5,
                "okf:directory": format!("files:work/{root2_id}"),
            })
            .to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(
            &conn,
            "work",
            &root2_id,
            &n_broken_root_profile_dir,
            "Collection",
        );

        // 6. Malformed `files:` locator & wrong domain locator
        seed_kg_node(
            &conn,
            "work",
            &n_broken_bad_files_prefix,
            "Resource",
            "Bad Files Locator",
            &json!({"$locator": {"kind": "internal", "locator": "files:work/not-a-ulid"}})
                .to_string(),
            "active",
            None,
        );
        seed_kg_node(
            &conn,
            "work",
            &n_broken_wrong_domain_loc,
            "Resource",
            "Wrong Domain Locator",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:other/{e_target_file}")}}).to_string(),
            "active",
            None,
        );

        // 7. Deleted, labelled, reserved, under-deleted-dir, cyclic, ambiguous file targets
        seed_file_entry(
            &conn,
            "work",
            "files",
            &e_target_deleted,
            &dir_notes_1,
            "del.md",
            "file",
            "deleted",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_broken_deleted,
            "Resource",
            "Del Target",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{e_target_deleted}")}}).to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(
            &conn,
            "work",
            &e_target_deleted,
            &n_broken_deleted,
            "Resource",
        );

        seed_file_entry(
            &conn,
            "work",
            "files",
            &e_target_labelled,
            &dir_notes_1,
            "lab.md",
            "file",
            "live",
        );
        conn.execute(
            "INSERT INTO files_entry_sources (id, domain, revision, sources, author_actor, \
             author_client, _syncular_version) VALUES (?1, 'work', 'r1', '[\"src\"]', 'ana', \
             'dev1', 1)",
            [&e_target_labelled],
        )
        .unwrap();
        seed_kg_node(
            &conn,
            "work",
            &n_broken_labelled,
            "Resource",
            "Lab Target",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{e_target_labelled}")}}).to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(
            &conn,
            "work",
            &e_target_labelled,
            &n_broken_labelled,
            "Resource",
        );

        seed_file_entry(
            &conn,
            "work",
            keeper_files_api::RESERVED_DRIVE,
            &e_target_reserved,
            &root_logs_id,
            "res.md",
            "file",
            "live",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_broken_reserved,
            "Resource",
            "Res Target",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{e_target_reserved}")}}).to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(
            &conn,
            "work",
            &e_target_reserved,
            &n_broken_reserved,
            "Resource",
        );

        seed_file_entry(
            &conn,
            "work",
            "files",
            &e_target_under_del,
            &dir_del,
            "under.md",
            "file",
            "live",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_broken_under_del,
            "Resource",
            "Under Del",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{e_target_under_del}")}}).to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(
            &conn,
            "work",
            &e_target_under_del,
            &n_broken_under_del,
            "Resource",
        );

        seed_file_entry(
            &conn,
            "work",
            "files",
            &e_target_cyclic,
            &dir_cyc_a,
            "cyclic.md",
            "file",
            "live",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_broken_cyclic,
            "Resource",
            "Cyclic Target",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{e_target_cyclic}")}}).to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(
            &conn,
            "work",
            &e_target_cyclic,
            &n_broken_cyclic,
            "Resource",
        );

        seed_file_entry(
            &conn,
            "work",
            "files",
            &e_target_ambig_a,
            &dir_notes_1,
            "amb-a.md",
            "file",
            "live",
        );
        seed_file_entry(
            &conn,
            "work",
            "files",
            &e_target_ambig_b,
            &dir_notes_1,
            "amb-b.md",
            "file",
            "live",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_broken_ambig,
            "Resource",
            "Ambig Target",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{e_target_ambig_a}")}}).to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", &e_target_ambig_a, &n_broken_ambig, "Resource");
        seed_kg_file_ref(&conn, "work", &e_target_ambig_b, &n_broken_ambig, "Resource");

        // 8. Archived & merged targets
        seed_kg_node(
            &conn,
            "work",
            &n_archived_target,
            "Concept",
            "Archived",
            "{}",
            "archived",
            None,
        );
        seed_kg_node(
            &conn,
            "work",
            &n_merged_target,
            "Concept",
            "Merged",
            "{}",
            "active",
            Some(&n_target_graph_only),
        );
    })
    .await;

    let drives = HqDrives::default();
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    drives.set_shell(shell);

    let not_cancelled = AtomicBool::new(false);
    let ask = |node_id: &str| {
        drives.about_node(
            &AboutDriveTarget {
                server: server.to_owned(),
                domain: "work".to_owned(),
                node_id: node_id.to_owned(),
            },
            &not_cancelled,
        )
    };

    // 1. Target file on `files`: gets ONLY same-drive live Markdown saved Chat Logs,
    //    prefers `About` when both `t3_about` and `okf:links_to` match.
    let file_reply = ask(&n_target_file).expect("file target succeeds");
    assert!(!file_reply.partial);
    assert!(file_reply.target_saved.is_none());
    let summary: Vec<(&str, &str, Option<u32>, AboutDriveRelation)> = file_reply
        .candidates
        .iter()
        .map(|c| {
            (
                c.saved_node_id.as_str(),
                c.thread_id.as_str(),
                c.part,
                c.relation,
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                n_saved_about_d1.as_str(),
                "t-about-d1",
                Some(1),
                AboutDriveRelation::About
            ),
            (
                n_saved_link_d1.as_str(),
                "t-link-d1",
                Some(2),
                AboutDriveRelation::LinksHere
            ),
            (
                n_saved_both_d1.as_str(),
                "t-both-d1",
                Some(1),
                AboutDriveRelation::About
            ),
        ]
    );
    assert!(file_reply
        .candidates
        .iter()
        .all(|c| c.drive_id == "work/files"));

    // 2. Directory target (`dir_notes_1`) & root directory target (`root1_id`):
    //    verified via `okf:directory` + `kg_file_refs`, scoped strictly to `work/files`.
    let dir_reply = ask(&n_target_dir).expect("directory target succeeds");
    assert!(!dir_reply.partial);
    assert_eq!(dir_reply.candidates.len(), 1);
    assert_eq!(dir_reply.candidates[0].saved_node_id, n_saved_about_d1);

    let root_reply = ask(&n_target_root_dir).expect("drive root directory target succeeds");
    assert!(!root_reply.partial);
    assert_eq!(root_reply.candidates.len(), 1);
    assert_eq!(root_reply.candidates[0].saved_node_id, n_saved_about_d1);

    // 3. Genuine graph-only targets (`Concept`, external `$locator`, pure `Collection`):
    //    admit verified saved Chat Logs across BOTH `work/files` and `work/second`!
    let graph_reply = ask(&n_target_graph_only).expect("graph-only concept succeeds");
    assert!(!graph_reply.partial);
    let graph_threads: Vec<(&str, &str)> = graph_reply
        .candidates
        .iter()
        .map(|c| (c.drive_id.as_str(), c.thread_id.as_str()))
        .collect();
    assert_eq!(
        graph_threads,
        vec![
            ("work/files", "t-about-d1"),
            ("work/second", "t-other-drive"),
        ]
    );
    let ext_reply = ask(&n_target_external).expect("external resource target succeeds");
    assert_eq!(ext_reply.candidates.len(), 1);
    let coll_reply = ask(&n_target_pure_coll).expect("pure collection target succeeds");
    assert_eq!(coll_reply.candidates.len(), 1);

    // 4. Saved Chat Log target returns `target_saved` and excludes self!
    let self_reply = ask(&n_target_saved_self).expect("saved chat target succeeds");
    assert!(self_reply.candidates.is_empty());
    assert_eq!(
        self_reply.target_saved,
        Some(AboutSavedSelf {
            environment_id: "env-1".to_owned(),
            project_id: "proj-self".to_owned(),
            thread_id: "thread-self".to_owned(),
        })
    );

    // 5. EVERY broken file/folder binding, archived/merged target, and non-ULID MUST
    //    fail closed with `Unavailable` (NEVER downgraded to graph-only!).
    for broken_id in [
        n_broken_missing_ref.as_str(),
        n_broken_missing_loc.as_str(),
        n_broken_res_to_dir.as_str(),
        n_broken_coll_to_file.as_str(),
        n_broken_root_profile_dir.as_str(),
        n_broken_bad_files_prefix.as_str(),
        n_broken_wrong_domain_loc.as_str(),
        n_broken_deleted.as_str(),
        n_broken_labelled.as_str(),
        n_broken_reserved.as_str(),
        n_broken_under_del.as_str(),
        n_broken_cyclic.as_str(),
        n_broken_ambig.as_str(),
        n_archived_target.as_str(),
        n_merged_target.as_str(),
        "not-a-ulid",
        "01JNODE0000000000000000001", // invalid Crockford base32 ('O')
        &about_ulid(99999),           // missing node
    ] {
        assert_eq!(
            ask(broken_id),
            Err(AboutDriveError::Unavailable),
            "expected Unavailable for {broken_id}"
        );
    }
}

/// Story 3.4: Authority, server matching, unbound/incomplete/`Left`/active-unmounted,
/// closed WAL without sidecars, edge-only deletion, and binding-free admission.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn about_node_authority_servers_left_unmounted_incomplete_wal_and_edge_deletion() {
    use keeper_files::local::LocalStore;

    // 0. `companion.about_node` is binding-free (skips binding wait, never grants unbound access).
    assert!(crate::headless::companion_binding_free(
        keeper_companion_api::ABOUT_NODE
    ));

    let server = crate::test_support::TEST_SERVER;
    let not_cancelled = AtomicBool::new(false);
    let root1 = about_ulid(10);
    let e_target = about_ulid(100);
    let n_target = about_ulid(200);
    let e_saved_link = about_ulid(101);
    let n_saved_link = about_ulid(201);
    let edge_id = about_ulid(900);

    // 1. Unbound `HqDrives` -> Unavailable.
    let drives = HqDrives::default();
    let target = AboutDriveTarget {
        server: server.to_owned(),
        domain: "work".to_owned(),
        node_id: n_target.clone(),
    };
    assert_eq!(
        drives.about_node(&target, &not_cancelled),
        Err(AboutDriveError::Unavailable)
    );

    // 2. Active UNMOUNTED domain (no `local_db` at all) supplies visible metadata cleanly!
    let dir = tempfile::tempdir().unwrap();
    let hq = holding_quiet_linked(dir.path(), "work", |path| {
        let conn = rusqlite::Connection::open(path).expect("the replica");
        let drives_json = json!([{"name": "files", "root_id": &root1}]).to_string();
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
             author_client, _syncular_version) VALUES ('work', 'work', '1', 'e1', 'd1', ?1, \
             'ana', 'dev1', 1)",
            [&drives_json],
        )
        .unwrap();
        seed_file_entry(
            &conn, "work", "files", &root1, &root1, "files", "dir", "live",
        );
        seed_file_entry(
            &conn, "work", "files", &e_target, &root1, "doc.md", "file", "live",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_target,
            "Resource",
            "Doc",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{e_target}")}})
                .to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", &e_target, &n_target, "Resource");

        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &root1,
            &e_saved_link,
            "chat.md",
            &n_saved_link,
            "Linked Chat",
            "env-1",
            "p1",
            "t-edge",
            Some(1),
            &[],
        );
        seed_kg_edge(
            &conn,
            "work",
            &edge_id,
            &n_saved_link,
            &n_target,
            "okf:links_to",
            "active",
        );
    })
    .await;

    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    drives.set_shell(shell);

    let (files_server, state_dir) = hq.files_state("work").expect("files_state");
    let layout = keeper_files::Layout::under(&state_dir);
    assert!(
        !layout.local_db.exists(),
        "active unmounted domain starts without local_db"
    );

    let unmounted_ok = drives
        .about_node(&target, &not_cancelled)
        .expect("active unmounted domain succeeds");
    assert!(!unmounted_ok.partial);
    assert_eq!(unmounted_ok.candidates.len(), 1);
    assert_eq!(unmounted_ok.candidates[0].thread_id, "t-edge");
    assert!(
        !layout.local_db.exists(),
        "about_node must never create local_db or infer a disk mount"
    );

    // 3. Wrong server / empty server / unknown domain -> Unavailable (no fallback!).
    for wrong in [
        AboutDriveTarget {
            server: "https://other-hq.example".to_owned(),
            domain: "work".to_owned(),
            node_id: n_target.clone(),
        },
        AboutDriveTarget {
            server: String::new(),
            domain: "work".to_owned(),
            node_id: n_target.clone(),
        },
        AboutDriveTarget {
            server: server.to_owned(),
            domain: "unknown".to_owned(),
            node_id: n_target.clone(),
        },
    ] {
        assert_eq!(
            drives.about_node(&wrong, &not_cancelled),
            Err(AboutDriveError::Unavailable)
        );
    }

    // 4. Edge-only deletion immediately invalidates the `LinksHere` result!
    hq.sources()[0]
        .replica
        .mutate(vec![keeper_ports::RowOp::Delete {
            table: "kg_edges".to_owned(),
            row_id: edge_id.clone(),
            base_version: None,
        }])
        .expect("delete okf:links_to edge");
    let after_edge_del = drives
        .about_node(&target, &not_cancelled)
        .expect("succeeds after edge delete");
    assert!(
        after_edge_del.candidates.is_empty(),
        "deleted edge must disappear immediately"
    );

    // 5. Incomplete binding (drive bound in `local_db` with missing marker) -> Unavailable!
    let incomplete_dir = dir.path().join("incomplete-drive");
    std::fs::create_dir_all(&incomplete_dir).unwrap();
    {
        let local = LocalStore::open(&layout.local_db, &files_server, "work").unwrap();
        local.set_folder("files", &incomplete_dir).unwrap();
        assert_eq!(
            drives.about_node(&target, &not_cancelled),
            Err(AboutDriveError::Unavailable),
            "incomplete drive binding must fail closed"
        );
    }

    // 6. Closed WAL store without valid cached binding -> fails closed `Stale`
    //    AND creates ZERO `-shm` / sidecar files!
    let wal_path = sidecar_path(&layout.local_db, "-wal");
    let shm_path = sidecar_path(&layout.local_db, "-shm");
    std::fs::write(&wal_path, b"synthetic-wal-canary").unwrap();
    let _ = std::fs::remove_file(&shm_path);
    keeper_files::read_only::clear_bindings_cache();
    let db_bytes_before = std::fs::read(&layout.local_db).unwrap();
    let wal_bytes_before = std::fs::read(&wal_path).unwrap();
    assert_eq!(
        drives.about_node(&target, &not_cancelled),
        Err(AboutDriveError::Stale),
        "closed WAL store without cached binding must fail closed, and the node is there"
    );
    assert!(!shm_path.exists(), "must not create -shm sidecar");
    assert_eq!(std::fs::read(&layout.local_db).unwrap(), db_bytes_before);
    assert_eq!(std::fs::read(&wal_path).unwrap(), wal_bytes_before);
    let _ = std::fs::remove_file(&wal_path);

    // 7. `Left` domain -> Unavailable!
    {
        let local = LocalStore::open(&layout.local_db, &files_server, "work").unwrap();
        local.mark_left().unwrap();
        assert_eq!(
            drives.about_node(&target, &not_cancelled),
            Err(AboutDriveError::Unavailable),
            "Left domain must fail closed"
        );
    }

    // 8. Duplicate-domain servers: FIRST hold BOTH servers simultaneously
    //    (each holding domain `"work"` and the same `node_id`) and prove BOTH
    //    `about_node` and `resolve_neighbours` refuse the ambiguous duplicate
    //    domain; THEN switch cleanly to server B and verify strict isolation
    //    and cached-map clearing!
    let server_b = "http://127.0.0.1:10";
    let dir_b = tempfile::tempdir().unwrap();
    let e_saved_b = about_ulid(102);
    let n_saved_b = about_ulid(202);
    let target_uri = keeper_link_api::node_link("work", &n_target);
    let hq_b = holding_quiet_linked_at(server_b, dir_b.path(), "work", |path| {
        let conn = rusqlite::Connection::open(path).expect("server b replica");
        let drives_json = json!([{"name": "files", "root_id": &root1}]).to_string();
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
             author_client, _syncular_version) VALUES ('work', 'work', '1', 'e1', 'd1', ?1, \
             'ana', 'dev1', 1)",
            [&drives_json],
        )
        .unwrap();
        seed_file_entry(
            &conn, "work", "files", &root1, &root1, "files", "dir", "live",
        );
        seed_file_entry(
            &conn, "work", "files", &e_target, &root1, "doc.md", "file", "live",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_target,
            "Resource",
            "Server B Doc",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{e_target}")}})
                .to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", &e_target, &n_target, "Resource");
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &root1,
            &e_saved_b,
            "server-b-chat.md",
            &n_saved_b,
            "Server B Chat",
            "env-b",
            "p-b",
            "t-server-b",
            Some(1),
            std::slice::from_ref(&target_uri),
        );
    })
    .await;

    // 8a. Simultaneous duplicate-domain servers (`hq` + `hq_b` held at the same time!).
    drives.set_extra_hqs(vec![Arc::clone(&hq_b)]);
    assert_eq!(
        drives.about_node(&target, &not_cancelled),
        Err(AboutDriveError::Unavailable),
        "simultaneous duplicate-domain servers must fail closed for server A"
    );
    assert_eq!(
        drives.about_node(
            &AboutDriveTarget {
                server: server_b.to_owned(),
                domain: "work".to_owned(),
                node_id: n_target.clone(),
            },
            &not_cancelled,
        ),
        Err(AboutDriveError::Unavailable),
        "simultaneous duplicate-domain servers must fail closed for server B"
    );
    let dup_stamp = drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp with simultaneous duplicate servers");
    let dup_reply = drives.resolve_neighbours(
        &NeighbourDriveQuery {
            files: Vec::new(),
            notes: Vec::new(),
            subjects: vec![keeper_ports::companion::AboutSubjectLink {
                domain: "work".to_owned(),
                node_id: n_target.clone(),
                uri: target_uri.clone(),
            }],
        },
        &dup_stamp,
        &not_cancelled,
    );
    assert!(!dup_reply.stale);
    assert!(
        dup_reply.partial,
        "simultaneous duplicate domain must set partial on resolve_neighbours"
    );
    assert_eq!(
        dup_reply.subjects,
        vec![keeper_ports::companion::ResolvedNeighbourSubject::Ambiguous],
        "simultaneous duplicate domain must report Ambiguous"
    );
    drives.set_extra_hqs(Vec::new());

    // 8b. Clean sequential rebind to server B clears cached map and refuses server A.
    let shell_b: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq_b), dir_b.path())),
        ShellLink::new(),
    ));
    drives.set_shell(shell_b);
    assert!(
        !drives.has_cached_about_map(),
        "switching servers must clear cached about_map immediately"
    );
    assert_eq!(
        drives.about_node(&target, &not_cancelled),
        Err(AboutDriveError::Unavailable),
        "old server must be refused once bound to server B"
    );
    let server_b_reply = drives
        .about_node(
            &AboutDriveTarget {
                server: server_b.to_owned(),
                domain: "work".to_owned(),
                node_id: n_target,
            },
            &not_cancelled,
        )
        .expect("server B resolves its own same-domain node");
    assert!(!server_b_reply.partial);
    assert_eq!(server_b_reply.candidates.len(), 1);
    assert_eq!(server_b_reply.candidates[0].thread_id, "t-server-b");
}

/// Story 3.4: Shut/closing directory (`keeper_keyed::is_dir_shut`) refuses
/// `HqDrives::about_node` and clears cached `t3_about` map (isolated nextest process).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn about_node_refuses_when_keyed_dir_is_shut_or_closing() {
    let server = crate::test_support::TEST_SERVER;
    let not_cancelled = AtomicBool::new(false);
    let n_target = about_ulid(200);
    let dir = tempfile::tempdir().unwrap();
    let hq = holding_quiet_linked(dir.path(), "work", |path| {
        let conn = rusqlite::Connection::open(path).expect("the replica");
        seed_kg_node(
            &conn,
            "work",
            &n_target,
            "Concept",
            "Shut Test",
            "{}",
            "active",
            None,
        );
    })
    .await;
    let drives = HqDrives::default();
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    drives.set_shell(shell);

    let target = AboutDriveTarget {
        server: server.to_owned(),
        domain: "work".to_owned(),
        node_id: n_target,
    };
    let ok = drives
        .about_node(&target, &not_cancelled)
        .expect("succeeds before keyed lock");
    assert!(ok.candidates.is_empty());
    assert!(drives.has_cached_about_map());

    // Lock the data directory via `keeper_keyed::begin().locked(...)`.
    let device = keeper_keyed::Device::new(dir.path(), &["keeper.db"]);
    let _keyed = keeper_keyed::begin()
        .expect("begin keyed")
        .locked(&device)
        .expect("lock dir");
    let (_, state_dir) = hq.files_state("work").expect("files_state");
    assert!(keeper_keyed::is_dir_shut(&state_dir));

    assert_eq!(
        drives.about_node(&target, &not_cancelled),
        Err(AboutDriveError::Unavailable),
        "shut directory must refuse about_node"
    );
    // The page asks again when it is told of a change: the asking is none.
    let told = drives.binding_revision();
    for _ in 0..3 {
        assert_eq!(
            drives.about_node(&target, &not_cancelled),
            Err(AboutDriveError::Unavailable)
        );
    }
    assert_eq!(drives.binding_revision(), told, "asking again tells nobody");
    assert!(
        !drives.has_cached_about_map(),
        "shut transition must clear cached about_map"
    );
}

/// Story 3.4: Lazy bounded per-source `t3_about` map reuse, cache clear on
/// stamp/rebind, 5 s rebuild cooldown during churn (partial without stale
/// metadata), 8 KiB per-array cut sentinel, malformed `t3_about`, 64-candidate
/// caps on both sources, 8,192-row keyset scan cap, cancellation between
/// batches, and stale rejection on movement before final post-check.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn about_node_lazy_map_cache_reuse_clear_cooldown_caps_cuts_and_cancellation() {
    let server = crate::test_support::TEST_SERVER;
    let not_cancelled = AtomicBool::new(false);

    // ── Part 1: Reuse, cache clear, 5 s cooldown, rebind/stamp movement, 8 KiB cut & malformed ──
    let root1 = about_ulid(10);
    let e_a = about_ulid(100);
    let n_a = about_ulid(200);
    let e_b = about_ulid(101);
    let n_b = about_ulid(201);
    let e_saved_about = about_ulid(102);
    let n_saved_about = about_ulid(202);
    let e_saved_link = about_ulid(103);
    let n_saved_link = about_ulid(203);

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_quiet_linked(dir.path(), "work", |path| {
        let conn = rusqlite::Connection::open(path).expect("the replica");
        let drives_json = json!([{"name": "files", "root_id": &root1}]).to_string();
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
             author_client, _syncular_version) VALUES ('work', 'work', '1', 'e1', 'd1', ?1, \
             'ana', 'dev1', 1)",
            [&drives_json],
        )
        .unwrap();
        seed_file_entry(
            &conn, "work", "files", &root1, &root1, "files", "dir", "live",
        );
        for (eid, nid, name) in [(&e_a, &n_a, "a.md"), (&e_b, &n_b, "b.md")] {
            seed_file_entry(&conn, "work", "files", eid, &root1, name, "file", "live");
            seed_kg_node(
                &conn,
                "work",
                nid,
                "Resource",
                name,
                &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{eid}")}})
                    .to_string(),
                "active",
                None,
            );
            seed_kg_file_ref(&conn, "work", eid, nid, "Resource");
        }
        let uri_a = keeper_link_api::node_link("work", &n_a);
        let uri_b = keeper_link_api::node_link("work", &n_b);
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &root1,
            &e_saved_about,
            "about.md",
            &n_saved_about,
            "About Both",
            "env-1",
            "p1",
            "t-about",
            Some(1),
            &[uri_a, uri_b],
        );
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &root1,
            &e_saved_link,
            "link.md",
            &n_saved_link,
            "Link A",
            "env-1",
            "p1",
            "t-link",
            Some(1),
            &[],
        );
        seed_kg_edge(
            &conn,
            "work",
            &about_ulid(900),
            &n_saved_link,
            &n_a,
            "okf:links_to",
            "active",
        );
    })
    .await;

    let clock_ms = Arc::new(AtomicU64::new(10_000));
    let drives = Arc::new(HqDrives::default());
    {
        let c = Arc::clone(&clock_ms);
        drives.set_about_clock(Some(Arc::new(move || c.load(Ordering::SeqCst))));
    }
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    drives.set_shell(Arc::clone(&shell));

    let target_a = AboutDriveTarget {
        server: server.to_owned(),
        domain: "work".to_owned(),
        node_id: n_a.clone(),
    };
    let target_b = AboutDriveTarget {
        server: server.to_owned(),
        domain: "work".to_owned(),
        node_id: n_b.clone(),
    };

    // Cold read on target A builds once (`builds == 1`), returns both `About` + `LinksHere`.
    let r1 = drives
        .about_node(&target_a, &not_cancelled)
        .expect("cold A");
    assert!(!r1.partial);
    assert_eq!(r1.candidates.len(), 2);
    assert_eq!(drives.about_map_build_count(), 1);
    assert!(drives.has_cached_about_map());

    // Second target B on SAME stamp reuses cached map (`builds` stays 1)!
    let r2 = drives
        .about_node(&target_b, &not_cancelled)
        .expect("warm B");
    assert!(!r2.partial);
    assert_eq!(r2.candidates.len(), 1);
    assert_eq!(r2.candidates[0].saved_node_id, n_saved_about);
    assert_eq!(drives.about_map_build_count(), 1);

    // Source churn at t = 12_000 (2 s < 5 s cooldown): advance replica `rows`!
    clock_ms.store(12_000, Ordering::SeqCst);
    let mut churn_node = serde_json::Map::new();
    churn_node.insert("id".to_owned(), json!(about_ulid(777)));
    churn_node.insert("graph".to_owned(), json!("work"));
    churn_node.insert("kind".to_owned(), json!("Concept"));
    churn_node.insert("title".to_owned(), json!("Churn"));
    churn_node.insert("description".to_owned(), Value::Null);
    churn_node.insert("description_source_id".to_owned(), Value::Null);
    churn_node.insert("properties".to_owned(), json!("{}"));
    churn_node.insert("lifecycle".to_owned(), json!("active"));
    churn_node.insert("merged_into_id".to_owned(), Value::Null);
    churn_node.insert("revision".to_owned(), json!("1"));
    churn_node.insert("lifecycle_revision".to_owned(), json!("1"));
    churn_node.insert("created_event_id".to_owned(), json!("e2"));
    churn_node.insert("updated_event_id".to_owned(), json!("e2"));
    churn_node.insert("author_actor".to_owned(), json!("ana"));
    churn_node.insert("author_client".to_owned(), json!("dev1"));
    hq.sources()[0]
        .replica
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "kg_nodes".to_owned(),
            values: churn_node,
            base_version: None,
        }])
        .expect("churn mutate");

    // During 5 s cooldown: stale map is discarded, NO rebuild happens, returns ONLY
    // verified `okf:links_to` edge with `partial = true`!
    let cooling = drives
        .about_node(&target_a, &not_cancelled)
        .expect("cooldown returns verified edge as partial");
    assert!(cooling.partial, "cooldown must set partial = true");
    assert_eq!(
        drives.about_map_build_count(),
        1,
        "no rebuild during 5 s cooldown"
    );
    assert!(!drives.has_cached_about_map(), "stale map discarded");
    assert_eq!(cooling.candidates.len(), 1);
    assert_eq!(cooling.candidates[0].saved_node_id, n_saved_link);
    assert_eq!(
        cooling.candidates[0].relation,
        AboutDriveRelation::LinksHere
    );

    // Past 5 s cooldown (t = 15_001): rebuilds cleanly (`builds == 2`)!
    clock_ms.store(15_001, Ordering::SeqCst);
    let rebuilt = drives
        .about_node(&target_a, &not_cancelled)
        .expect("rebuilt after 5 s cooldown");
    assert!(!rebuilt.partial);
    assert_eq!(drives.about_map_build_count(), 2);
    assert_eq!(rebuilt.candidates.len(), 2);

    // Rebind (`set_shell`) clears cached map immediately!
    drives.set_shell(Arc::clone(&shell));
    assert!(!drives.has_cached_about_map());

    // Movement during final post-check (`about_after_scan_hook`) returns `Stale`!
    {
        let drives_hook = Arc::clone(&drives);
        let shell_hook = Arc::clone(&shell);
        drives.set_about_after_scan_hook(Some(Arc::new(move || {
            drives_hook.set_shell(Arc::clone(&shell_hook));
        })));
    }
    assert_eq!(
        drives.about_node(&target_a, &not_cancelled),
        Err(AboutDriveError::Stale),
        "rebind before post-check must return Stale"
    );
    drives.set_about_after_scan_hook(None);

    // Oversized (> 8 KiB) `t3_about` array triggers SQL `__cut__` sentinel & `partial = true`;
    // malformed `t3_about` also sets `partial = true` without crashing.
    clock_ms.store(30_000, Ordering::SeqCst);
    let huge_uris: Vec<String> = (10_000..10_220)
        .map(|i| keeper_link_api::node_link("work", &about_ulid(i)))
        .collect();
    assert!(serde_json::to_string(&huge_uris).unwrap().len() > 8_192);
    let mut oversized_row = serde_json::Map::new();
    oversized_row.insert("id".to_owned(), json!(about_ulid(800)));
    oversized_row.insert("graph".to_owned(), json!("work"));
    oversized_row.insert("kind".to_owned(), json!("Resource"));
    oversized_row.insert("title".to_owned(), json!("Huge t3_about"));
    oversized_row.insert("description".to_owned(), Value::Null);
    oversized_row.insert("description_source_id".to_owned(), Value::Null);
    oversized_row.insert(
        "properties".to_owned(),
        json!(json!({"okf:extra": {"t3_about": huge_uris}}).to_string()),
    );
    oversized_row.insert("lifecycle".to_owned(), json!("active"));
    oversized_row.insert("merged_into_id".to_owned(), Value::Null);
    oversized_row.insert("revision".to_owned(), json!("1"));
    oversized_row.insert("lifecycle_revision".to_owned(), json!("1"));
    oversized_row.insert("created_event_id".to_owned(), json!("e3"));
    oversized_row.insert("updated_event_id".to_owned(), json!("e3"));
    oversized_row.insert("author_actor".to_owned(), json!("ana"));
    oversized_row.insert("author_client".to_owned(), json!("dev1"));
    hq.sources()[0]
        .replica
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "kg_nodes".to_owned(),
            values: oversized_row,
            base_version: None,
        }])
        .expect("insert >8KiB t3_about node");

    let cut_reply = drives
        .about_node(&target_a, &not_cancelled)
        .expect("cut array sets partial");
    assert!(
        cut_reply.partial,
        ">8 KiB t3_about array must set partial = true"
    );
    assert_eq!(cut_reply.candidates.len(), 2);

    // ── Part 2: 64-candidate caps on BOTH `okf:links_to` and `t3_about` ──
    let cap_dir = tempfile::tempdir().unwrap();
    let cap_root = about_ulid(10);
    let cap_target_edge = about_ulid(50);
    let cap_target_about = about_ulid(51);
    let cap_hq = holding_quiet_linked(cap_dir.path(), "work", |path| {
        let mut conn = rusqlite::Connection::open(path).expect("replica");
        let tx = conn.transaction().unwrap();
        let drives_json = json!([{"name": "files", "root_id": &cap_root}]).to_string();
        tx.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
             author_client, _syncular_version) VALUES ('work', 'work', '1', 'e1', 'd1', ?1, \
             'ana', 'dev1', 1)",
            [&drives_json],
        )
        .unwrap();
        seed_file_entry(
            &tx, "work", "files", &cap_root, &cap_root, "files", "dir", "live",
        );
        seed_kg_node(
            &tx,
            "work",
            &cap_target_edge,
            "Concept",
            "Edge Cap",
            "{}",
            "active",
            None,
        );
        seed_kg_node(
            &tx,
            "work",
            &cap_target_about,
            "Concept",
            "About Cap",
            "{}",
            "active",
            None,
        );
        let uri_about = keeper_link_api::node_link("work", &cap_target_about);
        for i in 0..65_u64 {
            let eid_e = about_ulid(1_000 + i);
            let nid_e = about_ulid(2_000 + i);
            seed_saved_chat_node(
                &tx,
                "work",
                "files",
                &cap_root,
                &eid_e,
                &format!("edge-{i}.md"),
                &nid_e,
                &format!("Edge {i}"),
                "env-1",
                "p1",
                &format!("t-edge-{i}"),
                Some(1),
                &[],
            );
            seed_kg_edge(
                &tx,
                "work",
                &about_ulid(3_000 + i),
                &nid_e,
                &cap_target_edge,
                "okf:links_to",
                "active",
            );

            let eid_a = about_ulid(4_000 + i);
            let nid_a = about_ulid(5_000 + i);
            seed_saved_chat_node(
                &tx,
                "work",
                "files",
                &cap_root,
                &eid_a,
                &format!("about-{i}.md"),
                &nid_a,
                &format!("About {i}"),
                "env-1",
                "p1",
                &format!("t-about-{i}"),
                Some(1),
                std::slice::from_ref(&uri_about),
            );
        }
        tx.commit().unwrap();
    })
    .await;
    let cap_drives = HqDrives::default();
    let cap_shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&cap_hq), cap_dir.path())),
        ShellLink::new(),
    ));
    cap_drives.set_shell(cap_shell);

    let edge_cap_reply = cap_drives
        .about_node(
            &AboutDriveTarget {
                server: server.to_owned(),
                domain: "work".to_owned(),
                node_id: cap_target_edge,
            },
            &not_cancelled,
        )
        .expect("edge cap reply");
    assert_eq!(edge_cap_reply.candidates.len(), ABOUT_CANDIDATE_CAP);
    assert!(
        edge_cap_reply.partial,
        "65 incoming edges must set partial = true"
    );

    let about_cap_reply = cap_drives
        .about_node(
            &AboutDriveTarget {
                server: server.to_owned(),
                domain: "work".to_owned(),
                node_id: cap_target_about,
            },
            &not_cancelled,
        )
        .expect("about cap reply");
    assert_eq!(about_cap_reply.candidates.len(), ABOUT_CANDIDATE_CAP);
    assert!(
        about_cap_reply.partial,
        "65 t3_about hits must set partial = true"
    );

    // ── Part 3: 8,192-row keyset scan cap + cooperative cancellation between batches ──
    let big_dir = tempfile::tempdir().unwrap();
    let big_target = about_ulid(1);
    let big_hq = holding_quiet_linked(big_dir.path(), "work", |path| {
        let mut conn = rusqlite::Connection::open(path).expect("replica");
        let tx = conn.transaction().unwrap();
        let mut stmt = tx
            .prepare(
                "INSERT INTO kg_nodes (id, graph, kind, title, description, \
                 description_source_id, properties, lifecycle, merged_into_id, revision, \
                 lifecycle_revision, created_event_id, updated_event_id, author_actor, \
                 author_client, _syncular_version) VALUES (?1, 'work', 'Concept', 'Row', \
                 NULL, NULL, '{}', 'active', NULL, '1', '1', 'e1', 'e1', 'ana', 'dev1', 1)",
            )
            .unwrap();
        for i in 1..=8_200_u64 {
            stmt.execute([about_ulid(i)]).unwrap();
        }
        drop(stmt);
        tx.commit().unwrap();
    })
    .await;
    let big_drives = HqDrives::default();
    let big_shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&big_hq), big_dir.path())),
        ShellLink::new(),
    ));
    big_drives.set_shell(big_shell);

    let big_target_req = AboutDriveTarget {
        server: server.to_owned(),
        domain: "work".to_owned(),
        node_id: big_target,
    };

    // Cooperative cancellation after first batch (batch_idx == 0) stops scan early!
    let cancel_mid = Arc::new(AtomicBool::new(false));
    let batches_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    {
        let cancel = Arc::clone(&cancel_mid);
        let seen = Arc::clone(&batches_seen);
        big_drives.set_about_batch_hook(Some(Arc::new(move |idx| {
            seen.fetch_add(1, Ordering::SeqCst);
            if idx == 0 {
                cancel.store(true, Ordering::Release);
            }
        })));
    }
    assert_eq!(
        big_drives.about_node(&big_target_req, &cancel_mid),
        Err(AboutDriveError::Cancelled),
        "cancellation between keyset batches must return Cancelled"
    );
    assert_eq!(
        batches_seen.load(Ordering::SeqCst),
        1,
        "must stop immediately after batch 0 without scanning remaining 31 batches"
    );
    assert!(
        !big_drives.has_cached_about_map(),
        "cancelled scan must never populate cache"
    );
    big_drives.set_about_batch_hook(None);

    // Clear cooldown via fresh clock, run full bounded scan -> hits 8,192-row cap -> `partial = true`!
    big_drives.set_about_clock(Some(Arc::new(|| 100_000)));
    let capped_scan = big_drives
        .about_node(&big_target_req, &not_cancelled)
        .expect("8,192-row cap completes cleanly");
    assert!(
        capped_scan.partial,
        "exceeding 8,192 visited rows must set partial = true"
    );
}

/// Story 3.4: End-to-end `Companion` + `Runtime` + `LocalDispatcher` + `HqDrives`
/// proofs:
/// - Cold saved lookup succeeds when T3 is enabled & disconnected (zero T3 calls)
/// - 100 node selections / reverse `companion.about_node` reads and retries add
///   ZERO T3 subscriptions, HTTP transcripts, or linked calls
/// - Thread removal, archive fence, and completion with unchanged `updatedAtMs`
///   evict live subject evidence immediately
/// - Rebind during final check and stale coalesced leader/waiter refuse cleanly
/// - Shared 2 s deadline returns `UNAVAILABLE/about_timeout`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn about_node_end_to_end_races_cold_offline_zero_t3_calls_and_invalidation() {
    use keeper_ports::companion::{
        AboutSubjectLink, CompanionError, FinishedRun, NeighbourFacts, WorktreeBase,
    };
    use keeper_runtime::Runtime;
    use keeper_runtime_api::ErrorCode;
    use keeper_testkit::companion::{FakeClock, ENVIRONMENT as FAKE_ENV};

    let server = crate::test_support::TEST_SERVER;
    let root1 = about_ulid(10);
    let e_target = about_ulid(100);
    let n_target = about_ulid(200);
    let e_saved = about_ulid(101);
    let n_saved = about_ulid(201);
    let target_uri = keeper_link_api::node_link("work", &n_target);

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_quiet_linked(dir.path(), "work", |path| {
        let conn = rusqlite::Connection::open(path).expect("replica");
        let drives_json = json!([{"name": "files", "root_id": &root1}]).to_string();
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
             author_client, _syncular_version) VALUES ('work', 'work', '1', 'e1', 'd1', ?1, \
             'ana', 'dev1', 1)",
            [&drives_json],
        )
        .unwrap();
        seed_file_entry(
            &conn, "work", "files", &root1, &root1, "files", "dir", "live",
        );
        seed_file_entry(
            &conn, "work", "files", &e_target, &root1, "spec.md", "file", "live",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_target,
            "Resource",
            "Spec Note",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{e_target}")}})
                .to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", &e_target, &n_target, "Resource");

        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &root1,
            &e_saved,
            "saved-chat.md",
            &n_saved,
            "Offline Saved Chat",
            "env-saved",
            "org/repo",
            "t-saved-1",
            Some(1),
            std::slice::from_ref(&target_uri),
        );
    })
    .await;

    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();

    let clock = FakeClock::at(100_000);
    let drives = Arc::new(HqDrives::default());
    {
        let c = clock.clone();
        drives.set_about_clock(Some(Arc::new(move || c.now_ms())));
    }
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    drives.set_shell(Arc::clone(&shell));

    // 1. Cold saved lookup succeeds while T3 is enabled & disconnected (NotRunning),
    //    making ZERO T3 server calls!
    let offline_server = FakeCompanionServer::new(Script {
        facts: Err(CompanionError::NotRunning),
        ..Script::default()
    });
    let offline_companion = Companion::new(Lent {
        server: Some(Arc::new(offline_server.clone())),
        switch: Arc::new(StateSwitch(Some(StateHandle::Slot(slot)))),
        redactor: Arc::new(KeeperRedactor),
        clock: Arc::new(clock.clone()),
        history: Arc::new(StateHistory(Some(StateHandle::Slot(slot)))),
        drives: Arc::clone(&drives) as Arc<dyn Drives>,
    });
    let (_, offline_disp) = Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![
            keeper_runtime::app_module(),
            Arc::new(CompanionModule::new(Arc::clone(&offline_companion))),
        ],
    )
    .expect("offline runtime");

    let about_in = json!({
        "server": server,
        "domain": "work",
        "nodeId": n_target,
    });
    let cold_offline = offline_disp
        .call(keeper_companion_api::ABOUT_NODE, about_in.clone())
        .await
        .expect("cold saved-only lookup succeeds when T3 disconnected");
    assert_eq!(cold_offline["partial"], false);
    assert_eq!(cold_offline["rows"].as_array().unwrap().len(), 1);
    assert_eq!(cold_offline["rows"][0]["threadId"], "t-saved-1");
    assert_eq!(cold_offline["rows"][0]["savedNodeId"], n_saved);
    assert!(cold_offline["rows"][0]["live"].is_null());
    assert!(
        offline_server.calls().is_empty(),
        "cold offline about_node must make ZERO T3 calls: {:?}",
        offline_server.calls()
    );

    // 2. Connected companion with live unsaved subject:
    //    verify 100 reverse reads + retries add ZERO T3 calls, then verify
    //    completion with unchanged `updatedAtMs`, archive fence, thread removal,
    //    rebind during final check, stale coalesced leader/waiter, and timeout!
    let live_tid = "t-live-race";
    let make_live_row =
        |active: bool, finished: Option<FinishedRun>, archived_at: Option<u64>| ThreadRecord {
            id: live_tid.to_owned(),
            project_id: "p1".to_owned(),
            title: "Live Race Thread".to_owned(),
            active,
            finished,
            archived_at_ms: archived_at,
            updated_at_ms: 500_000,
            created_at_ms: 400_000,
            ..ThreadRecord::default()
        };
    let subject_link = AboutSubjectLink {
        domain: "work".to_owned(),
        node_id: n_target.clone(),
        uri: target_uri.clone(),
    };
    let fake = FakeCompanionServer::new(Script {
        projects: vec![ProjectRecord {
            id: "p1".to_owned(),
            title: "Proj 1".to_owned(),
            workspace_root: None,
            pinned_at_ms: None,
            archived: false,
        }],
        threads: vec![make_live_row(true, None, None)],
        neighbour_facts: std::collections::BTreeMap::from([(
            live_tid.to_owned(),
            NeighbourFacts {
                worktree: WorktreeBase::Absent,
                checkpoint_files: Vec::new(),
                pulls: Vec::new(),
                note_tokens: Vec::new(),
                explicit_subjects: vec![subject_link],
                subjects_partial: false,
                partial: false,
            },
        )]),
        ..Script::connected()
    });
    let companion = Companion::new(Lent {
        server: Some(Arc::new(fake.clone())),
        switch: Arc::new(StateSwitch(Some(StateHandle::Slot(slot)))),
        redactor: Arc::new(KeeperRedactor),
        clock: Arc::new(clock.clone()),
        history: Arc::new(StateHistory(Some(StateHandle::Slot(slot)))),
        drives: Arc::clone(&drives) as Arc<dyn Drives>,
    });
    let (_, disp) = Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![
            keeper_runtime::app_module(),
            Arc::new(CompanionModule::new(Arc::clone(&companion))),
        ],
    )
    .expect("connected runtime");

    companion.probe().await.expect("probe");
    companion.listing(|l| {
        l.replace(
            keeper_ports::companion::Snapshot {
                environment_id: FAKE_ENV.to_owned(),
                sequence: 1,
                projects: vec![ProjectRecord {
                    id: "p1".to_owned(),
                    title: "Proj 1".to_owned(),
                    workspace_root: None,
                    pinned_at_ms: None,
                    archived: false,
                }],
                threads: vec![make_live_row(true, None, None)],
                older_settled: 0,
            },
            100_000,
        );
        l.set_live(true, 100_000);
    });

    // Populate live subject evidence via one `companion.neighbours` check.
    disp.call(
        keeper_companion_api::NEIGHBOURS,
        json!({"environmentId": FAKE_ENV, "threadId": live_tid}),
    )
    .await
    .expect("seed live subject via neighbours");

    // 2a. ZERO T3 CALLS PROOF: 100 node selections / reverse reads + retries!
    let calls_before_100 = fake.calls().len();
    for i in 0..100 {
        if i % 5 == 4 {
            // Trigger cooldown busy refusal without advancing clock (still zero T3 calls!).
            let busy = disp
                .call(keeper_companion_api::ABOUT_NODE, about_in.clone())
                .await
                .expect_err("cooldown busy");
            assert_eq!(busy.reason, "neighbours_busy");
            continue;
        }
        clock.advance(500);
        let vm = disp
            .call(keeper_companion_api::ABOUT_NODE, about_in.clone())
            .await
            .expect("about_node ok");
        assert_eq!(vm["rows"].as_array().unwrap().len(), 2);
        assert_eq!(vm["rows"][0]["threadId"], live_tid);
        assert_eq!(vm["rows"][0]["live"]["state"], "working");
        assert_eq!(vm["rows"][1]["threadId"], "t-saved-1");
    }
    assert_eq!(
        fake.calls().len(),
        calls_before_100,
        "100 reverse about_node reads and retries must add ZERO T3 subscriptions/transcripts/linked calls"
    );

    // 2b. Completion with UNCHANGED `updatedAtMs` (`active: true -> false`,
    //     `finished: Some(...)`): the conversation went on, so it is still
    //     about the node, and the answer says at once how it stands now!
    let finished_row = make_live_row(
        false,
        Some(FinishedRun {
            id: "run-99".to_owned(),
            ended_at_ms: 500_000,
        }),
        None,
    );
    companion.listing(|l| {
        l.apply(
            2,
            keeper_ports::companion::Change::Row(Box::new(finished_row)),
            100_500,
        );
    });
    clock.advance(500);
    let after_finish = disp
        .call(keeper_companion_api::ABOUT_NODE, about_in.clone())
        .await
        .expect("after completion with unchanged updatedAtMs");
    assert_eq!(
        after_finish["rows"].as_array().unwrap().len(),
        2,
        "completion with unchanged updatedAtMs must keep live subject: {after_finish}"
    );
    assert_eq!(after_finish["rows"][0]["threadId"], live_tid);
    assert_eq!(after_finish["rows"][0]["live"]["state"], "idle");
    assert_eq!(after_finish["rows"][1]["threadId"], "t-saved-1");

    // 2c. Re-seed live subject, then verify ARCHIVE FENCE evicts it!
    clock.advance(35_000);
    disp.call(
        keeper_companion_api::NEIGHBOURS,
        json!({"environmentId": FAKE_ENV, "threadId": live_tid}),
    )
    .await
    .expect("re-seed live subject");
    clock.advance(500);
    let before_arch = disp
        .call(keeper_companion_api::ABOUT_NODE, about_in.clone())
        .await
        .expect("before archive");
    assert_eq!(before_arch["rows"].as_array().unwrap().len(), 2);

    // Move thread out of active listing into archived shelf via real `companion.threads`
    // (`shelf: archived`), advancing the listing sequence and archive fence!
    fake.script(|s| {
        s.threads.clear();
        s.archived = vec![make_live_row(false, None, Some(101_000))];
    });
    companion.listing(|l| {
        l.apply(
            3,
            keeper_ports::companion::Change::RowGone(live_tid.to_owned()),
            101_000,
        );
    });
    let archived_page = disp
        .call(keeper_companion_api::THREADS, json!({"shelf": "archived"}))
        .await
        .expect("load archived shelf");
    assert_eq!(archived_page["rows"].as_array().unwrap().len(), 1);
    clock.advance(500);
    let after_arch = disp
        .call(keeper_companion_api::ABOUT_NODE, about_in.clone())
        .await
        .expect("after archive fence");
    assert_eq!(
        after_arch["rows"].as_array().unwrap().len(),
        1,
        "archive transition must evict active-sourced live subject: {after_arch}"
    );

    // 2d. Seed live subject while archived, then remove thread completely from archive
    //     -> must disappear immediately!
    clock.advance(35_000);
    disp.call(
        keeper_companion_api::NEIGHBOURS,
        json!({"environmentId": FAKE_ENV, "threadId": live_tid}),
    )
    .await
    .expect("seed archived subject");
    clock.advance(500);
    let archived_about = disp
        .call(keeper_companion_api::ABOUT_NODE, about_in.clone())
        .await
        .expect("archived subject visible");
    assert_eq!(archived_about["rows"].as_array().unwrap().len(), 2);

    fake.script(|s| {
        s.archived.clear();
    });
    companion.listing(|l| {
        l.apply(
            4,
            keeper_ports::companion::Change::RowGone("other-bump".to_owned()),
            102_000,
        );
    });
    let _ = disp
        .call(keeper_companion_api::THREADS, json!({"shelf": "archived"}))
        .await
        .expect("refresh empty archived shelf");
    clock.advance(500);
    let after_remove = disp
        .call(keeper_companion_api::ABOUT_NODE, about_in.clone())
        .await
        .expect("after thread removal");
    assert_eq!(after_remove["rows"].as_array().unwrap().len(), 1);
    assert_eq!(after_remove["rows"][0]["threadId"], "t-saved-1");

    // 2e. Rebind during final check -> `REFUSED/neighbours_busy`!
    clock.advance(500);
    {
        let drives_hook = Arc::clone(&drives);
        let shell_hook = Arc::clone(&shell);
        drives.set_about_after_scan_hook(Some(Arc::new(move || {
            drives_hook.set_shell(Arc::clone(&shell_hook));
        })));
    }
    let rebind_err = disp
        .call(keeper_companion_api::ABOUT_NODE, about_in.clone())
        .await
        .expect_err("rebind during final check must fail");
    assert_eq!(rebind_err.code, ErrorCode::Refused);
    assert_eq!(rebind_err.reason, "neighbours_busy");
    drives.set_about_after_scan_hook(None);

    // 2f. Stale coalesced leader + waiter: pause leader inside blocking
    //     scan, deterministically wait for the identical waiter to join the
    //     active flight (zero sleeps!), trigger `neighbours_rebound`, and
    //     synchronize on actual worker exit before checking permit release!
    struct ReleaseGateOnDrop(Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);
    impl Drop for ReleaseGateOnDrop {
        fn drop(&mut self) {
            let (lock, cvar) = &*self.0;
            *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
            cvar.notify_all();
        }
    }
    clock.advance(500);
    let entered_tx = Arc::new(std::sync::Mutex::new(
        None::<tokio::sync::oneshot::Sender<()>>,
    ));
    let exited_tx = Arc::new(std::sync::Mutex::new(
        None::<tokio::sync::oneshot::Sender<()>>,
    ));
    let (tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (etx, exited_rx) = tokio::sync::oneshot::channel::<()>();
    *entered_tx.lock().unwrap() = Some(tx);
    *exited_tx.lock().unwrap() = Some(etx);
    let gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let _release_gate = ReleaseGateOnDrop(Arc::clone(&gate));
    {
        let entered_tx = Arc::clone(&entered_tx);
        let exited_tx = Arc::clone(&exited_tx);
        let gate = Arc::clone(&gate);
        drives.set_about_after_scan_hook(Some(Arc::new(move || {
            if let Some(tx) = entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
                let (lock, cvar) = &*gate;
                let mut released = lock.lock().unwrap_or_else(PoisonError::into_inner);
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                while !*released {
                    let rem = deadline.saturating_duration_since(std::time::Instant::now());
                    if rem.is_zero() {
                        break;
                    }
                    let (next, _) = cvar
                        .wait_timeout(released, rem)
                        .unwrap_or_else(PoisonError::into_inner);
                    released = next;
                }
                if let Some(etx) = exited_tx.lock().unwrap().take() {
                    let _ = etx.send(());
                }
            }
        })));
    }
    let d1 = disp.clone();
    let d2 = disp.clone();
    let in1 = about_in.clone();
    let in2 = about_in.clone();
    let leader = tokio::spawn(async move { d1.call(keeper_companion_api::ABOUT_NODE, in1).await });
    tokio::time::timeout(Duration::from_secs(5), entered_rx)
        .await
        .expect("leader paused in scan")
        .expect("entered");
    let mut waiters_rx = companion
        .about_node()
        .in_flight_waiters_rx()
        .expect("in-flight scan active");
    let waiter = tokio::spawn(async move { d2.call(keeper_companion_api::ABOUT_NODE, in2).await });
    tokio::time::timeout(Duration::from_secs(5), waiters_rx.wait_for(|&n| n >= 1))
        .await
        .expect("waiter deterministically joined active flight")
        .expect("waiter count updated");
    // Invalidate drives while BOTH leader and joined waiter are in flight!
    companion.neighbours_rebound();
    {
        let (lock, cvar) = &*gate;
        *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
        cvar.notify_all();
    }
    let l_err = leader.await.unwrap().expect_err("stale leader fails");
    let w_err = waiter.await.unwrap().expect_err("stale waiter fails");
    assert_eq!(l_err.reason, "neighbours_busy");
    assert_eq!(w_err.reason, "neighbours_busy");
    // Synchronize on actual worker exit + blocking permit release (never a fake clock sleep!).
    tokio::time::timeout(Duration::from_secs(5), exited_rx)
        .await
        .expect("blocking worker exited")
        .expect("exited signal");
    tokio::time::timeout(
        Duration::from_secs(5),
        companion.about_node().wait_blocking_idle(),
    )
    .await
    .expect("single blocking permit released after worker exit");
    assert!(companion.about_node().blocking_permit_available());
    drives.set_about_after_scan_hook(None);

    // 2g. Deadline timeout -> `UNAVAILABLE/about_timeout`, single blocking
    //     permit stays held while stalled worker runs (rejecting concurrent
    //     retries without spawning a second worker), and releases cleanly once
    //     the worker actually exits!
    clock.advance(500);
    let timeout_entered_tx = Arc::new(std::sync::Mutex::new(
        None::<tokio::sync::oneshot::Sender<()>>,
    ));
    let timeout_exited_tx = Arc::new(std::sync::Mutex::new(
        None::<tokio::sync::oneshot::Sender<()>>,
    ));
    let (ttx, timeout_entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (tetx, timeout_exited_rx) = tokio::sync::oneshot::channel::<()>();
    *timeout_entered_tx.lock().unwrap() = Some(ttx);
    *timeout_exited_tx.lock().unwrap() = Some(tetx);
    let timeout_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let timeout_gate = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let _release_timeout = ReleaseGateOnDrop(Arc::clone(&timeout_gate));
    {
        let gate = Arc::clone(&timeout_gate);
        let entered_tx = Arc::clone(&timeout_entered_tx);
        let exited_tx = Arc::clone(&timeout_exited_tx);
        let calls = Arc::clone(&timeout_calls);
        drives.set_about_after_scan_hook(Some(Arc::new(move || {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(tx) = entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let (lock, cvar) = &*gate;
            let mut released = lock.lock().unwrap_or_else(PoisonError::into_inner);
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !*released {
                let rem = deadline.saturating_duration_since(std::time::Instant::now());
                if rem.is_zero() {
                    break;
                }
                let (next, _) = cvar
                    .wait_timeout(released, rem)
                    .unwrap_or_else(PoisonError::into_inner);
                released = next;
            }
            if let Some(etx) = exited_tx.lock().unwrap().take() {
                let _ = etx.send(());
            }
        })));
    }
    let timeout_err = tokio::time::timeout(
        Duration::from_secs(5),
        disp.call(keeper_companion_api::ABOUT_NODE, about_in.clone()),
    )
    .await
    .expect("about_node enforced 2s deadline")
    .expect_err("timed out");
    assert_eq!(timeout_err.code, ErrorCode::Unavailable);
    assert_eq!(timeout_err.reason, keeper_companion_api::ABOUT_TIMEOUT);
    tokio::time::timeout(Duration::from_secs(5), timeout_entered_rx)
        .await
        .expect("timeout worker entered")
        .expect("entered");

    // While stalled worker holds the single blocking permit, a retry after
    // cooldown MUST be rejected with `neighbours_busy` and spawn ZERO second worker!
    assert!(
        !companion.about_node().blocking_permit_available(),
        "single blocking permit must remain held while stalled worker is active"
    );
    clock.advance(500);
    let busy_err = disp
        .call(keeper_companion_api::ABOUT_NODE, about_in.clone())
        .await
        .expect_err("stalled permit blocks second worker");
    assert_eq!(busy_err.reason, "neighbours_busy");
    assert_eq!(
        timeout_calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "must not spawn a second blocking worker while permit is held"
    );

    // Release stalled worker and synchronize deterministically on actual worker exit.
    {
        let (lock, cvar) = &*timeout_gate;
        *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
        cvar.notify_all();
    }
    tokio::time::timeout(Duration::from_secs(5), timeout_exited_rx)
        .await
        .expect("stalled worker exited")
        .expect("exited");
    tokio::time::timeout(
        Duration::from_secs(5),
        companion.about_node().wait_blocking_idle(),
    )
    .await
    .expect("blocking permit released after worker exit");
    assert!(companion.about_node().blocking_permit_available());
    drives.set_about_after_scan_hook(None);

    // Clean call succeeds immediately once permit is released and cooldown elapsed.
    clock.advance(500);
    let recovered = disp
        .call(keeper_companion_api::ABOUT_NODE, about_in)
        .await
        .expect("recovered call succeeds after permit release");
    assert_eq!(recovered["rows"].as_array().unwrap().len(), 1);
}

/// Story 3.4: Damaged file metadata (`$locator` missing `kind`, `kind: null`,
/// wrong `kind` with `files:` value/uri/locator, bare string `"files:..."`,
/// wrong `management`, wrong node kind, or missing/broken `kg_file_refs`) MUST
/// return `Unavailable` and NEVER widen scope to graph-only across physical
/// drives; clean graph-only and valid directory controls stay intact.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn story_3_4_damaged_file_metadata_never_widens_to_graph_only() {
    let server = crate::test_support::TEST_SERVER;
    let not_cancelled = AtomicBool::new(false);

    let root1 = about_ulid(10);
    let root2 = about_ulid(11);
    let dir_d1 = about_ulid(20);

    let e_saved_d1 = about_ulid(100);
    let n_saved_d1 = about_ulid(101);
    let e_saved_d2 = about_ulid(102);
    let n_saved_d2 = about_ulid(103);

    let e_broken: Vec<String> = (110..122).map(about_ulid).collect();
    let n_broken: Vec<String> = (210..222).map(about_ulid).collect();
    let n_ctrl_concept = about_ulid(300);
    let n_ctrl_unbound_coll = about_ulid(301);
    let n_ctrl_external_loc = about_ulid(302);
    let n_ctrl_valid_dir = about_ulid(303);

    let mut all_uris: Vec<String> = n_broken
        .iter()
        .map(|id| keeper_link_api::node_link("work", id))
        .collect();
    for id in [
        &n_ctrl_concept,
        &n_ctrl_unbound_coll,
        &n_ctrl_external_loc,
        &n_ctrl_valid_dir,
    ] {
        all_uris.push(keeper_link_api::node_link("work", id));
    }

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_quiet_linked(dir.path(), "work", |path| {
        let conn = rusqlite::Connection::open(path).expect("replica");
        let drives_json = json!([
            {"name": "files", "root_id": &root1},
            {"name": "second", "root_id": &root2},
        ])
        .to_string();
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
             author_client, _syncular_version) VALUES ('work', 'work', '1', 'e1', 'd1', ?1, \
             'ana', 'dev1', 1)",
            [&drives_json],
        )
        .unwrap();
        seed_file_entry(
            &conn, "work", "files", &root1, &root1, "files", "dir", "live",
        );
        seed_file_entry(
            &conn, "work", "second", &root2, &root2, "second", "dir", "live",
        );
        seed_file_entry(
            &conn, "work", "files", &dir_d1, &root1, "folder", "dir", "live",
        );
        for (idx, eid) in e_broken.iter().enumerate() {
            seed_file_entry(
                &conn,
                "work",
                "files",
                eid,
                &root1,
                &format!("b{idx}.md"),
                "file",
                "live",
            );
        }

        // Damaged file-target cases on drive `files`:
        let cases: Vec<(&str, serde_json::Value, bool)> = vec![
            // 0: missing `kind` with `files:` locator (no kg_file_refs)
            (
                "Resource",
                json!({"$locator": {"locator": format!("files:work/{}", e_broken[0])}}),
                false,
            ),
            // 1: missing `kind` with `files:` locator (with kg_file_refs)
            (
                "Resource",
                json!({"$locator": {"locator": format!("files:work/{}", e_broken[1])}}),
                true,
            ),
            // 2: `kind: null` with `files:` locator
            (
                "Resource",
                json!({"$locator": {"kind": null, "locator": format!("files:work/{}", e_broken[2])}}),
                true,
            ),
            // 3: wrong `kind: "https"` with `files:` locator
            (
                "Resource",
                json!({"$locator": {"kind": "https", "locator": format!("files:work/{}", e_broken[3])}}),
                true,
            ),
            // 4: wrong `kind: "external"` with `files:` in `value` field
            (
                "Resource",
                json!({"$locator": {"kind": "external", "locator": "https://example.org", "value": format!("files:work/{}", e_broken[4])}}),
                false,
            ),
            // 5: wrong `kind: "external"` with `files:` in `uri` field
            (
                "Resource",
                json!({"$locator": {"kind": "external", "locator": "https://example.org", "uri": format!("FILES:work/{}", e_broken[5])}}),
                false,
            ),
            // 6: bare string `$locator: "files:..."`
            (
                "Resource",
                json!({"$locator": format!("files:work/{}", e_broken[6])}),
                false,
            ),
            // 7: `kind: "internal"` with `management: "external"`
            (
                "Resource",
                json!({"$locator": {"kind": "internal", "management": "external", "locator": format!("files:work/{}", e_broken[7])}}),
                true,
            ),
            // 8: `kind: "internal"` with non-`files:` locator
            (
                "Resource",
                json!({"$locator": {"kind": "internal", "locator": "https://example.org/not-files"}}),
                false,
            ),
            // 9: `Concept` carrying internal `$locator` (wrong node kind)
            (
                "Concept",
                json!({"$locator": {"kind": "internal", "locator": format!("files:work/{}", e_broken[9])}}),
                false,
            ),
            // 10: valid internal `$locator` on `Resource` with absent `kg_file_refs`
            (
                "Resource",
                json!({"$locator": {"kind": "internal", "locator": format!("files:work/{}", e_broken[10])}}),
                false,
            ),
            // 11: valid internal `$locator` on `Resource` whose `kg_file_refs` points to another entry
            (
                "Resource",
                json!({"$locator": {"kind": "internal", "locator": format!("files:work/{}", e_broken[11])}}),
                false,
            ),
        ];
        for (i, (kind, props, seed_ref)) in cases.into_iter().enumerate() {
            seed_kg_node(
                &conn,
                "work",
                &n_broken[i],
                kind,
                &format!("Broken {i}"),
                &props.to_string(),
                "active",
                None,
            );
            if seed_ref {
                seed_kg_file_ref(&conn, "work", &e_broken[i], &n_broken[i], kind);
            }
        }
        // Broken reverse ref for case 11 (node points to e_broken[11], ref binds e_broken[0]).
        seed_kg_file_ref(&conn, "work", &e_broken[0], &n_broken[11], "Resource");

        // Positive controls:
        seed_kg_node(
            &conn,
            "work",
            &n_ctrl_concept,
            "Concept",
            "Clean Concept",
            "{}",
            "active",
            None,
        );
        seed_kg_node(
            &conn,
            "work",
            &n_ctrl_unbound_coll,
            "Collection",
            "Unbound Collection",
            "{}",
            "active",
            None,
        );
        seed_kg_node(
            &conn,
            "work",
            &n_ctrl_external_loc,
            "Resource",
            "External HTTPS Doc",
            &json!({"$locator": {"kind": "https", "locator": "https://example.org/spec"}})
                .to_string(),
            "active",
            None,
        );
        seed_kg_node(
            &conn,
            "work",
            &n_ctrl_valid_dir,
            "Collection",
            "Valid Dir",
            &json!({"okf:directory": format!("files:work/{dir_d1}")}).to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", &dir_d1, &n_ctrl_valid_dir, "Collection");

        // Saved chat on `files` referencing valid dir; saved chat on `second`
        // referencing EVERY broken node AND every control node via edges!
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &root1,
            &e_saved_d1,
            "d1-chat.md",
            &n_saved_d1,
            "Drive 1 Chat",
            "env-1",
            "p1",
            "t-d1",
            Some(1),
            &[keeper_link_api::node_link("work", &n_ctrl_valid_dir)],
        );
        seed_saved_chat_node(
            &conn,
            "work",
            "second",
            &root2,
            &e_saved_d2,
            "d2-chat.md",
            &n_saved_d2,
            "Drive 2 Chat",
            "env-1",
            "p1",
            "t-d2",
            Some(1),
            &[],
        );
        for (idx, nid) in n_broken
            .iter()
            .chain([
                &n_ctrl_concept,
                &n_ctrl_unbound_coll,
                &n_ctrl_external_loc,
                &n_ctrl_valid_dir,
            ])
            .enumerate()
        {
            seed_kg_edge(
                &conn,
                "work",
                &format!("edge-damaged-{idx}"),
                &n_saved_d2,
                nid,
                "okf:links_to",
                "active",
            );
        }
    })
    .await;

    let drives = HqDrives::default();
    drives.set_shell(Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    )));

    // Every damaged target MUST return Unavailable (zero cross-drive rows!).
    for (i, nid) in n_broken.iter().enumerate() {
        let res = drives.about_node(
            &AboutDriveTarget {
                server: server.to_owned(),
                domain: "work".to_owned(),
                node_id: nid.clone(),
            },
            &not_cancelled,
        );
        assert_eq!(
            res,
            Err(AboutDriveError::Unavailable),
            "damaged file target case {i} must return Unavailable, never widen to graph-only"
        );
    }

    // Clean graph-only controls keep cross-drive visibility (`drive_id: None`).
    for (label, nid) in [
        ("Concept", &n_ctrl_concept),
        ("unbound Collection", &n_ctrl_unbound_coll),
        ("clean external $locator", &n_ctrl_external_loc),
    ] {
        let reply = drives
            .about_node(
                &AboutDriveTarget {
                    server: server.to_owned(),
                    domain: "work".to_owned(),
                    node_id: nid.clone(),
                },
                &not_cancelled,
            )
            .unwrap_or_else(|e| panic!("{label} control must succeed: {e:?}"));
        assert!(!reply.partial);
        assert_eq!(reply.candidates.len(), 1, "{label} sees d2 row");
        assert_eq!(reply.candidates[0].thread_id, "t-d2");
    }

    // Valid directory on `files` stays strictly scoped to `files` (excludes `second`).
    let dir_reply = drives
        .about_node(
            &AboutDriveTarget {
                server: server.to_owned(),
                domain: "work".to_owned(),
                node_id: n_ctrl_valid_dir,
            },
            &not_cancelled,
        )
        .expect("valid dir succeeds");
    assert!(!dir_reply.partial);
    assert_eq!(dir_reply.candidates.len(), 1);
    assert_eq!(dir_reply.candidates[0].thread_id, "t-d1");
    let _ = all_uris;
}

/// Story 3.4: `HqDrives::resolve_neighbours` verifies explicit subjects
/// against the exact uniquely held server for each domain using the shared
/// active-target verifier (supporting files, directories, and graph-only
/// concepts), refuses duplicate domains as `Ambiguous`, returns `Absent` for
/// missing targets without borrowing another domain's server, and keeps
/// nonexistent nodes from consuming the cap on subjects or materializing later.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn story_3_4_resolve_neighbours_verifies_explicit_subjects_across_servers() {
    use keeper_ports::companion::{
        AboutSubjectLink, NeighbourFacts, NeighbourNoteRequest, NeighbourNoteTarget,
        ResolvedNeighbourSubject,
    };
    use keeper_testkit::companion::{FakeClock, ENVIRONMENT as FAKE_ENV};

    let server_a = crate::test_support::TEST_SERVER;
    let server_b = "http://127.0.0.1:10";
    let not_cancelled = AtomicBool::new(false);

    let root_a = about_ulid(10);
    let root_b = about_ulid(11);
    let dir_b = about_ulid(20);
    let e_note_a = about_ulid(100);
    let n_note_a = about_ulid(200);
    let e_file_a = about_ulid(101);
    let n_file_a = about_ulid(201);
    let n_concept_b = about_ulid(202);
    let n_dir_b = about_ulid(203);
    let e_file_b = about_ulid(104);
    let n_file_b = about_ulid(204);
    let n_dup = about_ulid(205);
    let n_missing_later = about_ulid(290);
    let n_missing_other = about_ulid(291);
    // Two more than are kept of one conversation.
    let kept = keeper_companion::neighbours::MAX_SUBJECTS_PER_THREAD;
    let n_many: Vec<String> = (300..302 + kept as u64).map(about_ulid).collect();

    let dir_a = tempfile::tempdir().unwrap();
    let hq_a = holding_quiet_linked_at(server_a, dir_a.path(), "work", |path| {
        let conn = rusqlite::Connection::open(path).expect("work replica");
        let drives_json = json!([{"name": "files", "root_id": &root_a}]).to_string();
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
             author_client, _syncular_version) VALUES ('work', 'work', '1', 'e1', 'd1', ?1, \
             'ana', 'dev1', 1)",
            [&drives_json],
        )
        .unwrap();
        seed_file_entry(
            &conn, "work", "files", &root_a, &root_a, "files", "dir", "live",
        );
        seed_file_entry(
            &conn, "work", "files", &e_note_a, &root_a, "note.md", "file", "live",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_note_a,
            "Resource",
            "Unrelated Work Note",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{e_note_a}")}})
                .to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", &e_note_a, &n_note_a, "Resource");
        seed_file_entry(
            &conn, "work", "files", &e_file_a, &root_a, "code.rs", "file", "live",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_file_a,
            "Resource",
            "Work File",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{e_file_a}")}})
                .to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", &e_file_a, &n_file_a, "Resource");
    })
    .await;

    let dir_b_tmp = tempfile::tempdir().unwrap();
    let hq_b = holding_quiet_linked_at(server_b, dir_b_tmp.path(), "harbor", |path| {
        let conn = rusqlite::Connection::open(path).expect("harbor replica");
        let drives_json = json!([{"name": "files", "root_id": &root_b}]).to_string();
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
             author_client, _syncular_version) VALUES ('harbor', 'harbor', '1', 'e1', 'd1', ?1, \
             'ana', 'dev1', 1)",
            [&drives_json],
        )
        .unwrap();
        seed_file_entry(
            &conn, "harbor", "files", &root_b, &root_b, "files", "dir", "live",
        );
        seed_file_entry(
            &conn, "harbor", "files", &dir_b, &root_b, "docs", "dir", "live",
        );
        seed_file_entry(
            &conn, "harbor", "files", &e_file_b, &dir_b, "spec.md", "file", "live",
        );
        seed_kg_node(
            &conn,
            "harbor",
            &n_concept_b,
            "Concept",
            "Harbor Graph Concept",
            "{}",
            "active",
            None,
        );
        seed_kg_node(
            &conn,
            "harbor",
            &n_dir_b,
            "Collection",
            "Harbor Docs Dir",
            &json!({"okf:directory": format!("files:harbor/{dir_b}")}).to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "harbor", &dir_b, &n_dir_b, "Collection");
        seed_kg_node(
            &conn,
            "harbor",
            &n_file_b,
            "Resource",
            "Harbor Spec",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:harbor/{e_file_b}")}})
                .to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "harbor", &e_file_b, &n_file_b, "Resource");
        for (i, nid) in n_many.iter().enumerate() {
            seed_kg_node(
                &conn,
                "harbor",
                nid,
                "Concept",
                &format!("Many {i}"),
                "{}",
                "active",
                None,
            );
        }
    })
    .await;

    // Duplicate domain `dup` held on BOTH server A and server B simultaneously.
    let dir_dup_a = tempfile::tempdir().unwrap();
    let hq_dup_a = holding_quiet_linked_at(server_a, dir_dup_a.path(), "dup", |path| {
        let conn = rusqlite::Connection::open(path).expect("dup a");
        seed_kg_node(
            &conn, "dup", &n_dup, "Concept", "Dup A", "{}", "active", None,
        );
    })
    .await;
    let dir_dup_b = tempfile::tempdir().unwrap();
    let hq_dup_b = holding_quiet_linked_at(server_b, dir_dup_b.path(), "dup", |path| {
        let conn = rusqlite::Connection::open(path).expect("dup b");
        seed_kg_node(
            &conn, "dup", &n_dup, "Concept", "Dup B", "{}", "active", None,
        );
    })
    .await;

    let drives = Arc::new(HqDrives::default());
    drives.set_shell(Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq_a), dir_a.path())),
        ShellLink::new(),
    )));
    drives.set_extra_hqs(vec![
        Arc::clone(&hq_b),
        Arc::clone(&hq_dup_a),
        Arc::clone(&hq_dup_b),
    ]);

    let link = |dom: &str, id: &str| AboutSubjectLink {
        domain: dom.to_owned(),
        node_id: id.to_owned(),
        uri: keeper_link_api::node_link(dom, id),
    };
    let stamp = drives
        .neighbours_stamp(&not_cancelled)
        .expect("stamp across servers");
    let query = NeighbourDriveQuery {
        files: Vec::new(),
        notes: vec![NeighbourNoteRequest {
            domain: "work".to_owned(),
            target: NeighbourNoteTarget::Node {
                node_id: n_note_a.clone(),
            },
        }],
        subjects: vec![
            link("work", &n_file_a),
            link("harbor", &n_concept_b),
            link("harbor", &n_dir_b),
            link("harbor", &n_file_b),
            link("dup", &n_dup),
            link("harbor", &n_missing_later),
        ],
    };
    let reply = drives.resolve_neighbours(&query, &stamp, &not_cancelled);
    assert!(!reply.stale);
    assert!(reply.partial, "duplicate domain `dup` sets partial");
    assert_eq!(reply.notes.len(), 1);
    assert!(reply.notes[0].is_some(), "unrelated work note resolved");
    assert_eq!(
        reply.subjects,
        vec![
            ResolvedNeighbourSubject::Verified(AboutDriveTarget {
                server: server_a.to_owned(),
                domain: "work".to_owned(),
                node_id: n_file_a.clone(),
            }),
            ResolvedNeighbourSubject::Verified(AboutDriveTarget {
                server: server_b.to_owned(),
                domain: "harbor".to_owned(),
                node_id: n_concept_b.clone(),
            }),
            ResolvedNeighbourSubject::Verified(AboutDriveTarget {
                server: server_b.to_owned(),
                domain: "harbor".to_owned(),
                node_id: n_dir_b.clone(),
            }),
            ResolvedNeighbourSubject::Verified(AboutDriveTarget {
                server: server_b.to_owned(),
                domain: "harbor".to_owned(),
                node_id: n_file_b.clone(),
            }),
            ResolvedNeighbourSubject::Ambiguous,
            ResolvedNeighbourSubject::Absent,
        ]
    );

    // End-to-end through `Companion`: 2 missing + more verified subjects than are
    // kept -> the 2 missing take 0 slots, the newest verified survive with exact
    // `server_b`, the oldest with them, which the first message names,
    // and inserting `n_missing_later` into SQLite later does NOT create evidence!
    let slot = slot();
    let (store, _lock) = fill(slot, dir_a.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();
    let clock = FakeClock::at(100_000);
    let mut script = Script::connected();
    script.projects = vec![ProjectRecord {
        id: "p1".to_owned(),
        title: "P1".to_owned(),
        workspace_root: None,
        pinned_at_ms: None,
        archived: false,
    }];
    script.threads = vec![ThreadRecord {
        id: "t-verified-subjects".to_owned(),
        project_id: "p1".to_owned(),
        title: "Verified Subjects Thread".to_owned(),
        updated_at_ms: 500,
        ..ThreadRecord::default()
    }];
    let mut many_plus_missing = vec![
        link("harbor", &n_missing_later),
        link("harbor", &n_missing_other),
    ];
    for nid in &n_many {
        many_plus_missing.push(link("harbor", nid));
    }
    script.neighbour_facts.insert(
        "t-verified-subjects".to_owned(),
        NeighbourFacts {
            explicit_subjects: many_plus_missing,
            ..NeighbourFacts::default()
        },
    );
    let fake = FakeCompanionServer::new(script);
    let companion = Companion::new(Lent {
        server: Some(Arc::new(fake.clone())),
        switch: Arc::new(StateSwitch(Some(StateHandle::Slot(slot)))),
        redactor: Arc::new(KeeperRedactor),
        clock: Arc::new(clock.clone()),
        history: Arc::new(StateHistory(Some(StateHandle::Slot(slot)))),
        drives: Arc::clone(&drives) as Arc<dyn Drives>,
    });
    companion.probe().await.expect("probe");
    companion.listing(|l| {
        l.replace(
            keeper_ports::companion::Snapshot {
                environment_id: FAKE_ENV.to_owned(),
                sequence: 1,
                projects: vec![ProjectRecord {
                    id: "p1".to_owned(),
                    title: "P1".to_owned(),
                    workspace_root: None,
                    pinned_at_ms: None,
                    archived: false,
                }],
                threads: vec![ThreadRecord {
                    id: "t-verified-subjects".to_owned(),
                    project_id: "p1".to_owned(),
                    title: "Verified Subjects Thread".to_owned(),
                    updated_at_ms: 500,
                    ..ThreadRecord::default()
                }],
                older_settled: 0,
            },
            100_000,
        );
        l.set_live(true, 100_000);
    });

    let _ = keeper_companion::neighbours::neighbours(
        &companion,
        keeper_companion_api::NeighboursInput {
            environment_id: FAKE_ENV.to_owned(),
            thread_id: "t-verified-subjects".to_owned(),
        },
    )
    .await
    .expect("neighbours ok");

    // The newest and the oldest survive on `server_b`; what has no place between
    // them is cut.
    let first_vm = keeper_companion::about_node::about_node(
        &companion,
        keeper_companion_api::AboutNodeInput {
            server: server_b.to_owned(),
            domain: "harbor".to_owned(),
            node_id: n_many[0].clone(),
        },
    )
    .await
    .expect("first verified subject ok");
    assert_eq!(first_vm.rows.len(), 1);
    assert_eq!(first_vm.rows[0].thread_id, "t-verified-subjects");
    assert!(first_vm.partial);

    clock.advance(500);
    let cut_vm = keeper_companion::about_node::about_node(
        &companion,
        keeper_companion_api::AboutNodeInput {
            server: server_b.to_owned(),
            domain: "harbor".to_owned(),
            node_id: n_many[kept].clone(),
        },
    )
    .await
    .expect("a subject that was cut resolves as node but has no live row");
    assert!(
        cut_vm.rows.is_empty(),
        "a verified subject beyond the cap must be cut"
    );
    clock.advance(500);
    let oldest_vm = keeper_companion::about_node::about_node(
        &companion,
        keeper_companion_api::AboutNodeInput {
            server: server_b.to_owned(),
            domain: "harbor".to_owned(),
            node_id: n_many[kept + 1].clone(),
        },
    )
    .await
    .expect("what the first message names");
    assert_eq!(oldest_vm.rows.len(), 1);

    // Wrong server (`server_a`) must NEVER match `harbor`!
    clock.advance(500);
    let wrong_srv_err = keeper_companion::about_node::about_node(
        &companion,
        keeper_companion_api::AboutNodeInput {
            server: server_a.to_owned(),
            domain: "harbor".to_owned(),
            node_id: n_many[0].clone(),
        },
    )
    .await
    .expect_err("wrong server must fail closed");
    assert_eq!(wrong_srv_err, keeper_companion::Fault::AboutNodeUnavailable);

    // Now create `n_missing_later` in `harbor` SQLite replica -> MUST NOT
    // surface `t-verified-subjects` without another `neighbours` observation!
    let harbor_source = hq_b
        .sources()
        .into_iter()
        .find(|s| s.database == "harbor")
        .expect("harbor source");
    let upsert_values = json!({
        "id": &n_missing_later,
        "graph": "harbor",
        "kind": "Concept",
        "title": "Created Later",
        "description": serde_json::Value::Null,
        "description_source_id": serde_json::Value::Null,
        "properties": "{}",
        "lifecycle": "active",
        "merged_into_id": serde_json::Value::Null,
        "revision": "1",
        "lifecycle_revision": "1",
        "created_event_id": "e1",
        "updated_event_id": "e1",
        "author_actor": "ana",
        "author_client": "dev1",
    })
    .as_object()
    .unwrap()
    .clone();
    harbor_source
        .replica
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "kg_nodes".to_owned(),
            values: upsert_values,
            base_version: None,
        }])
        .expect("insert previously missing node");
    clock.advance(500);
    let later_vm = keeper_companion::about_node::about_node(
        &companion,
        keeper_companion_api::AboutNodeInput {
            server: server_b.to_owned(),
            domain: "harbor".to_owned(),
            node_id: n_missing_later,
        },
    )
    .await
    .expect("newly created node resolves cleanly");
    assert!(
        later_vm.rows.is_empty(),
        "creating a previously missing node later MUST NOT materialize live evidence without re-observation"
    );
}

/// Story 3.4: `StateStore::switch_generation()` and `StateSwitch::generation()`
/// track companion toggle changes synchronously without requiring SQLite reads
/// under leaf locks.
#[test]
fn story_3_4_state_switch_generation_tracks_toggles_without_sqlite_under_locks() {
    let dir = tempfile::tempdir().unwrap();
    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    let switch = StateSwitch(Some(StateHandle::Slot(slot)));

    let g0 = switch.generation();
    assert!(!switch.on());

    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();
    let g1 = switch.generation();
    assert!(g1 > g0, "enabling companion must advance switch_generation");
    assert!(switch.on());

    store.remove(crate::state::COMPANION_ENABLED).unwrap();
    let g2 = switch.generation();
    assert!(
        g2 > g1,
        "disabling companion must advance switch_generation"
    );
    assert!(!switch.on());
}

/// Story 3.4: Actual port bytes stay strictly <= 4 MiB even on near-limit
/// pages (including the final batch) and on candidates with oversized
/// `properties` blobs; independently calculated retained allocations of the
/// lazy `t3_about` map stay strictly <= 256 KiB even with maximal URIs and
/// many 1-element URI buckets; BOTH keyset queries traverse the `kg_nodes`
/// primary-key index directly with ZERO `USE TEMP B-TREE`, constant O(LIMIT)
/// work across a large tail, and safe partial-cut handling of oversized IDs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn story_3_4_port_byte_ceiling_keyset_index_plan_and_retained_ram_ceilings() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let not_cancelled = AtomicBool::new(false);
    let drives = HqDrives::default();

    // Case 1: 600 rows of ~8,050-byte `t3_about` arrays -> dynamic batch LIMIT
    // MUST keep actual JSON bytes crossing the replica port <= 4 MiB even on
    // the final page!
    let dir1 = tempfile::tempdir().unwrap();
    // Construct a ~8,060-byte valid JSON array of invalid-domain strings so the
    // RAM map stays empty and ONLY the 4 MiB port-byte ceiling triggers!
    let filler_item = format!("not-a-uri-{}", "x".repeat(80));
    let filler_arr: Vec<String> = (0..87).map(|_| filler_item.clone()).collect();
    let filler_json = serde_json::to_string(&filler_arr).unwrap();
    assert!(
        filler_json.len() > 8_000 && filler_json.len() <= 8_192,
        "near-limit array size: {}",
        filler_json.len()
    );
    let props_near_limit = json!({"okf:extra": {"t3_about": filler_arr}}).to_string();

    let hq1 = holding_quiet_linked(dir1.path(), "work", |path| {
        let conn = rusqlite::Connection::open(path).expect("replica 1");
        conn.execute_batch("BEGIN").unwrap();
        for i in 1..=600_u64 {
            seed_kg_node(
                &conn,
                "work",
                &about_ulid(i),
                "Resource",
                "Near Limit",
                &props_near_limit,
                "active",
                None,
            );
        }
        conn.execute_batch("COMMIT").unwrap();
    })
    .await;
    let src1 = hq1.sources().into_iter().next().expect("work source");
    let counted_bytes_1 = Arc::new(AtomicUsize::new(0));
    let wrapped1: Arc<dyn keeper_ports::Replica> = Arc::new(RelayReplica {
        inner: src1.replica,
        bytes: Arc::clone(&counted_bytes_1),
        late: LateState::default(),
    });
    let (_map1, partial1, retained1) = drives
        .test_build_about_metadata_map(wrapped1, "work", &not_cancelled)
        .expect("near-limit scan ok");
    let actual_port_bytes_1 = counted_bytes_1.load(Ordering::SeqCst);
    assert!(partial1, "hitting 4 MiB port cap must set partial");
    assert!(
        actual_port_bytes_1 <= ABOUT_MAP_MAX_PROJECTED_BYTES,
        "actual port bytes ({actual_port_bytes_1}) exceeded 4 MiB ceiling ({ABOUT_MAP_MAX_PROJECTED_BYTES})"
    );
    assert!(retained1 <= ABOUT_MAP_MAX_RAM_BYTES);

    // Case 2: Candidate with 512 KiB junk `properties` blob + 64 KiB `t3_about`
    // -> `verify_about_candidates` MUST project only bounded fields (tiny port
    // bytes) and mark `partial = true` for cut `t3_about`!
    let dir2 = tempfile::tempdir().unwrap();
    let root2 = about_ulid(10);
    let e_target2 = about_ulid(100);
    let n_target2 = about_ulid(200);
    let e_big = about_ulid(101);
    let n_big = about_ulid(201);
    let big_uri = keeper_link_api::node_link("work", &n_target2);
    let hq2 = holding_quiet_linked(dir2.path(), "work", |path| {
        let conn = rusqlite::Connection::open(path).expect("replica 2");
        let drives_json = json!([{"name": "files", "root_id": &root2}]).to_string();
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
             author_client, _syncular_version) VALUES ('work', 'work', '1', 'e1', 'd1', ?1, \
             'ana', 'dev1', 1)",
            [&drives_json],
        )
        .unwrap();
        seed_file_entry(
            &conn, "work", "files", &root2, &root2, "files", "dir", "live",
        );
        seed_file_entry(
            &conn, "work", "files", &e_target2, &root2, "t.md", "file", "live",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_target2,
            "Resource",
            "Target",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{e_target2}")}})
                .to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", &e_target2, &n_target2, "Resource");

        seed_file_entry(
            &conn,
            "work",
            "files",
            &e_big,
            &root2,
            "big-chat.md",
            "file",
            "live",
        );
        let big_about: Vec<String> = (0..1_200).map(|_| big_uri.clone()).collect();
        let big_props = json!({
            "$locator": {"kind": "internal", "locator": format!("files:work/{e_big}")},
            "okf:extra": {
                "t3_environment": "env-1",
                "t3_project": "p1",
                "t3_thread": "t-big",
                "part": 1,
                "t3_about": big_about,
                "huge_junk_payload": "J".repeat(512 * 1024),
            }
        })
        .to_string();
        seed_kg_node(
            &conn, "work", &n_big, "Resource", "Big Chat", &big_props, "active", None,
        );
        seed_kg_file_ref(&conn, "work", &e_big, &n_big, "Resource");
        seed_kg_edge(
            &conn,
            "work",
            "edge-big",
            &n_big,
            &n_target2,
            "okf:links_to",
            "active",
        );
    })
    .await;
    let src2 = hq2.sources().into_iter().next().expect("work source 2");
    let counted_bytes_2 = Arc::new(AtomicUsize::new(0));
    let wrapped2: Arc<dyn keeper_ports::Replica> = Arc::new(RelayReplica {
        inner: src2.replica,
        bytes: Arc::clone(&counted_bytes_2),
        late: LateState::default(),
    });
    let (cands2, partial2) = HqDrives::test_verify_about_candidates(
        wrapped2,
        crate::test_support::TEST_SERVER,
        "work",
        &n_target2,
        &big_uri,
        Some("work/files"),
        &[],
        std::slice::from_ref(&n_big),
        &not_cancelled,
    )
    .expect("bounded candidate verify ok");
    let actual_port_bytes_2 = counted_bytes_2.load(Ordering::SeqCst);
    assert!(
        actual_port_bytes_2 < 32 * 1024,
        "candidate verify must project bounded fields only, got {actual_port_bytes_2} bytes"
    );
    assert!(partial2, "oversized t3_about (>8 KiB) must mark partial");
    assert_eq!(cands2.len(), 1);
    assert_eq!(cands2[0].relation, AboutDriveRelation::LinksHere);

    // Case 3: Maximal 56-char domain name + many 1-element URI buckets ->
    // independently calculated retained allocation stays <= 256 KiB!
    let max_domain = format!("a{}", "b".repeat(55));
    let dir3 = tempfile::tempdir().unwrap();
    let hq3 = holding_quiet_linked(dir3.path(), &max_domain, |path| {
        let conn = rusqlite::Connection::open(path).expect("replica 3");
        conn.execute_batch("BEGIN").unwrap();
        for i in 1..=900_u64 {
            let row_id = about_ulid(10_000 + i);
            let target_id = about_ulid(20_000 + i);
            let uri = keeper_link_api::node_link(&max_domain, &target_id);
            let props = json!({"okf:extra": {"t3_about": [uri]}}).to_string();
            seed_kg_node(
                &conn,
                &max_domain,
                &row_id,
                "Resource",
                "Max URI",
                &props,
                "active",
                None,
            );
        }
        conn.execute_batch("COMMIT").unwrap();
    })
    .await;
    let src3 = hq3.sources().into_iter().next().expect("max_domain source");
    let (map3, partial3, retained3) = drives
        .test_build_about_metadata_map(src3.replica, &max_domain, &not_cancelled)
        .expect("max-uri RAM scan ok");
    let independent_retained = {
        let table = about_hashmap_table_bytes::<String, Vec<String>>(map3.capacity());
        let mut heap = std::mem::size_of::<HashMap<String, Vec<String>>>() + table;
        for (k, v) in &map3 {
            heap += k.capacity() + ABOUT_ALLOC_OVERHEAD;
            heap += v.capacity() * std::mem::size_of::<String>() + ABOUT_ALLOC_OVERHEAD;
            for id in v {
                heap += id.capacity() + ABOUT_ALLOC_OVERHEAD;
            }
        }
        heap
    };
    assert!(partial3, "exceeding 256 KiB retained RAM must set partial");
    assert_eq!(retained3, independent_retained);
    assert!(
        independent_retained <= ABOUT_MAP_MAX_RAM_BYTES,
        "independent retained RAM ({independent_retained}) exceeded 256 KiB ({ABOUT_MAP_MAX_RAM_BYTES})"
    );
    assert!(map3.len() < 900);

    // Case 4: `EXPLAIN QUERY PLAN` + SQLite work measurement on BOTH production
    // keyset queries (`ABOUT_MAP_FIRST_SQL` and `ABOUT_MAP_NEXT_SQL`) against
    // the real migrated `kg_nodes` schema, plus a large tail & oversized IDs!
    let dir4 = tempfile::tempdir().unwrap();
    let db_path_4 = Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
    let db_path_capture = Arc::clone(&db_path_4);
    let _hq4 = holding_quiet_linked(dir4.path(), "work", move |path| {
        *db_path_capture.lock().unwrap() = Some(path.to_path_buf());
        let conn = rusqlite::Connection::open(path).expect("replica 4");
        conn.execute_batch("BEGIN").unwrap();
        for i in 1..=300_u64 {
            seed_kg_node(
                &conn,
                "work",
                &about_ulid(i),
                "Resource",
                "Prefix Node",
                "{}",
                "active",
                None,
            );
        }
        conn.execute_batch("COMMIT").unwrap();
    })
    .await;
    let replica4_path = db_path_4.lock().unwrap().clone().expect("replica 4 path");
    let conn4 = rusqlite::Connection::open(&replica4_path).expect("open replica 4");

    let explain = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> Vec<String> {
        let explain_sql = format!("EXPLAIN QUERY PLAN {sql}");
        let mut stmt = conn4.prepare(&explain_sql).expect("prepare explain");
        stmt.query_map(params, |row| row.get::<_, String>(3))
            .expect("query explain")
            .map(|r| r.expect("detail"))
            .collect()
    };

    let cursor_after_first = about_ulid(128);
    let first_plan = explain(ABOUT_MAP_FIRST_SQL, &[&"work", &256_i64]);
    let next_plan = explain(
        ABOUT_MAP_NEXT_SQL,
        &[&"work", &cursor_after_first, &256_i64],
    );
    let first_plan_joined = first_plan.join(" | ").to_uppercase();
    let next_plan_joined = next_plan.join(" | ").to_uppercase();

    assert!(
        !first_plan_joined.contains("TEMP B-TREE"),
        "FIRST_SQL must NOT use TEMP B-TREE: {first_plan:?}"
    );
    assert!(
        first_plan_joined.contains("INDEX"),
        "FIRST_SQL must traverse kg_nodes index in id order: {first_plan:?}"
    );
    assert!(
        !next_plan_joined.contains("TEMP B-TREE"),
        "NEXT_SQL must NOT use TEMP B-TREE: {next_plan:?}"
    );
    assert!(
        next_plan_joined.contains("SEARCH") && next_plan_joined.contains("INDEX"),
        "NEXT_SQL must use indexed range SEARCH without temp sort: {next_plan:?}"
    );

    // Measure actual SQLite VM steps & sort count BEFORE and AFTER adding a
    // 5,000-row tail (including oversized >128-byte IDs in the tail!):
    // indexed keyset traversal MUST keep Sort == 0 and identical O(LIMIT) VM
    // steps independent of the 5,000-row tail!
    let measure_query = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> (usize, i32, i32) {
        let mut stmt = conn4.prepare(sql).expect("prepare measure");
        let count = stmt
            .query_map(params, |row| row.get::<_, String>(0))
            .expect("exec measure")
            .count();
        let sorts = stmt.get_status(rusqlite::StatementStatus::Sort);
        let vm_steps = stmt.get_status(rusqlite::StatementStatus::VmStep);
        (count, sorts, vm_steps)
    };
    let (n1_small, sort1_small, vm1_small) =
        measure_query(ABOUT_MAP_FIRST_SQL, &[&"work", &64_i64]);
    let (n2_small, sort2_small, vm2_small) =
        measure_query(ABOUT_MAP_NEXT_SQL, &[&"work", &cursor_after_first, &64_i64]);
    assert_eq!(n1_small, 64);
    assert_eq!(n2_small, 64);
    assert_eq!(sort1_small, 0, "FIRST_SQL must perform 0 sorts");
    assert_eq!(sort2_small, 0, "NEXT_SQL must perform 0 sorts");

    conn4.execute_batch("BEGIN").unwrap();
    for i in 1_000..6_000_u64 {
        let id = if i % 500 == 0 {
            format!("z-oversized-{i:06}-{}", "x".repeat(512))
        } else {
            about_ulid(i)
        };
        seed_kg_node(
            &conn4,
            "work",
            &id,
            "Resource",
            "Tail Node",
            "{}",
            "active",
            None,
        );
    }
    conn4.execute_batch("COMMIT").unwrap();

    let (n1_tail, sort1_tail, vm1_tail) = measure_query(ABOUT_MAP_FIRST_SQL, &[&"work", &64_i64]);
    let (n2_tail, sort2_tail, vm2_tail) =
        measure_query(ABOUT_MAP_NEXT_SQL, &[&"work", &cursor_after_first, &64_i64]);
    assert_eq!(n1_tail, 64);
    assert_eq!(n2_tail, 64);
    assert_eq!(
        sort1_tail, 0,
        "FIRST_SQL with 5,000-row tail must do 0 sorts"
    );
    assert_eq!(
        sort2_tail, 0,
        "NEXT_SQL with 5,000-row tail must do 0 sorts"
    );
    assert_eq!(
        vm1_tail, vm1_small,
        "FIRST_SQL VM steps must stay O(LIMIT) independent of 5,000-row tail ({vm1_small} vs {vm1_tail})"
    );
    assert_eq!(
        vm2_tail, vm2_small,
        "NEXT_SQL VM steps must stay O(LIMIT) independent of 5,000-row tail ({vm2_small} vs {vm2_tail})"
    );

    // Case 5: Oversized `id` (>128 bytes) encountered during `build_about_metadata_map`
    // -> projected as `'__cut__'`, marks `partial = true`, stops cleanly with
    // zero infinite loop and strictly bounded port bytes and retained heap!
    let dir5 = tempfile::tempdir().unwrap();
    let valid_uri_5 = keeper_link_api::node_link("work", &about_ulid(77_777));
    let props_valid_5 = json!({"okf:extra": {"t3_about": [&valid_uri_5]}}).to_string();
    let oversized_id = format!("00-oversized-{}", "Q".repeat(2048));
    let hq5 = holding_quiet_linked(dir5.path(), "work", |path| {
        let conn = rusqlite::Connection::open(path).expect("replica 5");
        conn.execute_batch("BEGIN").unwrap();
        // Normal ULIDs start with "01...", so "00-oversized-..." sorts FIRST in
        // physical `n.id ASC` order, while "zz-oversized-..." sorts AFTER them.
        seed_kg_node(
            &conn,
            "work",
            &about_ulid(1),
            "Resource",
            "Valid Before Cut",
            &props_valid_5,
            "active",
            None,
        );
        seed_kg_node(
            &conn,
            "work",
            &format!("zz-{oversized_id}"),
            "Resource",
            "Oversized After",
            &props_valid_5,
            "active",
            None,
        );
        conn.execute_batch("COMMIT").unwrap();
    })
    .await;
    let src5 = hq5.sources().into_iter().next().expect("work source 5");
    let counted_bytes_5 = Arc::new(AtomicUsize::new(0));
    let wrapped5: Arc<dyn keeper_ports::Replica> = Arc::new(RelayReplica {
        inner: src5.replica,
        bytes: Arc::clone(&counted_bytes_5),
        late: LateState::default(),
    });
    let (map5, partial5, retained5) = drives
        .test_build_about_metadata_map(wrapped5, "work", &not_cancelled)
        .expect("oversized id scan terminates cleanly");
    let actual_port_bytes_5 = counted_bytes_5.load(Ordering::SeqCst);
    assert!(partial5, "oversized id cut must set partial = true");
    assert_eq!(
        map5.get(&valid_uri_5),
        Some(&vec![about_ulid(1)]),
        "valid row before oversized id is preserved in physical index order"
    );
    assert!(
        actual_port_bytes_5 < 4096,
        "oversized 2 KiB id must never cross the replica port: {actual_port_bytes_5} bytes"
    );
    assert!(retained5 <= ABOUT_MAP_MAX_RAM_BYTES);
}

/// Story 3.4: `verify_about_candidates` never trusts the earlier candidate
/// relation: stale candidate IDs with intact files and triples MUST independently
/// re-prove `t3_about` membership and active incoming `okf:links_to` edges.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn story_3_4_candidate_verification_reproves_t3_about_and_incoming_edge() {
    let server = crate::test_support::TEST_SERVER;
    let not_cancelled = AtomicBool::new(false);

    let root1 = about_ulid(10);
    let e_target = about_ulid(100);
    let n_target = about_ulid(200);
    let target_uri = keeper_link_api::node_link("work", &n_target);
    let other_uri = keeper_link_api::node_link("work", &about_ulid(999));

    let e_removed = about_ulid(101);
    let n_removed = about_ulid(201);
    let e_reversed = about_ulid(102);
    let n_reversed = about_ulid(202);
    let e_archived_edge = about_ulid(103);
    let n_archived_edge = about_ulid(203);
    let e_fallback_edge = about_ulid(104);
    let n_fallback_edge = about_ulid(204);
    let e_true_about = about_ulid(105);
    let n_true_about = about_ulid(205);

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_quiet_linked(dir.path(), "work", |path| {
        let conn = rusqlite::Connection::open(path).expect("replica");
        let drives_json = json!([{"name": "files", "root_id": &root1}]).to_string();
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, \
             author_client, _syncular_version) VALUES ('work', 'work', '1', 'e1', 'd1', ?1, \
             'ana', 'dev1', 1)",
            [&drives_json],
        )
        .unwrap();
        seed_file_entry(
            &conn, "work", "files", &root1, &root1, "files", "dir", "live",
        );
        seed_file_entry(
            &conn,
            "work",
            "files",
            &e_target,
            &root1,
            "target.md",
            "file",
            "live",
        );
        seed_kg_node(
            &conn,
            "work",
            &n_target,
            "Resource",
            "Target",
            &json!({"$locator": {"kind": "internal", "locator": format!("files:work/{e_target}")}})
                .to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", &e_target, &n_target, "Resource");

        // 1. Stale `about_ids`: URI removed from `t3_about`, no edge -> MUST omit!
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &root1,
            &e_removed,
            "removed.md",
            &n_removed,
            "Removed URI",
            "env-1",
            "p1",
            "t-removed",
            Some(1),
            std::slice::from_ref(&other_uri),
        );

        // 2. Stale `edge_ids`: only outgoing edge (`target -> candidate`) -> MUST omit!
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &root1,
            &e_reversed,
            "reversed.md",
            &n_reversed,
            "Reversed Edge",
            "env-1",
            "p1",
            "t-reversed",
            Some(1),
            &[],
        );
        seed_kg_edge(
            &conn,
            "work",
            "edge-out",
            &n_target,
            &n_reversed,
            "okf:links_to",
            "active",
        );

        // 3. Stale `edge_ids`: archived incoming edge -> MUST omit!
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &root1,
            &e_archived_edge,
            "arch.md",
            &n_archived_edge,
            "Archived Edge",
            "env-1",
            "p1",
            "t-arch-edge",
            Some(1),
            &[],
        );
        seed_kg_edge(
            &conn,
            "work",
            "edge-arch",
            &n_archived_edge,
            &n_target,
            "okf:links_to",
            "archived",
        );

        // 4. Stale `about_ids` (URI removed), BUT true active incoming edge exists ->
        //    MUST be independently proven as `LinksHere` (NOT `About`)!
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &root1,
            &e_fallback_edge,
            "fallback.md",
            &n_fallback_edge,
            "Fallback Edge",
            "env-1",
            "p1",
            "t-fallback",
            Some(1),
            std::slice::from_ref(&other_uri),
        );
        seed_kg_edge(
            &conn,
            "work",
            "edge-in-true",
            &n_fallback_edge,
            &n_target,
            "okf:links_to",
            "active",
        );

        // 5. Passed via `edge_ids` with no edge, BUT `t3_about` genuinely contains
        //    `target_uri` -> proven as `About`!
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            &root1,
            &e_true_about,
            "true-about.md",
            &n_true_about,
            "True About",
            "env-1",
            "p1",
            "t-true-about",
            Some(1),
            std::slice::from_ref(&target_uri),
        );
    })
    .await;

    let src = hq.sources().into_iter().next().expect("work source");
    let (candidates, partial) = HqDrives::test_verify_about_candidates(
        src.replica,
        server,
        "work",
        &n_target,
        &target_uri,
        Some("work/files"),
        &[n_removed, n_fallback_edge],
        &[n_reversed, n_archived_edge, n_true_about],
        &not_cancelled,
    )
    .expect("candidate verification ok");

    assert!(!partial);
    let summary: Vec<(&str, AboutDriveRelation)> = candidates
        .iter()
        .map(|c| (c.thread_id.as_str(), c.relation))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("t-fallback", AboutDriveRelation::LinksHere),
            ("t-true-about", AboutDriveRelation::About),
        ],
        "stale candidates without current proof must be omitted; stale `about_ids` with true edge must downgrade to `LinksHere`"
    );
}

/// Story 3.4: Through the real runtime dispatcher, malformed graph node IDs
/// (`"abc"`, non-Crockford ULID `"01JNODE0000000000000000001"`) return
/// `INVALID_ARGUMENT / nodeId`, valid-ULID-but-absent returns
/// `NOT_FOUND / about_node_unavailable`, and a valid present node succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn story_3_4_dispatcher_distinguishes_malformed_absent_and_valid_node_ids() {
    use keeper_runtime::Runtime;
    use keeper_runtime_api::ErrorCode;
    use keeper_testkit::companion::FakeClock;

    let server = crate::test_support::TEST_SERVER;
    let n_present = about_ulid(500);
    let n_absent = about_ulid(599);

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_quiet_linked(dir.path(), "work", |path| {
        let conn = rusqlite::Connection::open(path).expect("replica");
        seed_kg_node(
            &conn,
            "work",
            &n_present,
            "Concept",
            "Present Node",
            "{}",
            "active",
            None,
        );
    })
    .await;

    let slot = slot();
    let (store, _lock) = fill(slot, dir.path());
    store.set(crate::state::COMPANION_ENABLED, "1").unwrap();
    let clock = FakeClock::at(100_000);
    let drives = Arc::new(HqDrives::default());
    drives.set_shell(Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    )));
    let companion = Companion::new(Lent {
        server: Some(Arc::new(FakeCompanionServer::new(Script::connected()))),
        switch: Arc::new(StateSwitch(Some(StateHandle::Slot(slot)))),
        redactor: Arc::new(KeeperRedactor),
        clock: Arc::new(clock.clone()),
        history: Arc::new(StateHistory(Some(StateHandle::Slot(slot)))),
        drives: Arc::clone(&drives) as Arc<dyn Drives>,
    });
    let (_, disp) = Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![
            keeper_runtime::app_module(),
            Arc::new(CompanionModule::new(Arc::clone(&companion))),
        ],
    )
    .expect("runtime");

    for bad in [
        "abc",
        "01JNODE0000000000000000001",
        "80000000000000000000000000",
    ] {
        let err = disp
            .call(
                keeper_companion_api::ABOUT_NODE,
                json!({"server": server, "domain": "work", "nodeId": bad}),
            )
            .await
            .expect_err("malformed nodeId must be rejected as INVALID_ARGUMENT");
        assert_eq!(err.code, ErrorCode::InvalidArgument, "bad={bad}");
        assert_eq!(err.reason, "nodeId", "bad={bad}");
    }

    let absent_err = disp
        .call(
            keeper_companion_api::ABOUT_NODE,
            json!({"server": server, "domain": "work", "nodeId": n_absent}),
        )
        .await
        .expect_err("valid ULID absent from replica must be NOT_FOUND");
    assert_eq!(absent_err.code, ErrorCode::NotFound);
    assert_eq!(
        absent_err.reason,
        keeper_companion_api::ABOUT_NODE_UNAVAILABLE
    );

    clock.advance(500);
    let ok = disp
        .call(
            keeper_companion_api::ABOUT_NODE,
            json!({"server": server, "domain": "work", "nodeId": n_present}),
        )
        .await
        .expect("valid present node succeeds");
    assert_eq!(ok["rows"].as_array().unwrap().len(), 0);
    assert_eq!(ok["partial"], false);
}

/// Story 3.4: Real SQLite replica + `HqDrives` + `HqAboutSourceFreshness`
/// regression for edge-only deletion during the final `Switch::on()` settings
/// read. Removing the sole incoming active `okf:links_to` edge increments the
/// replica's `rows`/`outbox` while leaving the exact visibility digest,
/// `binding_revision`, `drives_revision`, shelf, project, listing, and
/// connection completely unchanged. Both coalesced recipients AND an
/// independently paused second recipient after one clean completion MUST refuse
/// with `Fault::Busy` (never publishing the obsolete saved row), and a fresh
/// read afterward MUST return empty.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn story_3_4_final_settings_read_edge_only_removal_refuses_stale_publication() {
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Condvar, Mutex};

    use keeper_companion::about_node::{about_node, COOLDOWN_MS};
    use keeper_companion::Fault;
    use keeper_companion_api::{AboutNodeInput, AboutRelation};
    use keeper_ports::companion::{
        AboutDriveError, AboutDriveReply, AboutDriveTarget, BoxFuture, DriveError, DriveFacts,
        NeighbourDriveQuery, NeighbourDriveReply, SessionFile, Switch,
    };
    use keeper_testkit::companion::FakeClock;
    use tokio::sync::{watch, Notify};

    #[derive(Clone, Copy, Debug)]
    enum Scenario {
        SingleLeaderInFinalSettingsRead,
        CoalescedSecondRecipientInFinalSettingsRead,
    }

    struct ReleaseOnDrop(Arc<(Mutex<bool>, Condvar)>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            let (m, cv) = &*self.0;
            *m.lock().unwrap_or_else(PoisonError::into_inner) = true;
            cv.notify_all();
        }
    }

    struct CountdownBarrierSwitch {
        on: AtomicBool,
        gen: AtomicU64,
        block_on_hit: AtomicUsize,
        entered: Arc<Notify>,
        gate: Arc<(Mutex<bool>, Condvar)>,
        changed: watch::Sender<u64>,
    }

    impl Switch for CountdownBarrierSwitch {
        fn on(&self) -> bool {
            let should_block = loop {
                let cur = self.block_on_hit.load(Ordering::SeqCst);
                if cur == 0 {
                    break false;
                }
                if self
                    .block_on_hit
                    .compare_exchange_weak(cur, cur - 1, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    break cur == 1;
                }
            };
            if should_block {
                self.entered.notify_waiters();
                let (m, cv) = &*self.gate;
                let mut released = m.lock().unwrap_or_else(PoisonError::into_inner);
                while !*released {
                    released = cv.wait(released).unwrap_or_else(PoisonError::into_inner);
                }
            }
            self.on.load(Ordering::SeqCst)
        }

        fn changed(&self) -> BoxFuture<'static, ()> {
            let mut rx = self.changed.subscribe();
            Box::pin(async move {
                if rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            })
        }

        fn generation(&self) -> u64 {
            self.gen.load(Ordering::SeqCst)
        }
    }

    type HoldGate = (Arc<Notify>, Arc<(Mutex<bool>, Condvar)>);

    struct ObservedHqDrives {
        inner: Arc<HqDrives>,
        about_hold: Mutex<Option<HoldGate>>,
        stamp_calls: AtomicUsize,
        on_first_stamp_done: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
        second_stamp_hold: Mutex<Option<HoldGate>>,
    }

    impl Drives for ObservedHqDrives {
        fn drives(&self) -> Vec<DriveFacts> {
            self.inner.drives()
        }
        fn opening(&self, id: &str) -> bool {
            self.inner.opening(id)
        }
        fn keeps_path(&self, id: &str, path: &str) -> Result<bool, DriveError> {
            self.inner.keeps_path(id, path)
        }
        fn session_template(&self, title: &str, date: &str, stamp: &str) -> Vec<SessionFile> {
            self.inner.session_template(title, date, stamp)
        }
        fn resolve_neighbours(
            &self,
            query: &NeighbourDriveQuery,
            expected_stamp: &str,
            cancelled: &AtomicBool,
        ) -> NeighbourDriveReply {
            self.inner
                .resolve_neighbours(query, expected_stamp, cancelled)
        }
        fn neighbours_stamp(&self, cancelled: &AtomicBool) -> Option<String> {
            let n = self.stamp_calls.fetch_add(1, Ordering::SeqCst) + 1;
            let res = self.inner.neighbours_stamp(cancelled);
            if n == 1 {
                if let Some(cb) = self
                    .on_first_stamp_done
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take()
                {
                    cb();
                }
            } else if n == 2 {
                if let Some((entered, gate)) = self
                    .second_stamp_hold
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take()
                {
                    entered.notify_waiters();
                    let (m, cv) = &*gate;
                    let mut released = m.lock().unwrap_or_else(PoisonError::into_inner);
                    while !*released && !cancelled.load(Ordering::Acquire) {
                        let (next, _) = cv
                            .wait_timeout(released, Duration::from_millis(10))
                            .unwrap_or_else(PoisonError::into_inner);
                        released = next;
                    }
                }
            }
            res
        }
        fn binding_revision(&self) -> u64 {
            self.inner.binding_revision()
        }
        fn about_node(
            &self,
            target: &AboutDriveTarget,
            cancelled: &AtomicBool,
        ) -> Result<AboutDriveReply, AboutDriveError> {
            if let Some((entered, gate)) = self
                .about_hold
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
                entered.notify_waiters();
                let (m, cv) = &*gate;
                let mut released = m.lock().unwrap_or_else(PoisonError::into_inner);
                while !*released && !cancelled.load(Ordering::Acquire) {
                    let (next, _) = cv
                        .wait_timeout(released, Duration::from_millis(10))
                        .unwrap_or_else(PoisonError::into_inner);
                    released = next;
                }
            }
            self.inner.about_node(target, cancelled)
        }
    }

    let server = crate::test_support::TEST_SERVER;

    for scenario in [
        Scenario::SingleLeaderInFinalSettingsRead,
        Scenario::CoalescedSecondRecipientInFinalSettingsRead,
    ] {
        let root1 = about_ulid(700);
        let e_target = about_ulid(701);
        let n_target = about_ulid(702);
        let e_saved = about_ulid(703);
        let n_saved = about_ulid(704);
        let edge_id = about_ulid(705);

        let dir = tempfile::tempdir().unwrap();
        let hq = holding_quiet_linked(dir.path(), "work", |path| {
            let conn = rusqlite::Connection::open(path).expect("replica");
            let drives_json = json!([{"name": "files", "root_id": &root1}]).to_string();
            conn.execute(
                "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, \
                 author_actor, author_client, _syncular_version) VALUES ('work', 'work', '1', \
                 'e1', 'd1', ?1, 'ana', 'dev1', 1)",
                [&drives_json],
            )
            .unwrap();
            seed_file_entry(
                &conn, "work", "files", &root1, &root1, "files", "dir", "live",
            );
            seed_file_entry(
                &conn, "work", "files", &e_target, &root1, "spec.md", "file", "live",
            );
            seed_kg_node(
                &conn,
                "work",
                &n_target,
                "Resource",
                "Spec Note",
                &json!({
                    "$locator": {"kind": "internal", "locator": format!("files:work/{e_target}")}
                })
                .to_string(),
                "active",
                None,
            );
            seed_kg_file_ref(&conn, "work", &e_target, &n_target, "Resource");

            // Saved Chat Log qualified ONLY by one incoming active `okf:links_to` edge
            // (zero `t3_about` entries!).
            seed_saved_chat_node(
                &conn,
                "work",
                "files",
                &root1,
                &e_saved,
                "edge-only-chat.md",
                &n_saved,
                "Edge Only Saved Chat",
                "env-saved",
                "org/repo",
                "t-edge-only",
                Some(1),
                &[],
            );
            seed_kg_edge(
                &conn,
                "work",
                &edge_id,
                &n_saved,
                &n_target,
                "okf:links_to",
                "active",
            );
        })
        .await;

        let hq_drives = Arc::new(HqDrives::default());
        let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
            Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
            ShellLink::new(),
        ));
        hq_drives.set_shell(shell);

        let about_entered = Arc::new(Notify::new());
        let about_gate = Arc::new((Mutex::new(false), Condvar::new()));
        let _release_about = ReleaseOnDrop(Arc::clone(&about_gate));

        let stamp2_entered = Arc::new(Notify::new());
        let stamp2_gate = Arc::new((Mutex::new(false), Condvar::new()));
        let _release_stamp2 = ReleaseOnDrop(Arc::clone(&stamp2_gate));

        let switch_entered = Arc::new(Notify::new());
        let switch_gate = Arc::new((Mutex::new(false), Condvar::new()));
        let _release_switch = ReleaseOnDrop(Arc::clone(&switch_gate));

        let switch = Arc::new(CountdownBarrierSwitch {
            on: AtomicBool::new(true),
            gen: AtomicU64::new(1),
            block_on_hit: AtomicUsize::new(0),
            entered: Arc::clone(&switch_entered),
            gate: Arc::clone(&switch_gate),
            changed: watch::Sender::new(0),
        });

        // Direct real `HqAboutSourceFreshness` proof before spawning tasks:
        // `about_node` returns a live in-memory freshness token that stays
        // `true` until edge mutation.
        let direct_target = AboutDriveTarget {
            server: server.to_owned(),
            domain: "work".to_owned(),
            node_id: n_target.clone(),
        };
        let direct_reply = hq_drives
            .about_node(&direct_target, &AtomicBool::new(false))
            .expect("direct about_node ok");
        assert_eq!(direct_reply.candidates.len(), 1);
        assert_eq!(
            direct_reply.candidates[0].relation,
            keeper_ports::companion::AboutDriveRelation::LinksHere
        );
        let direct_freshness = direct_reply
            .source_freshness
            .expect("HqDrives attaches opaque in-memory source_freshness token");
        assert!(direct_freshness.is_still_fresh());

        let on_first_stamp_done: Option<Arc<dyn Fn() + Send + Sync>> = match scenario {
            Scenario::SingleLeaderInFinalSettingsRead => {
                let sw = Arc::clone(&switch);
                Some(Arc::new(move || {
                    // Only one caller is running: hit #1 is `until_off` post-check
                    // after `neighbours_stamp` #1; hit #2 is `finalize_about_node`'s
                    // exact final `check_switched_on_before_deadline`.
                    sw.block_on_hit.store(2, Ordering::SeqCst);
                }))
            }
            Scenario::CoalescedSecondRecipientInFinalSettingsRead => None,
        };

        let observed = Arc::new(ObservedHqDrives {
            inner: Arc::clone(&hq_drives),
            about_hold: Mutex::new(
                matches!(
                    scenario,
                    Scenario::CoalescedSecondRecipientInFinalSettingsRead
                )
                .then(|| (Arc::clone(&about_entered), Arc::clone(&about_gate))),
            ),
            stamp_calls: AtomicUsize::new(0),
            on_first_stamp_done: Mutex::new(on_first_stamp_done),
            second_stamp_hold: Mutex::new(
                matches!(
                    scenario,
                    Scenario::CoalescedSecondRecipientInFinalSettingsRead
                )
                .then(|| (Arc::clone(&stamp2_entered), Arc::clone(&stamp2_gate))),
            ),
        });

        let clock = Arc::new(FakeClock::at(100_000));
        let companion = Companion::new(Lent {
            server: Some(Arc::new(FakeCompanionServer::new(Script::connected()))),
            switch: Arc::clone(&switch) as Arc<dyn Switch>,
            redactor: Arc::new(KeeperRedactor),
            clock: Arc::clone(&clock) as Arc<dyn keeper_ports::companion::Clock>,
            history: Arc::new(keeper_testkit::companion::MemoryHistory::default()),
            drives: Arc::clone(&observed) as Arc<dyn Drives>,
        });

        let make_input = || AboutNodeInput {
            server: server.to_owned(),
            domain: "work".to_owned(),
            node_id: n_target.clone(),
        };

        let mut about_wait = Box::pin(about_entered.notified());
        about_wait.as_mut().enable();
        let mut stamp2_wait = Box::pin(stamp2_entered.notified());
        stamp2_wait.as_mut().enable();
        let mut switch_wait = Box::pin(switch_entered.notified());
        switch_wait.as_mut().enable();

        let paused_handle = match scenario {
            Scenario::SingleLeaderInFinalSettingsRead => {
                let c1 = Arc::clone(&companion);
                let in1 = make_input();
                let leader = tokio::spawn(async move { about_node(&c1, in1).await });
                tokio::time::timeout(Duration::from_secs(2), switch_wait)
                    .await
                    .expect("leader paused in its final Switch::on() read");
                leader
            }
            Scenario::CoalescedSecondRecipientInFinalSettingsRead => {
                let c1 = Arc::clone(&companion);
                let in1 = make_input();
                let mut leader = tokio::spawn(async move { about_node(&c1, in1).await });
                tokio::time::timeout(Duration::from_secs(2), about_wait)
                    .await
                    .expect("about_node entered");

                let mut waiters_rx = companion
                    .about_node()
                    .in_flight_waiters_rx()
                    .expect("in-flight active");
                let c2 = Arc::clone(&companion);
                let in2 = make_input();
                let mut waiter = tokio::spawn(async move { about_node(&c2, in2).await });
                tokio::time::timeout(Duration::from_secs(2), async {
                    waiters_rx
                        .wait_for(|&n| n >= 1)
                        .await
                        .expect("waiter joined");
                })
                .await
                .expect("waiter joined");

                // Release `about_node` scan so both leader and joined waiter proceed to
                // `verify_recipient_drive_stamp`.
                {
                    let (m, cv) = &*about_gate;
                    *m.lock().unwrap_or_else(PoisonError::into_inner) = true;
                    cv.notify_all();
                }

                tokio::time::timeout(Duration::from_secs(2), stamp2_wait)
                    .await
                    .expect("second recipient entered neighbours_stamp");

                // First recipient completes cleanly with the edge-qualified saved row
                // while the second recipient is parked inside `neighbours_stamp` #2.
                let (first_res, second_handle) =
                    tokio::time::timeout(Duration::from_secs(2), async {
                        tokio::select! {
                            res = &mut leader => (res.expect("leader join"), waiter),
                            res = &mut waiter => (res.expect("waiter join"), leader),
                        }
                    })
                    .await
                    .expect("first recipient completed");
                let first_vm = first_res.expect("first recipient must succeed cleanly");
                assert_eq!(first_vm.rows.len(), 1);
                assert_eq!(first_vm.rows[0].thread_id, "t-edge-only");
                assert_eq!(first_vm.rows[0].relation, AboutRelation::LinksHere);
                assert_eq!(
                    first_vm.rows[0].saved_node_id.as_deref(),
                    Some(n_saved.as_str())
                );

                // Now ONLY the second recipient is running. Arm the barrier for its
                // OWN final `Switch::on()` read (hit #1 = `until_off` post-check after
                // `neighbours_stamp`, hit #2 = final `check_switched_on_before_deadline`).
                switch.block_on_hit.store(2, Ordering::SeqCst);
                {
                    let (m, cv) = &*stamp2_gate;
                    *m.lock().unwrap_or_else(PoisonError::into_inner) = true;
                    cv.notify_all();
                }
                tokio::time::timeout(Duration::from_secs(2), switch_wait)
                    .await
                    .expect("second recipient paused in its own final Switch::on() read");
                second_handle
            }
        };

        // Snapshot exact visibility digest, `binding_revision`, `drives_revision`,
        // atomic write generation, and replica state BEFORE edge-only deletion.
        let source = hq.sources().into_iter().next().expect("work source");
        let not_cancelled = AtomicBool::new(false);
        let state_before = source.replica.state();
        let write_gen_before = source.replica.source_write_gen();
        assert_eq!(write_gen_before & 1, 0, "idle write_gen must be even");
        let vis_before = match compute_source_visibility_hash(&source, state_before, &not_cancelled)
        {
            SourceVisibilityDigest::Exact(digest) => digest,
            _ => panic!("expected exact visibility digest before edge removal"),
        };
        let binding_rev_before = hq_drives.binding_revision();
        let drives_rev_before = companion.notices().drives_revision();

        // Remove ONLY the incoming `okf:links_to` edge in real SQLite without
        // touching the Resource node, files, shelf, project, binding, or connection!
        let mut watch_rx = source.replica.watch();
        let _ = *watch_rx.borrow_and_update();
        source
            .replica
            .mutate(vec![keeper_ports::RowOp::Delete {
                table: "kg_edges".to_owned(),
                row_id: edge_id.clone(),
                base_version: None,
            }])
            .expect("delete okf:links_to edge");

        let write_gen_after = source.replica.source_write_gen();
        assert_eq!(
            write_gen_after & 1,
            0,
            "write_gen must be even after mutate reply"
        );
        assert_ne!(
            write_gen_after, write_gen_before,
            "edge deletion must synchronously advance source_write_gen before reply"
        );
        assert!(
            !direct_freshness.is_still_fresh(),
            "synchronous in-memory source freshness token must immediately detect edge-only deletion before watch delivery"
        );
        // Wait for the owner's post-reply watch delivery before taking the
        // visibility hash so the hash check itself does not race publication.
        tokio::time::timeout(Duration::from_secs(2), async {
            watch_rx
                .wait_for(|s| s.rows != state_before.rows || s.outbox != state_before.outbox)
                .await
                .expect("watch delivered after local delete");
        })
        .await
        .expect("watch delivery after edge deletion");
        let state_after = source.replica.state();
        let vis_after = match compute_source_visibility_hash(&source, state_after, &not_cancelled) {
            SourceVisibilityDigest::Exact(digest) => digest,
            _ => panic!("expected exact visibility digest after edge removal"),
        };
        assert_eq!(
            vis_after, vis_before,
            "edge-only deletion leaves exact file/node visibility digest unchanged"
        );
        assert_eq!(hq_drives.binding_revision(), binding_rev_before);
        assert_eq!(companion.notices().drives_revision(), drives_rev_before);

        // Release final settings read barrier (device switch remains ON!).
        {
            let (m, cv) = &*switch_gate;
            *m.lock().unwrap_or_else(PoisonError::into_inner) = true;
            cv.notify_all();
        }

        let res = tokio::time::timeout(Duration::from_secs(2), paused_handle)
            .await
            .expect("paused recipient timeout")
            .expect("paused recipient join");
        assert_eq!(
            res,
            Err(Fault::Busy),
            "paused recipient must refuse stale edge-only row after final settings read ({scenario:?})"
        );

        // Subsequent fresh read after cooldown succeeds cleanly with ZERO rows!
        clock.advance(COOLDOWN_MS + 1);
        let fresh = about_node(&companion, make_input())
            .await
            .expect("fresh read after edge deletion");
        assert!(
            fresh.rows.is_empty(),
            "fresh read after edge-only deletion must be empty ({scenario:?}): {fresh:?}"
        );
    }
}

/// Shared harness for Story 3.4 publication-boundary tests that pause BOTH
/// named recipients (the scan leader and the coalesced joined waiter)
/// simultaneously inside their own final `Switch::on()` settings reads after
/// their asynchronous stamp checks have completed.
mod story_3_4_dual_recipient_harness {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Condvar, Mutex};

    use keeper_companion::about_node::about_node;
    use keeper_companion::Fault;
    use keeper_companion_api::{AboutNodeInput, AboutNodeVm};
    use keeper_ports::companion::{
        AboutDriveError, AboutDriveReply, AboutDriveTarget, BoxFuture, DriveError, DriveFacts,
        NeighbourDriveQuery, NeighbourDriveReply, SessionFile, Switch,
    };
    use tokio::sync::{watch, Notify};

    pub(super) struct ReleaseOnDrop(pub(super) Arc<(Mutex<bool>, Condvar)>);

    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            let (m, cv) = &*self.0;
            *m.lock().unwrap_or_else(PoisonError::into_inner) = true;
            cv.notify_all();
        }
    }

    pub(super) type HoldGate = (Arc<Notify>, Arc<(Mutex<bool>, Condvar)>);

    pub(super) struct DualStageSwitch {
        on: AtomicBool,
        gen: AtomicU64,
        block_on_hit: AtomicUsize,
        active_gate: Mutex<Option<HoldGate>>,
        changed: watch::Sender<u64>,
    }

    impl DualStageSwitch {
        pub(super) fn new() -> Self {
            Self {
                on: AtomicBool::new(true),
                gen: AtomicU64::new(1),
                block_on_hit: AtomicUsize::new(0),
                active_gate: Mutex::new(None),
                changed: watch::Sender::new(0),
            }
        }

        pub(super) fn arm(&self, hit: usize, gate: HoldGate) {
            *self
                .active_gate
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(gate);
            self.block_on_hit.store(hit, Ordering::SeqCst);
        }
    }

    impl Switch for DualStageSwitch {
        fn on(&self) -> bool {
            let should_block = loop {
                let cur = self.block_on_hit.load(Ordering::SeqCst);
                if cur == 0 {
                    break false;
                }
                if self
                    .block_on_hit
                    .compare_exchange_weak(cur, cur - 1, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    break cur == 1;
                }
            };
            if should_block {
                // Taken out first: held on by the wait below, the lock would
                // keep whoever arms the switch meanwhile.
                let armed = self
                    .active_gate
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                if let Some((entered, gate)) = armed {
                    entered.notify_waiters();
                    let (m, cv) = &*gate;
                    let mut released = m.lock().unwrap_or_else(PoisonError::into_inner);
                    while !*released {
                        released = cv.wait(released).unwrap_or_else(PoisonError::into_inner);
                    }
                }
            }
            self.on.load(Ordering::SeqCst)
        }

        fn changed(&self) -> BoxFuture<'static, ()> {
            let mut rx = self.changed.subscribe();
            Box::pin(async move {
                if rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            })
        }

        fn generation(&self) -> u64 {
            self.gen.load(Ordering::SeqCst)
        }
    }

    pub(super) struct DualObservedDrives {
        pub(super) inner: Arc<HqDrives>,
        pub(super) about_hold: Mutex<Option<HoldGate>>,
        pub(super) stamp_calls: AtomicUsize,
    }

    impl Drives for DualObservedDrives {
        fn drives(&self) -> Vec<DriveFacts> {
            self.inner.drives()
        }
        fn opening(&self, id: &str) -> bool {
            self.inner.opening(id)
        }
        fn keeps_path(&self, id: &str, path: &str) -> Result<bool, DriveError> {
            self.inner.keeps_path(id, path)
        }
        fn session_template(&self, title: &str, date: &str, stamp: &str) -> Vec<SessionFile> {
            self.inner.session_template(title, date, stamp)
        }
        fn resolve_neighbours(
            &self,
            query: &NeighbourDriveQuery,
            expected_stamp: &str,
            cancelled: &AtomicBool,
        ) -> NeighbourDriveReply {
            self.inner
                .resolve_neighbours(query, expected_stamp, cancelled)
        }
        fn neighbours_stamp(&self, cancelled: &AtomicBool) -> Option<String> {
            self.stamp_calls.fetch_add(1, Ordering::SeqCst);
            self.inner.neighbours_stamp(cancelled)
        }
        fn binding_revision(&self) -> u64 {
            self.inner.binding_revision()
        }
        fn about_node(
            &self,
            target: &AboutDriveTarget,
            cancelled: &AtomicBool,
        ) -> Result<AboutDriveReply, AboutDriveError> {
            let hold = self
                .about_hold
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some((entered, gate)) = hold {
                entered.notify_waiters();
                let (m, cv) = &*gate;
                let mut released = m.lock().unwrap_or_else(PoisonError::into_inner);
                while !*released && !cancelled.load(Ordering::Acquire) {
                    let (next, _) = cv
                        .wait_timeout(released, Duration::from_millis(10))
                        .unwrap_or_else(PoisonError::into_inner);
                    released = next;
                }
            }
            self.inner.about_node(target, cancelled)
        }
    }

    pub(super) struct PausedDualRecipients {
        pub(super) leader: Recipient,
        pub(super) waiter: Recipient,
        pub(super) switch_gate: Arc<(Mutex<bool>, Condvar)>,
        _release_about: ReleaseOnDrop,
        _release_rendezvous: ReleaseOnDrop,
        _release_switch: ReleaseOnDrop,
    }

    impl PausedDualRecipients {
        pub(super) fn release_gate(gate: &Arc<(Mutex<bool>, Condvar)>) {
            let (m, cv) = &**gate;
            *m.lock().unwrap_or_else(PoisonError::into_inner) = true;
            cv.notify_all();
        }

        /// Release the final switch gate and explicitly assert BOTH named
        /// recipients (the scan leader and the coalesced joined waiter) refuse
        /// with `Fault::Busy` within `timeout`.
        pub(super) async fn release_and_assert_both_busy(self, timeout: Duration, context: &str) {
            assert!(
                !self.leader.is_finished(),
                "leader must remain paused in final Switch::on() before gate release ({context})"
            );
            assert!(
                !self.waiter.is_finished(),
                "joined waiter must remain paused in final Switch::on() before gate release ({context})"
            );

            Self::release_gate(&self.switch_gate);
            let deadline = tokio::time::Instant::now() + timeout;
            let leader_res = tokio::time::timeout_at(deadline, self.leader)
                .await
                .unwrap_or_else(|_| panic!("leader timed out ({context})"))
                .expect("leader join");
            assert_eq!(
                leader_res,
                Err(Fault::Busy),
                "leader must refuse with Fault::Busy ({context})"
            );
            let waiter_res = tokio::time::timeout_at(deadline, self.waiter)
                .await
                .unwrap_or_else(|_| panic!("joined waiter timed out ({context})"))
                .expect("joined waiter join");
            assert_eq!(
                waiter_res,
                Err(Fault::Busy),
                "joined waiter must refuse with Fault::Busy ({context})"
            );
        }
    }

    type Recipient = tokio::task::JoinHandle<Result<AboutNodeVm, Fault>>;

    /// Wait for `state`, which comes while every one of `recipients` is still
    /// under way. One that was answered before it will never come there, and
    /// its answer says why: each has its own deadline, so nobody waits long.
    async fn reached<const N: usize>(
        what: &str,
        state: impl std::future::Future<Output = ()>,
        mut recipients: [(&str, &mut Recipient); N],
    ) {
        let answered = std::future::poll_fn(|cx| {
            for (who, recipient) in &mut recipients {
                if let std::task::Poll::Ready(answer) =
                    std::future::Future::poll(std::pin::Pin::new(&mut **recipient), cx)
                {
                    return std::task::Poll::Ready(format!("the {who} was answered {answer:?}"));
                }
            }
            std::task::Poll::Pending
        });
        tokio::select! {
            biased;
            () = state => {}
            answered = answered => panic!("{what} was not reached: {answered}"),
            () = tokio::time::sleep(Duration::from_secs(10)) => {
                panic!("{what} was not reached, and nobody was answered in 10 s")
            }
        }
    }

    /// Spawn a scan leader and a coalesced joined waiter, verify coalescing and
    /// explicit `(leader, joined waiter)` role identification via
    /// `set_before_final_switch_hook`, let BOTH complete their asynchronous
    /// `neighbours_stamp` checks, and park BOTH simultaneously inside their
    /// final `Switch::on()` settings read (confirmed via `switch_entered` +
    /// `switch_probe_waiters_rx`).
    pub(super) async fn pause_leader_and_waiter(
        companion: &Arc<Companion>,
        switch: &Arc<DualStageSwitch>,
        observed: &Arc<DualObservedDrives>,
        input: AboutNodeInput,
    ) -> PausedDualRecipients {
        let about_entered = Arc::new(Notify::new());
        let about_gate = Arc::new((Mutex::new(false), Condvar::new()));
        let release_about = ReleaseOnDrop(Arc::clone(&about_gate));

        let switch_entered = Arc::new(Notify::new());
        let switch_gate = Arc::new((Mutex::new(false), Condvar::new()));
        let release_switch = ReleaseOnDrop(Arc::clone(&switch_gate));

        // Rendezvous hook right before `check_switched_on_before_deadline`:
        // ensures BOTH leader (`is_waiter == false`) AND joined waiter
        // (`is_waiter == true`) have completed `verify_recipient_drive_stamp`
        // AND `until_off` before arming the final `Switch::on()` gate.
        let saw_leader = Arc::new(AtomicBool::new(false));
        let saw_waiter = Arc::new(AtomicBool::new(false));
        let rendezvous_gate = Arc::new((Mutex::new(false), Condvar::new()));
        let release_rendezvous = ReleaseOnDrop(Arc::clone(&rendezvous_gate));

        *observed
            .about_hold
            .lock()
            .unwrap_or_else(PoisonError::into_inner) =
            Some((Arc::clone(&about_entered), Arc::clone(&about_gate)));

        {
            let saw_leader = Arc::clone(&saw_leader);
            let saw_waiter = Arc::clone(&saw_waiter);
            let rendezvous_gate = Arc::clone(&rendezvous_gate);
            let sw = Arc::clone(switch);
            let switch_entered = Arc::clone(&switch_entered);
            let switch_gate = Arc::clone(&switch_gate);
            companion
                .about_node()
                .set_before_final_switch_hook(Some(Arc::new(move |is_waiter: bool| {
                    if is_waiter {
                        saw_waiter.store(true, Ordering::SeqCst);
                    } else {
                        saw_leader.store(true, Ordering::SeqCst);
                    }
                    // The other recipient may stand in this worker's own queue:
                    // whoever waits here hands that queue on.
                    tokio::task::block_in_place(|| {
                        let (m, cv) = &*rendezvous_gate;
                        let mut both_ready = m.lock().unwrap_or_else(PoisonError::into_inner);
                        // Both may come at once and see each other: one arms.
                        if !*both_ready
                            && saw_leader.load(Ordering::SeqCst)
                            && saw_waiter.load(Ordering::SeqCst)
                        {
                            sw.arm(1, (Arc::clone(&switch_entered), Arc::clone(&switch_gate)));
                            *both_ready = true;
                            cv.notify_all();
                        } else {
                            while !*both_ready {
                                both_ready =
                                    cv.wait(both_ready).unwrap_or_else(PoisonError::into_inner);
                            }
                        }
                    });
                })));
        }

        let mut about_wait = Box::pin(about_entered.notified());
        about_wait.as_mut().enable();
        let mut switch_wait = Box::pin(switch_entered.notified());
        switch_wait.as_mut().enable();

        let mut leader = tokio::spawn({
            let c = Arc::clone(companion);
            let inp = input.clone();
            async move { about_node(&c, inp).await }
        });
        reached("the leader's scan", about_wait, [("leader", &mut leader)]).await;

        let mut waiters_rx = companion
            .about_node()
            .in_flight_waiters_rx()
            .expect("in-flight active");
        let mut waiter = tokio::spawn({
            let c = Arc::clone(companion);
            let inp = input;
            async move { about_node(&c, inp).await }
        });
        reached(
            "the waiter's joining of the leader",
            async {
                waiters_rx
                    .wait_for(|&n| n >= 1)
                    .await
                    .expect("waiter coalesced onto leader");
            },
            [("leader", &mut leader), ("waiter", &mut waiter)],
        )
        .await;

        // Release scan: BOTH leader and joined waiter finish their async stamp
        // checks, meet at `before_final_switch_hook`, arm `switch_gate`, and
        // enter their final `Switch::on()` read simultaneously.
        PausedDualRecipients::release_gate(&about_gate);
        reached(
            "the first final Switch::on() read",
            switch_wait,
            [("leader", &mut leader), ("waiter", &mut waiter)],
        )
        .await;

        // Clear the hook so subsequent fresh reads proceed normally.
        companion.about_node().set_before_final_switch_hook(None);

        // Confirm the second recipient also joined the blocked final
        // `Switch::on()` probe (deterministic, zero sleeps).
        let mut probe_waiters_rx = companion
            .switch_probe_waiters_rx()
            .expect("final Switch::on() probe active");
        reached(
            "the second recipient's joining of that read",
            async {
                probe_waiters_rx
                    .wait_for(|&n| n >= 1)
                    .await
                    .expect("second recipient joined final Switch::on() probe");
            },
            [("leader", &mut leader), ("waiter", &mut waiter)],
        )
        .await;

        assert!(
            saw_leader.load(Ordering::SeqCst),
            "leader must be identified"
        );
        assert!(
            saw_waiter.load(Ordering::SeqCst),
            "joined waiter must be identified"
        );
        assert_eq!(observed.stamp_calls.load(Ordering::SeqCst), 2);
        PausedDualRecipients {
            leader,
            waiter,
            switch_gate,
            _release_about: release_about,
            _release_rendezvous: release_rendezvous,
            _release_switch: release_switch,
        }
    }

    pub(super) fn seed_edge_only_replica(
        path: &Path,
        root1: &str,
        e_target: &str,
        n_target: &str,
        e_saved: &str,
        n_saved: &str,
        edge_id: &str,
    ) {
        let conn = rusqlite::Connection::open(path).expect("replica");
        for scopes in [
            r#"{"files_domain":"work"}"#,
            r#"{"files_drive":"work/files"}"#,
        ] {
            conn.execute(
                "INSERT OR REPLACE INTO _syncular_units(id, scopes, status, cursor) \
                 VALUES (?1, ?1, 'active', NULL)",
                [scopes],
            )
            .expect("a drive unit");
        }
        let drives_json = json!([{"name": "files", "root_id": root1}]).to_string();
        conn.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, \
             author_actor, author_client, _syncular_version) VALUES ('work', 'work', '1', \
             'e1', 'd1', ?1, 'ana', 'dev1', 1)",
            [&drives_json],
        )
        .unwrap();
        seed_file_entry(&conn, "work", "files", root1, root1, "files", "dir", "live");
        seed_file_entry(
            &conn, "work", "files", e_target, root1, "spec.md", "file", "live",
        );
        seed_kg_node(
            &conn,
            "work",
            n_target,
            "Resource",
            "Spec Note",
            &json!({
                "$locator": {"kind": "internal", "locator": format!("files:work/{e_target}")}
            })
            .to_string(),
            "active",
            None,
        );
        seed_kg_file_ref(&conn, "work", e_target, n_target, "Resource");
        seed_saved_chat_node(
            &conn,
            "work",
            "files",
            root1,
            e_saved,
            "edge-only-chat.md",
            n_saved,
            "Edge Only Saved Chat",
            "env-saved",
            "org/repo",
            "t-edge-only",
            Some(1),
            &[],
        );
        seed_kg_edge(
            &conn,
            "work",
            edge_id,
            n_saved,
            n_target,
            "okf:links_to",
            "active",
        );
        // Mirror seeded rows into Syncular's base tables so server-pulled and
        // realtime `Op::Delete` commits satisfy the version guard cleanly.
        for table in [
            "files_head",
            "files_entries",
            "kg_nodes",
            "kg_file_refs",
            "kg_edges",
        ] {
            conn.execute_batch(&format!(
                "INSERT OR REPLACE INTO \"_syncular_base_{table}\" SELECT * FROM \"{table}\""
            ))
            .expect("mirror base table");
        }
    }
}

/// Story 3.4: Real `SyncularReplica` + two HTTP pull responses. Pull response 1
/// commits an edge-only deletion of the sole qualifying incoming `okf:links_to`
/// edge; pull response 2 (immediately issued by `sync_until_idle` before watch
/// publication) is held blocked on the network. Both named recipients (leader
/// and coalesced joined waiter) paused in their final settings reads MUST refuse
/// with `Fault::Busy` BEFORE response 2 is unblocked, with unchanged visibility
/// hash, `binding_revision`, and `drives_revision`, and a brand-new fresh read
/// MUST succeed empty while response 2 is still blocked.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn story_3_4_pulled_edge_deletion_mid_sync_refuses_both_named_recipients() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Condvar, Mutex};

    use keeper_companion::about_node::{about_node, COOLDOWN_MS};
    use keeper_companion_api::AboutNodeInput;
    use keeper_ports::companion::{AboutDriveTarget, Switch};
    use keeper_replica::test_wire;
    use keeper_testkit::companion::FakeClock;
    use story_3_4_dual_recipient_harness::{
        pause_leader_and_waiter, seed_edge_only_replica, DualObservedDrives, DualStageSwitch,
        ReleaseOnDrop,
    };
    use tokio::sync::Notify;

    let root1 = about_ulid(710);
    let e_target = about_ulid(711);
    let n_target = about_ulid(712);
    let e_saved = about_ulid(713);
    let n_saved = about_ulid(714);
    let edge_id = about_ulid(715);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind pull server");
    let port = listener.local_addr().expect("addr").port();
    let server = format!("http://127.0.0.1:{port}");

    let delete_armed = Arc::new(AtomicBool::new(false));
    let armed_step = Arc::new(AtomicUsize::new(0));
    let rounds = Arc::new(AtomicUsize::new(0));
    let pull2_entered = Arc::new(Notify::new());
    let pull2_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let _release_pull2 = ReleaseOnDrop(Arc::clone(&pull2_gate));
    let stop_server = Arc::new(AtomicBool::new(false));

    let srv_handle = {
        let delete_armed = Arc::clone(&delete_armed);
        let armed_step = Arc::clone(&armed_step);
        let rounds = Arc::clone(&rounds);
        let pull2_entered = Arc::clone(&pull2_entered);
        let pull2_gate = Arc::clone(&pull2_gate);
        let stop_server = Arc::clone(&stop_server);
        let edge_id = edge_id.clone();
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        std::thread::spawn(move || {
            while !stop_server.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let delete_armed = Arc::clone(&delete_armed);
                        let armed_step = Arc::clone(&armed_step);
                        let rounds = Arc::clone(&rounds);
                        let pull2_entered = Arc::clone(&pull2_entered);
                        let pull2_gate = Arc::clone(&pull2_gate);
                        let edge_id = edge_id.clone();
                        std::thread::spawn(move || {
                            let mut request = Vec::new();
                            let mut buf = [0u8; 8192];
                            let head_end = loop {
                                if let Some(at) = request.windows(4).position(|w| w == b"\r\n\r\n")
                                {
                                    break Some(at + 4);
                                }
                                match stream.read(&mut buf) {
                                    Ok(0) | Err(_) => break None,
                                    Ok(n) => request.extend_from_slice(&buf[..n]),
                                }
                            };
                            let Some(head_end) = head_end else { return };
                            let head = String::from_utf8_lossy(&request[..head_end]).to_string();
                            let length: usize = head
                                .lines()
                                .find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    name.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse().ok())?
                                })
                                .unwrap_or(0);
                            while request.len() < head_end + length {
                                match stream.read(&mut buf) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => request.extend_from_slice(&buf[..n]),
                                }
                            }
                            let mut words = head.split_whitespace();
                            let method = words.next().unwrap_or_default();
                            let path = words.next().unwrap_or_default();
                            if method == "POST" && path.ends_with("/sync") {
                                rounds.fetch_add(1, Ordering::SeqCst);
                                let body_bytes = &request[head_end..head_end + length];
                                let progress_ids =
                                    test_wire::decode_sync_request_progress_ids(body_bytes)
                                        .unwrap_or_default();
                                let response_bytes = if !progress_ids.is_empty() {
                                    test_wire::encode_bootstrap_live_response(
                                        "epoch-1",
                                        &progress_ids,
                                        1,
                                    )
                                    .expect("bootstrap response")
                                } else if delete_armed.load(Ordering::Acquire) {
                                    let step = armed_step.fetch_add(1, Ordering::SeqCst);
                                    if step == 0 {
                                        // Pull response 1: delete ONLY the sole okf:links_to edge.
                                        test_wire::encode_delete_row_response(
                                            "epoch-1",
                                            2,
                                            "kg_edges",
                                            &edge_id,
                                            2,
                                            vec![("kg_graph".to_owned(), "work".to_owned())],
                                        )
                                        .expect("delete response")
                                    } else {
                                        // Pull response 2: hold blocked on the network!
                                        pull2_entered.notify_waiters();
                                        let (m, cv) = &*pull2_gate;
                                        let mut released =
                                            m.lock().unwrap_or_else(PoisonError::into_inner);
                                        while !*released {
                                            released = cv
                                                .wait(released)
                                                .unwrap_or_else(PoisonError::into_inner);
                                        }
                                        test_wire::encode_empty_live_response("epoch-1", 2)
                                            .expect("empty response 2")
                                    }
                                } else {
                                    test_wire::encode_empty_live_response("epoch-1", 1)
                                        .expect("idle empty response")
                                };
                                let _ = write!(
                                    stream,
                                    "HTTP/1.1 200 OK\r\ncontent-type: application/vnd.syncular.sync.v2\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                                    response_bytes.len()
                                );
                                let _ = stream.write_all(&response_bytes);
                            } else {
                                // Keep realtime WS unupgraded so sync rides HTTP pulls.
                                let _ = write!(
                                    stream,
                                    "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                                );
                            }
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        })
    };

    let dir = tempfile::tempdir().unwrap();
    let hq = crate::test_support::holding_opened(
        (&server, "keeper-test"),
        dir.path(),
        "work",
        |path| {
            seed_edge_only_replica(
                path, &root1, &e_target, &n_target, &e_saved, &n_saved, &edge_id,
            );
        },
        crate::test_support::Discovers::of("work"),
        Arc::new(keeper_replica::SyncularOpener),
        Arc::new(keeper_hq_client::signin::NoAccount),
    )
    .await;

    let deadline = Instant::now() + Duration::from_secs(10);
    while hq.domain_link("work").is_none()
        || !hq
            .status()
            .borrow()
            .databases
            .iter()
            .any(|db| db.name == "work")
    {
        assert!(Instant::now() < deadline, "work was not linked");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let source = hq.sources().into_iter().next().expect("work source");
    source
        .replica
        .subscribe(keeper_ports::Unit::of("kg_graph", "work"))
        .expect("subscribe kg_graph:work");
    source.replica.sync_now();

    let deadline = Instant::now() + Duration::from_secs(10);
    while !source
        .replica
        .granted("kg_edges", "kg_graph")
        .unwrap_or_default()
        .iter()
        .any(|g| g == "work")
    {
        assert!(Instant::now() < deadline, "kg_graph:work did not bootstrap");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    rounds_settled(&source.replica, &rounds).await;

    let hq_drives = Arc::new(HqDrives::default());
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    hq_drives.set_shell(shell);

    let direct_reply = hq_drives
        .about_node(
            &AboutDriveTarget {
                server: server.clone(),
                domain: "work".to_owned(),
                node_id: n_target.clone(),
            },
            &AtomicBool::new(false),
        )
        .expect("direct about_node ok");
    assert_eq!(direct_reply.candidates.len(), 1);
    let direct_freshness = direct_reply
        .source_freshness
        .expect("source_freshness attached");
    assert!(direct_freshness.is_still_fresh());

    let switch = Arc::new(DualStageSwitch::new());
    let observed = Arc::new(DualObservedDrives {
        inner: Arc::clone(&hq_drives),
        about_hold: Mutex::new(None),
        stamp_calls: AtomicUsize::new(0),
    });
    let clock = Arc::new(FakeClock::at(100_000));
    let companion = Companion::new(Lent {
        server: Some(Arc::new(FakeCompanionServer::new(Script::connected()))),
        switch: Arc::clone(&switch) as Arc<dyn Switch>,
        redactor: Arc::new(KeeperRedactor),
        clock: Arc::clone(&clock) as Arc<dyn keeper_ports::companion::Clock>,
        history: Arc::new(keeper_testkit::companion::MemoryHistory::default()),
        drives: Arc::clone(&observed) as Arc<dyn Drives>,
    });

    let input = AboutNodeInput {
        server: server.clone(),
        domain: "work".to_owned(),
        node_id: n_target.clone(),
    };
    let paused = pause_leader_and_waiter(&companion, &switch, &observed, input.clone()).await;

    let not_cancelled = AtomicBool::new(false);
    let state_before = source.replica.state();
    let write_gen_before = source.replica.source_write_gen();
    assert_eq!(write_gen_before & 1, 0);
    let vis_before = match compute_source_visibility_hash(&source, state_before, &not_cancelled) {
        SourceVisibilityDigest::Exact(digest) => digest,
        _ => panic!("expected exact visibility digest before pull"),
    };
    let binding_rev_before = hq_drives.binding_revision();
    let drives_rev_before = companion.notices().drives_revision();

    // Arm the two-response pull and wait until pull response 1 has committed
    // and pull response 2 is actively blocked on the network!
    let mut pull2_wait = Box::pin(pull2_entered.notified());
    pull2_wait.as_mut().enable();
    delete_armed.store(true, Ordering::Release);
    source.replica.sync_now();
    tokio::time::timeout(Duration::from_secs(5), pull2_wait)
        .await
        .expect("pull response 2 entered blocked state after response 1 committed");

    // Independent SQLite read confirms the sole qualifying edge is GONE while
    // pull response 2 is still blocked on the wire.
    let remaining_edges = source
        .replica
        .query("SELECT id FROM kg_edges WHERE id = ?1", &[json!(&edge_id)])
        .expect("independent edge query");
    assert!(
        remaining_edges.is_empty(),
        "sole incoming okf:links_to edge must already be deleted in SQLite while response 2 is blocked"
    );

    // Outer watch state (`rows`/`outbox`) has NOT moved yet because the owner is
    // still inside `sync_until_idle`, yet `source_write_gen()` ALREADY advanced!
    let state_mid = source.replica.state();
    assert_eq!(state_mid.rows, state_before.rows);
    assert_eq!(state_mid.outbox, state_before.outbox);
    let write_gen_mid = source.replica.source_write_gen();
    assert_eq!(
        write_gen_mid & 1,
        0,
        "source_write_gen must be even while pull response 2 waits on network"
    );
    assert_ne!(
        write_gen_mid, write_gen_before,
        "source_write_gen must have advanced after pull response 1 committed"
    );
    assert!(
        !direct_freshness.is_still_fresh(),
        "freshness token must immediately fail before pull response 2 completes"
    );

    // Release BOTH named recipients (leader and coalesced joined waiter) BEFORE
    // unblocking pull response 2.
    paused
        .release_and_assert_both_busy(
            Duration::from_secs(2),
            "pulled edge deletion with response 2 blocked",
        )
        .await;

    let vis_after = match compute_source_visibility_hash(&source, state_mid, &not_cancelled) {
        SourceVisibilityDigest::Exact(digest) => digest,
        _ => panic!("expected exact visibility digest mid-sync"),
    };
    assert_eq!(vis_after, vis_before);
    assert_eq!(hq_drives.binding_revision(), binding_rev_before);
    assert_eq!(companion.notices().drives_revision(), drives_rev_before);

    // Brand-new fresh read MUST succeed empty while pull response 2 is STILL blocked!
    clock.advance(COOLDOWN_MS + 1);
    let fresh = tokio::time::timeout(Duration::from_secs(2), about_node(&companion, input))
        .await
        .expect("fresh read timed out while pull response 2 blocked")
        .expect("fresh read must succeed while pull response 2 is blocked");
    assert!(
        fresh.rows.is_empty(),
        "fresh read while pull response 2 is blocked must return empty: {fresh:?}"
    );

    // Release pull response 2 and shut down cleanly.
    {
        let (m, cv) = &*pull2_gate;
        *m.lock().unwrap_or_else(PoisonError::into_inner) = true;
        cv.notify_all();
    }
    stop_server.store(true, Ordering::Release);
    hq.shutdown().await;
    let _ = srv_handle.join();
}

/// Story 3.4: Real `SyncularReplica` + realtime WebSocket binary delta apply
/// followed immediately by a stalled sync round (before outer watch publication).
/// Both named recipients (leader and coalesced joined waiter) paused in their
/// final settings reads MUST refuse with `Fault::Busy` BEFORE the stalled round
/// finishes, with unchanged visibility hash, `binding_revision`, and
/// `drives_revision`, and a fresh read MUST succeed empty while the round is
/// still stalled.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn story_3_4_realtime_binary_edge_deletion_before_stalled_round_refuses_both_named_recipients(
) {
    use std::io::{ErrorKind, Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Condvar, Mutex};

    use keeper_companion::about_node::{about_node, COOLDOWN_MS};
    use keeper_companion_api::AboutNodeInput;
    use keeper_ports::companion::{AboutDriveTarget, Switch};
    use keeper_ports::LinkState;
    use keeper_replica::test_wire;
    use keeper_testkit::companion::FakeClock;
    use story_3_4_dual_recipient_harness::{
        pause_leader_and_waiter, seed_edge_only_replica, DualObservedDrives, DualStageSwitch,
        ReleaseOnDrop,
    };
    use tokio::sync::Notify;
    use tungstenite::Message;

    let root1 = about_ulid(720);
    let e_target = about_ulid(721);
    let n_target = about_ulid(722);
    let e_saved = about_ulid(723);
    let n_saved = about_ulid(724);
    let edge_id = about_ulid(725);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind realtime server");
    let port = listener.local_addr().expect("addr").port();
    let server = format!("http://127.0.0.1:{port}");

    let trigger_delta = Arc::new(AtomicBool::new(false));
    let rounds = Arc::new(AtomicUsize::new(0));
    let stalled_round_entered = Arc::new(Notify::new());
    let stalled_round_gate = Arc::new((Mutex::new(false), Condvar::new()));
    let _release_stalled = ReleaseOnDrop(Arc::clone(&stalled_round_gate));
    let stop_server = Arc::new(AtomicBool::new(false));

    let srv_handle = {
        let trigger_delta = Arc::clone(&trigger_delta);
        let rounds = Arc::clone(&rounds);
        let stalled_round_entered = Arc::clone(&stalled_round_entered);
        let stalled_round_gate = Arc::clone(&stalled_round_gate);
        let stop_server = Arc::clone(&stop_server);
        let edge_id = edge_id.clone();
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        std::thread::spawn(move || {
            while !stop_server.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let trigger_delta = Arc::clone(&trigger_delta);
                        let rounds = Arc::clone(&rounds);
                        let stalled_round_entered = Arc::clone(&stalled_round_entered);
                        let stalled_round_gate = Arc::clone(&stalled_round_gate);
                        let stop_server = Arc::clone(&stop_server);
                        let edge_id = edge_id.clone();
                        std::thread::spawn(move || {
                            // Peek the request line to distinguish HTTP `/sync`
                            // from WebSocket `/realtime` upgrades.
                            let mut peek = [0u8; 256];
                            let Ok(n) = stream.peek(&mut peek) else {
                                return;
                            };
                            let first_line = String::from_utf8_lossy(&peek[..n]);
                            if first_line.starts_with("GET ") && first_line.contains("/realtime") {
                                let Ok(mut socket) = tungstenite::accept(stream) else {
                                    return;
                                };
                                let _ = socket
                                    .get_mut()
                                    .set_read_timeout(Some(Duration::from_millis(10)));
                                let mut delta_sent = false;
                                while !stop_server.load(Ordering::Acquire) {
                                    if !delta_sent && trigger_delta.load(Ordering::Acquire) {
                                        delta_sent = true;
                                        // One single realtime binary delta frame that
                                        // applies & commits the `kg_edges` delete in
                                        // SQLite and ends with an in-band error so
                                        // `Owner::drive()` raises `sync_needed` and
                                        // enters `self.round()` on the exact same
                                        // tick BEFORE outer `self.publish()` runs!
                                        let delta_body =
                                            test_wire::encode_delete_row_delta_requiring_sync(
                                                "epoch-1",
                                                2,
                                                "kg_edges",
                                                &edge_id,
                                                2,
                                                vec![("kg_graph".to_owned(), "work".to_owned())],
                                            )
                                            .expect("binary delta");
                                        let mut framed = Vec::with_capacity(delta_body.len() + 1);
                                        framed.push(test_wire::REALTIME_TAG_DELTA);
                                        framed.extend_from_slice(&delta_body);
                                        if socket.send(Message::Binary(framed.into())).is_err() {
                                            break;
                                        }
                                    }
                                    match socket.read() {
                                        Ok(Message::Binary(bytes)) => {
                                            if bytes.first() == Some(&test_wire::REALTIME_TAG_ROUND)
                                            {
                                                rounds.fetch_add(1, Ordering::SeqCst);
                                                let req = &bytes[1..];
                                                let progress_ids =
                                                    test_wire::decode_sync_request_progress_ids(
                                                        req,
                                                    )
                                                    .unwrap_or_default();
                                                let resp_body = if delta_sent {
                                                    // Stall this round right after binary apply!
                                                    stalled_round_entered.notify_waiters();
                                                    let (m, cv) = &*stalled_round_gate;
                                                    let mut released = m
                                                        .lock()
                                                        .unwrap_or_else(PoisonError::into_inner);
                                                    while !*released {
                                                        released =
                                                            cv.wait(released).unwrap_or_else(
                                                                PoisonError::into_inner,
                                                            );
                                                    }
                                                    test_wire::encode_empty_live_response(
                                                        "epoch-1", 2,
                                                    )
                                                    .expect("stalled empty response")
                                                } else if !progress_ids.is_empty() {
                                                    test_wire::encode_bootstrap_live_response(
                                                        "epoch-1",
                                                        &progress_ids,
                                                        1,
                                                    )
                                                    .expect("ws bootstrap response")
                                                } else {
                                                    test_wire::encode_empty_live_response(
                                                        "epoch-1", 1,
                                                    )
                                                    .expect("ws idle response")
                                                };
                                                let mut out =
                                                    Vec::with_capacity(resp_body.len() + 1);
                                                out.push(test_wire::REALTIME_TAG_ROUND);
                                                out.extend_from_slice(&resp_body);
                                                if socket.send(Message::Binary(out.into())).is_err()
                                                {
                                                    break;
                                                }
                                            }
                                        }
                                        Ok(Message::Close(_)) => break,
                                        Ok(_) => {}
                                        Err(tungstenite::Error::Io(ref err))
                                            if matches!(
                                                err.kind(),
                                                ErrorKind::WouldBlock | ErrorKind::TimedOut
                                            ) => {}
                                        Err(_) => break,
                                    }
                                }
                            } else {
                                // HTTP `POST /work/sync` before WS connects.
                                rounds.fetch_add(1, Ordering::SeqCst);
                                let mut request = Vec::new();
                                let mut buf = [0u8; 8192];
                                let head_end = loop {
                                    if let Some(at) =
                                        request.windows(4).position(|w| w == b"\r\n\r\n")
                                    {
                                        break Some(at + 4);
                                    }
                                    match stream.read(&mut buf) {
                                        Ok(0) | Err(_) => break None,
                                        Ok(n) => request.extend_from_slice(&buf[..n]),
                                    }
                                };
                                let Some(head_end) = head_end else { return };
                                let head =
                                    String::from_utf8_lossy(&request[..head_end]).to_string();
                                let length: usize = head
                                    .lines()
                                    .find_map(|line| {
                                        let (name, value) = line.split_once(':')?;
                                        name.eq_ignore_ascii_case("content-length")
                                            .then(|| value.trim().parse().ok())?
                                    })
                                    .unwrap_or(0);
                                while request.len() < head_end + length {
                                    match stream.read(&mut buf) {
                                        Ok(0) | Err(_) => break,
                                        Ok(n) => request.extend_from_slice(&buf[..n]),
                                    }
                                }
                                let body_bytes = &request[head_end..head_end + length];
                                let progress_ids =
                                    test_wire::decode_sync_request_progress_ids(body_bytes)
                                        .unwrap_or_default();
                                let resp = if !progress_ids.is_empty() {
                                    test_wire::encode_bootstrap_live_response(
                                        "epoch-1",
                                        &progress_ids,
                                        1,
                                    )
                                    .expect("http bootstrap")
                                } else {
                                    test_wire::encode_empty_live_response("epoch-1", 1)
                                        .expect("http idle")
                                };
                                let _ = write!(
                                    stream,
                                    "HTTP/1.1 200 OK\r\ncontent-type: application/vnd.syncular.sync.v2\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                                    resp.len()
                                );
                                let _ = stream.write_all(&resp);
                            }
                        });
                    }
                    Err(err) if err.kind() == ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        })
    };

    let dir = tempfile::tempdir().unwrap();
    let hq = crate::test_support::holding_opened(
        (&server, "keeper-test"),
        dir.path(),
        "work",
        |path| {
            seed_edge_only_replica(
                path, &root1, &e_target, &n_target, &e_saved, &n_saved, &edge_id,
            );
        },
        crate::test_support::Discovers::of("work"),
        Arc::new(keeper_replica::SyncularOpener),
        Arc::new(keeper_hq_client::signin::NoAccount),
    )
    .await;

    let deadline = Instant::now() + Duration::from_secs(10);
    while hq.domain_link("work").is_none()
        || !hq
            .status()
            .borrow()
            .databases
            .iter()
            .any(|db| db.name == "work")
    {
        assert!(Instant::now() < deadline, "work was not linked");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let source = hq.sources().into_iter().next().expect("work source");
    source
        .replica
        .subscribe(keeper_ports::Unit::of("kg_graph", "work"))
        .expect("subscribe kg_graph:work");
    source.replica.sync_now();

    let deadline = Instant::now() + Duration::from_secs(10);
    while source.replica.state().link != LinkState::Connected
        || !source
            .replica
            .granted("kg_edges", "kg_graph")
            .unwrap_or_default()
            .iter()
            .any(|g| g == "work")
    {
        assert!(
            Instant::now() < deadline,
            "replica did not connect and bootstrap realtime WS: state={:?}",
            source.replica.state()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    rounds_settled(&source.replica, &rounds).await;

    let hq_drives = Arc::new(HqDrives::default());
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    hq_drives.set_shell(shell);

    let direct_reply = hq_drives
        .about_node(
            &AboutDriveTarget {
                server: server.clone(),
                domain: "work".to_owned(),
                node_id: n_target.clone(),
            },
            &AtomicBool::new(false),
        )
        .expect("direct about_node ok");
    assert_eq!(direct_reply.candidates.len(), 1);
    let direct_freshness = direct_reply
        .source_freshness
        .expect("source_freshness attached");
    assert!(direct_freshness.is_still_fresh());

    let switch = Arc::new(DualStageSwitch::new());
    let observed = Arc::new(DualObservedDrives {
        inner: Arc::clone(&hq_drives),
        about_hold: Mutex::new(None),
        stamp_calls: AtomicUsize::new(0),
    });
    let clock = Arc::new(FakeClock::at(100_000));
    let companion = Companion::new(Lent {
        server: Some(Arc::new(FakeCompanionServer::new(Script::connected()))),
        switch: Arc::clone(&switch) as Arc<dyn Switch>,
        redactor: Arc::new(KeeperRedactor),
        clock: Arc::clone(&clock) as Arc<dyn keeper_ports::companion::Clock>,
        history: Arc::new(keeper_testkit::companion::MemoryHistory::default()),
        drives: Arc::clone(&observed) as Arc<dyn Drives>,
    });

    let input = AboutNodeInput {
        server: server.clone(),
        domain: "work".to_owned(),
        node_id: n_target.clone(),
    };
    let paused = pause_leader_and_waiter(&companion, &switch, &observed, input.clone()).await;

    let not_cancelled = AtomicBool::new(false);
    let state_before = source.replica.state();
    let write_gen_before = source.replica.source_write_gen();
    assert_eq!(write_gen_before & 1, 0);
    let vis_before = match compute_source_visibility_hash(&source, state_before, &not_cancelled) {
        SourceVisibilityDigest::Exact(digest) => digest,
        _ => panic!("expected exact visibility digest before binary delta"),
    };
    let binding_rev_before = hq_drives.binding_revision();
    let drives_rev_before = companion.notices().drives_revision();

    // Deliver realtime binary deletion immediately followed by a stalled round
    // BEFORE outer `publish()` can run.
    let mut stalled_wait = Box::pin(stalled_round_entered.notified());
    stalled_wait.as_mut().enable();
    trigger_delta.store(true, Ordering::Release);
    tokio::time::timeout(Duration::from_secs(5), stalled_wait)
        .await
        .expect("stalled round entered after realtime binary apply");

    // Independent SQLite read confirms the sole edge is GONE while the stalled
    // round holds off outer watch publication.
    let remaining_edges = source
        .replica
        .query("SELECT id FROM kg_edges WHERE id = ?1", &[json!(&edge_id)])
        .expect("independent edge query");
    assert!(
        remaining_edges.is_empty(),
        "sole incoming okf:links_to edge must already be deleted after realtime binary apply"
    );

    let state_mid = source.replica.state();
    assert_eq!(
        state_mid.rows, state_before.rows,
        "outer watch state must still show pre-delta rows while stalled round is blocked"
    );
    assert_eq!(state_mid.outbox, state_before.outbox);
    let write_gen_mid = source.replica.source_write_gen();
    assert_eq!(write_gen_mid & 1, 0);
    assert_ne!(
        write_gen_mid, write_gen_before,
        "source_write_gen must advance immediately after realtime binary apply"
    );
    assert!(!direct_freshness.is_still_fresh());

    paused
        .release_and_assert_both_busy(
            Duration::from_secs(2),
            "realtime binary edge deletion before stalled round",
        )
        .await;

    let vis_after = match compute_source_visibility_hash(&source, state_mid, &not_cancelled) {
        SourceVisibilityDigest::Exact(digest) => digest,
        _ => panic!("expected exact visibility digest during stalled round"),
    };
    assert_eq!(vis_after, vis_before);
    assert_eq!(hq_drives.binding_revision(), binding_rev_before);
    assert_eq!(companion.notices().drives_revision(), drives_rev_before);

    // Fresh read MUST succeed empty while the stalled round is STILL blocked!
    clock.advance(COOLDOWN_MS + 1);
    let fresh = tokio::time::timeout(Duration::from_secs(2), about_node(&companion, input))
        .await
        .expect("fresh read timed out while stalled round blocked")
        .expect("fresh read must succeed while stalled round is blocked");
    assert!(
        fresh.rows.is_empty(),
        "fresh read while stalled round is blocked must return empty: {fresh:?}"
    );

    {
        let (m, cv) = &*stalled_round_gate;
        *m.lock().unwrap_or_else(PoisonError::into_inner) = true;
        cv.notify_all();
    }
    stop_server.store(true, Ordering::Release);
    hq.shutdown().await;
    let _ = srv_handle.join();
}

/// Long enough for a busy machine: the test holds the lock until it lets go of
/// it itself, so whoever waits for the lock is late however long this is.
const WITHOUT_THE_LOCK: Duration = Duration::from_secs(2);

/// Story 3.4: Contended `Hq` inner lock (simulating slow background discovery
/// scanning directories on disk) MUST NOT block `HqAboutSourceFreshness`: both
/// paused recipients (leader and coalesced joined waiter) MUST refuse promptly
/// with `Fault::Busy` while the lock remains held, AND the runtime MUST still
/// service unrelated calls simultaneously.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn story_3_4_contended_hq_inner_lock_refuses_promptly_without_blocking_runtime() {
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Condvar, Mutex};

    use keeper_companion::about_node::{about_node, COOLDOWN_MS};
    use keeper_companion_api::AboutNodeInput;
    use keeper_ports::companion::Switch;
    use keeper_testkit::companion::FakeClock;
    use story_3_4_dual_recipient_harness::{
        pause_leader_and_waiter, seed_edge_only_replica, DualObservedDrives, DualStageSwitch,
        ReleaseOnDrop,
    };
    use tokio::sync::Notify;

    let server = crate::test_support::TEST_SERVER;
    let root1 = about_ulid(730);
    let e_target = about_ulid(731);
    let n_target = about_ulid(732);
    let e_saved = about_ulid(733);
    let n_saved = about_ulid(734);
    let edge_id = about_ulid(735);

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_quiet_linked(dir.path(), "work", |path| {
        seed_edge_only_replica(
            path, &root1, &e_target, &n_target, &e_saved, &n_saved, &edge_id,
        );
    })
    .await;

    let hq_drives = Arc::new(HqDrives::default());
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    hq_drives.set_shell(shell);

    let switch = Arc::new(DualStageSwitch::new());
    let observed = Arc::new(DualObservedDrives {
        inner: Arc::clone(&hq_drives),
        about_hold: Mutex::new(None),
        stamp_calls: AtomicUsize::new(0),
    });
    let clock = Arc::new(FakeClock::at(100_000));
    let companion = Companion::new(Lent {
        server: Some(Arc::new(FakeCompanionServer::new(Script::connected()))),
        switch: Arc::clone(&switch) as Arc<dyn Switch>,
        redactor: Arc::new(KeeperRedactor),
        clock: Arc::clone(&clock) as Arc<dyn keeper_ports::companion::Clock>,
        history: Arc::new(keeper_testkit::companion::MemoryHistory::default()),
        drives: Arc::clone(&observed) as Arc<dyn Drives>,
    });

    let (_runtime, dispatcher) = keeper_runtime::Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![
            keeper_runtime::app_module(),
            Arc::new(CompanionModule::new(Arc::clone(&companion))),
        ],
    )
    .expect("runtime builds");

    let input = AboutNodeInput {
        server: server.to_owned(),
        domain: "work".to_owned(),
        node_id: n_target.clone(),
    };
    let paused = pause_leader_and_waiter(&companion, &switch, &observed, input.clone()).await;

    // Hold `Hq`'s inner mutex on a dedicated blocking thread to simulate slow
    // background discovery scanning directories on disk.
    let lock_acquired = Arc::new(Notify::new());
    let lock_release = Arc::new((Mutex::new(false), Condvar::new()));
    let _release_hq = ReleaseOnDrop(Arc::clone(&lock_release));
    let still_held = Arc::new(AtomicBool::new(false));

    let mut acquired_wait = Box::pin(lock_acquired.notified());
    acquired_wait.as_mut().enable();
    let locker = std::thread::spawn({
        let hq = Arc::clone(&hq);
        let lock_acquired = Arc::clone(&lock_acquired);
        let lock_release = Arc::clone(&lock_release);
        let still_held = Arc::clone(&still_held);
        move || {
            let _guard = hq.hold_inner_lock_for_test();
            still_held.store(true, Ordering::SeqCst);
            lock_acquired.notify_waiters();
            let (m, cv) = &*lock_release;
            let mut released = m.lock().unwrap_or_else(PoisonError::into_inner);
            while !*released {
                released = cv.wait(released).unwrap_or_else(PoisonError::into_inner);
            }
            still_held.store(false, Ordering::SeqCst);
        }
    });
    tokio::time::timeout(Duration::from_secs(2), acquired_wait)
        .await
        .expect("Hq inner lock acquired");

    // Release both recipients AND issue an unrelated runtime call while `Hq`'s
    // inner lock remains held: everything MUST complete without it.
    let started = Instant::now();
    let unrelated = tokio::spawn({
        let dispatcher = dispatcher.clone();
        async move {
            dispatcher
                .call(keeper_companion_api::STATUS, json!({}))
                .await
        }
    });
    paused
        .release_and_assert_both_busy(
            WITHOUT_THE_LOCK,
            "contended Hq inner lock during simulated slow discovery",
        )
        .await;
    let status = tokio::time::timeout(WITHOUT_THE_LOCK, unrelated)
        .await
        .expect("unrelated runtime call must not block behind Hq inner lock")
        .expect("unrelated call join")
        .expect("companion.status must succeed while Hq inner lock is held");
    assert!(status.is_object(), "{status}");
    assert!(
        started.elapsed() < WITHOUT_THE_LOCK,
        "refusal + unrelated call took {:?}",
        started.elapsed()
    );
    assert!(
        still_held.load(Ordering::SeqCst),
        "Hq inner lock must STILL be held when both recipients refused"
    );

    // Release Hq inner lock and confirm subsequent fresh read succeeds cleanly.
    {
        let (m, cv) = &*lock_release;
        *m.lock().unwrap_or_else(PoisonError::into_inner) = true;
        cv.notify_all();
    }
    locker.join().expect("locker thread joined");

    clock.advance(COOLDOWN_MS + 1);
    let fresh = about_node(&companion, input)
        .await
        .expect("fresh read succeeds after Hq inner lock releases");
    assert_eq!(fresh.rows.len(), 1);
    assert_eq!(fresh.rows[0].thread_id, "t-edge-only");
}

/// Story 3.4: Contended `mount_obs` snapshot mutex MUST NOT block
/// `HqAboutSourceFreshness`: both paused recipients (leader and coalesced
/// joined waiter) MUST refuse promptly with `Fault::Busy` while the lock
/// remains held, AND the runtime MUST still service unrelated calls.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn story_3_4_contended_mount_snapshot_lock_refuses_promptly_without_blocking_runtime() {
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Condvar, Mutex};

    use keeper_companion::about_node::{about_node, COOLDOWN_MS};
    use keeper_companion_api::AboutNodeInput;
    use keeper_ports::companion::Switch;
    use keeper_testkit::companion::FakeClock;
    use story_3_4_dual_recipient_harness::{
        pause_leader_and_waiter, seed_edge_only_replica, DualObservedDrives, DualStageSwitch,
        ReleaseOnDrop,
    };
    use tokio::sync::Notify;

    let server = crate::test_support::TEST_SERVER;
    let root1 = about_ulid(740);
    let e_target = about_ulid(741);
    let n_target = about_ulid(742);
    let e_saved = about_ulid(743);
    let n_saved = about_ulid(744);
    let edge_id = about_ulid(745);

    let dir = tempfile::tempdir().unwrap();
    let hq = holding_quiet_linked(dir.path(), "work", |path| {
        seed_edge_only_replica(
            path, &root1, &e_target, &n_target, &e_saved, &n_saved, &edge_id,
        );
    })
    .await;

    let hq_drives = Arc::new(HqDrives::default());
    let shell: Arc<dyn Shell> = Arc::new(DaemonPorts::new(
        Some(DaemonHq::started(Arc::clone(&hq), dir.path())),
        ShellLink::new(),
    ));
    hq_drives.set_shell(shell);

    let switch = Arc::new(DualStageSwitch::new());
    let observed = Arc::new(DualObservedDrives {
        inner: Arc::clone(&hq_drives),
        about_hold: Mutex::new(None),
        stamp_calls: AtomicUsize::new(0),
    });
    let clock = Arc::new(FakeClock::at(100_000));
    let companion = Companion::new(Lent {
        server: Some(Arc::new(FakeCompanionServer::new(Script::connected()))),
        switch: Arc::clone(&switch) as Arc<dyn Switch>,
        redactor: Arc::new(KeeperRedactor),
        clock: Arc::clone(&clock) as Arc<dyn keeper_ports::companion::Clock>,
        history: Arc::new(keeper_testkit::companion::MemoryHistory::default()),
        drives: Arc::clone(&observed) as Arc<dyn Drives>,
    });

    let (_runtime, dispatcher) = keeper_runtime::Runtime::build(
        crate::info("test-build".to_owned(), Vec::new(), Vec::new()),
        vec![
            keeper_runtime::app_module(),
            Arc::new(CompanionModule::new(Arc::clone(&companion))),
        ],
    )
    .expect("runtime builds");

    let input = AboutNodeInput {
        server: server.to_owned(),
        domain: "work".to_owned(),
        node_id: n_target.clone(),
    };
    let paused = pause_leader_and_waiter(&companion, &switch, &observed, input.clone()).await;

    // Hold `mount_obs` on a dedicated blocking thread after both stamp reads.
    let lock_acquired = Arc::new(Notify::new());
    let lock_release = Arc::new((Mutex::new(false), Condvar::new()));
    let _release_mount = ReleaseOnDrop(Arc::clone(&lock_release));
    let still_held = Arc::new(AtomicBool::new(false));

    let mut acquired_wait = Box::pin(lock_acquired.notified());
    acquired_wait.as_mut().enable();
    let locker = std::thread::spawn({
        let hq_drives = Arc::clone(&hq_drives);
        let lock_acquired = Arc::clone(&lock_acquired);
        let lock_release = Arc::clone(&lock_release);
        let still_held = Arc::clone(&still_held);
        move || {
            let _guard = hq_drives.hold_mount_obs_lock_for_test();
            still_held.store(true, Ordering::SeqCst);
            lock_acquired.notify_waiters();
            let (m, cv) = &*lock_release;
            let mut released = m.lock().unwrap_or_else(PoisonError::into_inner);
            while !*released {
                released = cv.wait(released).unwrap_or_else(PoisonError::into_inner);
            }
            still_held.store(false, Ordering::SeqCst);
        }
    });
    tokio::time::timeout(Duration::from_secs(2), acquired_wait)
        .await
        .expect("mount_obs lock acquired");

    let started = Instant::now();
    let unrelated = tokio::spawn({
        let dispatcher = dispatcher.clone();
        async move {
            dispatcher
                .call(keeper_companion_api::STATUS, json!({}))
                .await
        }
    });
    paused
        .release_and_assert_both_busy(WITHOUT_THE_LOCK, "contended mount_obs snapshot lock")
        .await;
    let status = tokio::time::timeout(WITHOUT_THE_LOCK, unrelated)
        .await
        .expect("unrelated runtime call must not block behind mount_obs lock")
        .expect("unrelated call join")
        .expect("companion.status must succeed while mount_obs lock is held");
    assert!(status.is_object(), "{status}");
    assert!(
        started.elapsed() < WITHOUT_THE_LOCK,
        "refusal + unrelated call took {:?}",
        started.elapsed()
    );
    assert!(
        still_held.load(Ordering::SeqCst),
        "mount_obs lock must STILL be held when both recipients refused"
    );

    {
        let (m, cv) = &*lock_release;
        *m.lock().unwrap_or_else(PoisonError::into_inner) = true;
        cv.notify_all();
    }
    locker.join().expect("locker thread joined");

    clock.advance(COOLDOWN_MS + 1);
    let fresh = about_node(&companion, input)
        .await
        .expect("fresh read succeeds after mount_obs lock releases");
    assert_eq!(fresh.rows.len(), 1);
    assert_eq!(fresh.rows[0].thread_id, "t-edge-only");
}
