//! The `.keeper/agents.db` session index over real session logs (story 89.5,
//! AD-365, NFR-116, R62, R121): answering queries with the logs gone,
//! incremental refresh, epoch fencing, and bounded chunk reads.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use keeper_agents::id::{OwnedUserId, UserId};
use keeper_agents::label::{Integrity, Label, Readers};
use keeper_agents::log::writer::ChunkWriter;
use keeper_agents::log::{
    ClaimAction, ClaimBody, HostSlug, LineBody, LogLine, RunBody, RunState, UserBody, LINE_VERSION,
};
use keeper_sessions::index::Index;
use ulid::Ulid;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("keeper-agents-index-{}", Ulid::new()));
        fs::create_dir_all(&dir).expect("scratch");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn host(slug: &str) -> HostSlug {
    HostSlug::new(slug).expect("host")
}

fn user(id: &str) -> OwnedUserId {
    UserId::parse(id).expect("user")
}

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 9, 30).expect("date")
}

/// A line whose id sorts with its time, as a monotonic generator's would.
fn line(slug: &str, epoch: u64, ts: DateTime<Utc>, seq: u64, body: LineBody) -> LogLine {
    LogLine {
        v: LINE_VERSION,
        id: Ulid::from_parts(ts.timestamp_millis() as u64, u128::from(seq)),
        parent: None,
        ts,
        host: host(slug),
        epoch,
        claim: Some(format!("$claim{epoch}")),
        matrix_event: None,
        body,
    }
}

fn user_line(slug: &str, epoch: u64, ts: DateTime<Utc>, seq: u64, text: &str) -> LogLine {
    line(
        slug,
        epoch,
        ts,
        seq,
        LineBody::User(UserBody {
            sender: user("@tgorka:h"),
            text: text.to_owned(),
            attachments: Vec::new(),
        }),
    )
}

fn claim_line(slug: &str, epoch: u64, ts: DateTime<Utc>, seq: u64, event: &str) -> LogLine {
    let mut line = line(
        slug,
        epoch,
        ts,
        seq,
        LineBody::Claim(ClaimBody {
            epoch,
            action: ClaimAction::Acquired,
            from_host: None,
            claim_event: event.to_owned(),
            server_ts: ts.to_rfc3339(),
        }),
    );
    line.claim = Some(event.to_owned());
    line
}

fn chunk_path(session: &Path, name: &str) -> PathBuf {
    session.join("log").join(name)
}

const ROTATE: u64 = 192 * 1024;

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("dir");
    for entry in fs::read_dir(from).expect("read").filter_map(Result::ok) {
        let target = to.join(entry.file_name());
        if entry.file_type().expect("type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("copy");
        }
    }
}

const FIXTURE_SESSION: &str = "active/2026-09-30-release-notes";

