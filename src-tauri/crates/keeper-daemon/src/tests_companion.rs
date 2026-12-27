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
