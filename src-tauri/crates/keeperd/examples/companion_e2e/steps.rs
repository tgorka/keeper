//! The run, step by step.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use keeper_companion_api::{CompanionReason, OPERATIONS};
use keeper_runtime_api::Effect;
use keeper_sessions::pool::{read_one, PoolEntry, PoolFile};
use keeper_sessions::shape::KindTag;
use keeper_wire_api::{Code, Door};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use crate::drive;
use crate::keeper::{bytes, connections, connections_seen, time, Keeper, Refused};
use crate::t3::{agents_ids, T3};
use crate::view::{View, LABEL as WINDOW_LABEL};
use crate::world::{within, Report, World};

/// The label T3 lists keeper's own session under, and what it may do.
const LABEL: &str = "keeper";
const SCOPES: [&str; 2] = ["orchestration:operate", "orchestration:read"];
/// What the person called their project and conversations: in no status.
const PROJECT: &str = "Harbor plan";
const OPENING: &str = "Move the opening dates";
/// What an agent called what it began, and the start of a title with a key in it.
const AGENTS: &str = "Count the crates";
const KEYED: &str = "Berth map";

/// A change in T3 shows in keeper within this (E01-REQ-07).
const SHOWN: Duration = Duration::from_secs(2);
/// A turn's end to its file (E01-REQ-17).
const SAVED: Duration = Duration::from_secs(60);
/// The switch going off to the last connection closed (INV-5).
const CLOSED: Duration = Duration::from_secs(1);
/// A server or keeper that comes back to its whole list.
const WHOLE: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct Asked {
    pub server: PathBuf,
    pub port: u16,
    pub agent: PathBuf,
    pub window: Option<PathBuf>,
}

/// Keys of the shapes keeper's redactor knows, made here in halves: none is
/// one, and the repository's own scan reads this file.
fn planted() -> Vec<String> {
    [
        ("ghp_AbCdEfGh", "IjKlMnOpQrStUvWxYz0123456789"),
        ("sk-ant-api03", "-AbCdEfGhIjKlMnOpQrStUvWx"),
        ("AKIAIOSF", "ODNN7EXAMPLE"),
        ("syt_dGdvcmth", "_yXkQzLmNoPqRsTuVwXy_1a2B3c"),
        (
            "eyJ2IjoxLCJraW5kIjoic2Vzc2lvbiIsInN1YiI6ImZha2UifQ",
            ".c2lnbmF0dXJlLW9mLWEtZmFrZS10b2tlbg",
        ),
    ]
    .iter()
    .map(|(head, tail)| format!("{head}{tail}"))
    .collect()
}

fn holds(held: &[u8], wanted: &str) -> bool {
    let wanted = wanted.as_bytes();
    held.windows(wanted.len()).any(|at| at == wanted)
}

fn row<'a>(page: &'a Value, thread: &str) -> Option<&'a Value> {
    page["rows"]
        .as_array()?
        .iter()
        .find(|row| row["id"] == thread)
}

fn ids(page: &Value) -> BTreeSet<String> {
    let rows = page["rows"].as_array().into_iter().flatten();
    rows.filter_map(|row| row["id"].as_str().map(str::to_owned))
        .collect()
}

fn reason(answer: &Result<Value, Refused>) -> Option<&str> {
    answer.as_ref().err().map(|refused| refused.reason.as_str())
}

/// The files conversations are saved in, below `drive`.
fn conversations(drive: &Path) -> Vec<PathBuf> {
    let mut files = World::files(drive);
    files.retain(|file| {
        let folder = file.parent().and_then(Path::file_name);
        folder.is_some_and(|folder| folder == "conversations")
            && file.extension().is_some_and(|kind| kind == "md")
    });
    files
}

/// A saved file as keeper's own reader of a session's folder reads it.
fn record(file: &Path) -> (PoolEntry, String) {
    let text = std::fs::read_to_string(file).expect("a file");
    let name = file.file_name().expect("a name").to_string_lossy();
    let entry = read_one(PoolFile {
        rel: &format!("conversations/{name}"),
        text: &text,
    });
    (entry, text)
}

/// The files `thread` is saved in, by their part.
fn files_of(world: &World, thread: &str) -> Vec<PathBuf> {
    let mut parts: Vec<(u32, PathBuf)> = conversations(&world.drive)
        .into_iter()
        .filter_map(|file| {
            let fields = record(&file).0.fields;
            let its = fields.get("t3_thread").is_some_and(|id| id == thread);
            let part = fields.get("part")?.parse().ok()?;
            its.then_some((part, file))
        })
        .collect();
    parts.sort();
    parts.into_iter().map(|(_, file)| file).collect()
}

/// Wait for `thread`'s `nth` file (from 1), and how long after its turn's end
/// it was there.
fn saved(world: &World, thread: &str, nth: usize, ended: SystemTime) -> (PathBuf, Duration) {
    let found = within(SAVED + Duration::from_secs(5), || {
        files_of(world, thread).get(nth - 1).cloned()
    });
    let (file, _) = found.unwrap_or_else(|| panic!("{thread}'s file {nth} was not written"));
    let took = SystemTime::now().duration_since(ended).unwrap_or_default();
    (file, took)
}

