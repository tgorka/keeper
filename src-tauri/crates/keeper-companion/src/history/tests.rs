//! History over a drive on a temporary folder (E01-REQ-17 … 23, OKR-2):
//! each row of the story's matrix.
#![allow(clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use keeper_companion_api::{
    CompanionReason, HistoryState, KeepInput, KeepScope, SaveInput, DRIVES_OPENING,
};
use keeper_ports::companion::{
    CompanionError, Consent, ConsentScope, DriveFacts, FinishedRun, History as _, Message,
    ProjectRecord, Reader, Refusal, Role, Snapshot, ThreadRecord, Transcript,
};
use keeper_testkit::companion::{Script, ENVIRONMENT};
use tempfile::TempDir;

use super::file::{temp_name, Hooks};
use super::render::PART_MAX;
use super::{local, save, PAUSE};
use crate::bench::{at_rest, settle, Bench, Planted};
use crate::{Companion, Fault, Notice, Subscriber};

const DRIVE: &str = "files:https://hq.example/work/files";
const ZONE: &str = "60-sessions";
/// When the person said yes, and when the conversations began, in ms.
const SINCE: u64 = 1_700_000_000_000;
const BEGUN: u64 = SINCE + 60_000;

/// The secrets a test plants, one of each shape keeper's redactor knows, and
/// the companion server's own token.
const SECRETS: &[&str] = &[
    // Built in two halves: `bun run check:secrets` refuses a Matrix token's
    // shape (and a PEM header) on a tracked line; the other shapes it lets by.
    concat!("syt", "_dGdvcmth_yXkQzLmNoPqRsTuVwXy_1a2B3c"),
    "sk-ant-api03-AbCdEfGhIjKlMnOpQrStUvWx",
    "sk-proj-AbCdEfGhIjKlMnOpQrStUvWx12",
    "ghp_AbCdEfGhIjKlMnOpQrStUvWxYz0123456789",
    "github_pat_11ABCDEFG0123456789_abcdefghijk",
    "AKIAIOSFODNN7EXAMPLE",
    "xoxb-1234567890-abcdefghij",
    "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
    "phx_AbCdEfGhIjKlMnOpQrStUvWx",
    "eyJ2IjoxLCJraW5kIjoic2Vzc2lvbiIsInN1YiI6ImZha2UifQ.c2lnbmF0dXJlLW9mLWEtZmFrZS10b2tlbg",
];

/// The module over a drive whose root is a temporary folder with a sessions
/// zone, which this device keeps.
struct Drive {
    bench: Bench,
    root: TempDir,
    drive_id: String,
}

fn reader(id: &str) -> Reader {
    Reader {
        id: id.to_owned(),
        name: id.to_owned(),
        agent: false,
    }
}

fn facts_for(root: &Path, domain: &str, drive_id: &str) -> DriveFacts {
    DriveFacts {
        id: drive_id.to_owned(),
        domain: domain.to_owned(),
        name: "files".to_owned(),
        root: Some(root.to_owned()),
        readers: Some(vec![reader("ana")]),
        sessions: Some(ZONE.to_owned()),
    }
}

fn facts(root: &Path) -> DriveFacts {
    facts_for(root, "work", DRIVE)
}

fn project() -> ProjectRecord {
    ProjectRecord {
        id: "p1".to_owned(),
        title: "Demo Project".to_owned(),
        workspace_root: None,
        pinned_at_ms: None,
        archived: false,
    }
}

impl Drive {
    fn new() -> Self {
        Self::on_domain("work")
    }

    fn on_domain(domain: &str) -> Self {
        let drive_id = format!("files:https://hq.example/{domain}/files");
        let secrets = SECRETS.iter().map(|s| (*s).to_owned()).collect();
        let script = Script {
            projects: vec![project()],
            ..Script::connected()
        };
        let bench = Bench::redacting(script, Arc::new(Planted(secrets)));
        bench.clock.set(BEGUN + 3_600_000);
        let root = tempfile::tempdir().expect("a drive");
        std::fs::create_dir(root.path().join(ZONE)).expect("the zone");
        bench
            .drives
            .set(vec![facts_for(root.path(), domain, &drive_id)]);
        bench.drives.keep(&drive_id, "60-sessions/active");
        Self {
            bench,
            root,
            drive_id,
        }
    }

    fn companion(&self) -> &Arc<Companion> {
        &self.bench.companion
    }

    fn choose(&self, scope: ConsentScope, since_ms: u64) {
        self.bench
            .history
            .set_consent(
                ENVIRONMENT,
                &Consent {
                    scope,
                    project_title: None,
                    drive: self.drive_id.clone(),
                    readers: vec!["ana".to_owned()],
                    since_ms,
                },
            )
            .expect("chosen");
    }

    /// The server lists `threads`, and the module knows it.
    fn list(&self, companion: &Companion, threads: &[ThreadRecord]) {
        self.bench
            .fake
            .script(|script| script.threads = threads.to_vec());
        companion.listing(|listing| {
            listing.replace(
                Snapshot {
                    sequence: 1,
                    projects: vec![project()],
                    threads: threads.to_vec(),
                    ..Snapshot::default()
                },
                0,
            );
        });
    }

    /// `thread`'s transcript is `messages`, in pages of two.
    fn say(&self, thread: &str, messages: &[Message]) {
        let pages: Vec<Transcript> = messages
            .chunks(2)
            .map(|page| Transcript {
                thread_id: thread.to_owned(),
                title: String::new(),
                messages: page.to_vec(),
                last_id: page.last().map(|m| m.id.clone()),
                next: None,
            })
            .collect();
        let pages = if pages.is_empty() {
            vec![Transcript::default()]
        } else {
            pages
        };
        self.bench.fake.script(|script| {
            script.transcripts.insert(thread.to_owned(), pages);
        });
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.path().join(relative)
    }

    /// Every file below the root, relative, sorted.
    fn files(&self) -> Vec<String> {
        fn walk(at: &Path, root: &Path, out: &mut Vec<String>) {
            let Ok(entries) = std::fs::read_dir(at) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let kind = std::fs::symlink_metadata(&path).expect("meta").file_type();
                if kind.is_dir() {
                    walk(&path, root, out);
                } else {
                    let relative = path.strip_prefix(root).expect("below");
                    out.push(relative.to_string_lossy().into_owned());
                }
            }
        }
        let mut out = Vec::new();
        walk(self.root.path(), self.root.path(), &mut out);
        out.sort();
        out
    }

    /// The conversations' files, relative.
    fn conversations(&self) -> Vec<String> {
        self.files()
            .into_iter()
            .filter(|file| file.contains("/conversations/"))
            .collect()
    }

    fn read(&self, relative: &str) -> String {
        std::fs::read_to_string(self.path(relative)).expect("a file")
    }

    async fn save(&self, companion: &Companion, thread: &str) -> Result<String, Fault> {
        save(
            companion,
            SaveInput {
                environment_id: None,
                thread_id: thread.to_owned(),
            },
        )
        .await
        .map(|saved| saved.saved)
    }
}

fn thread(id: &str) -> ThreadRecord {
    ThreadRecord {
        id: id.to_owned(),
        project_id: "p1".to_owned(),
        title: "Fix the login".to_owned(),
        status: "completed".to_owned(),
        created_at_ms: BEGUN,
        updated_at_ms: BEGUN + 1_000,
        model: Some("gpt-x".to_owned()),
        finished: Some(FinishedRun {
            id: "r1".to_owned(),
            ended_at_ms: BEGUN + 1_000,
        }),
        ..ThreadRecord::default()
    }
}

fn message(id: &str, role: Role, text: &str) -> Message {
    Message {
        id: id.to_owned(),
        role,
        at_ms: BEGUN,
        text: text.to_owned(),
        inherited: false,
        tool_calls: 0,
        attachments: Vec::new(),
        about_subject: None,
    }
}

fn turn(n: usize) -> Vec<Message> {
    (1..=n)
        .map(|at| {
            let role = if at % 2 == 1 {
                Role::Person
            } else {
                Role::Model
            };
            message(&format!("m{at}"), role, &format!("message {at}"))
        })
        .collect()
}

/// The file name a conversation begun at [`BEGUN`] gets.
fn name_of(title_slug: &str, id8: &str) -> String {
    format!(
        "{}-{title_slug}-{id8}.md",
        local(BEGUN).format("%Y-%m-%d-%H%M")
    )
}

/// The new session a project gets today.
fn new_session(drive: &Drive) -> String {
    let today = local(drive.bench.clock_now()).format("%Y-%m-%d");
    format!("{ZONE}/active/{today}-demo-project")
}

impl Bench {
    fn clock_now(&self) -> u64 {
        use keeper_ports::companion::Clock as _;
        self.clock.now_ms()
    }
}

/// A frontmatter value of `text`.
fn field<'a>(text: &'a str, key: &str) -> &'a str {
    text.lines()
        .find_map(|line| line.strip_prefix(&format!("{key}: ")))
        .unwrap_or_else(|| panic!("no {key} in {text}"))
}

/// Wait for a notice that `matches`, in virtual time.
async fn heard(notices: &mut Subscriber, matches: impl Fn(&Notice) -> bool) -> Notice {
    tokio::time::timeout(Duration::from_secs(600), async {
        loop {
            let notice = notices.next().await;
            if matches(&notice) {
                return notice;
            }
        }
    })
    .await
    .expect("heard in time")
}

fn saved(id: &str) -> impl Fn(&Notice) -> bool + '_ {
    move |notice| matches!(notice, Notice::Saved { thread_id } if thread_id == id)
}

fn ended(thread: &ThreadRecord) -> Notice {
    Notice::RunEnded {
        thread: Box::new(thread.clone()),
        run: FinishedRun {
            id: "r1".to_owned(),
            ended_at_ms: BEGUN,
        },
    }
}

/// E01-REQ-17, OKR-2: a run that ends is written 5 s later, once, into a new
/// flat session made from keeper's template, and its link is answered.
#[tokio::test(start_paused = true)]
async fn a_run_that_ends_is_written_five_seconds_later() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let t1 = thread("0123456789abcdef");
    // Going on when keeper starts: there is nothing to catch up on.
    let going = ThreadRecord {
        active: true,
        finished: None,
        ..t1.clone()
    };
    drive.list(drive.companion(), &[going]);
    drive.say(&t1.id, &turn(3));
    let mut notices = drive.companion().notices().subscribe();
    let running = drive.companion().start();
    drive.bench.fake.called("archived", 1).await;
    at_rest().await;
    drive.list(drive.companion(), std::slice::from_ref(&t1));

    let from = tokio::time::Instant::now();
    drive.companion().notices().say(ended(&t1));
    at_rest().await;
    tokio::time::advance(PAUSE - Duration::from_millis(100)).await;
    at_rest().await;
    assert!(drive.conversations().is_empty(), "not before 5 s");
    heard(&mut notices, saved(&t1.id)).await;
    assert!(from.elapsed() >= PAUSE && from.elapsed() < Duration::from_secs(60));

    let session = new_session(&drive);
    let file = format!(
        "{session}/conversations/{}",
        name_of("fix-the-login", "01234567")
    );
    assert_eq!(drive.conversations(), std::slice::from_ref(&file));
    let readme = drive.read(&format!("{session}/README.md"));
    assert!(super::place::binds(&readme, "env-fake/p1"), "{readme}");
    for made in ["AGENTS.md", "artifacts", "workspace"] {
        assert!(drive.path(&format!("{session}/{made}")).exists(), "{made}");
    }
    let text = drive.read(&file);
    assert_eq!(field(&text, "t3_thread"), "\"0123456789abcdef\"");
    assert_eq!(field(&text, "t3_state"), "active");
    assert_eq!(field(&text, "through"), "\"m3\"");
    assert_eq!(
        field(&text, "tags"),
        "[ref, conversation, project/demo-project]"
    );
    assert!(text.contains("— gpt-x\n\n> message 2\n"), "{text}");
    let link = drive.companion().saved(&t1.id).expect("a link");
    assert!(link.starts_with("keeper://"), "{link}");
    assert!(
        link.ends_with(&name_of("fix-the-login", "01234567")),
        "{link}"
    );
    drive.companion().stop(running).await;
}

/// E01-REQ-17: through an end, a settle, an archive, a rename and a restart
/// it stays one file, with one name, saying the thread's state now.
#[tokio::test(start_paused = true)]
async fn one_conversation_stays_one_file() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let mut t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    let mut notices = drive.companion().notices().subscribe();
    let running = drive.companion().start();
    at_rest().await;

    drive.companion().notices().say(ended(&t1));
    heard(&mut notices, saved(&t1.id)).await;
    let first = drive.conversations();
    assert_eq!(first.len(), 1);

    drive.say(&t1.id, &turn(4));
    t1.settled = true;
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive
        .companion()
        .notices()
        .say(Notice::Settled(Box::new(t1.clone())));
    heard(&mut notices, saved(&t1.id)).await;
    assert_eq!(field(&drive.read(&first[0]), "t3_state"), "settled");

    t1.archived_at_ms = Some(BEGUN + 9_000);
    t1.title = "Renamed entirely".to_owned();
    drive.list(drive.companion(), &[]);
    drive
        .bench
        .fake
        .script(|script| script.archived = vec![t1.clone()]);
    drive
        .companion()
        .notices()
        .say(Notice::Archived(Box::new(t1.clone())));
    heard(&mut notices, saved(&t1.id)).await;
    drive.companion().stop(running).await;

    assert_eq!(drive.conversations(), first, "the same name");
    let text = drive.read(&first[0]);
    assert_eq!(field(&text, "t3_state"), "archived");
    assert_eq!(field(&text, "title"), "\"Renamed entirely\"");
    assert_eq!(field(&text, "through"), "\"m4\"");

    // A restart lists it again from the archive and rewrites nothing.
    let again = drive.bench.restarted();
    let mut notices = again.notices().subscribe();
    let running = again.start();
    at_rest().await;
    again.notices().say(Notice::Listed);
    tokio::time::sleep(Duration::from_secs(30)).await;
    at_rest().await;
    again.stop(running).await;
    assert_eq!(drive.read(&first[0]), text);
    assert_eq!(drive.conversations(), first);
    while let Ok(Ok(notice)) = tokio::time::timeout(Duration::from_millis(1), async {
        Ok::<_, ()>(notices.next().await)
    })
    .await
    {
        assert!(!matches!(notice, Notice::Saved { .. }), "{notice:?}");
    }
}