#[test]
fn the_index_answers_with_the_logs_gone() {
    let scratch = Scratch::new();
    let zone = scratch.0.join("60-sessions");
    copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../keeper-agents/tests/fixtures/agents/sessions"),
        &zone,
    );
    let session_dir = zone.join(FIXTURE_SESSION);

    let mut index = Index::open(&zone).expect("open");
    assert!(index.needs_rebuild());
    let report = index.rebuild().expect("rebuild");
    assert_eq!(report.sessions, 1);
    assert!(report.problems.is_empty(), "{:?}", report.problems);

    // The logs go away; the index still answers.
    fs::rename(session_dir.join("log"), scratch.0.join("log-away")).expect("rename");
    let row = index.session(FIXTURE_SESSION).expect("query").expect("row");
    assert_eq!(row.agent, "amelia");
    assert_eq!(row.kind, "delegated");
    assert_eq!(
        row.label,
        Label {
            readers: Readers::Only([user("@tgorka:h")].into_iter().collect()),
            integrity: Integrity::Agent,
            local_only: false,
        }
    );
    assert_eq!(row.scope, ["tgdrive", "neuradrive"]);
    assert_eq!(row.run.as_deref(), Some("blocked"));
    assert_eq!(row.claim_host.as_deref(), Some("hazel"));
    assert_eq!(row.claim_epoch, Some(2));
    assert_eq!(row.lines, 11);
    assert_eq!(row.last_ts.as_deref(), Some("2026-09-30T09:00:03.000Z"));
    assert!(index.seen(FIXTURE_SESSION, "$brief:h").expect("seen"));
    assert!(!index.seen(FIXTURE_SESSION, "$other:h").expect("seen"));
    let chunks = index.chunks(FIXTURE_SESSION).expect("chunks");
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[1].host, "hazel");

    let cards = index.cards(FIXTURE_SESSION).expect("cards");
    assert_eq!(cards.len(), 1, "only the file tagged task");
    assert_eq!(cards[0].rel, "card-release-notes.md");
    assert_eq!(cards[0].run.as_deref(), Some("blocked"));
    assert_eq!(cards[0].assignee.as_deref(), Some("amelia"));
    assert_eq!(cards[0].host.as_deref(), Some("cedar"));
    assert_eq!(cards[0].requested_by.as_deref(), Some("@tgorka:h"));

    // `apply` after an append changes exactly that session's row.
    fs::rename(scratch.0.join("log-away"), session_dir.join("log")).expect("restore");
    let other_agent = keeper_agents::session::parse_session_agent_toml(
        &fs::read_to_string(session_dir.join("agent.toml"))
            .expect("toml")
            .replace("amelia", "winston"),
    )
    .expect("parse");
    index
        .add_session("active/2026-09-30-other", &other_agent)
        .expect("add");
    let other_before = index.session("active/2026-09-30-other").expect("q");
    let mut writer =
        ChunkWriter::open(&session_dir, &host("hazel"), ROTATE, day()).expect("writer");
    let mut appended = line(
        "hazel",
        2,
        Utc.with_ymd_and_hms(2026, 9, 30, 9, 5, 0)
            .single()
            .expect("ts"),
        12,
        LineBody::Run(RunBody {
            state: RunState::Review,
            detail: None,
            step: None,
        }),
    );
    appended.claim = Some("$c2".into());
    let receipt = writer.append(&appended).expect("append");
    index.apply(FIXTURE_SESSION, &receipt).expect("apply");
    let after = index.session(FIXTURE_SESSION).expect("q").expect("row");
    assert_eq!(after.lines, 12);
    assert_eq!(after.run.as_deref(), Some("review"));
    assert_eq!(after.last_ts.as_deref(), Some("2026-09-30T09:05:00.000Z"));
    assert_eq!(
        index.chunks(FIXTURE_SESSION).expect("chunks")[1].last_offset,
        receipt.offset
    );
    assert_eq!(
        index.session("active/2026-09-30-other").expect("q"),
        other_before,
        "the other session is untouched"
    );
    // A rebuild from the files agrees with what apply projected.
    index.rebuild().expect("rebuild");
    let rebuilt = index.session(FIXTURE_SESSION).expect("q").expect("row");
    assert_eq!(rebuilt, after);

    // A schema of another version rebuilds rather than erroring.
    drop(index);
    let conn = rusqlite::Connection::open(zone.join(".keeper/agents.db")).expect("db");
    conn.pragma_update(None, "user_version", 99)
        .expect("pragma");
    drop(conn);
    let mut index = Index::open(&zone).expect("reopen");
    assert!(index.needs_rebuild());
    assert!(index.sessions().expect("sessions").is_empty());
    index.rebuild().expect("rebuild");
    assert_eq!(index.session(FIXTURE_SESSION).expect("q"), Some(rebuilt));
}

/// Every markdown file under `dir`, session-relative, as the board's pool
/// reads them.
fn markdown_of(dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut pending = vec![String::new()];
    while let Some(prefix) = pending.pop() {
        for entry in fs::read_dir(dir.join(&prefix)).expect("dir").flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if entry.file_type().expect("type").is_dir() {
                pending.push(rel);
            } else if name.ends_with(".md") {
                out.push((rel, fs::read_to_string(entry.path()).expect("read")));
            }
        }
    }
    out
}