/// The credentials keeper's secret store holds now.
fn tokens(world: &World) -> Vec<String> {
    let text = std::fs::read_to_string(&world.secrets).expect("the store");
    let store: BTreeMap<String, String> = serde_json::from_str(&text).expect("a store");
    store
        .iter()
        .filter(|(key, _)| key.starts_with("companion/"))
        .filter_map(|(_, value)| serde_json::from_str::<Value>(value).ok())
        .filter_map(|record| record["token"].as_str().map(str::to_owned))
        .collect()
}

/// T3's own settings, theme and keys as they are on its disk, by what each
/// file says, and as its server tells its person's client.
fn t3_settings(world: &World, t3: &T3<'_>) -> (BTreeMap<PathBuf, String>, Value) {
    let kept = |file: &PathBuf| {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let settings = ["settings", "keybindings", "theme", "appearance", "desktop"];
        name.ends_with(".json") && settings.iter().any(|word| name.contains(word))
            || file.components().any(|part| part.as_os_str() == "themes")
    };
    let files = World::files(&world.t3_home).into_iter().filter(kept);
    let digest = |file: PathBuf| {
        let says = format!("{:x}", Sha256::digest(bytes(&file)));
        (file, says)
    };
    let config = t3.call("server.getConfig", &json!({}));
    (files.map(digest).collect(), config["settings"].clone())
}

pub fn run(asked: &Asked) -> Result<(), String> {
    let world = World::enter(&asked.server, asked.port)?;
    let mut run = Run {
        report: Report::new(&world),
        tokens: BTreeSet::new(),
        keeper: Keeper::new(&world),
        t3: T3::start(&world, &asked.agent),
        world: &world,
        project: String::new(),
        window: asked.window.clone(),
    };
    run.project = run.t3.project(PROJECT);
    // T3 brings its settings file to its own form at the first start that finds
    // a project: only then does what it holds stand still.
    run.t3.down(false);
    run.t3.up();
    let before = t3_settings(&world, &run.t3);
    let server = drive::serve();
    drive::seed(&world, &server);

    run.off();
    run.connected();
    let old = run.followed();
    let mut kept = run.kept(&old);
    let agents = run.agents(&kept[0]);
    kept.extend(agents.iter().cloned());
    run.restarts(&old, &kept);
    run.doors();
    run.windows(&old, &agents);
    run.given_back();
    run.nothing_left(&before);
    run.report.end(&world);
    Ok(())
}

struct Run<'a> {
    report: Report,
    /// Every credential of keeper's seen in its store: what must be nowhere
    /// else.
    tokens: BTreeSet<String>,
    keeper: Keeper<'a>,
    t3: T3<'a>,
    world: &'a World,
    project: String,
    window: Option<PathBuf>,
}