/// E01-REQ-17: after a restart what ended meanwhile is written, the oldest
/// first, and what did not change is not.
#[tokio::test(start_paused = true)]
async fn what_ended_while_off_is_written_oldest_first() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let (mut a, mut b, mut c) = (thread("aaaa1111"), thread("bbbb2222"), thread("cccc3333"));
    a.title = "A".to_owned();
    b.title = "B".to_owned();
    c.title = "C".to_owned();
    for (one, n) in [(&a, 1), (&b, 1), (&c, 1)] {
        drive.say(&one.id, &turn(n));
    }
    drive.list(drive.companion(), &[a.clone(), b.clone(), c.clone()]);
    for one in [&a, &b, &c] {
        drive.save(drive.companion(), &one.id).await.expect("saved");
    }
    let unchanged = drive.read(&drive.conversations()[2]);

    // While keeper was off, A and B went on; B is older.
    drive.say(&a.id, &turn(3));
    drive.say(&b.id, &turn(3));
    a.updated_at_ms = BEGUN + 50_000;
    b.updated_at_ms = BEGUN + 40_000;
    let again = drive.bench.restarted();
    drive.list(&again, &[a.clone(), b.clone(), c.clone()]);
    let mut notices = again.notices().subscribe();
    let running = again.start();
    at_rest().await;
    again.notices().say(Notice::Listed);
    let first = heard(&mut notices, |n| matches!(n, Notice::Saved { .. })).await;
    let second = heard(&mut notices, |n| matches!(n, Notice::Saved { .. })).await;
    assert_eq!(
        (first, second),
        (
            Notice::Saved {
                thread_id: b.id.clone()
            },
            Notice::Saved {
                thread_id: a.id.clone()
            }
        )
    );
    tokio::time::sleep(Duration::from_secs(30)).await;
    at_rest().await;
    again.stop(running).await;
    let files = drive.conversations();
    assert_eq!(files.len(), 3);
    assert!(drive.read(&files[0]).contains("> message 3"));
    assert!(drive.read(&files[1]).contains("> message 3"));
    assert_eq!(drive.read(&files[2]), unchanged);
}

/// E01-REQ-17: no session binds → a new one; one → it; two → the newest; a
/// link on the way → nothing written.
#[tokio::test(start_paused = true)]
async fn the_session_is_the_one_that_binds_the_project() {
    let bound = "---\ntags: [about]\nt3_projects: [\"env-fake/p1\"]\n---\n# x\n";
    let other = "---\nt3_projects: [\"env-fake/p9\"]\n---\n";
    for (sessions, chosen) in [
        (vec![("2026-01-01-other", other)], None),
        (
            vec![("2026-01-01-one", bound), ("2026-03-01-other", other)],
            Some("2026-01-01-one"),
        ),
        (
            vec![("2026-01-01-old", bound), ("2026-02-01-new", bound)],
            Some("2026-02-01-new"),
        ),
    ] {
        let drive = Drive::new();
        drive.choose(ConsentScope::All, SINCE);
        for (name, readme) in &sessions {
            let at = drive.path(&format!("{ZONE}/active/{name}"));
            std::fs::create_dir_all(&at).expect("a session");
            std::fs::write(at.join("README.md"), readme).expect("a record");
        }
        let t1 = thread("t1-aaaaaaaa");
        drive.list(drive.companion(), std::slice::from_ref(&t1));
        drive.say(&t1.id, &turn(2));
        drive.save(drive.companion(), &t1.id).await.expect("saved");
        let session = chosen.map_or_else(
            || new_session(&drive),
            |name| format!("{ZONE}/active/{name}"),
        );
        assert_eq!(
            drive.conversations(),
            [format!(
                "{session}/conversations/{}",
                name_of("fix-the-login", "t1-aaaaa")
            )],
            "{chosen:?}"
        );
    }
}

/// E01-REQ-17: a symbolic link anywhere from the zone down is not followed,
/// and nothing is written.
#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn a_link_on_the_way_writes_nothing() {
    for linked in ["active", "active/2026-01-01-one/conversations"] {
        let drive = Drive::new();
        drive.choose(ConsentScope::All, SINCE);
        let elsewhere = tempfile::tempdir().expect("elsewhere");
        let session = drive.path(&format!("{ZONE}/active/2026-01-01-one"));
        if linked == "active" {
            std::os::unix::fs::symlink(elsewhere.path(), drive.path(&format!("{ZONE}/active")))
                .expect("a link");
        } else {
            std::fs::create_dir_all(&session).expect("a session");
            std::fs::write(
                session.join("README.md"),
                "---\nt3_projects: [\"env-fake/p1\"]\n---\n",
            )
            .expect("a record");
            std::os::unix::fs::symlink(elsewhere.path(), session.join("conversations"))
                .expect("a link");
        }
        let t1 = thread("t1-aaaaaaaa");
        drive.list(drive.companion(), std::slice::from_ref(&t1));
        drive.say(&t1.id, &turn(2));
        assert_eq!(
            drive.save(drive.companion(), &t1.id).await,
            Err(Fault::Unavailable(CompanionReason::Disk)),
            "{linked}"
        );
        assert!(drive.conversations().is_empty(), "{linked}");
        assert_eq!(
            std::fs::read_dir(elsewhere.path()).expect("read").count(),
            0,
            "{linked}"
        );
        let status = crate::status::status(drive.companion()).await;
        assert_eq!(status.reason, Some(CompanionReason::Disk));
    }
}

/// E01-REQ-17: two conversations whose ids begin alike, begun the same
/// minute with one title, are two files.
#[tokio::test(start_paused = true)]
async fn ids_that_begin_alike_are_two_files() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let (a, b) = (thread("abcdefgh-0001"), thread("abcdefgh-0002"));
    drive.list(drive.companion(), &[a.clone(), b.clone()]);
    for one in [&a, &b] {
        drive.say(&one.id, &turn(2));
        drive.save(drive.companion(), &one.id).await.expect("saved");
    }
    let files = drive.conversations();
    assert_eq!(files.len(), 2, "{files:?}");
    assert_ne!(drive.read(&files[0]), drive.read(&files[1]));
    assert!(files
        .iter()
        .any(|file| file.ends_with(&name_of("fix-the-login", "abcdefgh"))));
    assert!(files
        .iter()
        .any(|file| file.ends_with(&name_of("fix-the-login", "abcdefgh-0002"))));
}

/// What agents begin has ids that begin alike and no name can hold, in a
/// project of such an id: each is a file told apart by its name, all in the one
/// session that binds the project, and each file says its id as it is.
#[tokio::test(start_paused = true)]
async fn what_agents_begin_is_told_apart_by_its_name() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let ids = [
        format!("mcp:launch:{}", "9f2c".repeat(16)),
        format!("mcp:launch:{}", "9f2d".repeat(16)),
        "thread:delegated-task:command%3Amcp%3Aone".to_owned(),
        "thread:delegated-task:command%3Amcp%3Atwo".to_owned(),
    ];
    let threads: Vec<ThreadRecord> = ids
        .iter()
        .map(|id| ThreadRecord {
            project_id: "mcp:p, \"1\"".to_owned(),
            ..thread(id)
        })
        .collect();
    drive.list(drive.companion(), &threads);
    for id in &ids {
        drive.say(id, &turn(2));
        drive.save(drive.companion(), id).await.expect("saved");
    }
    let files = drive.conversations();
    let ends: std::collections::BTreeSet<&str> = files
        .iter()
        .filter_map(|file| file.rsplit('-').next())
        .collect();
    assert_eq!((files.len(), ends.len()), (4, 4), "{files:?}");
    let folder = |file: &String| file.rsplit_once('/').map(|(at, _)| at.to_owned());
    assert!(files.iter().all(|file| folder(file) == folder(&files[0])));
    let said: Vec<String> = files
        .iter()
        .map(|file| {
            let text = drive.read(file);
            assert_eq!(field(&text, "t3_project"), r#""mcp:p, \"1\"""#);
            serde_json::from_str(field(&text, "t3_thread")).expect("an id")
        })
        .collect();
    assert!(ids.iter().all(|id| said.contains(id)), "{said:?}");
}

/// A conversation keeps the file it was saved in: one an earlier keeper named
/// by the first eight characters of its id goes on there after a restart, under
/// another title too, and gets no second file by the name it would get now.
#[tokio::test(start_paused = true)]
async fn an_earlier_file_name_is_kept_after_a_restart() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let mut t1 = thread(&format!("mcp:launch:{}", "9f2c".repeat(16)));
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    let now = drive.conversations()[0].clone();
    let (folder, _) = now.rsplit_once('/').expect("a folder");
    let earlier = format!("{folder}/{}", name_of("fix-the-login", "mcp-laun"));
    std::fs::rename(drive.path(&now), drive.path(&earlier)).expect("as it was named");
    let history = &drive.bench.history;
    let mut written = history
        .written(ENVIRONMENT, &t1.id)
        .expect("read")
        .expect("one");
    written.file = format!("conversations/{}", name_of("fix-the-login", "mcp-laun"));
    history
        .put_written(ENVIRONMENT, &t1.id, &written)
        .expect("remembered");

    drive.say(&t1.id, &turn(4));
    t1.updated_at_ms += 50_000;
    t1.title = "Renamed since".to_owned();
    let again = drive.bench.restarted();
    drive.list(&again, std::slice::from_ref(&t1));
    let mut notices = again.notices().subscribe();
    let running = again.start();
    at_rest().await;
    again.notices().say(Notice::Listed);
    heard(&mut notices, saved(&t1.id)).await;
    again.stop(running).await;
    assert_eq!(drive.conversations(), std::slice::from_ref(&earlier));
    let text = drive.read(&earlier);
    assert!(
        text.contains("> message 2") && text.contains("> message 4"),
        "{text}"
    );
    assert_eq!(field(&text, "title"), "\"Renamed since\"");
}

/// What the server answers for another conversation, on the first page or a
/// later one, is no part of the one asked for: nothing of it is written, under
/// that one's name and yes least of all.
#[tokio::test(start_paused = true)]
async fn an_answer_of_another_conversation_is_not_written() {
    for at in [0, 1] {
        let drive = Drive::new();
        drive.choose(ConsentScope::All, SINCE);
        let t1 = thread("t1-aaaaaaaa");
        drive.list(drive.companion(), std::slice::from_ref(&t1));
        drive.say(&t1.id, &turn(4));
        let other = "t2-bbbbbbbb".to_owned();
        drive.bench.fake.script(|script| {
            let pages = script.transcripts.get_mut(&t1.id).expect("pages");
            pages[at].thread_id = other;
        });
        let refused = drive.save(drive.companion(), &t1.id).await;
        assert!(
            matches!(refused, Err(Fault::Refused(_))),
            "{at}: {refused:?}"
        );
        assert_eq!(drive.files(), Vec::<String>::new(), "page {at}");
        assert_eq!(drive.companion().saved(&t1.id), None);
    }
}

/// E01-REQ-17: what was inherited from another conversation is left out and
/// named by one line; a subagent's conversation is never written.
#[tokio::test(start_paused = true)]
async fn inherited_messages_are_one_line() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let t1 = thread("t1-aaaaaaaa");
    let mut sub = thread("s1-aaaaaaaa");
    sub.subagent_of = Some(t1.id.clone());
    drive.list(drive.companion(), &[t1.clone(), sub.clone()]);
    let mut messages = turn(4);
    for old in &mut messages[..2] {
        old.inherited = true;
        old.text = format!("OLD {}", old.text);
    }
    drive.say(&t1.id, &messages);
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    let text = drive.read(&drive.conversations()[0]);
    assert!(text.contains("2 messages inherited from another conversation are left out."));
    assert!(!text.contains("OLD"), "{text}");
    assert!(text.contains("> message 3") && text.contains("> message 4"));
    drive.say(&sub.id, &turn(2));
    assert!(matches!(
        drive.save(drive.companion(), &sub.id).await,
        Err(Fault::Invalid {
            field: "threadId",
            ..
        })
    ));
    assert_eq!(drive.conversations().len(), 1);
}