fn pool_of(files: &[(String, String)]) -> Vec<keeper_sessions::pool::PoolFile<'_>> {
    files
        .iter()
        .map(|(rel, text)| keeper_sessions::pool::PoolFile { rel, text })
        .collect()
}

/// 92.2 AC6 (R62): where a card runs comes from its session's log, read
/// through `refresh_session` on a zone no host ever indexed (a Mac with no
/// signed-in copy): `running_on` is the claim's host, never the card's
/// `host:` pin, and `waiting` is the latest `run` line's detail. A refresh
/// reads only the chunks that grew, and the cards wherever the pool reads
/// them.
#[test]
fn where_a_card_runs_comes_from_its_sessions_log() {
    let scratch = Scratch::new();
    let zone = scratch.0.join("60-sessions");
    copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../keeper-agents/tests/fixtures/agents/sessions"),
        &zone,
    );
    let session_dir = zone.join(FIXTURE_SESSION);
    let mut index = Index::open(&zone).expect("open");
    let pool = markdown_of(&session_dir);
    let row = index
        .refresh_session(FIXTURE_SESSION, Some(&pool_of(&pool)))
        .expect("refresh")
        .expect("an agent session");
    assert_eq!(row.claim_host.as_deref(), Some("hazel"));
    let cards = index.cards(FIXTURE_SESSION).expect("cards");
    assert_eq!(cards[0].host.as_deref(), Some("cedar"), "the pin");
    assert_eq!(row.run.as_deref(), Some("blocked"));
    assert_eq!(row.waiting(), None, "blocked is not waiting");
    assert_eq!(row.lines, 11);

    // cedar's chunk is rewritten to the same size: no refresh reads it.
    let cedar = session_dir.join("log/2026-09-30.cedar.1.jsonl");
    let size = fs::metadata(&cedar).expect("cedar").len();
    let cedar_bytes = fs::read(&cedar).expect("cedar");
    fs::write(&cedar, "x".repeat(size as usize)).expect("same size");
    let mut writer =
        ChunkWriter::open(&session_dir, &host("hazel"), ROTATE, day()).expect("writer");
    let mut waiting = line(
        "hazel",
        2,
        Utc.with_ymd_and_hms(2026, 9, 30, 9, 5, 0)
            .single()
            .expect("ts"),
        12,
        LineBody::Run(RunBody {
            state: RunState::Waiting,
            detail: Some("hazel — a live host".to_owned()),
            step: None,
        }),
    );
    waiting.claim = Some("$c2".into());
    writer.append(&waiting).expect("append");
    let row = index
        .refresh_session(FIXTURE_SESSION, None)
        .expect("refresh")
        .expect("row");
    assert_eq!(row.lines, 12, "one line read, cedar's bytes untouched");
    assert_eq!(row.run.as_deref(), Some("waiting"));
    assert_eq!(row.waiting(), Some("hazel — a live host"));
    assert_eq!(row.claim_host.as_deref(), Some("hazel"));

    let mut released = line(
        "hazel",
        2,
        Utc.with_ymd_and_hms(2026, 9, 30, 9, 6, 0)
            .single()
            .expect("ts"),
        13,
        LineBody::Claim(ClaimBody {
            epoch: 2,
            action: ClaimAction::Released,
            from_host: None,
            claim_event: "$c2".to_owned(),
            server_ts: "2026-09-30T09:06:00.000Z".to_owned(),
        }),
    );
    released.claim = Some("$c2".into());
    writer.append(&released).expect("append");
    let row = index
        .refresh_session(FIXTURE_SESSION, None)
        .expect("refresh")
        .expect("row");
    assert_eq!(row.claim_host, None, "nobody holds it now");

    // A chunk that shrank is a rewrite, not an append: it is read whole
    // again, and the release it no longer holds is gone from the row.
    fs::write(&cedar, &cedar_bytes).expect("restore");
    let hazel = session_dir
        .join("log")
        .join(writer.current_chunk().expect("hazel's chunk").to_string());
    let text = fs::read_to_string(&hazel).expect("chunk");
    let cut = text.trim_end_matches('\n').rfind('\n').expect("two lines") + 1;
    fs::write(&hazel, &text[..cut]).expect("shrink");
    let row = index
        .refresh_session(FIXTURE_SESSION, None)
        .expect("refresh")
        .expect("row");
    assert_eq!(row.lines, 12);
    assert_eq!(row.claim_host.as_deref(), Some("hazel"));

    // Cards wherever the pool reads them (R52); never under log/ or
    // workspace/.
    let task = "---\ntags: [task]\nstatus: todo\nassignee: amelia\nrun: queued\n---\n\nMore.\n";
    for rel in ["cards/more.md", "workspace/scratch.md", "log/stray.md"] {
        let path = session_dir.join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(path, task).expect("card");
    }
    let pool = markdown_of(&session_dir);
    index
        .refresh_session(FIXTURE_SESSION, Some(&pool_of(&pool)))
        .expect("refresh");
    let rels: Vec<String> = index
        .cards(FIXTURE_SESSION)
        .expect("cards")
        .into_iter()
        .map(|card| card.rel)
        .collect();
    assert_eq!(rels, ["card-release-notes.md", "cards/more.md"]);

    // A folder that is no longer an agent session leaves no rows.
    fs::remove_file(session_dir.join("agent.toml")).expect("remove");
    assert_eq!(
        index
            .refresh_session(FIXTURE_SESSION, None)
            .expect("refresh"),
        None
    );
    assert_eq!(index.session(FIXTURE_SESSION).expect("q"), None);
    assert!(index.cards(FIXTURE_SESSION).expect("cards").is_empty());
}