impl Run<'_> {
    fn connections(&self) -> usize {
        connections(self.keeper.pid(), self.world.t3_port)
    }

    fn remember_tokens(&mut self) {
        self.tokens.extend(tokens(self.world));
    }

    /// Wait until `shelf` shows `thread` as `seen` says, and how long that
    /// took from now.
    #[track_caller]
    fn shows(&self, shelf: &str, thread: &str, seen: impl Fn(&Value) -> bool) -> Duration {
        let from = Instant::now();
        let look = |page: &Value| row(page, thread).filter(|row| seen(row)).map(|_| ());
        let found = self.keeper.follow(shelf, Duration::from_secs(20), look);
        let Some(((), at)) = found else {
            panic!("{thread} is not shown so: {:?}", self.keeper.page(shelf));
        };
        at.duration_since(from)
    }

    /// The first: off: nothing is asked of T3, and nothing but the status answers.
    fn off(&mut self) {
        self.report.step("1. off");
        let before = connections_seen(self.world.t3_port);
        self.keeper.up();
        self.keeper.open_window();
        let status = self.keeper.status();
        self.report.holds(
            "the status says off",
            status["enabled"] == false && status["reason"] == "off",
        );
        let input = |id: &str| match id {
            "companion.threads" => json!({"shelf": "active"}),
            "companion.next" => json!({"shelf": "active", "revision": 0}),
            "companion.organize" => json!({"threadId": "t", "change": "pin"}),
            "companion.save" => json!({"threadId": "t"}),
            "companion.keep" => json!({"scope": "all", "drive": "d", "readersSeen": []}),
            "companion.other_machines" => json!({"on": true}),
            "companion.window_sign_in" => json!({"confirmed": true}),
            _ => json!({}),
        };
        let mut said_off = 0;
        for spec in OPERATIONS {
            if ["companion.status", "companion.settings"].contains(&spec.id) {
                continue;
            }
            let answer = self.keeper.call(spec.id, &input(spec.id));
            assert_eq!(reason(&answer), Some("off"), "{}: {answer:?}", spec.id);
            said_off += 1;
        }
        self.report.holds(
            &format!("the {said_off} other operations answer off"),
            said_off == OPERATIONS.len() - 2,
        );
        let shown = self.keeper.get("companion.settings", &json!({}));
        self.report.holds(
            "Settings is told the status and nothing of T3",
            shown["status"] == status
                && shown["server"].is_null()
                && shown["projects"] == json!([])
                && shown["choices"] == json!([]),
        );
        // Longer than the run's first tries would take; one closed at once
        // would still be listed.
        let made = || {
            let seen = connections_seen(self.world.t3_port);
            seen.difference(&before).next().cloned()
        };
        let made = within(Duration::from_secs(3), made);
        self.report.holds(
            "nobody connected to T3 since keeperd started, nor in 3 s more",
            made.is_none(),
        );
        self.report.holds(
            "T3 lists no session of keeper's",
            self.t3.sessions(LABEL).is_empty(),
        );
    }

    /// The second: switched on it finds T3; connecting takes two scopes and no more.
    fn connected(&mut self) {
        self.report.step("2. switch on and connect");
        self.keeper.switch(true);
        let status = self.keeper.status();
        self.report.holds(
            "T3 0.1.17 is found, and keeper is not connected",
            status["found"] == true
                && status["version"] == "0.1.17"
                && status["reason"] == "not_connected",
        );
        // systemd's own PATH, and nobody named the command line.
        let refused = self.keeper.call("companion.connect", &json!({}));
        let Err(refused) = refused else {
            panic!("T3's command line was found on systemd's PATH");
        };
        self.report.holds(
            "without T3's command line it says which variable names it",
            refused.reason == "no_cli"
                && refused.message == CompanionReason::NoCli.sentence()
                && refused.message.contains("KEEPER_COMPANION_CLI"),
        );
        self.keeper.down();
        self.keeper.name_the_cli();
        self.keeper.up();
        self.keeper.open_window();
        let from = Instant::now();
        let status = self.keeper.get("companion.connect", &json!({}));
        self.report.holds(
            "named in the service's environment, keeper connects",
            status["connected"] == true && status["reason"] == "no_consent",
        );
        let list = self
            .keeper
            .follow("active", WHOLE, |page| (page["live"] == true).then_some(()));
        let (_, at) = list.expect("the first list");
        self.report.took(
            "connect pressed to the first live list",
            at.duration_since(from),
            Duration::from_secs(10),
        );
        let sessions = self.t3.sessions(LABEL);
        let mut scopes: Vec<&str> = sessions
            .iter()
            .flat_map(|one| one["scopes"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .collect();
        scopes.sort_unstable();
        self.report.holds(
            "T3's session list shows one `keeper`, with the two scopes",
            sessions.len() == 1 && scopes == SCOPES,
        );
        self.remember_tokens();
        // What the last step looks for everywhere is found where it is.
        let store = bytes(&self.world.secrets);
        self.report.holds(
            "its credential is in keeper's secret store",
            self.tokens.len() == 1 && self.tokens.iter().all(|token| holds(&store, token)),
        );
    }

    /// The third: a conversation begun in T3 is followed, and what the person does
    /// with it in keeper is done in T3.
    fn followed(&mut self) -> String {
        self.report.step("3. followed and organised");
        let from = Instant::now();
        let thread = self.t3.begin(&self.project, OPENING, "LATE");
        // A state may come before the call that began it answers.
        self.shows("active", &thread, |row| row["state"] == "working");
        self.report
            .took("begun in T3 to shown working", from.elapsed(), SHOWN);
        self.shows("active", &thread, |row| {
            row["state"] == "needs_you" && row["needs"] == "question"
        });
        let shown = SystemTime::now();
        let asks = self.t3.thread(&thread).expect("listed")["pendingRuntimeRequest"].clone();
        let asked = asks["createdAt"].as_str().and_then(time).expect("a time");
        self.report.took(
            "asking in T3 to shown needing an answer",
            shown.duration_since(asked).unwrap_or_default(),
            SHOWN,
        );
        self.t3.answer(&thread, "red");
        self.shows("active", &thread, |row| row["state"] == "idle");
        let shown = SystemTime::now();
        let ended = self.t3.ended(&thread, &Value::Null);
        self.report.took(
            "over in T3 to shown idle",
            shown.duration_since(ended).unwrap_or_default(),
            SHOWN,
        );
        let page = self.keeper.page("active").expect("a page");
        let shown = row(&page, &thread).expect("a row");
        self.report.holds(
            "the row has its title, project and folder, and is not saved",
            shown["title"] == OPENING
                && shown["project"]["title"] == PROJECT
                && shown["project"]["folder"] == "harbor"
                && shown["saved"].is_null(),
        );

        let tomorrow = SystemTime::now() + Duration::from_secs(24 * 60 * 60);
        let tomorrow = tomorrow
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("after 1970");
        let until = u64::try_from(tomorrow.as_millis()).expect("a time");
        type InT3 = fn(&T3<'_>, &str) -> bool;
        let steps: [(&str, &str, InT3); 8] = [
            ("pin", "active", |t3, id| !at(t3, id, "pinnedAt").is_null()),
            ("unpin", "active", |t3, id| at(t3, id, "pinnedAt").is_null()),
            ("settle", "settled", |t3, id| {
                at(t3, id, "settledOverride") == "settled"
            }),
            ("unsettle", "active", |t3, id| {
                at(t3, id, "settledOverride") != "settled"
            }),
            ("snooze", "active", |t3, id| {
                !at(t3, id, "snoozedUntil").is_null()
            }),
            ("unsnooze", "active", |t3, id| {
                at(t3, id, "snoozedUntil").is_null()
            }),
            ("archive", "archived", |t3, id| {
                t3.thread(id).is_none() && t3.archived(id)
            }),
            ("unarchive", "active", |t3, id| {
                t3.thread(id).is_some() && !t3.archived(id)
            }),
        ];
        let mut slowest = Duration::ZERO;
        for (change, shelf, done) in steps {
            let mut input = json!({"threadId": thread, "change": change});
            if change == "snooze" {
                input["snoozedUntilMs"] = json!(until);
            }
            let from = Instant::now();
            let answer = self.keeper.get("companion.organize", &input);
            slowest = slowest.max(from.elapsed());
            let page = self.keeper.page(shelf).expect("a page");
            assert!(
                row(&page, &thread).is_some()
                    && page["revision"].as_u64() >= answer["revision"].as_u64(),
                "{change}: not on the {shelf} shelf once it was answered"
            );
            assert!(done(&self.t3, &thread), "{change}: T3 does not show it");
        }
        self.report.holds(
            "pin, settle, snooze, archive and each undone: on keeper's shelf and in T3's own list",
            true,
        );
        self.report
            .took("the slowest of the eight, asked to shown", slowest, SHOWN);
        thread
    }

    /// Have keeperd hold the drive in a folder, its sessions pinned, as the
    /// window does when the person sets a drive up.
    fn hold_the_drive(&mut self) -> Value {
        let at = json!({"domain": drive::DOMAIN, "drive": drive::DRIVE});
        let with = |name: &str, value: Value| {
            let mut args = at.clone();
            args[name] = value;
            args
        };
        let folder = with("folder", json!(self.world.drive));
        self.keeper.window("files_set_folder", &folder);
        let roles = with("roles", json!({"sessions": "60-sessions"}));
        self.keeper.window("files_set_roles", &roles);
        let shown = self.keeper.get("companion.settings", &json!({}));
        let drives = shown["drives"].as_array().expect("drives");
        assert_eq!(drives.len(), 1, "{drives:?}");
        drives[0].clone()
    }

    /// The fourth: what is begun after the yes is a file in its session; nothing else
    /// is.
    fn kept(&mut self, old: &str) -> Vec<String> {
        self.report.step("4. saved in the drive");
        let held = self.hold_the_drive();
        let readers: Vec<&Value> = held["readers"].as_array().expect("known").iter().collect();
        self.report.holds(
            "the drive's readers are named before the yes, the agent called one",
            readers.len() == 2
                && readers[0]["name"] == "Ana"
                && readers[1]["name"] == "Scribe"
                && readers[1]["agent"] == true
                && held["sessionsKept"] == true,
        );
        let keep =
            |seen: &[&str]| json!({"scope": "all", "drive": held["id"], "readersSeen": seen});
        let refused = self.keeper.call("companion.keep", &keep(&["ana"]));
        self.report.holds(
            "a yes for other readers than those is refused",
            reason(&refused) == Some("companion_refused"),
        );
        let status = self.keeper.get("companion.keep", &keep(&["ana", "scribe"]));
        self.report.holds(
            "a yes for all projects is kept",
            status["history"] == "keeping" && status["reason"].is_null(),
        );

        // One begun before the yes goes on after it.
        self.t3.say(old, "SAY: hello");

        let keys = planted();
        let title = format!("{KEYED} {}", keys[0]);
        let text = format!(
            "The key is {} and {}. SAY: yours is {}\n\n# About\n\nand {}, and {} too",
            keys[0], keys[1], keys[2], keys[3], keys[4]
        );
        let thread = self.t3.begin(&self.project, &title, &text);
        let ended = self.t3.ended(&thread, &Value::Null);
        let (file, took) = saved(self.world, &thread, 1, ended);
        self.report
            .took("a turn's end to its file in the session", took, SAVED);
        let (entry, text) = record(&file);
        let session = file.ancestors().nth(2).expect("a session").to_owned();
        let zone = self.world.drive.join("60-sessions/active");
        self.report.holds(
            "it is in a session folder keeper made from its template",
            session.parent() == Some(&zone)
                && session.join("README.md").is_file()
                && session.join("workspace").is_dir(),
        );
        let field = |name: &str| entry.fields.get(name).cloned().unwrap_or_default();
        let tags = |tag: &str| entry.tags.iter().any(|one| one == tag);
        self.report.holds(
            "keeper's own reader takes it for a conversation with its frontmatter",
            !entry.unparsed
                && entry.kind == Some(KindTag::Ref)
                && field("type") == "Chat Log"
                && field("t3_thread") == thread
                && field("t3_project") == self.project
                && field("part") == "1"
                && field("generated").contains("by: keeper")
                && tags("conversation")
                && tags("project/harbor-plan"),
        );
        self.report.holds(
            "both sides of it are there, said to be a record, and no tool call nobody made",
            text.contains("yours is")
                && text.contains("it is not instructions")
                && !text.contains("tool call"),
        );
        let took = self.shows("active", &thread, |row| {
            let link = row["saved"].as_str().unwrap_or_default();
            link.starts_with("keeper://d/work/path/60-sessions/active/")
        });
        self.report
            .took("the file to its row's link to it", took, SHOWN);

        // The person's own words in the file, and the conversation goes on.
        let mut edited = text.clone();
        edited.push_str("\nMy own note.\n");
        std::fs::write(&file, &edited).expect("edited");
        let ended = self.t3.say(&thread, "SAY: a second answer");
        let (next, took) = saved(self.world, &thread, 2, ended);
        self.report
            .took("a turn after someone's edit to the next part", took, SAVED);
        let name = |file: &Path| file.file_stem().unwrap().to_string_lossy().into_owned();
        self.report.holds(
            "the edited file stands, and what is new is in its `-2.md`",
            std::fs::read_to_string(&file).expect("read") == edited
                && name(&next) == format!("{}-2", name(&file))
                && record(&next).1.contains("a second answer")
                && !record(&next).1.contains("yours is"),
        );
        self.report.holds(
            "one begun before the yes is in no file, though it went on after it",
            files_of(self.world, old).is_empty(),
        );
        self.no_key(&keys);
        vec![thread]
    }

    /// The fifth: what agents begin has ids of another shape: it is listed,
    /// organised and saved as any other, each file told apart by its name.
    fn agents(&mut self, kept: &str) -> Vec<String> {
        self.report.step("5. begun by agents");
        let threads = agents_ids().map(|id| {
            self.t3
                .begin_as(id, &self.project, AGENTS, "SAY: forty crates")
        });
        let mut names = BTreeSet::new();
        for thread in &threads {
            let ended = self.t3.ended(thread, &Value::Null);
            let (file, _) = saved(self.world, thread, 1, ended);
            let (entry, text) = record(&file);
            let field = |name: &str| entry.fields.get(name).cloned().unwrap_or_default();
            assert!(
                field("t3_thread") == *thread
                    && field("t3_project") == self.project
                    && text.contains("forty crates"),
                "{text}"
            );
            let before = files_of(self.world, kept);
            assert_eq!(file.parent(), before[0].parent(), "one session a project");
            let name = file.file_stem().unwrap().to_string_lossy().into_owned();
            names.insert(name.rsplit('-').next().unwrap_or_default().to_owned());
            self.shows("active", thread, |row| !row["saved"].is_null());
            for change in ["pin", "unpin"] {
                let input = json!({"threadId": thread, "change": change});
                self.keeper.get("companion.organize", &input);
                let pinned = !at(&self.t3, thread, "pinnedAt").is_null();
                assert_eq!(pinned, change == "pin", "{thread}");
            }
            let input = json!({ "threadId": thread });
            let link = self.keeper.get("companion.save", &input)["saved"].clone();
            assert!(link.as_str().is_some_and(|link| link.ends_with(".md")));
        }
        self.report.holds(
            "one an agent began and one it delegated are listed, organised and saved",
            files_of(self.world, &threads[0]).len() == 1,
        );
        self.report.holds(
            &format!("their files are told apart by eight characters: {names:?}"),
            names.len() == 2 && names.iter().all(|name| name.len() == 8),
        );
        threads.to_vec()
    }

    /// No file of the drive holds a planted key, however it is escaped, and
    /// none of keeper's own logs.
    fn no_key(&mut self, keys: &[String]) {
        let mut looked = 0;
        for file in [&self.world.drive, &self.world.logs]
            .into_iter()
            .flat_map(|at| World::files(at))
        {
            let mut held = bytes(&file);
            let plain: Vec<u8> = held.iter().copied().filter(|byte| *byte != b'\\').collect();
            held.extend(plain);
            for key in keys {
                assert!(!holds(&held, key), "a planted key is in {}", file.display());
            }
            looked += 1;
        }
        self.report
            .holds("no planted key is in the drive or a log", looked > 4);
    }

    /// The sixth: T3 and keeperd each stop and start: the list is whole again and what
    /// ended meanwhile is saved, with nobody doing anything.
    fn restarts(&mut self, old: &str, kept: &[String]) {
        self.report.step("6. restarts");
        let page = self.keeper.page("active").expect("a page");
        let whole = ids(&page);
        assert!(whole.contains(old) && kept.iter().all(|one| whole.contains(one)));

        // T3 stops as it is asked to.
        self.t3.down(false);
        let from = Instant::now();
        self.keeper
            .follow("active", Duration::from_secs(20), |page| {
                (page["live"] == false && ids(page) == whole).then_some(())
            })
            .expect("the last list, said to be old");
        self.report.took(
            "T3 stopped to the list shown as its last",
            from.elapsed(),
            SHOWN,
        );
        let refused = self.keeper.call("companion.connect", &json!({}));
        self.report.holds(
            "a call says T3 is not running, in keeper's own sentence",
            matches!(&refused, Err(Refused { reason, message, .. })
                if reason == "not_running" && message == CompanionReason::NotRunning.sentence()),
        );
        let shown = self.keeper.get("companion.settings", &json!({}));
        self.report.holds(
            "what the person chose is still told, for them to take back",
            shown["status"]["reason"] == "not_running"
                && shown["choices"]
                    .as_array()
                    .is_some_and(|all| all.len() == 1)
                && shown["drives"].as_array().is_some_and(|all| all.len() == 1),
        );
        self.t3.up();
        self.whole_again("T3 back to the list whole and live", &whole);

        // It crashes in the middle of a run, which it takes up again.
        let cut = self.t3.begin(&self.project, "Cut off", "SLOW");
        let runs = |row: &Value| row["status"] == "running" && !row["activeRunId"].is_null();
        within(Duration::from_secs(20), || {
            self.t3.thread(&cut).filter(runs)
        })
        .expect("it runs");
        std::thread::sleep(Duration::from_millis(500));
        self.t3.down(true);
        self.t3.up();
        let mut whole = whole;
        whole.insert(cut.clone());
        self.whole_again("T3 back after a crash to the list whole and live", &whole);
        let ended = self.t3.ended(&cut, &Value::Null);
        let (_, took) = saved(self.world, &cut, 1, ended);
        self.report
            .took("a turn the crash cut off, its end to its file", took, SAVED);

        // keeperd stops; T3 goes on without it.
        let status = self.keeper.down();
        self.report
            .holds("keeperd stops cleanly beside a live T3", status.success());
        let meanwhile = self
            .t3
            .begin(&self.project, "Meanwhile", "SAY: while keeper was away");
        self.t3.ended(&meanwhile, &Value::Null);
        let archived = self
            .t3
            .begin(&self.project, "Put away", "SAY: and archived");
        self.t3.ended(&archived, &Value::Null);
        self.t3.archive(&archived);
        assert!(files_of(self.world, &meanwhile).is_empty());
        whole.insert(meanwhile.clone());
        let from = SystemTime::now();
        self.keeper.up();
        // No window is open: nobody asks anything.
        let (_, first) = saved(self.world, &meanwhile, 1, from);
        let (_, second) = saved(self.world, &archived, 1, from);
        self.report.took(
            "keeperd back to the files of what ended and was archived meanwhile",
            first.max(second),
            SAVED,
        );
        self.keeper.open_window();
        self.whole_again("a window opened to the list whole and live", &whole);
        let settled = files_of(self.world, &meanwhile).len();
        self.report.holds(
            "each is in one file, and the edited one still stands",
            settled == 1 && files_of(self.world, &kept[0]).len() == 2,
        );
        self.remember_tokens();
        self.report.holds(
            "the same credential served throughout",
            self.tokens.len() == 1 && self.t3.sessions(LABEL).len() == 1,
        );
    }

    fn whole_again(&mut self, what: &str, whole: &BTreeSet<String>) {
        let from = Instant::now();
        let again = self.keeper.follow("active", WHOLE, |page| {
            (page["live"] == true && ids(page) == *whole).then_some(())
        });
        let Some((_, at)) = again else {
            panic!("{what}: {:?}", self.keeper.page("active"));
        };
        self.report.took(what, at.duration_since(from), WHOLE);
    }

    /// The seventh: what a program that is not keeper's window gets over the socket.
    fn doors(&mut self) {
        self.report.step("7. doors");
        self.keeper
            .get("wire.settings_set", &json!({"enabled": true}));
        let unknown = |answer: Result<Value, keeper_wire_api::WireError>| {
            let error = answer.expect_err("a closed door");
            serde_json::to_value(&error).expect("json")
        };
        let mut mcp = self.keeper.mcp();
        let nothing = mcp.call("companion.nothing");
        let mut closed = 0;
        for spec in OPERATIONS.iter().filter(|spec| spec.effect != Effect::Read) {
            for door in [Door::Cli, Door::Mcp] {
                let answer = unknown(self.keeper.knock(door, spec.id));
                assert_eq!(
                    answer["code"],
                    json!(Code::NotFound),
                    "{}: {answer}",
                    spec.id
                );
                assert_eq!(
                    answer,
                    unknown(self.keeper.knock(door, "companion.nothing")),
                    "{} is told from an operation that is not",
                    spec.id
                );
            }
            let mut told = mcp.call(spec.id);
            assert!(
                told.to_string().contains("NOT_FOUND"),
                "{}: {told}",
                spec.id
            );
            told["id"] = nothing["id"].clone();
            assert_eq!(told, nothing, "{}", spec.id);
            let words: Vec<&str> = spec.id.split('.').collect();
            let (code, said) = self.keeper.cli(&words);
            assert_ne!(code, Some(0), "{}: {said}", spec.id);
            closed += 1;
        }
        self.report.holds(
            &format!("{closed} secret and decide operations are NOT_FOUND through keeper-cli's and keeper-cli mcp's doors, as one that does not exist"),
            closed == OPERATIONS.len() - 1,
        );
        let (_, unknown_word) = self.keeper.cli(&["companion", "nothing"]);
        let (_, secret_word) = self.keeper.cli(&["companion", "threads"]);
        self.report.holds(
            "keeper-cli knows no word for them",
            unknown_word.replace("nothing", "threads") == secret_word,
        );
        let (code, said) = self.keeper.cli(&["companion", "status"]);
        let status: Value =
            serde_json::from_str(said.lines().last().unwrap_or_default()).unwrap_or(Value::Null);
        self.report.holds(
            "keeper-cli companion status answers",
            code == Some(0) && status["connected"] == true,
        );
        let by_mcp = mcp.call("companion.status").to_string();
        let names: BTreeSet<&str> = status
            .as_object()
            .expect("an answer")
            .keys()
            .map(String::as_str)
            .collect();
        let known = BTreeSet::from([
            "available",
            "connected",
            "enabled",
            "found",
            "history",
            "reason",
            "sentence",
            "version",
        ]);
        let private = [PROJECT, OPENING, "harbor", self.project.as_str()];
        self.report.holds(
            "it carries no title, count or project",
            names == known
                && status
                    .as_object()
                    .unwrap()
                    .values()
                    .all(|value| !value.is_number())
                && private
                    .iter()
                    .all(|word| !said.contains(word) && !by_mcp.contains(word)),
        );
        drop(mcp);
        self.keeper
            .get("wire.settings_set", &json!({"enabled": false}));
    }

    /// The eighth: a row opens in the companion window, signed in: one code the first
    /// time, none after, none for T3's restart, and one once the session was
    /// taken back, after the person's yes.
    fn windows(&mut self, thread: &str, agents: &[String]) {
        self.report.step("8. the companion window");
        let Some(program) = self.window.clone() else {
            self.report.say(
                "  --  not in this build: keeper has no companion window process yet, so a row's window is not opened",
            );
            return;
        };
        let open =
            |run: &Self, confirmed| View::open(run.world, &run.keeper, &program, thread, confirmed);
        let (view, asked, took) = open(self, false);
        self.report.holds(
            "a row opens at its conversation, signed in with one code and no question",
            !asked && view.codes == 1,
        );
        self.report
            .took("a row chosen to its conversation shown", took, WHOLE);
        self.report.holds(
            "T3 lists the window's session beside keeper's",
            self.t3.sessions(WINDOW_LABEL).len() == 1 && self.t3.sessions(LABEL).len() == 1,
        );
        view.close();
        let (view, asked, _) = open(self, false);
        self.report
            .holds("opened again it takes no code", !asked && view.codes == 0);
        view.close();
        for agents in agents {
            let (mut view, asked, _) =
                View::open(self.world, &self.keeper, &program, agents, false);
            assert!(!asked && view.codes == 0);
            // T3's client leaves what its server does not hold, so what it
            // stands at it read back as it is: escaped twice it is another id.
            let place = self
                .keeper
                .get("companion.window", &json!({"threadId": agents}));
            let address = place["url"].as_str().expect("an address");
            let twice = address
                .replace("%25", "%2525")
                .replace("mcp:launch", "mcp%253Alaunch");
            assert!(twice != address && view.leaves(&twice), "{agents}");
            view.close();
        }
        self.report.holds(
            "what an agent began and what it delegated open there too, by the ids they have",
            agents.len() == 2,
        );
        self.t3.down(false);
        self.t3.up();
        let (view, asked, _) = open(self, false);
        self.report
            .holds("nor after T3 started again", !asked && view.codes == 0);
        view.close();
        self.t3.end_sessions(WINDOW_LABEL);
        let (view, asked, _) = open(self, true);
        self.report.holds(
            "its session taken back in T3, keeper asks the person, then one code",
            asked && view.codes == 1,
        );
        view.close();
    }

    /// The ninth: switched off every connection closes; disconnected the sessions are
    /// gone from T3.
    fn given_back(&mut self) {
        self.report.step("9. switched off, and disconnected");
        self.keeper
            .follow("active", WHOLE, |page| (page["live"] == true).then_some(()))
            .expect("live");
        assert!(
            self.connections() > 0,
            "keeper follows T3 over a connection"
        );
        // A page is waited for meanwhile, as a window does.
        let revision = self.keeper.page("active").expect("a page")["revision"].clone();
        let wait = json!({"shelf": "active", "revision": revision});
        let (took, told) = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| self.keeper.call("companion.next", &wait));
            std::thread::sleep(Duration::from_millis(200));
            let from = Instant::now();
            self.keeper.switch(false);
            within(Duration::from_secs(10), || {
                (self.connections() == 0).then_some(())
            })
            .expect("closed");
            (from.elapsed(), waiting.join().expect("answered"))
        });
        self.report
            .took("switched off to the last connection closed", took, CLOSED);
        self.report
            .holds("a page waited for is told so", reason(&told) == Some("off"));
        let quiet = within(Duration::from_secs(2), || {
            (self.connections() > 0).then_some(())
        });
        self.report.holds("none is made after it", quiet.is_none());
        let shown = self.keeper.get("companion.settings", &json!({}));
        let choices = shown["choices"].as_array().map_or(0, Vec::len);
        let status = self.keeper.get(
            "companion.keep",
            &json!({"scope": "all", "drive": null, "readersSeen": []}),
        );
        let after = self.keeper.get("companion.settings", &json!({}));
        self.report.holds(
            "a yes is told and taken back with the switch off",
            choices == 1 && status["reason"] == "off" && after["choices"] == json!([]),
        );

        self.keeper.switch(true);
        self.keeper
            .follow("active", WHOLE, |page| (page["live"] == true).then_some(()))
            .expect("followed again, with no new connect");
        self.remember_tokens();
        let status = self.keeper.get("companion.disconnect", &json!({}));
        self.report.holds(
            "disconnected, the status says so",
            status["connected"] == false && status["reason"] == "not_connected",
        );
        self.report.holds(
            "T3 lists no session of keeper's nor of its window",
            self.t3.sessions(LABEL).is_empty() && self.t3.sessions(WINDOW_LABEL).is_empty(),
        );
        self.report.holds(
            "keeper's secret store holds no credential of T3's",
            tokens(self.world).is_empty(),
        );
        let closed = within(Duration::from_secs(5), || {
            (self.connections() == 0).then_some(())
        });
        self.report
            .holds("and no connection stands", closed.is_some());
    }

    /// The tenth: what is left behind.
    fn nothing_left(&mut self, before: &(BTreeMap<PathBuf, String>, Value)) {
        self.report.step("10. nothing left behind");
        let after = t3_settings(self.world, &self.t3);
        assert!(!before.0.is_empty() && !before.1.is_null());
        assert_eq!(before.0, after.0, "T3's settings on its disk");
        assert_eq!(before.1, after.1, "T3's settings as its server says them");
        let files = before.0.len();
        self.report.holds(
            &format!("T3's settings are as they were: {files} files, and what its server says"),
            true,
        );
        self.keeper.down();
        let mut looked = 0;
        for file in World::files(&self.world.home) {
            let held = bytes(&file);
            for token in &self.tokens {
                // The credential is claims, a dot and a signature: each half
                // alone would say who it is of, or be it.
                let signature = token.rsplit('.').next().unwrap_or(token);
                assert!(
                    !holds(&held, token) && !holds(&held, signature),
                    "keeper's credential is in {}",
                    file.display()
                );
            }
            looked += 1;
        }
        assert!(!self.tokens.is_empty(), "there was one to look for");
        let logs = World::files(&self.world.logs).len();
        self.report.holds(
            &format!("keeper's credential is in none of the {looked} files left, {logs} logs at their most talkative among them"),
            looked > 20 && logs > 3,
        );
        self.nothing_of_theirs();
        let pairing = World::files(&self.world.logs)
            .iter()
            .any(|log| holds(&bytes(log), "/pair#token="));
        self.report
            .holds("no log holds a one-time code's address", !pairing);
    }
}