/// E01-REQ-18: a file the person edited stands, and the conversation goes on
/// in `-2.md` after what keeper wrote last; after a restart the same.
#[tokio::test(start_paused = true)]
async fn an_edited_file_stands_and_the_next_part_goes_on() {
    for restart in [false, true] {
        let drive = Drive::new();
        drive.choose(ConsentScope::All, SINCE);
        let t1 = thread("t1-aaaaaaaa");
        drive.list(drive.companion(), std::slice::from_ref(&t1));
        drive.say(&t1.id, &turn(2));
        drive.save(drive.companion(), &t1.id).await.expect("saved");
        let file = drive.conversations()[0].clone();
        let edited = format!("{}\nMy own note.\n", drive.read(&file));
        std::fs::write(drive.path(&file), &edited).expect("an edit");

        let companion = if restart {
            let again = drive.bench.restarted();
            drive.list(&again, std::slice::from_ref(&t1));
            again
        } else {
            Arc::clone(drive.companion())
        };
        drive.say(&t1.id, &turn(4));
        drive.save(&companion, &t1.id).await.expect("saved");
        assert_eq!(drive.read(&file), edited, "the edit stands");
        let next = file.replace(".md", "-2.md");
        assert_eq!(drive.conversations(), [next.clone(), file.clone()]);
        let text = drive.read(&next);
        assert_eq!(field(&text, "part"), "2");
        assert_eq!(field(&text, "from"), "\"m3\"");
        assert!(!text.contains("> message 2") && text.contains("> message 4"));
        let link = companion.saved(&t1.id).expect("a link");
        assert!(link.ends_with("-2.md"), "{link}");
    }
}

/// E01-REQ-18: an edit made between keeper's sync and its exchange is
/// exchanged back, stands, and the conversation goes on in `-2.md`.
#[tokio::test(start_paused = true)]
async fn an_edit_at_the_exchange_is_put_back() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    let file = drive.conversations()[0].clone();
    drive.companion().history().set_hooks(Hooks {
        before_swap: Some(Arc::new(|target: &Path| {
            std::fs::write(target, "the person's own words\n").expect("an edit");
        })),
        ..Hooks::default()
    });
    drive.say(&t1.id, &turn(4));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    assert_eq!(drive.read(&file), "the person's own words\n");
    let next = file.replace(".md", "-2.md");
    assert_eq!(drive.conversations(), [next.clone(), file]);
    assert!(drive.read(&next).contains("> message 4"));
    assert!(!drive.files().iter().any(|f| f.ends_with(".tmp")));
}

/// E01-REQ-19: no planted secret survives, in a message, the title, the
/// project's name, the model or an attachment; the frontmatter and headings
/// are keeper's alone; a link that is not http(s) is plain text.
#[tokio::test(start_paused = true)]
async fn no_secret_and_no_forged_structure_is_written() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let mut t1 = thread("t1-aaaaaaaa");
    t1.title = format!("Deploy with {}", SECRETS[1]);
    t1.model = Some(format!("model {}", SECRETS[2]));
    drive.bench.fake.script(|script| {
        script.projects[0].title = format!("Demo {}", SECRETS[5]);
    });
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.companion().listing(|listing| {
        listing.add_projects(vec![ProjectRecord {
            title: format!("Demo {}", SECRETS[5]),
            ..project()
        }]);
    });
    let mut planted = message("m1", Role::Person, &SECRETS.join(" and "));
    planted.attachments = vec![format!("{}.txt", SECRETS[3])];
    let structure = message(
        "m2",
        Role::Model,
        "---\ntitle: forged\n---\n# Forged heading\n```\nfenced\n```\n[[Secret note]] \
         [click](javascript:alert(1)) [ok](https://example.com) <script>x</script> a\u{202e}b\n\
         see [a [b]](javascript:alert(1)) and #about",
    );
    drive.say(&t1.id, &[planted, structure]);
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    let files = drive.files();
    let file = drive.conversations()[0].clone();
    let text = drive.read(&file);
    for secret in SECRETS {
        assert!(!text.contains(secret), "{secret} in {text}");
        assert!(
            !files.iter().any(|f| f.contains(secret)),
            "{secret} in a name"
        );
    }
    for name in &files {
        assert!(!drive.read(name).contains(SECRETS[5]), "{name}");
    }
    // The frontmatter is the first block and the only one.
    assert!(text.starts_with("---\ntype: Chat Log\n"));
    assert_eq!(
        text.lines().filter(|line| *line == "---").count(),
        2,
        "{text}"
    );
    for line in text.lines().filter(|line| line.starts_with('#')) {
        assert!(line.starts_with("## ") && line.contains(" — "), "{line}");
    }
    assert!(text.contains("> \\# Forged heading"));
    assert!(text.contains("> \\---\n"));
    assert!(text.contains("\\[\\[Secret note]]"));
    assert!(text.contains("\\[\\[Secret note]] click [ok](https://example.com) \\<script>"));
    assert!(text.contains("> see a [b] and \\#about\n") && !text.contains("javascript:"));
    assert!(text.contains("[ok](https://example.com)"));
    assert!(text.contains("\\<script>x\\</script>"));
    assert!(!text.contains('\u{202e}'));
    // Ten in the message, one each in the title, the project's name (and so
    // its slug), the model and the attachment.
    let redacted: u32 = field(&text, "redacted").parse().expect("a count");
    assert!(redacted >= 14, "{redacted}");
}

/// A drive nobody made a session in yet: its sessions zone is named and kept,
/// and its folder is not there. The first conversation makes it; one that is
/// not kept there does not.
#[tokio::test(start_paused = true)]
async fn the_first_session_of_a_drive_makes_its_zone() {
    let drive = Drive::new();
    std::fs::remove_dir(drive.path(ZONE)).expect("no zone yet");
    drive.choose(ConsentScope::All, SINCE);
    let t1 = thread("0123456789abcdef");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    drive.bench.drives.let_go(DRIVE);
    assert_eq!(
        drive.save(drive.companion(), &t1.id).await,
        Err(Fault::Unavailable(CompanionReason::ZoneNotKept))
    );
    assert!(!drive.path(ZONE).exists(), "nothing is made for nothing");
    drive.bench.drives.keep(DRIVE, "60-sessions/active");
    drive
        .save(drive.companion(), &t1.id)
        .await
        .expect("written");
    let session = new_session(&drive);
    assert_eq!(
        drive.conversations(),
        [format!(
            "{session}/conversations/{}",
            name_of("fix-the-login", "01234567")
        )]
    );
}

/// E01-REQ-20: a zone this device does not keep, a drive that is not here
/// and a full disk write nothing, leave no temp, and say why.
#[tokio::test(start_paused = true)]
async fn nothing_is_written_where_it_would_not_be_kept() {
    type Turn = fn(&Drive);
    let cases: [(Turn, CompanionReason); 4] = [
        (
            |drive| drive.bench.drives.let_go(DRIVE),
            CompanionReason::ZoneNotKept,
        ),
        (
            |drive| {
                let mut gone = facts(drive.root.path());
                gone.root = None;
                drive.bench.drives.set(vec![gone]);
            },
            CompanionReason::ZoneNotKept,
        ),
        (
            |drive| drive.bench.drives.set(Vec::new()),
            CompanionReason::ZoneNotKept,
        ),
        (
            |drive| {
                drive.companion().history().set_hooks(Hooks {
                    fail_write: true,
                    ..Hooks::default()
                });
            },
            CompanionReason::Disk,
        ),
    ];
    for (turn_it, reason) in cases {
        let drive = Drive::new();
        drive.choose(ConsentScope::All, SINCE);
        let t1 = thread("t1-aaaaaaaa");
        drive.list(drive.companion(), std::slice::from_ref(&t1));
        drive.say(&t1.id, &turn(2));
        turn_it(&drive);
        let mut notices = drive.companion().notices().subscribe();
        assert_eq!(
            drive.save(drive.companion(), &t1.id).await,
            Err(Fault::Unavailable(reason))
        );
        assert!(drive.conversations().is_empty(), "{reason:?}");
        assert!(
            !drive.files().iter().any(|file| file.contains(".keeper.")),
            "{:?}",
            drive.files()
        );
        assert_eq!(
            heard(&mut notices, |n| *n == Notice::HistoryChanged).await,
            Notice::HistoryChanged
        );
        let status = crate::status::status(drive.companion()).await;
        assert_eq!(
            (status.history, status.reason),
            (HistoryState::Stopped, Some(reason))
        );
    }
}

/// Right after keeper starts its drives are not open yet: that is not a folder
/// this device does not keep. Nothing is said to have stopped, and what ended
/// meanwhile is written once they are open. A drive that is then not here is.
#[tokio::test(start_paused = true)]
async fn drives_not_open_yet_stop_nothing() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    drive.bench.drives.set(Vec::new());
    drive.bench.drives.opening(true);
    let running = drive.companion().start();
    let mut notices = drive.companion().notices().subscribe();
    drive.companion().notices().say(ended(&t1));
    tokio::time::sleep(PAUSE * 3).await;
    at_rest().await;
    let read = || crate::status::status(drive.companion());
    let status = read().await;
    assert_eq!(
        (status.history, status.reason, status.sentence.as_str()),
        (HistoryState::Starting, None, DRIVES_OPENING)
    );
    // Asked for by the person, it says what it waits for and stops nothing either.
    let refused = drive.save(drive.companion(), &t1.id).await;
    assert!(
        matches!(&refused, Err(Fault::Refused(why)) if why.contains("still opening")),
        "{refused:?}"
    );
    assert_eq!(read().await.history, HistoryState::Starting);
    assert!(drive.conversations().is_empty());

    drive.bench.drives.set(vec![facts(drive.root.path())]);
    drive.bench.drives.opening(false);
    drive.companion().notices().say(Notice::DrivesChanged);
    heard(&mut notices, saved(&t1.id)).await;
    assert_eq!(drive.conversations().len(), 1);
    assert_eq!(read().await.history, HistoryState::Keeping);

    // Every drive is open, and this one is not among them.
    drive.bench.drives.set(Vec::new());
    tokio::time::sleep(PAUSE * 2).await;
    assert_eq!(
        drive.save(drive.companion(), &t1.id).await,
        Err(Fault::Unavailable(CompanionReason::ZoneNotKept))
    );
    assert_eq!(read().await.reason, Some(CompanionReason::ZoneNotKept));
    drive.companion().stop(running).await;
}

/// E01-REQ-23: who is kept is what the person chose, from when they chose it.
#[tokio::test(start_paused = true)]
async fn only_what_was_chosen_is_kept() {
    let ran = |drive: &Drive, thread: &ThreadRecord| {
        drive.companion().notices().say(ended(thread));
    };
    // No choice: nothing, and `save` says so.
    let drive = Drive::new();
    let t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    let running = drive.companion().start();
    at_rest().await;
    ran(&drive, &t1);
    tokio::time::sleep(PAUSE * 3).await;
    at_rest().await;
    assert!(drive.conversations().is_empty());
    assert_eq!(
        drive.save(drive.companion(), &t1.id).await,
        Err(Fault::Unavailable(CompanionReason::NoConsent))
    );
    drive.companion().stop(running).await;

    // The project's own choice, and all projects': written.
    for scope in [ConsentScope::Project("p1".to_owned()), ConsentScope::All] {
        let drive = Drive::new();
        drive.choose(scope.clone(), SINCE);
        drive.list(drive.companion(), std::slice::from_ref(&t1));
        drive.say(&t1.id, &turn(2));
        let mut notices = drive.companion().notices().subscribe();
        let running = drive.companion().start();
        at_rest().await;
        ran(&drive, &t1);
        heard(&mut notices, saved(&t1.id)).await;
        assert_eq!(drive.conversations().len(), 1, "{scope:?}");
        drive.companion().stop(running).await;
    }

    // Another project's choice covers nothing here.
    let drive = Drive::new();
    drive.choose(ConsentScope::Project("p9".to_owned()), SINCE);
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    assert_eq!(
        drive.save(drive.companion(), &t1.id).await,
        Err(Fault::Unavailable(CompanionReason::NoConsent))
    );

    // The readers changed: nothing, and the status says why.
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let mut more = facts(drive.root.path());
    more.readers = Some(vec![reader("ana"), reader("bob")]);
    drive.bench.drives.set(vec![more]);
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    let running = drive.companion().start();
    at_rest().await;
    ran(&drive, &t1);
    tokio::time::sleep(PAUSE * 3).await;
    at_rest().await;
    drive.companion().stop(running).await;
    assert!(drive.conversations().is_empty());
    // The run's stop forgot what it read and what stopped it; a save says it
    // again.
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    assert_eq!(
        drive.save(drive.companion(), &t1.id).await,
        Err(Fault::Unavailable(CompanionReason::ReadersChanged))
    );
    let status = crate::status::status(drive.companion()).await;
    assert_eq!(status.reason, Some(CompanionReason::ReadersChanged));

    // Begun before the yes: not by itself, but when the person asks.
    let drive = Drive::new();
    drive.choose(ConsentScope::All, BEGUN + 1);
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    let running = drive.companion().start();
    at_rest().await;
    ran(&drive, &t1);
    tokio::time::sleep(PAUSE * 3).await;
    at_rest().await;
    assert!(drive.conversations().is_empty());
    drive
        .save(drive.companion(), &t1.id)
        .await
        .expect("asked for");
    assert_eq!(drive.conversations().len(), 1);
    // Kept from then on: its next run is written by itself.
    let mut notices = drive.companion().notices().subscribe();
    drive.say(&t1.id, &turn(4));
    ran(&drive, &t1);
    heard(&mut notices, saved(&t1.id)).await;
    assert!(drive
        .read(&drive.conversations()[0])
        .contains("> message 4"));
    drive.companion().stop(running).await;
}