/// R121 (R4-11, R4-13): whatever order the chunks' lines arrive in — a
/// host's chunk late, a superseded epoch's line after a newer acquire, a
/// claim from an older chunk — and however little each refresh may read,
/// refreshing as they arrive ends at the row a whole read of the log gives.
/// Seeded, so a failure names its case.
#[test]
fn a_refresh_agrees_with_a_whole_read_whatever_the_order() {
    let toml = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../keeper-agents/tests/fixtures/agents/sessions")
            .join(FIXTURE_SESSION)
            .join("agent.toml"),
    )
    .expect("agent.toml");
    for seed in 1..=60u64 {
        let mut state = seed;
        let mut next = |n: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % n
        };
        let scratch = Scratch::new();
        let zone = scratch.0.join("60-sessions");
        let dir = zone.join("active/s");
        fs::create_dir_all(dir.join("log")).expect("log");
        fs::write(dir.join("agent.toml"), &toml).expect("agent.toml");
        let mut index = Index::open(&zone).expect("open");
        index.refresh_session("active/s", None).expect("first read");
        let hosts = ["cedar", "hazel", "linden"];
        for seq in 0..30u64 {
            let slug = hosts[next(3) as usize];
            let epoch = 1 + next(3);
            let ts = Utc
                .with_ymd_and_hms(2026, 9, 30, 9, 0, 0)
                .single()
                .expect("ts")
                + chrono::Duration::seconds(next(600) as i64);
            let written = match next(4) {
                0 => claim_line(slug, epoch, ts, seq, &format!("$e{epoch}{slug}")),
                1 => {
                    let mut released =
                        claim_line(slug, epoch, ts, seq, &format!("$e{epoch}{slug}"));
                    if let LineBody::Claim(claim) = &mut released.body {
                        claim.action = ClaimAction::Released;
                    }
                    released
                }
                _ => line(
                    slug,
                    epoch,
                    ts,
                    seq,
                    LineBody::Run(RunBody {
                        state: [RunState::Running, RunState::Waiting, RunState::Review]
                            [next(3) as usize],
                        detail: Some(format!("line {seq}")),
                        step: None,
                    }),
                ),
            };
            let chunk = chunk_path(&dir, &format!("2026-09-30.{slug}.1.jsonl"));
            let mut text = fs::read_to_string(&chunk).unwrap_or_default();
            text.push_str(&written.to_json().expect("json"));
            text.push('\n');
            fs::write(&chunk, text).expect("append");
            if next(3) == 0 {
                index.set_refresh_bytes(50 + next(1_500));
                index.refresh_session("active/s", None).expect("refresh");
            }
        }
        index.set_refresh_bytes(u64::MAX / 2);
        let refreshed = index
            .refresh_session("active/s", None)
            .expect("refresh")
            .expect("row");

        let whole_zone = scratch.0.join("whole");
        copy_tree(&zone.join("active"), &whole_zone.join("active"));
        let whole = Index::open(&whole_zone)
            .expect("open")
            .refresh_session("active/s", None)
            .expect("whole read")
            .expect("row");
        assert_eq!(refreshed, whole, "seed {seed}");
    }
}