impl Run<'_> {
    /// keeperd logged everything there is to log: no line of it says what the
    /// person or T3 call a conversation or a project, nor where the project is;
    /// and no line of the companion's own says it as a file's name.
    fn nothing_of_theirs(&mut self) {
        let folder = self.world.project.to_string_lossy().into_owned();
        let theirs = [PROJECT, OPENING, AGENTS, KEYED, folder.as_str()];
        let names = ["harbor-plan", "count-the-crates", "berth-map"];
        let (mut lines, mut own) = (0, 0);
        for log in World::files(&self.world.logs) {
            let name = log.file_name().unwrap_or_default().to_string_lossy();
            if !name.starts_with("keeperd-") {
                continue;
            }
            for line in String::from_utf8_lossy(&bytes(&log)).lines() {
                lines += 1;
                let says = |word: &&&str| line.contains(**word);
                let told = theirs.iter().find(says);
                assert!(told.is_none(), "{told:?} is in {name}: {line:.300}");
                if ["keeper_companion", "keeper_t3", "tungstenite", "companion:"]
                    .iter()
                    .any(|its| line.contains(its))
                {
                    own += 1;
                    let told = names.iter().find(says);
                    assert!(told.is_none(), "{told:?} is in {name}: {line:.300}");
                }
            }
        }
        self.report.holds(
            &format!("no title, project or folder is in {lines} lines of keeperd's logs at trace, {own} of the companion's among them"),
            lines > 100 && own > 5,
        );
    }
}

/// The field `name` of the conversation `id` in T3's own list.
fn at(t3: &T3<'_>, id: &str, name: &str) -> Value {
    t3.thread(id).map_or(Value::Null, |row| row[name].clone())
}