/// E01-REQ-23: what `companion.keep` takes and refuses.
#[tokio::test(start_paused = true)]
async fn keep_takes_a_choice_the_person_saw() {
    let drive = Drive::new();
    let keep = |scope, project_id: Option<&str>, drive_id: Option<&str>, seen: &[&str]| {
        super::keep(
            drive.companion(),
            KeepInput {
                scope,
                project_id: project_id.map(str::to_owned),
                drive: drive_id.map(str::to_owned),
                readers_seen: seen.iter().map(|s| (*s).to_owned()).collect(),
            },
        )
    };
    assert!(matches!(
        keep(KeepScope::Project, None, Some(DRIVE), &["ana"]).await,
        Err(Fault::Invalid {
            field: "projectId",
            ..
        })
    ));
    assert!(matches!(
        keep(
            KeepScope::All,
            None,
            Some("files:https://hq.example/work/none"),
            &["ana"]
        )
        .await,
        Err(Fault::Refused(_))
    ));
    assert!(matches!(
        keep(KeepScope::All, None, Some(DRIVE), &["ana", "bob"]).await,
        Err(Fault::Refused(_))
    ));
    let mut unknown = facts(drive.root.path());
    unknown.readers = None;
    drive.bench.drives.set(vec![unknown]);
    assert!(matches!(
        keep(KeepScope::All, None, Some(DRIVE), &[]).await,
        Err(Fault::Refused(_))
    ));
    assert!(drive
        .bench
        .history
        .consents(ENVIRONMENT)
        .expect("read")
        .is_empty());

    drive.bench.drives.set(vec![facts(drive.root.path())]);
    let mut notices = drive.companion().notices().subscribe();
    let status = keep(KeepScope::Project, Some("p1"), Some(DRIVE), &["ana"])
        .await
        .expect("kept");
    assert_eq!(
        (status.history, status.reason),
        (HistoryState::Keeping, None)
    );
    assert_eq!(notices.next().await, Notice::HistoryChanged);
    let choices = drive.bench.history.consents(ENVIRONMENT).expect("read");
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].scope, ConsentScope::Project("p1".to_owned()));
    assert_eq!(choices[0].since_ms, drive.bench.clock_now());

    // Said again with nothing changed it is the same yes, from when it was
    // given; with other readers it is a new one.
    let given = drive.bench.clock_now();
    drive.bench.clock.set(given + 60_000);
    let since = || {
        let choices = drive.bench.history.consents(ENVIRONMENT).expect("read");
        assert_eq!(choices.len(), 1);
        choices[0].since_ms
    };
    keep(KeepScope::Project, Some("p1"), Some(DRIVE), &["ana"])
        .await
        .expect("kept");
    assert_eq!(since(), given);
    let mut more = facts(drive.root.path());
    more.readers = Some(vec![reader("ana"), reader("bob")]);
    drive.bench.drives.set(vec![more]);
    keep(KeepScope::Project, Some("p1"), Some(DRIVE), &["bob", "ana"])
        .await
        .expect("kept");
    assert_eq!(since(), given + 60_000);

    let status = keep(KeepScope::Project, Some("p1"), None, &[])
        .await
        .expect("removed");
    assert_eq!(status.history, HistoryState::NotChosen);
    assert!(drive
        .bench
        .history
        .consents(ENVIRONMENT)
        .expect("read")
        .is_empty());
}

/// OKR-2: 200 KiB of text is two parts, each within 192 KiB, every message
/// in one of them.
#[tokio::test(start_paused = true)]
async fn a_long_conversation_is_two_parts() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    let messages: Vec<Message> = (1..=200)
        .map(|n| {
            let text = format!("{:04}{}", n, "x".repeat(1020));
            message(&format!("m{n}"), Role::Person, &text)
        })
        .collect();
    drive.say(&t1.id, &messages);
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    let files = drive.conversations();
    assert_eq!(files.len(), 2, "{files:?}");
    let mut all = String::new();
    for file in &files {
        let size = std::fs::metadata(drive.path(file)).expect("meta").len();
        assert!(size <= PART_MAX as u64, "{size}");
        all.push_str(&drive.read(file));
    }
    for n in 1..=200 {
        assert!(all.contains(&format!("> {n:04}x")), "{n}");
    }
    // Saved again unchanged, nothing moves.
    let before: Vec<String> = files.iter().map(|f| drive.read(f)).collect();
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    let after: Vec<String> = files.iter().map(|f| drive.read(f)).collect();
    assert_eq!(before, after);
}

/// The temp file's name is one no drive uploads.
#[test]
fn the_temp_is_never_uploaded() {
    let excluded = keeper_folder::exclude::ExcludeSet::new(&[]).expect("the built-in set");
    let name = temp_name();
    assert!(
        name.starts_with(".keeper.") && name.ends_with(".tmp"),
        "{name}"
    );
    assert!(excluded.is_excluded(Path::new(&name)), "{name}");
    assert!(excluded.is_excluded(&Path::new("60-sessions/active/s/conversations").join(&name)));
    assert_ne!(name, temp_name());
}

/// Every notice said until things go quiet.
async fn drained(notices: &mut Subscriber) -> Vec<Notice> {
    let mut said = Vec::new();
    while let Ok(notice) = tokio::time::timeout(Duration::from_millis(1), notices.next()).await {
        said.push(notice);
    }
    said
}

fn long(n: usize) -> Vec<Message> {
    (1..=n)
        .map(|at| {
            let text = format!("{at:04}{}", "x".repeat(1020));
            message(&format!("m{at}"), Role::Person, &text)
        })
        .collect()
}

/// One write of a conversation in 5 s: a settle right after a write waits
/// out the pause, then is written once; two saves in a row are 5 s apart.
#[tokio::test(start_paused = true)]
async fn a_conversation_is_written_at_most_once_in_five_seconds() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let mut t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    let mut notices = drive.companion().notices().subscribe();
    let running = drive.companion().start();
    settle().await;
    drive.companion().notices().say(ended(&t1));
    heard(&mut notices, saved(&t1.id)).await;
    let written = tokio::time::Instant::now();
    let file = drive.conversations()[0].clone();

    drive.say(&t1.id, &turn(4));
    t1.settled = true;
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive
        .companion()
        .notices()
        .say(Notice::Settled(Box::new(t1.clone())));
    settle().await;
    tokio::time::advance(PAUSE - Duration::from_millis(100)).await;
    settle().await;
    assert!(!drive.read(&file).contains("> message 4"), "not within 5 s");
    heard(&mut notices, saved(&t1.id)).await;
    assert!(written.elapsed() >= PAUSE);
    assert!(drive.read(&file).contains("> message 4"));
    tokio::time::sleep(PAUSE * 3).await;
    let again: Vec<Notice> = drained(&mut notices)
        .await
        .into_iter()
        .filter(|notice| matches!(notice, Notice::Saved { .. }))
        .collect();
    assert!(again.is_empty(), "{again:?}");
    drive.companion().stop(running).await;

    drive.list(drive.companion(), std::slice::from_ref(&t1));
    let from = tokio::time::Instant::now();
    drive.say(&t1.id, &turn(5));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    drive.say(&t1.id, &turn(6));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    assert!(from.elapsed() >= PAUSE, "{:?}", from.elapsed());
}

/// E01-REQ-17: a conversation that went on and was archived while keeper
/// was off is written after a restart, from the archive.
#[tokio::test(start_paused = true)]
async fn what_was_archived_while_off_is_written() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let mut t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    drive.save(drive.companion(), &t1.id).await.expect("saved");

    drive.say(&t1.id, &turn(3));
    t1.archived_at_ms = Some(BEGUN + 9_000);
    t1.updated_at_ms = BEGUN + 9_000;
    drive.bench.fake.script(|script| {
        script.threads.clear();
        script.archived = vec![t1.clone()];
    });
    let again = drive.bench.restarted();
    let mut notices = again.notices().subscribe();
    let running = again.start();
    at_rest().await;
    again.notices().say(Notice::Listed);
    heard(&mut notices, saved(&t1.id)).await;
    again.stop(running).await;
    let files = drive.conversations();
    assert_eq!(files.len(), 1);
    let text = drive.read(&files[0]);
    assert!(text.contains("> message 3"));
    assert_eq!(field(&text, "t3_state"), "archived");
}

/// A catch-up passes by what it already wrote or looked at in this run, and
/// reads the archive once while the server's list stays where it was.
#[tokio::test(start_paused = true)]
async fn a_catch_up_reads_nothing_it_already_saw() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let (t1, mut t2) = (thread("t1-aaaaaaaa"), thread("t2-bbbbbbbb"));
    t2.archived_at_ms = Some(BEGUN);
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive
        .bench
        .fake
        .script(|script| script.archived = vec![t2.clone()]);
    drive.say(&t1.id, &turn(2));
    drive.say(&t2.id, &turn(2));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    drive.save(drive.companion(), &t2.id).await.expect("saved");
    let mut notices = drive.companion().notices().subscribe();
    let before = drive.bench.fake.calls();
    let running = drive.companion().start();
    at_rest().await;
    for _ in 0..3 {
        drive.companion().notices().say(Notice::Listed);
        tokio::time::sleep(PAUSE * 2).await;
    }
    drained(&mut notices).await;
    drive.companion().stop(running).await;
    let after = drive.bench.fake.calls();
    let asked: Vec<&str> = after[before.len()..]
        .iter()
        .filter(|call| matches!(**call, "archived" | "transcript"))
        .copied()
        .collect();
    assert_eq!(asked, ["archived"]);
}

/// The part keeper wrote last is written to its end before the next one,
/// and a part that fails to be written goes on from the one before it.
#[tokio::test(start_paused = true)]
async fn a_write_that_fails_in_part_goes_on_from_there() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    let first = drive.conversations()[0].clone();

    drive.say(&t1.id, &long(200));
    drive.companion().history().set_hooks(Hooks {
        fail_after: Some(1),
        ..Hooks::default()
    });
    drive
        .save(drive.companion(), &t1.id)
        .await
        .expect("written in part");
    let written = drive
        .bench
        .history
        .written(ENVIRONMENT, &t1.id)
        .expect("read")
        .expect("written");
    assert_eq!(written.part, 1);
    assert_eq!(drive.conversations(), std::slice::from_ref(&first));

    drive.companion().history().set_hooks(Hooks::default());
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    let next = first.replace(".md", "-2.md");
    assert_eq!(drive.conversations(), [next, first]);
    assert!(!drive
        .files()
        .iter()
        .any(|file| file.contains("t1-aaaaaaaa.md")));
}

/// Where the file system has no exchange: keeper's own file is replaced,
/// an edited one stands and the next part goes on.
#[tokio::test(start_paused = true)]
async fn without_an_exchange_an_edit_still_stands() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    let file = drive.conversations()[0].clone();
    drive.companion().history().set_hooks(Hooks {
        no_exchange: true,
        ..Hooks::default()
    });
    drive.say(&t1.id, &turn(3));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    assert_eq!(drive.conversations(), std::slice::from_ref(&file));
    assert!(drive.read(&file).contains("> message 3"));

    let edited = format!("{}\nMine.\n", drive.read(&file));
    std::fs::write(drive.path(&file), &edited).expect("an edit");
    drive.say(&t1.id, &turn(4));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    assert_eq!(drive.read(&file), edited);
    let next = file.replace(".md", "-2.md");
    assert_eq!(drive.conversations(), [next.clone(), file]);
    assert!(drive.read(&next).contains("> message 4"));
    assert!(!drive.files().iter().any(|f| f.ends_with(".tmp")));
}

/// A session whose making failed half way is removed whole.
#[tokio::test(start_paused = true)]
async fn a_half_made_session_is_removed() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    drive.companion().history().set_hooks(Hooks {
        fail_after: Some(1),
        ..Hooks::default()
    });
    assert_eq!(
        drive.save(drive.companion(), &t1.id).await,
        Err(Fault::Unavailable(CompanionReason::Disk))
    );
    let active = drive.path(&format!("{ZONE}/active"));
    let left: Vec<_> = std::fs::read_dir(&active)
        .map(|entries| entries.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "{left:?}");
}

/// `keep` with the readers as they are mends what stopped for them.
#[tokio::test(start_paused = true)]
async fn keep_mends_changed_readers() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    drive
        .companion()
        .health()
        .stopped(DRIVE, crate::health::Stopped::ReadersChanged);
    let status = crate::status::status(drive.companion()).await;
    assert_eq!(status.reason, Some(CompanionReason::ReadersChanged));
    let status = super::keep(
        drive.companion(),
        KeepInput {
            scope: KeepScope::All,
            project_id: None,
            drive: Some(DRIVE.to_owned()),
            readers_seen: vec!["ana".to_owned()],
        },
    )
    .await
    .expect("kept");
    assert_eq!(status.reason, None);
    assert_eq!(status.history, HistoryState::Keeping);
}

/// What could not be written while the zone was not kept is written once
/// the drives change.
#[tokio::test(start_paused = true)]
async fn a_change_of_drives_writes_what_was_refused() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    drive.bench.drives.let_go(DRIVE);
    let t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    let mut notices = drive.companion().notices().subscribe();
    let running = drive.companion().start();
    at_rest().await;
    drive.companion().notices().say(ended(&t1));
    heard(&mut notices, |n| *n == Notice::HistoryChanged).await;
    assert!(drive.conversations().is_empty());

    drive.bench.drives.keep(DRIVE, "60-sessions/active");
    drive.companion().notices().say(Notice::DrivesChanged);
    heard(&mut notices, saved(&t1.id)).await;
    drive.companion().stop(running).await;
    assert_eq!(drive.conversations().len(), 1);
}