/// R121 (R4-11): a line of a superseded epoch that arrives after the newer
/// epoch's acquire was refreshed in is fenced as a whole read fences it.
#[test]
fn a_refresh_fences_a_superseded_epochs_late_line() {
    let scratch = Scratch::new();
    let zone = scratch.0.join("60-sessions");
    let dir = zone.join("active/s");
    fs::create_dir_all(dir.join("log")).expect("log");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../keeper-agents/tests/fixtures/agents/sessions")
            .join(FIXTURE_SESSION)
            .join("agent.toml"),
        dir.join("agent.toml"),
    )
    .expect("agent.toml");
    let at = |minute| {
        Utc.with_ymd_and_hms(2026, 9, 30, 9, minute, 0)
            .single()
            .expect("ts")
    };
    let append = |slug: &str, written: &LogLine| {
        let chunk = chunk_path(&dir, &format!("2026-09-30.{slug}.1.jsonl"));
        let mut text = fs::read_to_string(&chunk).unwrap_or_default();
        text.push_str(&written.to_json().expect("json"));
        text.push('\n');
        fs::write(&chunk, text).expect("append");
    };
    let mut index = Index::open(&zone).expect("open");
    index.refresh_session("active/s", None).expect("first read");
    append("hazel", &claim_line("hazel", 2, at(1), 1, "$e2"));
    index.refresh_session("active/s", None).expect("refresh");
    let stale = line(
        "cedar",
        1,
        at(2),
        2,
        LineBody::Run(RunBody {
            state: RunState::Running,
            detail: None,
            step: None,
        }),
    );
    append("cedar", &stale);
    let row = index
        .refresh_session("active/s", None)
        .expect("refresh")
        .expect("row");
    assert_eq!(row.run, None, "the stale host's run is fenced");
    assert_eq!(row.lines, 1);
}

/// R121 (R4-13): one refresh reads about its byte budget of grown log and
/// leaves the rest to the next.
#[test]
fn a_refresh_reads_a_bounded_amount_of_log() {
    let scratch = Scratch::new();
    let zone = scratch.0.join("60-sessions");
    copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../keeper-agents/tests/fixtures/agents/sessions"),
        &zone,
    );
    let session_dir = zone.join(FIXTURE_SESSION);
    let mut index = Index::open(&zone).expect("open");
    let first = index
        .refresh_session(FIXTURE_SESSION, None)
        .expect("refresh")
        .expect("row");
    let mut writer =
        ChunkWriter::open(&session_dir, &host("hazel"), ROTATE, day()).expect("writer");
    let base = Utc
        .with_ymd_and_hms(2026, 9, 30, 10, 0, 0)
        .single()
        .expect("ts");
    let mut one = 0;
    for seq in 0..20u64 {
        let mut written = user_line(
            "hazel",
            2,
            base + chrono::Duration::seconds(seq as i64),
            100 + seq,
            "x",
        );
        written.claim = Some("$c2".into());
        one = writer.append(&written).expect("append").bytes;
    }
    index.set_refresh_bytes(one * 5);
    let row = index
        .refresh_session(FIXTURE_SESSION, None)
        .expect("refresh")
        .expect("row");
    assert_eq!(row.lines, first.lines + 5, "five lines' worth read");
    for _ in 0..3 {
        index
            .refresh_session(FIXTURE_SESSION, None)
            .expect("refresh");
    }
    let row = index.session(FIXTURE_SESSION).expect("q").expect("row");
    assert_eq!(row.lines, first.lines + 20, "the rest on the next opens");
}