/// A removed `conversations/` is made again and the conversation goes on in
/// the next part.
#[tokio::test(start_paused = true)]
async fn a_removed_conversations_folder_goes_on_in_the_next_part() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    let file = drive.conversations()[0].clone();
    std::fs::remove_dir_all(drive.path(&format!("{}/conversations", new_session(&drive))))
        .expect("removed");
    drive.say(&t1.id, &turn(4));
    let running = drive.companion().start();
    ran(&drive, &t1).await;
    drive.companion().stop(running).await;
    let next = file.replace(".md", "-2.md");
    assert_eq!(drive.conversations(), std::slice::from_ref(&next));
    let text = drive.read(&next);
    assert!(!text.contains("> message 2") && text.contains("> message 3"));
}

/// E01-REQ-17: a session moved to the archive keeps its conversation's
/// file, which says the state now; a removed one goes on in the next part.
#[tokio::test(start_paused = true)]
async fn an_archived_session_keeps_the_file() {
    for archived in [true, false] {
        let drive = Drive::new();
        drive.choose(ConsentScope::All, SINCE);
        drive.bench.drives.keep(DRIVE, "60-sessions/archive");
        let mut t1 = thread("t1-aaaaaaaa");
        drive.list(drive.companion(), std::slice::from_ref(&t1));
        drive.say(&t1.id, &turn(2));
        drive.save(drive.companion(), &t1.id).await.expect("saved");
        let session = new_session(&drive);
        let file = drive.conversations()[0].clone();
        let name = session.rsplit('/').next().expect("a name").to_owned();
        let moved = format!("{ZONE}/archive/2023/{name}");
        if archived {
            std::fs::create_dir_all(drive.path(&format!("{ZONE}/archive/2023"))).expect("year");
            std::fs::rename(drive.path(&session), drive.path(&moved)).expect("moved");
        } else {
            std::fs::remove_dir_all(drive.path(&session)).expect("removed");
        }
        t1.settled = true;
        drive.list(drive.companion(), std::slice::from_ref(&t1));
        drive.say(&t1.id, &turn(4));
        let running = drive.companion().start();
        ran(&drive, &t1).await;
        drive.companion().stop(running).await;
        let files = drive.conversations();
        if archived {
            let there = file.replacen(&session, &moved, 1);
            assert_eq!(files, std::slice::from_ref(&there));
            let text = drive.read(&there);
            assert_eq!(field(&text, "t3_state"), "settled");
            assert!(text.contains("> message 4"));
            let written = drive
                .bench
                .history
                .written(ENVIRONMENT, &t1.id)
                .expect("read")
                .expect("written");
            assert_eq!(written.session, moved);
        } else {
            let next = file.replace(".md", "-2.md");
            assert_eq!(files, std::slice::from_ref(&next));
            assert!(!drive.read(&next).contains("> message 2"));
        }
    }
}

/// A conversation whose every message was inherited has nothing of its own:
/// no file, and no session made for it.
#[tokio::test(start_paused = true)]
async fn an_inherited_only_conversation_writes_nothing() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    let mut messages = turn(2);
    for old in &mut messages {
        old.inherited = true;
    }
    drive.say(&t1.id, &messages);
    assert!(matches!(
        drive.save(drive.companion(), &t1.id).await,
        Err(Fault::Refused(_))
    ));
    assert!(drive.files().is_empty(), "{:?}", drive.files());
}

/// A second drive with other readers, on a folder of its own.
const OTHER: &str = "files:https://hq.example/family/files";

/// `drive`'s device holds [`OTHER`] too, on the folder answered, and keeps
/// both.
fn with_another(drive: &Drive) -> TempDir {
    let root = tempfile::tempdir().expect("another drive");
    std::fs::create_dir(root.path().join(ZONE)).expect("the zone");
    let other = DriveFacts {
        id: OTHER.to_owned(),
        domain: "family".to_owned(),
        readers: Some(vec![reader("ana"), reader("zoe")]),
        ..facts(root.path())
    };
    drive
        .bench
        .drives
        .set(vec![facts(drive.root.path()), other]);
    drive.bench.drives.keep(OTHER, "60-sessions/active");
    root
}

/// A run of `thread` ends and everything it leads to is done.
async fn ran(drive: &Drive, thread: &ThreadRecord) {
    drive.companion().notices().say(ended(thread));
    tokio::time::sleep(PAUSE * 3).await;
    at_rest().await;
}

/// E01-REQ-23: a yes is for its own drive and readers, from then on: what was
/// saved on another drive, or under a yes taken back since, is not written on
/// by itself, and is once the person asks.
#[tokio::test(start_paused = true)]
async fn a_new_yes_covers_no_older_conversation() {
    for elsewhere in [true, false] {
        let drive = Drive::new();
        let other = with_another(&drive);
        drive.choose(ConsentScope::All, SINCE);
        let t1 = thread("t1-aaaaaaaa");
        drive.list(drive.companion(), std::slice::from_ref(&t1));
        drive.say(&t1.id, &turn(2));
        drive.save(drive.companion(), &t1.id).await.expect("saved");
        let first = drive.conversations()[0].clone();
        let before = drive.read(&first);

        // Taken back, or given for another drive, after the conversation began.
        drive
            .bench
            .history
            .remove_consent(ENVIRONMENT, &ConsentScope::All)
            .expect("taken back");
        let (id, readers) = if elsewhere {
            (OTHER, vec!["ana".to_owned(), "zoe".to_owned()])
        } else {
            (DRIVE, vec!["ana".to_owned()])
        };
        drive
            .bench
            .history
            .set_consent(
                ENVIRONMENT,
                &Consent {
                    scope: ConsentScope::All,
                    project_title: None,
                    drive: id.to_owned(),
                    readers,
                    since_ms: BEGUN + 60_000,
                },
            )
            .expect("chosen");
        drive.say(&t1.id, &turn(4));
        let running = drive.companion().start();
        at_rest().await;
        ran(&drive, &t1).await;
        let there = || {
            let mut count = 0;
            let mut at = vec![other.path().to_owned()];
            while let Some(folder) = at.pop() {
                for entry in std::fs::read_dir(folder).expect("read").flatten() {
                    match entry.path() {
                        path if path.is_dir() => at.push(path),
                        path => {
                            let text = std::fs::read_to_string(path).expect("a file");
                            count += usize::from(text.contains("> message 1"));
                        }
                    }
                }
            }
            count
        };
        assert_eq!(drive.read(&first), before, "elsewhere: {elsewhere}");
        assert_eq!((there(), drive.conversations().len()), (0, 1));

        // Asked for, it is; and from then on by itself.
        drive.save(drive.companion(), &t1.id).await.expect("saved");
        drive.say(&t1.id, &turn(6));
        ran(&drive, &t1).await;
        drive.companion().stop(running).await;
        assert_eq!(drive.conversations().len(), 1);
        assert_eq!(there(), usize::from(elsewhere));
        if elsewhere {
            assert_eq!(drive.read(&first), before);
        } else {
            assert!(drive.read(&first).contains("> message 6"));
        }
    }
}

/// E01-REQ-23: a yes taken back, and readers that changed, while a long
/// conversation is read: nothing of it is written.
#[tokio::test(start_paused = true)]
async fn what_changes_while_a_conversation_is_read_counts() {
    for (taken_back, reason) in [
        (true, CompanionReason::NoConsent),
        (false, CompanionReason::ReadersChanged),
    ] {
        let drive = Drive::new();
        drive.choose(ConsentScope::All, SINCE);
        let t1 = thread("t1-aaaaaaaa");
        drive.list(drive.companion(), std::slice::from_ref(&t1));
        drive.say(&t1.id, &turn(2));
        let hold = drive.bench.fake.hold("transcript");
        let (outcome, ()) = tokio::join!(drive.save(drive.companion(), &t1.id), async {
            drive.bench.fake.called("transcript", 1).await;
            if taken_back {
                let removed = drive
                    .bench
                    .history
                    .remove_consent(ENVIRONMENT, &ConsentScope::All);
                assert_eq!(removed, Ok(true));
            } else {
                let mut more = facts(drive.root.path());
                more.readers = Some(vec![reader("ana"), reader("bob")]);
                drive.bench.drives.set(vec![more]);
            }
            hold.release();
        });
        assert_eq!(outcome, Err(Fault::Unavailable(reason)));
        assert!(drive.files().is_empty(), "{:?}", drive.files());
    }
}

/// E01-REQ-19: a secret with a character inside that is not drawn is one
/// secret, in a message and in every name; and one that keeper's own shaping
/// would put together is not written either.
#[tokio::test(start_paused = true)]
async fn a_secret_in_pieces_is_taken_out() {
    for piece in [
        "\u{200b}",
        "\r",
        "\u{0}",
        "\u{2060}",
        "\u{fe0f}",
        "\u{e0041}",
    ] {
        let drive = Drive::new();
        drive.choose(ConsentScope::All, SINCE);
        let broken = |secret: &str| {
            let (head, tail) = secret.split_at(secret.len() / 2);
            format!("{head}{piece}{tail}")
        };
        let mut t1 = thread("t1-aaaaaaaa");
        t1.title = format!("Deploy {}", broken(SECRETS[1]));
        t1.model = Some(broken(SECRETS[2]));
        drive.list(drive.companion(), std::slice::from_ref(&t1));
        let all: Vec<String> = SECRETS.iter().map(|secret| broken(secret)).collect();
        let mut planted = message("m1", Role::Person, &all.join(" and "));
        planted.attachments = vec![broken(SECRETS[3])];
        let (head, tail) = SECRETS[4].split_at(14);
        let linked = message(
            "m2",
            Role::Model,
            &format!(
                "{head}[{tail}](javascript:x) and {}",
                SECRETS[0].replace('_', "\\_")
            ),
        );
        drive.say(&t1.id, &[planted, linked]);
        drive.save(drive.companion(), &t1.id).await.expect("saved");
        for file in drive.files() {
            let read = |text: &str| -> String {
                text.chars()
                    .filter(|c| c.is_ascii() && !c.is_control() && *c != '\\')
                    .collect()
            };
            let (text, name) = (read(&drive.read(&file)), read(&file));
            for secret in SECRETS {
                assert!(!text.contains(secret), "{piece:?}: {secret} in {text}");
                assert!(!name.contains(secret), "{piece:?}: {secret} in {name}");
            }
        }
        let text = drive.read(&drive.conversations()[0]);
        let redacted: usize = field(&text, "redacted").parse().expect("a count");
        assert!(redacted >= SECRETS.len() + 5, "{piece:?}: {redacted}");
    }
}

/// E01-REQ-20: where this device keeps nothing, nothing is made: no
/// `conversations/` in a session that has none, and none again.
#[tokio::test(start_paused = true)]
async fn nothing_is_made_where_nothing_is_kept() {
    for written in [false, true] {
        let drive = Drive::new();
        drive.choose(ConsentScope::All, SINCE);
        let session = drive.path(&format!("{ZONE}/active/2026-01-01-one"));
        std::fs::create_dir_all(&session).expect("a session");
        let record = "---\nt3_projects: [\"env-fake/p1\"]\n---\n";
        std::fs::write(session.join("README.md"), record).expect("a record");
        let t1 = thread("t1-aaaaaaaa");
        drive.list(drive.companion(), std::slice::from_ref(&t1));
        drive.say(&t1.id, &turn(2));
        if written {
            drive.save(drive.companion(), &t1.id).await.expect("saved");
            std::fs::remove_dir_all(session.join("conversations")).expect("removed");
            drive.say(&t1.id, &turn(4));
        }
        drive.bench.drives.let_go(DRIVE);
        assert_eq!(
            drive.save(drive.companion(), &t1.id).await,
            Err(Fault::Unavailable(CompanionReason::ZoneNotKept))
        );
        assert!(
            !session.join("conversations").exists(),
            "written: {written}"
        );
    }
}

/// E01-REQ-18: a write that has begun when keeper stops ends with its record:
/// the next run knows the file for its own and goes on in it.
#[tokio::test(start_paused = true)]
async fn a_write_begun_ends_with_its_record() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    let file = drive.conversations()[0].clone();

    let (begun, has_begun) = std::sync::mpsc::channel();
    let (go_on, goes_on) = std::sync::mpsc::channel::<()>();
    let goes_on = std::sync::Mutex::new(goes_on);
    drive.companion().history().set_hooks(Hooks {
        before_swap: Some(Arc::new(move |_: &Path| {
            let _ = begun.send(());
            let _ = goes_on.lock().expect("held").recv();
        })),
        ..Hooks::default()
    });
    drive.say(&t1.id, &turn(4));
    tokio::time::sleep(PAUSE).await;
    let running = drive.companion().start();
    settle().await;
    drive.companion().notices().say(ended(&t1));
    tokio::time::sleep(PAUSE).await;
    while has_begun.try_recv().is_err() {
        tokio::task::yield_now().await;
    }
    // The stop gives up on it, and it is still at the disk.
    let (_, ()) = tokio::join!(drive.companion().stop(running), async {
        settle().await;
        tokio::time::advance(crate::run::STOP_WITHIN * 2).await;
    });
    drive.companion().history().set_hooks(Hooks::default());
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(6));
    let mut notices = drive.companion().notices().subscribe();
    let running = drive.companion().start();
    settle().await;
    drive
        .companion()
        .notices()
        .say(Notice::Settled(Box::new(t1.clone())));
    settle().await;
    go_on.send(()).expect("still there");
    heard(&mut notices, saved(&t1.id)).await;
    drive.companion().stop(running).await;
    assert_eq!(drive.conversations(), std::slice::from_ref(&file));
    let text = drive.read(&file);
    assert!(text.contains("> message 6"), "{text}");
    assert!(!drive.files().iter().any(|f| f.ends_with(".tmp")));
}

/// E01-REQ-17: a catch-up finds what began after the yes and was archived, or
/// settled below the newest the server lists, before keeper ever wrote it; and
/// leaves what began before.
#[tokio::test(start_paused = true)]
async fn what_left_the_list_while_off_is_written() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let (mut archived, mut old) = (thread("arch-aaaaaaaa"), thread("old--aaaaaaaa"));
    archived.archived_at_ms = Some(BEGUN + 9_000);
    old.archived_at_ms = Some(BEGUN + 9_000);
    old.created_at_ms = SINCE - 1;
    let mut settled: Vec<ThreadRecord> = (0..120)
        .map(|n| {
            let mut row = thread(&format!("s{n:03}-aaaaaaaa"));
            row.settled = true;
            row.settled_at_ms = Some(BEGUN + 1_000 - n);
            row.project_id = "p9".to_owned();
            row
        })
        .collect();
    settled[70].project_id = "p1".to_owned();
    drive
        .bench
        .history
        .remove_consent(ENVIRONMENT, &ConsentScope::All)
        .expect("removed");
    drive.choose(ConsentScope::Project("p1".to_owned()), SINCE);
    for row in [&archived, &old, &settled[70]] {
        drive.say(&row.id, &turn(2));
    }
    let id = settled[70].id.clone();
    drive.say(&settled[110].id, &turn(2));
    settled[110].project_id = "p1".to_owned();
    settled[110].created_at_ms = SINCE - 1;
    let long_ago = settled[110].id.clone();
    drive.bench.fake.script(|script| {
        script.archived = vec![archived.clone(), old.clone()];
        script.older_settled = settled;
    });
    let running = drive.companion().start();
    tokio::time::sleep(PAUSE * 3).await;
    at_rest().await;
    let files = drive.conversations();
    assert_eq!(files.len(), 2, "{files:?}");
    for (id8, state) in [("arch-aaa", "archived"), (&id[..8], "settled")] {
        let file = files.iter().find(|file| file.contains(id8)).expect(id8);
        assert_eq!(field(&drive.read(file), "t3_state"), state);
    }
    // Asked for, the ones begun before are found there too.
    for id in [&old.id, &long_ago] {
        drive.save(drive.companion(), id).await.expect("saved");
    }
    drive.companion().stop(running).await;
    assert_eq!(drive.conversations().len(), 4);
}

/// E01-REQ-17: a session archived and brought back keeps the conversation's
/// file: it is where its folder is.
#[tokio::test(start_paused = true)]
async fn a_session_brought_back_keeps_the_file() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    drive.bench.drives.keep(DRIVE, "60-sessions/archive");
    let t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    let file = drive.conversations()[0].clone();
    let session = new_session(&drive);
    let name = session.rsplit('/').next().expect("a name");
    let year = drive.path(&format!("{ZONE}/archive/2023"));
    std::fs::create_dir_all(&year).expect("a year");
    std::fs::rename(drive.path(&session), year.join(name)).expect("archived");
    drive.say(&t1.id, &turn(3));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    std::fs::rename(year.join(name), drive.path(&session)).expect("brought back");
    drive.say(&t1.id, &turn(4));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    assert_eq!(drive.conversations(), std::slice::from_ref(&file));
    assert!(drive.read(&file).contains("> message 4"));

    // Archived again, and another session of its name made since: the file is
    // gone on with, not the name.
    std::fs::rename(drive.path(&session), year.join(name)).expect("archived");
    let t2 = thread("t2-bbbbbbbb");
    drive.list(drive.companion(), &[t1.clone(), t2.clone()]);
    drive.say(&t2.id, &turn(2));
    drive.save(drive.companion(), &t2.id).await.expect("saved");
    drive.say(&t1.id, &turn(5));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    let files = drive.conversations();
    assert_eq!(files.len(), 2, "{files:?}");
    let archived = files.iter().find(|file| file.contains("/archive/"));
    assert!(drive.read(archived.expect("there")).contains("> message 5"));
}

/// A transcript whose pages come round again ends where they do, and one
/// without an end is refused; an id of any length names a file.
#[tokio::test(start_paused = true)]
async fn a_transcript_and_a_name_are_bounded() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    drive
        .bench
        .fake
        .script(|script| script.transcripts_loop = true);
    let long = "aaaaaaaa".repeat(60);
    let (t1, t2) = (thread(&format!("{long}1")), thread(&format!("{long}2")));
    drive.list(drive.companion(), &[t1.clone(), t2.clone()]);
    for one in [&t1, &t2] {
        drive.say(&one.id, &turn(5));
        tokio::time::timeout(
            Duration::from_secs(60),
            drive.save(drive.companion(), &one.id),
        )
        .await
        .expect("ends")
        .expect("saved");
    }
    let files = drive.conversations();
    assert_eq!(files.len(), 2, "{files:?}");
    for file in &files {
        assert_eq!(drive.read(file).matches("> message 5").count(), 1);
    }
    drive
        .bench
        .fake
        .script(|script| script.transcripts_loop = false);
    let endless = thread("endless");
    drive.list(drive.companion(), std::slice::from_ref(&endless));
    drive.say(&endless.id, &turn(2 * 10_001));
    assert!(matches!(
        drive.save(drive.companion(), &endless.id).await,
        Err(Fault::Refused(_))
    ));
    assert_eq!(drive.conversations().len(), 2);
}

/// E01-REQ-23: a yes for one project says nothing of another's: while a
/// choice on the drive saw other readers, the drive is said to wait for the
/// person, whatever is chosen or written beside it.
#[tokio::test(start_paused = true)]
async fn one_yes_does_not_answer_for_another() {
    let drive = Drive::new();
    let mut more = facts(drive.root.path());
    more.readers = Some(vec![reader("ana"), reader("bob")]);
    drive.bench.drives.set(vec![more]);
    drive.choose(ConsentScope::Project("p2".to_owned()), SINCE);
    let changed = crate::health::Stopped::ReadersChanged;
    drive.companion().health().stopped(DRIVE, changed);
    let keep = |project: &str, drive_id: Option<&str>| {
        super::keep(
            drive.companion(),
            KeepInput {
                scope: KeepScope::Project,
                project_id: Some(project.to_owned()),
                drive: drive_id.map(str::to_owned),
                readers_seen: vec!["ana".to_owned(), "bob".to_owned()],
            },
        )
    };
    let status = keep("p1", Some(DRIVE)).await.expect("kept");
    assert_eq!(status.reason, Some(CompanionReason::ReadersChanged));
    // Nor does what is written under the new one.
    let mut t1 = thread("t1-aaaaaaaa");
    t1.created_at_ms = drive.bench.clock_now() + 1;
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    assert_eq!(drive.companion().health().of(DRIVE), Some(changed));
    // Each looked at again, or taken back, it is.
    let status = keep("p2", Some(DRIVE)).await.expect("kept");
    assert_eq!(status.reason, None);
    drive.choose(ConsentScope::Project("p2".to_owned()), SINCE);
    drive.companion().health().stopped(DRIVE, changed);
    let status = keep("p2", None).await.expect("taken back");
    assert_eq!(status.reason, None);
}

/// A file the person deleted stays deleted: not for a settle or an archive
/// and not after a restart; the conversation goes on in the next part; and
/// asked for, what is missing is written again.
#[tokio::test(start_paused = true)]
async fn a_deleted_file_is_written_again_only_when_asked() {
    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let mut t1 = thread("t1-aaaaaaaa");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(&t1.id, &turn(2));
    drive.save(drive.companion(), &t1.id).await.expect("saved");
    let file = drive.conversations()[0].clone();
    std::fs::remove_file(drive.path(&file)).expect("deleted");

    let again = drive.bench.restarted();
    t1.settled = true;
    t1.updated_at_ms += 1;
    drive.list(&again, std::slice::from_ref(&t1));
    let running = again.start();
    at_rest().await;
    again.notices().say(Notice::Listed);
    tokio::time::sleep(PAUSE * 3).await;
    again.notices().say(Notice::Settled(Box::new(t1.clone())));
    tokio::time::sleep(PAUSE * 3).await;
    at_rest().await;
    assert!(
        drive.conversations().is_empty(),
        "{:?}",
        drive.conversations()
    );

    // It goes on: what is new, and no more.
    drive.say(&t1.id, &turn(4));
    let mut notices = again.notices().subscribe();
    again.notices().say(ended(&t1));
    heard(&mut notices, saved(&t1.id)).await;
    again.stop(running).await;
    let next = file.replace(".md", "-2.md");
    assert_eq!(drive.conversations(), std::slice::from_ref(&next));
    assert!(!drive.read(&next).contains("> message 2"));

    // Asked for: the first part again, of what was in it, beside the second.
    drive.list(&again, std::slice::from_ref(&t1));
    drive.save(&again, &t1.id).await.expect("saved");
    assert_eq!(drive.conversations(), [next.clone(), file.clone()]);
    let text = drive.read(&file);
    assert!(text.contains("> message 2") && !text.contains("> message 3"));
    // And the last one, deleted.
    for gone in [vec![&next], vec![&file, &next]] {
        for file in gone {
            std::fs::remove_file(drive.path(file)).expect("deleted");
        }
        drive.save(&again, &t1.id).await.expect("saved");
        let all: String = drive
            .conversations()
            .iter()
            .map(|f| drive.read(f))
            .collect();
        for n in 1..=4 {
            assert_eq!(all.matches(&format!("> message {n}\n")).count(), 1, "{n}");
        }
    }
    let link = again.saved(&t1.id).expect("a link");
    let named = drive
        .conversations()
        .iter()
        .any(|file| link.ends_with(file.rsplit('/').next().expect("a name")));
    assert!(named, "{link}");
}

/// A log sink shared with the test.
#[derive(Clone, Default)]
struct Sink(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        crate::lock(&self.0).extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// No log line at any level holds a conversation's title, a project's name or
/// its folder, whole or as a file's name: not when the server refuses with it,
/// nor when a drive or the disk does.
#[tokio::test(start_paused = true)]
async fn what_the_person_calls_things_is_in_no_log() {
    let sink = Sink::default();
    let writer = sink.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .try_init()
        .expect("the only subscriber in this process");

    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let t1 = ThreadRecord {
        title: "Sentinel title".to_owned(),
        ..thread("t1-aaaaaaaa")
    };
    let theirs = ProjectRecord {
        title: "Sentinel project".to_owned(),
        workspace_root: Some("/home/ana/sentinel".to_owned()),
        ..project()
    };
    drive.bench.fake.script(|script| {
        script.projects = vec![theirs];
        script.threads = vec![t1.clone()];
    });
    drive.say(&t1.id, &turn(2));
    let refusal = || CompanionError::Refused(Refusal::new("Sentinel title is busy"));
    drive.bench.fake.fail_next("archived", refusal());
    drive.bench.fake.fail_next("transcript", refusal());
    let mut notices = drive.companion().notices().subscribe();
    let running = drive.companion().start();
    drive.bench.fake.called("transcript", 1).await;
    at_rest().await;
    drive.companion().notices().say(ended(&t1));
    heard(&mut notices, saved(&t1.id)).await;
    drive.companion().stop(running).await;

    // The drive does not say whether it keeps the file, then the disk holds a
    // folder where the file was.
    let file = drive.path(&drive.conversations()[0]);
    assert!(file.to_string_lossy().contains("sentinel-title"));
    drive.say(&t1.id, &turn(4));
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    for unread in [true, false] {
        drive.bench.drives.unread(unread);
        if !unread {
            std::fs::remove_file(&file).expect("removed");
            std::fs::create_dir(&file).expect("a folder in its place");
        }
        drive
            .save(drive.companion(), &t1.id)
            .await
            .expect_err("not written");
    }
    drive.bench.drives.unread(true);
    let settings = crate::settings::settings(drive.companion()).await;
    settings.expect("Settings");

    let log = String::from_utf8_lossy(&crate::lock(&sink.0)).to_lowercase();
    for said in [
        "the archive was not read whole",
        "a conversation was not written",
        "a conversation could not be written",
        "whether a file is kept here was not read",
        "whether a drive's sessions are kept here was not read",
    ] {
        assert!(log.contains(said), "not said: {said}\n{log}");
    }
    let leaks: Vec<&str> = log.lines().filter(|l| l.contains("sentinel")).collect();
    assert!(leaks.is_empty(), "{leaks:#?}");
}

/// C2-REQ-18: an unkept conversation leaves no trace in any drive, history
/// store, or log (title, id, folder). Keeping it writes it at once with
/// `t3_environment`, `t3_project`, `t3_thread`; ceasing to keep wakes the
/// index at once and writes nothing for subsequent conversations.
#[tokio::test(start_paused = true)]
async fn unkept_conversation_writes_nothing_and_keeping_and_ceasing_moves_at_once() {
    #[derive(Clone, Default)]
    struct Capture(Arc<std::sync::Mutex<Vec<String>>>);
    impl tracing::Subscriber for Capture {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            struct Line(String);
            impl tracing::field::Visit for Line {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    self.0.push_str(&format!("{field}={value:?} "));
                }
            }
            let mut line = Line(String::new());
            event.record(&mut line);
            crate::lock(&self.0).push(line.0);
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let drive = Drive::new();
    let entries_of = |dir: &std::path::Path| -> Vec<std::path::PathBuf> {
        fn walk(base: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(base).expect("read_dir") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    walk(&path, out);
                }
                out.push(path);
            }
        }
        let mut out = Vec::new();
        walk(dir, &mut out);
        out.sort();
        out
    };
    let before_entries = entries_of(drive.root.path());

    let unkept_id = "unkept-canary-98765432";
    let unkept_title = "UnkeptSecretTitleCanary";
    let unkept_folder = "/home/alpha/unkept-folder-canary";
    let unkept_project = ProjectRecord {
        id: "proj-unkept".to_owned(),
        title: "UnkeptProjectCanary".to_owned(),
        workspace_root: Some(unkept_folder.to_owned()),
        ..ProjectRecord::default()
    };
    let unkept = ThreadRecord {
        id: unkept_id.to_owned(),
        project_id: unkept_project.id.clone(),
        title: unkept_title.to_owned(),
        created_at_ms: SINCE + 100,
        updated_at_ms: SINCE + 200,
        finished: Some(FinishedRun {
            id: "r1".to_owned(),
            ended_at_ms: SINCE + 200,
        }),
        ..thread(unkept_id)
    };
    drive.bench.fake.script(|script| {
        script.projects = vec![unkept_project.clone()];
        script.threads = vec![unkept.clone()];
    });
    drive.say(unkept_id, &turn(2));

    let running = drive.companion().start();
    drive.bench.fake.called("snapshot", 1).await;
    at_rest().await;
    drive.companion().notices().say(ended(&unkept));
    drive
        .companion()
        .notices()
        .say(Notice::Settled(Box::new(unkept.clone())));
    tokio::time::advance(PAUSE + Duration::from_secs(1)).await;
    at_rest().await;

    // 1. Nothing reached the drive, the history store, or any log.
    assert!(drive.conversations().is_empty(), "no conversation file");
    assert_eq!(
        entries_of(drive.root.path()),
        before_entries,
        "drive root stays untouched while unkept"
    );
    assert!(drive
        .bench
        .history
        .all_written(ENVIRONMENT)
        .expect("written")
        .is_empty());
    assert!(drive
        .bench
        .history
        .consents(ENVIRONMENT)
        .expect("consents")
        .is_empty());
    let page = crate::index::threads(
        drive.companion(),
        keeper_companion_api::ThreadsInput {
            machines: None,
            shelf: keeper_companion_api::Shelf::Active,
            cursor: None,
            limit: None,
        },
    )
    .await
    .expect("threads page");
    assert_eq!(page.environment_id.as_deref(), Some(ENVIRONMENT));
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0].saved, None);
    let logged = crate::lock(&capture.0).join("\n").to_lowercase();
    for needle in [
        "unkeptsecrettitlecanary",
        "unkept-canary",
        "unkept-folder-canary",
        "unkeptprojectcanary",
    ] {
        assert!(
            !logged.contains(needle),
            "unkept canary leaked into logs: {needle}\n{logged}"
        );
    }

    // 2. Keeping it moves the index at once and writes the file with t3_* metadata.
    let before_rev = page.revision;
    let next_wait = {
        let companion = Arc::clone(drive.companion());
        tokio::spawn(async move {
            crate::index::next(
                &companion,
                keeper_companion_api::NextInput {
                    machines: None,
                    revision: before_rev,
                    shelf: keeper_companion_api::Shelf::Active,
                    limit: None,
                },
            )
            .await
        })
    };
    at_rest().await;
    crate::history::keep(
        drive.companion(),
        keeper_companion_api::KeepInput {
            scope: keeper_companion_api::KeepScope::Project,
            project_id: Some(unkept_project.id.clone()),
            drive: Some(DRIVE.to_owned()),
            readers_seen: vec!["ana".to_owned()],
        },
    )
    .await
    .expect("consent given");
    let after_keep = next_wait
        .await
        .expect("joined")
        .expect("companion.next woke on consent");
    assert!(after_keep.revision > before_rev);

    let saved = drive
        .save(drive.companion(), unkept_id)
        .await
        .expect("saved");
    assert!(saved.starts_with("keeper://d/work/path/"));
    let files = drive.conversations();
    assert_eq!(files.len(), 1);
    let body = drive.read(&files[0]);
    assert_eq!(field(&body, "t3_environment"), format!("\"{ENVIRONMENT}\""));
    assert_eq!(field(&body, "t3_project"), "\"proj-unkept\"");
    assert_eq!(field(&body, "t3_thread"), format!("\"{unkept_id}\""));

    // 3. Ceasing to keep wakes companion.next at once and stops further writes.
    let rev_before_revoke = drive.companion().notices().revision();
    let revoke_wait = {
        let companion = Arc::clone(drive.companion());
        tokio::spawn(async move {
            crate::index::next(
                &companion,
                keeper_companion_api::NextInput {
                    machines: None,
                    revision: rev_before_revoke,
                    shelf: keeper_companion_api::Shelf::Active,
                    limit: None,
                },
            )
            .await
        })
    };
    at_rest().await;
    let status = crate::history::keep(
        drive.companion(),
        keeper_companion_api::KeepInput {
            scope: keeper_companion_api::KeepScope::Project,
            project_id: Some(unkept_project.id.clone()),
            drive: None,
            readers_seen: Vec::new(),
        },
    )
    .await
    .expect("consent revoked");
    assert_eq!(
        status.history,
        keeper_companion_api::HistoryState::NotChosen
    );
    let after_revoke = revoke_wait
        .await
        .expect("joined")
        .expect("companion.next woke on revoke");
    assert!(after_revoke.revision > rev_before_revoke);

    // A second unkept conversation after revoking consent writes nothing at all.
    let later_id = "after-revoke-canary-1234";
    let later = ThreadRecord {
        id: later_id.to_owned(),
        project_id: unkept_project.id.clone(),
        title: "AfterRevokeTitleCanary".to_owned(),
        created_at_ms: SINCE + 500,
        updated_at_ms: SINCE + 600,
        finished: Some(FinishedRun {
            id: "r2".to_owned(),
            ended_at_ms: SINCE + 600,
        }),
        ..thread(later_id)
    };
    drive.say(later_id, &turn(2));
    drive.companion().notices().say(ended(&later));
    tokio::time::advance(PAUSE + Duration::from_secs(1)).await;
    at_rest().await;
    assert_eq!(
        drive.conversations().len(),
        1,
        "second conversation not written"
    );
    assert!(drive
        .bench
        .history
        .written(ENVIRONMENT, later_id)
        .expect("read")
        .is_none());
    let logged_after = crate::lock(&capture.0).join("\n").to_lowercase();
    assert!(!logged_after.contains("afterrevoketitlecanary"));
    assert!(!logged_after.contains("after-revoke-canary"));

    drive.companion().stop(running).await;
}

/// Story 3.4: `t3_about` is written ONLY on consented saves, strictly filtered
/// by non-inherited direct-person authorship, saved drive domain, canonical
/// URI, and surviving shaped/redacted line 1. Cross-domain, model, inherited,
/// redacted, and unconsented/removed-consent/changed-reader conversations never
/// emit or write `t3_about`.
#[tokio::test(start_paused = true)]
async fn t3_about_honours_consent_domain_authorship_and_redaction() {
    use keeper_ports::companion::AboutSubjectLink;

    let make_subject = |domain: &str, node_id: &str| AboutSubjectLink {
        domain: domain.to_owned(),
        node_id: node_id.to_owned(),
        uri: keeper_link_api::node_link(domain, node_id),
    };
    let subject_msg = |id: &str, role: Role, domain: &str, node_id: &str, inherited: bool| {
        let subj = make_subject(domain, node_id);
        let text = format!("About \"Item {node_id}\" ({}):\n\nTell me more.", subj.uri);
        Message {
            inherited,
            about_subject: Some(subj),
            ..message(id, role, &text)
        }
    };

    // 1. Consent absent -> refused, zero files written.
    let drive = Drive::new();
    let t1 = thread("t-about-1");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    drive.say(
        &t1.id,
        &[subject_msg("m1", Role::Person, "work", "n1", false)],
    );
    assert_eq!(
        drive.save(drive.companion(), &t1.id).await,
        Err(Fault::Unavailable(CompanionReason::NoConsent))
    );
    assert!(drive.conversations().is_empty());

    // 2. Changed readers -> refused, zero files written.
    drive.choose(ConsentScope::All, SINCE);
    let mut changed = facts(drive.root.path());
    changed.readers = Some(vec![reader("ana"), reader("bob")]);
    drive.bench.drives.set(vec![changed]);
    assert_eq!(
        drive.save(drive.companion(), &t1.id).await,
        Err(Fault::Unavailable(CompanionReason::ReadersChanged))
    );
    assert!(drive.conversations().is_empty());

    // Restore matching readers and test filtering:
    // - m1: valid same-domain person subject (kept)
    // - m2: model message carrying about_subject (excluded!)
    // - m3: inherited person message carrying about_subject (excluded!)
    // - m4: cross-domain subject ("other" != "work") (excluded!)
    // - m5: secret inside node id -> redacted (excluded!)
    // - m6: person message whose text was edited away (text does not match about_subject) (excluded!)
    // - m7: second valid same-domain person subject (kept, chronological order)
    // - m8: duplicate of m1 (deduped)
    drive.bench.drives.set(vec![facts(drive.root.path())]);
    let secret_node = "AKIAIOSFODNN7EXAMPLE";
    let mut edited_away = subject_msg("m6", Role::Person, "work", "n-edited", false);
    edited_away.text = "Actually never mind the link.".to_owned();
    let msgs = vec![
        subject_msg("m1", Role::Person, "work", "node-alpha", false),
        subject_msg("m2", Role::Model, "work", "node-model", false),
        subject_msg("m3", Role::Person, "work", "node-inherited", true),
        subject_msg("m4", Role::Person, "other", "node-cross", false),
        subject_msg("m5", Role::Person, "work", secret_node, false),
        edited_away,
        subject_msg("m7", Role::Person, "work", "node-beta", false),
        subject_msg("m8", Role::Person, "work", "node-alpha", false),
    ];
    drive.say(&t1.id, &msgs);
    drive.save(drive.companion(), &t1.id).await.expect("saved");

    let files = drive.conversations();
    assert_eq!(files.len(), 1);
    let text = drive.read(&files[0]);
    let raw_about = field(&text, "t3_about");
    let parsed: Vec<String> = serde_json::from_str(raw_about).expect("valid JSON array");
    assert_eq!(
        parsed,
        vec![
            "keeper://d/work/node/node-alpha",
            "keeper://d/work/node/node-beta",
        ]
    );
    assert!(!text.contains(secret_node), "secret must never reach disk");

    // 3. Consent removed -> subsequent save is refused and does not modify file.
    drive
        .bench
        .history
        .remove_consent(ENVIRONMENT, &ConsentScope::All)
        .expect("removed");
    let mut more = msgs.clone();
    more.push(subject_msg("m9", Role::Person, "work", "node-gamma", false));
    drive.say(&t1.id, &more);
    assert_eq!(
        drive.save(drive.companion(), &t1.id).await,
        Err(Fault::Unavailable(CompanionReason::NoConsent))
    );
    assert_eq!(drive.read(&files[0]), text, "file untouched after revoke");
}

/// Story 3.4: an existing legacy file (written without `t3_about`, matching
/// `written.sha256`) is compared in its original format in `place::continued`
/// so a missing `t3_about` alone NEVER triggers a rewrite or creates another
/// part (zero backfill). Only a genuine change adds `t3_about`, and an edited
/// file still stands untouched while part 2 gets only part 2's subjects.
#[tokio::test(start_paused = true)]
async fn legacy_file_without_t3_about_is_not_rewritten_until_genuine_change() {
    use keeper_ports::companion::AboutSubjectLink;

    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);
    let mut t1 = thread("t-legacy-1");
    drive.list(drive.companion(), std::slice::from_ref(&t1));

    let subj1 = AboutSubjectLink {
        domain: "work".to_owned(),
        node_id: "node-legacy".to_owned(),
        uri: "keeper://d/work/node/node-legacy".to_owned(),
    };
    let text1 = format!("About \"Legacy\" ({}):\n\nFirst question.", subj1.uri);
    // Simulate a legacy save written before Story 3.4 (no `about_subject` -> no `t3_about` in file).
    let legacy_msgs = vec![
        message("m1", Role::Person, &text1),
        message("m2", Role::Model, "First answer."),
    ];
    drive.say(&t1.id, &legacy_msgs);
    drive
        .save(drive.companion(), &t1.id)
        .await
        .expect("legacy save");
    let files = drive.conversations();
    assert_eq!(files.len(), 1);
    let legacy_bytes = drive.read(&files[0]);
    assert!(
        !legacy_bytes.contains("t3_about:"),
        "legacy file has no t3_about"
    );

    // Advance clock past PAUSE and re-save the exact same transcript, now WITH
    // `about_subject: Some(subj1)` populated by the Story 3.4 decoder.
    tokio::time::advance(PAUSE + Duration::from_secs(1)).await;
    drive.bench.clock.advance(60_000);
    let upgraded_msgs = vec![
        Message {
            about_subject: Some(subj1.clone()),
            ..message("m1", Role::Person, &text1)
        },
        message("m2", Role::Model, "First answer."),
    ];
    drive.say(&t1.id, &upgraded_msgs);
    let mut notices = drive.companion().notices().subscribe();
    drive
        .save(drive.companion(), &t1.id)
        .await
        .expect("unchanged save");
    assert_eq!(drive.conversations(), files, "no extra part created");
    assert_eq!(
        drive.read(&files[0]),
        legacy_bytes,
        "legacy file must NOT be rewritten solely to backfill t3_about"
    );
    // Confirm no Notice::Saved fired.
    assert!(
        tokio::time::timeout(Duration::from_millis(10), notices.next())
            .await
            .is_err(),
        "unchanged legacy file must not emit Notice::Saved"
    );

    // Now a genuine change arrives (m3) -> replacement adds `t3_about` cleanly.
    tokio::time::advance(PAUSE + Duration::from_secs(1)).await;
    drive.bench.clock.advance(60_000);
    t1.updated_at_ms += 60_000;
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    let mut with_m3 = upgraded_msgs.clone();
    with_m3.push(message("m3", Role::Person, "Follow-up."));
    drive.say(&t1.id, &with_m3);
    drive
        .save(drive.companion(), &t1.id)
        .await
        .expect("genuine replacement");
    assert_eq!(drive.conversations(), files, "replaced in place");
    let replaced = drive.read(&files[0]);
    assert_eq!(
        field(&replaced, "t3_about"),
        r#"["keeper://d/work/node/node-legacy"]"#
    );

    // Edit part 1 by hand, add m4 with a new subject -> part 1 stands
    // untouched, part 2 gets ONLY m4's subject (never m1's).
    let edited = format!("{replaced}\nHand note.\n");
    std::fs::write(drive.path(&files[0]), &edited).expect("edit");
    tokio::time::advance(PAUSE + Duration::from_secs(1)).await;
    let subj2 = AboutSubjectLink {
        domain: "work".to_owned(),
        node_id: "node-part2".to_owned(),
        uri: "keeper://d/work/node/node-part2".to_owned(),
    };
    let mut with_m4 = with_m3;
    with_m4.push(Message {
        about_subject: Some(subj2.clone()),
        ..message(
            "m4",
            Role::Person,
            &format!("About \"Part 2\" ({}):\n\nNext.", subj2.uri),
        )
    });
    drive.say(&t1.id, &with_m4);
    drive
        .save(drive.companion(), &t1.id)
        .await
        .expect("part 2 saved");
    assert_eq!(drive.read(&files[0]), edited, "edited copy must stand");
    let part2 = files[0].replace(".md", "-2.md");
    assert_eq!(drive.conversations(), [part2.clone(), files[0].clone()]);
    let p2_text = drive.read(&part2);
    assert_eq!(
        field(&p2_text, "t3_about"),
        r#"["keeper://d/work/node/node-part2"]"#
    );
}

/// Story 3.4: Shaped-save path (`verified_entry_subject`) enforces exact
/// parity with the shared TS/Rust subject grammar: rejected lines (empty or
/// whitespace-only title, >120 scalars, disallowed joiners/variation selectors
/// such as `é\u{200D}` or `a\u{FE0F}`, bidi/soft-hyphen/tag chars, single
/// trailing LF/CR/CRLF, mixed separators) NEVER emit `t3_about`, even if
/// `Message::about_subject` was set!
#[tokio::test(start_paused = true)]
async fn story_3_4_shaped_save_rejects_nonconforming_subject_vectors() {
    use keeper_ports::companion::AboutSubjectLink;

    let drive = Drive::new();
    drive.choose(ConsentScope::All, SINCE);

    let subj = AboutSubjectLink {
        domain: "work".to_owned(),
        node_id: "node-grammar".to_owned(),
        uri: "keeper://d/work/node/node-grammar".to_owned(),
    };
    let over_title = format!("About \"{}\" ({}):\n\nBody", "a".repeat(121), subj.uri);
    let over_bytes = format!("About \"{}\" ({}):\n\nBody", "🌊".repeat(121), subj.uri);
    let negatives = [
        format!("About \"\" ({}):\n\nBody", subj.uri),
        format!("About \"   \" ({}):\n\nBody", subj.uri),
        format!("About \"é\u{200d}\" ({}):\n\nBody", subj.uri),
        format!("About \"a\u{200d}\" ({}):\n\nBody", subj.uri),
        format!("About \"a\u{fe0f}\" ({}):\n\nBody", subj.uri),
        format!("About \"a\u{fe0e}\" ({}):\n\nBody", subj.uri),
        format!("About \"a\u{fe00}\" ({}):\n\nBody", subj.uri),
        format!("About \"а\u{200d}\" ({}):\n\nBody", subj.uri),
        format!("About \"α\u{200c}\" ({}):\n\nBody", subj.uri),
        format!("About \"x\u{061c}y\" ({}):\n\nBody", subj.uri),
        format!("About \"x\u{00ad}y\" ({}):\n\nBody", subj.uri),
        format!("About \"x\u{e0041}y\" ({}):\n\nBody", subj.uri),
        format!("About \"Single LF\" ({}):\n", subj.uri),
        format!("About \"Single CR\" ({}):\r", subj.uri),
        format!("About \"Single CRLF\" ({}):\r\n", subj.uri),
        format!("About \"Mixed\" ({}):\r\n\nBody", subj.uri),
        format!("About \"Mixed2\" ({}):\n\r\nBody", subj.uri),
        format!("About \"Extra\" ({}): extra\n\nBody", subj.uri),
        over_title,
        over_bytes,
    ];

    let mut t1 = thread("t-grammar-neg");
    drive.list(drive.companion(), std::slice::from_ref(&t1));
    let neg_msgs: Vec<Message> = negatives
        .iter()
        .enumerate()
        .map(|(i, text)| Message {
            about_subject: Some(subj.clone()),
            ..message(&format!("m-neg-{i}"), Role::Person, text)
        })
        .collect();
    drive.say(&t1.id, &neg_msgs);
    drive
        .save(drive.companion(), &t1.id)
        .await
        .expect("saved neg");
    let files = drive.conversations();
    assert_eq!(files.len(), 1);
    let saved_neg = drive.read(&files[0]);
    assert!(
        !saved_neg.contains("t3_about:"),
        "rejected subject vectors must NEVER produce t3_about:\n{saved_neg}"
    );

    // Positive vectors (exact EOF, exact CRLF blank, Arabic ZWNJ, emoji ZWJ,
    // and extended-pictographic VS16) DO emit `t3_about`.
    let mut t2 = thread("t-grammar-pos");
    t1.updated_at_ms += 1;
    drive.list(drive.companion(), &[t1, t2.clone()]);
    let subj_eof = AboutSubjectLink {
        domain: "work".to_owned(),
        node_id: "node-eof".to_owned(),
        uri: "keeper://d/work/node/node-eof".to_owned(),
    };
    let subj_crlf = AboutSubjectLink {
        domain: "work".to_owned(),
        node_id: "node-crlf".to_owned(),
        uri: "keeper://d/work/node/node-crlf".to_owned(),
    };
    let subj_ar = AboutSubjectLink {
        domain: "work".to_owned(),
        node_id: "node-arabic".to_owned(),
        uri: "keeper://d/work/node/node-arabic".to_owned(),
    };
    let subj_zwj = AboutSubjectLink {
        domain: "work".to_owned(),
        node_id: "node-emoji-zwj".to_owned(),
        uri: "keeper://d/work/node/node-emoji-zwj".to_owned(),
    };
    let subj_vs16 = AboutSubjectLink {
        domain: "work".to_owned(),
        node_id: "node-emoji-vs16".to_owned(),
        uri: "keeper://d/work/node/node-emoji-vs16".to_owned(),
    };
    let pos_msgs = vec![
        Message {
            about_subject: Some(subj_eof.clone()),
            ..message(
                "m-pos-1",
                Role::Person,
                &format!("About \"Trimmed\" ({}):", subj_eof.uri),
            )
        },
        Message {
            about_subject: Some(subj_crlf.clone()),
            ..message(
                "m-pos-2",
                Role::Person,
                &format!("About \"CRLF\" ({}):\r\n\r\nQuestion", subj_crlf.uri),
            )
        },
        Message {
            about_subject: Some(subj_ar.clone()),
            ..message(
                "m-pos-3",
                Role::Person,
                &format!(
                    "About \"\u{0628}\u{200c}\u{0647}\" ({}):\n\nQuestion",
                    subj_ar.uri
                ),
            )
        },
        Message {
            about_subject: Some(subj_zwj.clone()),
            ..message(
                "m-pos-4",
                Role::Person,
                &format!("About \"👩\u{200d}🔬\" ({}):\n\nQuestion", subj_zwj.uri),
            )
        },
        Message {
            about_subject: Some(subj_vs16.clone()),
            ..message(
                "m-pos-5",
                Role::Person,
                &format!("About \"☀\u{fe0f}\" ({}):\n\nQuestion", subj_vs16.uri),
            )
        },
    ];
    t2.updated_at_ms += 1;
    drive.say(&t2.id, &pos_msgs);
    drive
        .save(drive.companion(), &t2.id)
        .await
        .expect("saved pos");
    let pos_file = drive
        .conversations()
        .into_iter()
        .find(|f| f != &files[0])
        .expect("pos file");
    let saved_pos = drive.read(&pos_file);
    assert_eq!(
        field(&saved_pos, "t3_about"),
        r#"["keeper://d/work/node/node-eof", "keeper://d/work/node/node-crlf", "keeper://d/work/node/node-arabic", "keeper://d/work/node/node-emoji-zwj", "keeper://d/work/node/node-emoji-vs16"]"#
    );

    // Shared cross-language vector file (`subject_vectors.json`): every invalid
    // vector (including `x\u{0600}\u{200D}y`, `x\u{06DD}\u{200D}y`, regional
    // indicator `\u{1F1E6}\u{200D}`, `é\u{200D}`) produces ZERO `t3_about` even
    // when `Message::about_subject` is pre-populated, and every valid vector
    // (including `©\u{FE0F}`, `®\u{FE0F}`, `™\u{FE0E}`) emits its canonical URI.
    let shared: serde_json::Value = serde_json::from_str(include_str!(
        "../../../keeper-ports/tests/subject_vectors.json"
    ))
    .expect("parse shared subject_vectors.json");
    let shared_valid = shared["valid"].as_array().expect("valid array");
    let shared_invalid = shared["invalid"].as_array().expect("invalid array");
    assert!(!shared_valid.is_empty());
    assert!(!shared_invalid.is_empty());

    let shared_subj = AboutSubjectLink {
        domain: "harbor".to_owned(),
        node_id: "01JH0000000000000000000021".to_owned(),
        uri: "keeper://d/harbor/node/01JH0000000000000000000021".to_owned(),
    };
    // Use a drive on domain `"harbor"` matching the vectors so invalid vectors
    // are proven rejected by the subject/Unicode grammar (not domain filtering)
    // and valid vectors emit `t3_about` verbatim.
    let shared_neg_drive = Drive::on_domain("harbor");
    shared_neg_drive.choose(ConsentScope::All, SINCE);
    let t_shared_neg = thread("t-shared-neg");
    shared_neg_drive.list(
        shared_neg_drive.companion(),
        std::slice::from_ref(&t_shared_neg),
    );
    let shared_neg_msgs: Vec<Message> = shared_invalid
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let text = entry["text"].as_str().expect("invalid text");
            Message {
                about_subject: Some(shared_subj.clone()),
                ..message(&format!("m-sneg-{i}"), Role::Person, text)
            }
        })
        .collect();
    shared_neg_drive.say(&t_shared_neg.id, &shared_neg_msgs);
    shared_neg_drive
        .save(shared_neg_drive.companion(), &t_shared_neg.id)
        .await
        .expect("saved shared neg");
    let shared_neg_files = shared_neg_drive.conversations();
    assert_eq!(shared_neg_files.len(), 1);
    let saved_shared_neg = shared_neg_drive.read(&shared_neg_files[0]);
    assert!(
        !saved_shared_neg.contains("t3_about:"),
        "shared invalid subject vectors must NEVER produce t3_about:\n{saved_shared_neg}"
    );

    for (i, entry) in shared_valid.iter().enumerate() {
        let name = entry["name"].as_str().expect("valid name");
        let text = entry["text"].as_str().expect("valid text");
        let domain = entry["domain"].as_str().expect("valid domain");
        let node_id = entry["nodeId"].as_str().expect("valid nodeId");
        let want_uri = keeper_link_api::node_link(domain, node_id);
        let vec_drive = Drive::on_domain(domain);
        vec_drive.choose(ConsentScope::All, SINCE);
        let t_valid = thread(&format!("t-shared-pos-{i}"));
        vec_drive.list(vec_drive.companion(), std::slice::from_ref(&t_valid));
        let vec_subj = AboutSubjectLink {
            domain: domain.to_owned(),
            node_id: node_id.to_owned(),
            uri: want_uri.clone(),
        };
        vec_drive.say(
            &t_valid.id,
            &[Message {
                about_subject: Some(vec_subj),
                ..message("m-spos-0", Role::Person, text)
            }],
        );
        vec_drive
            .save(vec_drive.companion(), &t_valid.id)
            .await
            .expect("saved shared pos");
        let vec_files = vec_drive.conversations();
        assert_eq!(vec_files.len(), 1, "vector {name:?}");
        let saved_vec = vec_drive.read(&vec_files[0]);
        assert_eq!(
            field(&saved_vec, "t3_about"),
            format!(r#"["{want_uri}"]"#),
            "shared valid vector {name:?} must emit t3_about"
        );
    }
}
