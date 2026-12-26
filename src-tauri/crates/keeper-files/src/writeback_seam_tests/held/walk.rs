//! A walk over the whole crate: at random, what another device does to the drive, what a
//! person and their programs do to the files here, and what the system does, with rounds
//! and passes in between. A stop leaves the names, and the store, as they were some steps
//! ago, each for itself, and any one file damaged. After every step it is asked what must
//! hold whatever happened:
//!
//! - only a person's own deletion, renaming, edit, new file or folder reaches the server;
//! - what a person wrote last is in the folder or on the server.
//!
//! In the end somebody chooses for all that is held, and the folder and the drive hold the
//! same. `WALKS` and `WALK_FROM` say how many and from which on; what fails is made as
//! short as it gets and printed.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use keeper_files_api::rows::Kind;
use keeper_folder::stability::FileSample;

use super::*;

const NAMES: [&str; 4] = ["a.md", "b.md", "d/c.md", "e/c.md"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// Another device makes, changes, deletes or moves a file, or renames a folder.
    Make(usize),
    Change(usize),
    Drop(usize),
    Call(usize, usize),
    CallDir,
    /// A person opens a file that is not here yet.
    Fetch(usize),
    /// A person writes into a file, saves over it by a rename, saves the same again,
    /// empties, deletes or renames it, renames its folder, or gives it a second name.
    Write(usize),
    Save(usize),
    Again(usize),
    Empty(usize),
    Delete(usize),
    Rename(usize, usize),
    RenameDir,
    Link(usize, usize),
    /// The same as [`Step::Write`], while a pass is looking at the folder.
    During(usize),
    /// A program opens a file; all are closed; nobody can say what is open, or everybody can.
    Open(usize),
    Close,
    Unknown,
    Known,
    /// A round and a pass; the same while the store cannot be reached.
    Pass,
    Blip,
    /// keeper alone ends and starts again; or it ends whole, and so does the system.
    Restart,
    End,
    /// The system stops: the names are those of so many steps ago, and so is the store; what
    /// the device knows of the drive is of so many rounds ago.
    Stop(usize, usize, usize),
    /// The system stops, and this file is empty, half, or all zeros.
    Tear(usize, usize),
    Offline,
    Online,
    /// A person chooses for all that is held.
    Theirs,
    Mine,
}

/// What a stop may go back to.
struct Then {
    /// The names in the folder, each with a second name of its file kept apart.
    files: BTreeMap<String, PathBuf>,
    words: BTreeSet<Vec<u8>>,
    /// The store and its log.
    store: Vec<(PathBuf, Vec<u8>)>,
}

struct Walk {
    here: Here,
    count: usize,
    online: bool,
    /// What a person wrote last, and nobody has written over.
    words: BTreeSet<Vec<u8>>,
    /// Content a person made, or sent as theirs.
    mine: HashSet<String>,
    /// What a stop left of a person's own file.
    torn: HashSet<String>,
    /// Entries a person deleted, or moved.
    gone: HashSet<String>,
    dirs: HashSet<String>,
    reached: HashSet<String>,
    events: usize,
    then: Vec<Then>,
    /// The drive as this device knew it now, one and two rounds ago.
    behind: Vec<Arc<FilesReplica>>,
}

type Found = Result<(), String>;

fn store_files(here: &Here) -> Vec<PathBuf> {
    let state = here.dev._state.path();
    ["files.sqlite", "files.sqlite-wal"]
        .map(|name| state.join(name))
        .to_vec()
}

impl Walk {
    fn new(pinned: bool) -> Self {
        let here = if pinned {
            Here::pinned(false)
        } else {
            Here::new(false)
        };
        let events = here.world.server.events().len();
        let behind = (0..3).map(|_| another_replica(&here.world)).collect();
        Self {
            here,
            count: 0,
            online: true,
            words: BTreeSet::new(),
            mine: HashSet::new(),
            torn: HashSet::new(),
            gone: HashSet::new(),
            dirs: HashSet::new(),
            reached: HashSet::new(),
            events,
            then: Vec::new(),
            behind,
        }
    }

    fn text(&mut self, whose: &str) -> Vec<u8> {
        self.count += 1;
        format!("{whose} wrote this as number {}", self.count).into_bytes()
    }

    /// What is live on the drive, by path.
    fn drive(&self) -> BTreeMap<String, keeper_files_api::rows::Entry> {
        let entries = self.here.world.server.entries();
        let live = entries
            .into_iter()
            .filter(|one| one.lifecycle == Lifecycle::Live);
        let live: HashMap<String, _> = live.map(|one| (one.id.clone(), one)).collect();
        let path = |one: &keeper_files_api::rows::Entry| {
            let (mut path, mut at) = (one.name.clone(), one.parent_id.clone());
            while at != self.here.world.root {
                let above = live.get(&at)?;
                path = format!("{}/{path}", above.name);
                at.clone_from(&above.parent_id);
            }
            Some(path)
        };
        let all = live.values().filter(|one| one.id != self.here.world.root);
        all.filter_map(|one| Some((path(one)?, one.clone())))
            .collect()
    }

    /// The live entry the drive has at `path`.
    fn entry(&self, path: &str) -> Option<keeper_files_api::rows::Entry> {
        self.drive().remove(path)
    }

    /// The folder of `path` on the drive, made there by another device if it is not.
    fn parent(&self, path: &str) -> String {
        let root = &self.here.world.root;
        let Some((dir, _)) = path.rsplit_once('/') else {
            return root.clone();
        };
        let found = self.entry(dir).map(|entry| entry.id);
        found.unwrap_or_else(|| self.here.world.server.mkdir("owner", root, dir))
    }

    /// The entries that are at `path`, for the drive or for this device.
    fn those_at(&self, path: &str) -> Vec<String> {
        let rows = self.here.dev.files.local_store().seen_in(DRIVE).unwrap();
        let below = |at: &str| at == path || at.starts_with(&format!("{path}/"));
        let here = rows
            .into_iter()
            .filter(|row| below(&row.path))
            .map(|row| row.entry_id);
        let there = self.drive().into_iter().filter(|(at, _)| below(at));
        here.chain(there.map(|(_, entry)| entry.id)).collect()
    }

    /// Whether a row speaks of the file at `path`, or of its place.
    fn is_known(&self, path: &str) -> bool {
        let sample = FileSample::of(&self.here.path(path)).unwrap().unwrap();
        let rows = self.here.dev.files.local_store().seen_in(DRIVE).unwrap();
        let is = |row: &crate::local::Seen| row.path == path || row.inode == sample.inode;
        rows.iter().any(is)
    }

    /// A person has this file under another name too: what is in it is theirs from now on,
    /// unless it is to check.
    fn renamed(&mut self, name: &str) {
        let bytes = fs::read(self.here.path(name)).unwrap();
        if !self.here.to_check().iter().any(|held| held == name) {
            self.mine.insert(cid(&bytes));
        }
    }

    fn there(&self, name: &str) -> bool {
        self.here.path(name).is_file()
    }

    fn write(&mut self, name: &str, by_rename: bool) {
        let path = self.here.path(name);
        let (before, text) = (fs::read(&path).ok(), self.text("a person"));
        if let Some(dir) = path.parent().filter(|dir| !dir.is_dir()) {
            fs::create_dir(dir).unwrap();
        }
        self.dirs
            .extend(name.split_once('/').map(|(dir, _)| dir.to_owned()));
        match by_rename {
            true => save_by_rename(&path, &text),
            false => fs::write(&path, &text).unwrap(),
        }
        self.wrote(before, text);
    }

    fn wrote(&mut self, before: Option<Vec<u8>>, text: Vec<u8>) {
        if let Some(before) = before {
            self.words.remove(&before);
        }
        self.mine.insert(cid(&text));
        self.words.insert(text);
    }

    fn pull(&mut self) {
        self.here.dev._replica.pull();
        self.behind.rotate_right(1);
        self.behind[0].set_online(true);
        self.behind[0].pull();
    }

    fn pass(&mut self) {
        if self.online {
            self.pull();
        }
        let _ = self.here.dev.files.on_round();
        self.here.clock.fetch_add(6_000, Ordering::SeqCst);
        let _ = self.here.dev.files.write_back(&mut self.here.wb);
    }

    /// A person sends what lies here, or has it kept as a copy: from now on it is theirs,
    /// whatever it is.
    fn choose(&mut self, choice: HeldChoice) {
        for line in self.here.lines() {
            if line.why == HeldWhy::Differs {
                self.mine
                    .extend(self.here.read(&line.path).map(|bytes| cid(&bytes)));
            }
        }
        if choice == HeldChoice::Mine {
            for (name, bytes) in self.here.files() {
                self.mine.insert(cid(&bytes));
                self.dirs
                    .extend(name.split_once('/').map(|(dir, _)| dir.to_owned()));
            }
            for line in self.here.lines() {
                self.dirs.insert(line.path);
            }
        }
        self.here.choose(None, choice);
    }

    fn take(&mut self, step: Step) -> Found {
        match step {
            Step::Make(n) if self.entry(NAMES[n]).is_none() => {
                let (text, parent) = (self.text("another device"), self.parent(NAMES[n]));
                let cid = self.here.world.store.seed(&text);
                let name = NAMES[n].rsplit('/').next().unwrap();
                let size = u64::try_from(text.len()).unwrap();
                self.here
                    .world
                    .server
                    .create_file("owner", &parent, name, &cid, size);
            }
            Step::Change(n) => {
                if let Some(entry) = self.entry(NAMES[n]) {
                    let text = self.text("another device");
                    replace_on_server(&self.here.world, &entry.id, &text);
                }
            }
            Step::Drop(n) => {
                if let Some(entry) = self.entry(NAMES[n]) {
                    delete_on_server(&self.here.world, &entry.id);
                }
            }
            Step::Call(from, to) if self.entry(NAMES[to]).is_none() => {
                if let Some(entry) = self.entry(NAMES[from]) {
                    let parent = self.parent(NAMES[to]);
                    let name = NAMES[to].rsplit('/').next().unwrap();
                    self.here
                        .world
                        .server
                        .move_entry("owner", &entry.id, &parent, name);
                }
            }
            Step::CallDir => {
                let to = match (self.entry("d"), self.entry("e")) {
                    (Some(dir), None) => Some((dir, "e")),
                    (None, Some(dir)) => Some((dir, "d")),
                    _ => None,
                };
                if let Some((dir, name)) = to {
                    let world = &self.here.world;
                    world.server.move_entry("owner", &dir.id, &world.root, name);
                }
            }
            Step::Fetch(n) if self.online => {
                self.pull();
                if self.entry(NAMES[n]).is_some() {
                    let _ = self.here.dev.files.materialize(&at(NAMES[n]), &mut |_| {});
                }
            }
            Step::Write(n) => self.write(NAMES[n], false),
            Step::Save(n) if self.there(NAMES[n]) => self.write(NAMES[n], true),
            Step::Again(n) if self.there(NAMES[n]) => {
                let path = self.here.path(NAMES[n]);
                let bytes = fs::read(&path).unwrap();
                self.mine.insert(cid(&bytes));
                save_by_rename(&path, &bytes);
            }
            Step::Empty(n) if self.there(NAMES[n]) => {
                let path = self.here.path(NAMES[n]);
                self.words.remove(&fs::read(&path).unwrap());
                self.mine.insert(cid(b""));
                fs::write(&path, b"").unwrap();
            }
            Step::Delete(n) if self.there(NAMES[n]) => {
                let path = self.here.path(NAMES[n]);
                self.words.remove(&fs::read(&path).unwrap());
                self.gone.extend(self.those_at(NAMES[n]));
                if let Some((dir, _)) = NAMES[n].split_once('/') {
                    // A folder goes with the last file in it.
                    self.gone.extend(self.entry(dir).map(|entry| entry.id));
                }
                fs::remove_file(path).unwrap();
            }
            Step::Rename(from, to)
                if self.there(NAMES[from]) && !self.here.path(NAMES[to]).exists() =>
            {
                let (old, new) = (self.here.path(NAMES[from]), self.here.path(NAMES[to]));
                self.renamed(NAMES[from]);
                self.gone.extend(self.those_at(NAMES[from]));
                for name in [NAMES[from], NAMES[to]] {
                    if let Some((dir, _)) = name.split_once('/') {
                        self.dirs.insert(dir.to_owned());
                        self.gone.extend(self.entry(dir).map(|entry| entry.id));
                    }
                }
                fs::create_dir_all(new.parent().unwrap()).unwrap();
                fs::rename(old, new).unwrap();
            }
            Step::RenameDir if self.here.path("d").is_dir() && !self.here.path("e").exists() => {
                for (name, _) in self.here.files() {
                    if name.starts_with("d/") {
                        self.renamed(&name);
                    }
                }
                self.dirs.insert("e".to_owned());
                self.gone.extend(self.those_at("d"));
                fs::rename(self.here.path("d"), self.here.path("e")).unwrap();
            }
            Step::Link(from, to)
                if self.there(NAMES[from]) && !self.here.path(NAMES[to]).exists() =>
            {
                let (old, new) = (self.here.path(NAMES[from]), self.here.path(NAMES[to]));
                self.mine.insert(cid(&fs::read(&old).unwrap()));
                self.dirs
                    .extend(NAMES[to].split_once('/').map(|(dir, _)| dir.to_owned()));
                fs::create_dir_all(new.parent().unwrap()).unwrap();
                fs::hard_link(old, new).unwrap();
            }
            Step::During(n) if self.there(NAMES[n]) => {
                let (path, text) = (self.here.path(NAMES[n]), self.text("a person"));
                let before = Arc::new(std::sync::Mutex::new(None));
                let (at, words, was) = (path, text.clone(), Arc::clone(&before));
                self.mine.insert(cid(&text));
                self.dirs
                    .extend(NAMES[n].split_once('/').map(|(dir, _)| dir.to_owned()));
                self.here.dev.files.seam.after_walk = Some(once(move |_| {
                    if let Ok(bytes) = fs::read(&at) {
                        fs::write(&at, &words).unwrap();
                        *was.lock().unwrap() = Some(bytes);
                    }
                }));
                self.pass();
                self.here.dev.files.seam.after_walk = None;
                let was = before.lock().unwrap().take();
                if let Some(bytes) = was {
                    self.wrote(Some(bytes), text);
                }
            }
            Step::Open(n) if self.there(NAMES[n]) => {
                self.count += 1;
                let held = self
                    .here
                    .dev
                    ._state
                    .path()
                    .join(format!("open-{}", self.count));
                fs::hard_link(self.here.path(NAMES[n]), &held).unwrap();
                self.here.open.lock().unwrap().push(held);
            }
            Step::Close => self.here.open.lock().unwrap().clear(),
            Step::Unknown | Step::Known => {
                self.here.phone = step == Step::Unknown;
                let probe = Here::probe(self.here.phone, &self.here.open);
                self.here.dev.files.probes.open = probe;
            }
            Step::Pass => self.pass(),
            Step::Blip => {
                self.here.world.store.set_reachable(false);
                self.pass();
                self.here.world.store.set_reachable(self.online);
            }
            Step::Restart => self.here.restart(),
            Step::End => {
                self.here.dev.files.end_whole(Duration::from_secs(30));
                self.then.clear();
                self.here.stop();
            }
            Step::Stop(names, store, drive) => self.stop(names, store, drive),
            Step::Tear(n, how) if self.there(NAMES[n]) => {
                let path = self.here.path(NAMES[n]);
                let bytes = fs::read(&path).unwrap();
                let left = match how {
                    0 => Vec::new(),
                    1 => bytes[..bytes.len() / 2].to_vec(),
                    _ => vec![0; bytes.len()],
                };
                // A new file of a person's of which keeper knows nothing goes up as it is.
                let known = self.is_known(NAMES[n]);
                if self.words.remove(&bytes) && !known {
                    self.torn.insert(cid(&left));
                }
                fs::write(&path, left).unwrap();
                self.then.clear();
                self.here.stop();
            }
            Step::Offline | Step::Online => {
                self.online = step == Step::Online;
                self.here.offline(!self.online);
            }
            Step::Theirs => self.choose(HeldChoice::Theirs),
            Step::Mine => self.choose(HeldChoice::Mine),
            _ => {}
        }
        self.check()
    }

    /// The system stops: `names` steps ago the names were what they are again, and the
    /// store `store` steps ago.
    fn stop(&mut self, names: usize, store: usize, drive: usize) {
        if let Some(behind) = self.behind.get_mut(drive).filter(|_| drive > 0) {
            std::mem::swap(&mut self.here.dev._replica, behind);
            self.here.dev._replica.set_online(self.online);
        }
        let ago = |steps: usize| self.then.len().checked_sub(steps).filter(|_| steps > 0);
        let (names, store) = (ago(names), ago(store));
        if let Some(then) = names.map(|at| &self.then[at]) {
            for (name, _) in self.here.files() {
                fs::remove_file(self.here.path(&name)).unwrap();
            }
            for dir in ["d", "e"] {
                let _ = fs::remove_dir(self.here.path(dir));
            }
            for (name, file) in &then.files {
                let path = self.here.path(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::hard_link(file, path).unwrap();
            }
            // What the stop itself took is nobody's to find.
            let there: HashSet<Vec<u8>> = self.here.files().into_iter().map(|(_, b)| b).collect();
            let words = self.words.union(&then.words).cloned();
            let found = |text: &Vec<u8>| there.contains(text) || self.reached.contains(&cid(text));
            self.words = words.filter(found).collect();
        }
        if let Some(then) = store.map(|at| &self.then[at]) {
            let aside = TempDir::new().unwrap();
            self.here.dev.files = Files::new(
                "http://stand-in",
                self.here.dev._replica.source(DOMAIN),
                None,
                &Layout::under(aside.path()),
            )
            .unwrap();
            for file in store_files(&self.here) {
                let _ = fs::remove_file(file);
            }
            let _ = fs::remove_file(self.here.dev._state.path().join("files.sqlite-shm"));
            for (file, bytes) in &then.store {
                fs::write(file, bytes).unwrap();
            }
        }
        self.then.clear();
        self.here.stop();
    }

    fn remember(&mut self) {
        let apart = self.here.dev._state.path().join("then");
        fs::create_dir_all(&apart).unwrap();
        let mut files = BTreeMap::new();
        for (name, _) in self.here.files() {
            self.count += 1;
            let file = apart.join(self.count.to_string());
            fs::hard_link(self.here.path(&name), &file).unwrap();
            files.insert(name, file);
        }
        let store = store_files(&self.here).into_iter();
        let store = store
            .filter_map(|file| Some((file.clone(), fs::read(file).ok()?)))
            .collect();
        self.then.push(Then {
            files,
            words: self.words.clone(),
            store,
        });
    }

    fn check(&mut self) -> Found {
        let events = self.here.world.server.events();
        for (event, ops) in &events[self.events..] {
            for op in ops {
                self.reached.extend(op.after_content_id.clone());
                if event.client_id != "ana.1" {
                    continue;
                }
                let entry = self.here.world.server.entry(&op.entity_id).unwrap();
                let content = op.after_content_id.clone().unwrap_or_default();
                let mine = self.mine.contains(&content);
                let theirs = match op.operation {
                    Operation::Delete | Operation::Move => self.gone.contains(&entry.id),
                    Operation::Create if entry.kind == Kind::Dir => {
                        // A person's file is in it.
                        let of = |(name, bytes): &(String, Vec<u8>)| {
                            name.starts_with(&format!("{}/", entry.name))
                                && self.mine.contains(&cid(bytes))
                        };
                        self.dirs.contains(&entry.name) || self.here.files().iter().any(of)
                    }
                    Operation::Create => mine || self.torn.contains(&content),
                    Operation::Replace => mine,
                    Operation::Restore => true,
                };
                if !theirs {
                    let what = format!("{:?}", op.operation).to_lowercase();
                    return Err(format!("a {what} nobody made: {}", entry.name));
                }
            }
        }
        self.events = events.len();
        let there: HashSet<Vec<u8>> = self.here.files().into_iter().map(|(_, b)| b).collect();
        let lost = |text: &&Vec<u8>| !there.contains(*text) && !self.reached.contains(&cid(text));
        match self.words.iter().find(lost) {
            Some(text) => Err(format!("words lost: {}", String::from_utf8_lossy(text))),
            None => Ok(()),
        }
    }

    /// Every program is closed, the server answers, somebody chooses, and passes go on.
    fn end(&mut self, choice: HeldChoice) -> Found {
        for step in [Step::Close, Step::Known, Step::Online] {
            self.take(step)?;
        }
        for _ in 0..3 {
            for _ in 0..4 {
                self.take(Step::Pass)?;
            }
            self.choose(choice);
            self.choose(HeldChoice::Read);
            // The drive has no version of these to take.
            for line in self.here.lines() {
                if line.why == HeldWhy::Loose {
                    let bytes = self.here.read(&line.path).unwrap_or_default();
                    self.mine.insert(cid(&bytes));
                    self.here.choose(Some(&line.path), HeldChoice::Mine);
                }
            }
        }
        for _ in 0..3 {
            self.take(Step::Pass)?;
        }
        if let Some(line) = self.here.lines().first() {
            return Err(format!("held for good: {} {}", line.path, line.sentence));
        }
        let drive = self.drive();
        for (name, bytes) in self.here.files() {
            let there = drive.get(&name).and_then(|entry| entry.content_id.clone());
            // What lies where the drive has another file is on the drive as a copy.
            if there != Some(cid(&bytes)) && !self.reached.contains(&cid(&bytes)) {
                let bytes = String::from_utf8_lossy(&bytes);
                return Err(format!("here and not on the drive: {name} {bytes:?}"));
            }
        }
        Ok(())
    }
}

/// The steps one after the other; what broke.
fn walk((pinned, choice): (bool, HeldChoice), steps: &[Step]) -> Found {
    let run = std::panic::AssertUnwindSafe(|| {
        let mut walk = Walk::new(pinned);
        for step in steps {
            walk.remember();
            walk.take(*step)?;
        }
        walk.end(choice)
    });
    std::panic::catch_unwind(run).unwrap_or_else(|why| {
        let text = why.downcast_ref::<String>().cloned();
        let text = text.or_else(|| why.downcast_ref::<&str>().map(|text| (*text).to_owned()));
        Err(format!("a panic: {}", text.unwrap_or_default()))
    })
}

/// What a stop broke: `None` too where the same steps break the same with only keeper
/// starting anew, for then it is no stop that does it.
fn broken(setup: (bool, HeldChoice), steps: &[Step]) -> Option<String> {
    let why = walk(setup, steps).err()?;
    let calm = |step: &Step| match step {
        Step::Stop(..) | Step::Tear(..) => Step::Restart,
        step => *step,
    };
    let calm: Vec<Step> = steps.iter().map(calm).collect();
    let as_ever = walk(setup, &calm).is_err_and(|ever| kind(&ever) == kind(&why));
    (!as_ever).then_some(why)
}

/// Numbers that come again with their seed.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 >> 33).unwrap() % sides
    }

    fn steps(seed: u64) -> ((bool, HeldChoice), Vec<Step>) {
        let mut dice = Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        for _ in 0..8 {
            dice.roll(2);
        }
        let choice = [HeldChoice::Theirs, HeldChoice::Mine][dice.roll(2)];
        let setup = (dice.roll(3) > 0, choice);
        let mut steps = Vec::new();
        for _ in 0..4 + dice.roll(16) {
            let name = |dice: &mut Self| [0, 0, 0, 1, 2, 2, 3][dice.roll(7)];
            let (n, m) = (name(&mut dice), name(&mut dice));
            // Often keeper has just followed another device when the system stops.
            if dice.roll(4) == 0 {
                steps.push(match dice.roll(5) {
                    0 => Step::Make(n),
                    1 => Step::Change(n),
                    2 => Step::Drop(n),
                    3 => Step::Call(n, m),
                    _ => Step::CallDir,
                });
                steps.push(Step::Pass);
                steps.push(Step::Stop(1 + dice.roll(2), dice.roll(3), dice.roll(3)));
                continue;
            }
            steps.push(match dice.roll(52) {
                0..=4 => Step::Make(n),
                5 => Step::Change(n),
                6..=7 => Step::Drop(n),
                8 => Step::Call(n, m),
                9 => Step::CallDir,
                10 => Step::Fetch(n),
                11..=12 => Step::Write(n),
                13 => Step::Save(n),
                14 => Step::Again(n),
                15..=16 => Step::Empty(n),
                17..=18 => Step::Delete(n),
                19 => Step::Rename(n, m),
                20 => Step::RenameDir,
                21 => Step::Link(n, m),
                22 => Step::During(n),
                23 => Step::Open(n),
                24 => Step::Close,
                25 => Step::Unknown,
                26 => Step::Known,
                27..=36 => Step::Pass,
                37 => Step::Blip,
                38 => Step::Restart,
                39 => Step::End,
                40..=45 => Step::Stop(dice.roll(4), dice.roll(4), dice.roll(3)),
                46..=47 => Step::Tear(n, dice.roll(3)),
                48 => Step::Offline,
                49 => Step::Online,
                50 => Step::Theirs,
                _ => Step::Mine,
            });
        }
        (setup, steps)
    }
}

fn kind(why: &str) -> &str {
    why.split(':').next().unwrap_or(why)
}

/// The fewest steps that still break the same.
fn shortest(setup: (bool, HeldChoice), steps: &[Step], why: &str) -> Vec<Step> {
    let mut left = steps.to_vec();
    let breaks = |steps: &[Step]| broken(setup, steps).is_some_and(|now| kind(&now) == kind(why));
    let mut again = true;
    while again {
        again = false;
        for at in (0..left.len()).rev() {
            let mut fewer = left.clone();
            fewer.remove(at);
            if breaks(&fewer) {
                (left, again) = (fewer, true);
            }
        }
    }
    left
}

#[test]
fn whatever_a_stop_leaves_only_what_a_person_did_reaches_the_server() {
    let number = |name: &str, or: u64| {
        let said = std::env::var(name).ok().and_then(|said| said.parse().ok());
        said.unwrap_or(or)
    };
    let (walks, from) = (number("WALKS", 60), number("WALK_FROM", 1));
    let next = std::sync::atomic::AtomicU64::new(from);
    let found = std::sync::Mutex::new(BTreeSet::new());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| loop {
                let seed = next.fetch_add(1, Ordering::SeqCst);
                if seed >= from + walks {
                    break;
                }
                let (setup, steps) = Dice::steps(seed);
                let Some(why) = broken(setup, &steps) else {
                    continue;
                };
                let steps = shortest(setup, &steps, &why);
                let why = walk(setup, &steps).err().unwrap_or(why);
                // One of each kind of fault, by the steps that make it.
                let mut parts: Vec<String> = steps.iter().map(|step| format!("{step:?}")).collect();
                for part in &mut parts {
                    part.retain(|letter| letter.is_alphabetic());
                }
                let key = format!("{} | {}", kind(&why), parts.join(" "));
                if found.lock().unwrap().insert(key) {
                    println!("walk {seed}: {why}\n    {setup:?} {steps:?}");
                }
            });
        }
    });
    let found = found.into_inner().unwrap();
    assert!(found.is_empty(), "{} ways to go wrong", found.len());
}

/// The shortest ways the walk once found to go wrong.
#[test]
fn what_went_wrong_once_does_not_again() {
    use HeldChoice::{Mine, Theirs};
    use Step::{
        Blip, Call, CallDir, Change, Drop, During, Empty, Fetch, Make, Pass, RenameDir, Stop, Tear,
        Write,
    };
    let ways: [(bool, HeldChoice, &[Step]); 20] = [
        (
            true,
            Theirs,
            &[Make(3), Pass, Stop(1, 2, 0), CallDir, Change(2)],
        ),
        (
            true,
            Theirs,
            &[Make(2), Pass, Tear(2, 0), CallDir, Pass, Stop(2, 0, 0)],
        ),
        (true, Theirs, &[Make(2), Blip, RenameDir, Stop(0, 0, 0)]),
        (true, Mine, &[Make(2), Fetch(2), Tear(2, 2), CallDir]),
        (
            true,
            Mine,
            &[
                Make(0),
                Fetch(0),
                Write(2),
                Empty(0),
                Stop(0, 2, 0),
                Call(0, 2),
            ],
        ),
        (true, Theirs, &[Make(2), Pass, Tear(2, 2), CallDir]),
        (
            true,
            Mine,
            &[Make(3), Pass, CallDir, Change(2), Stop(2, 1, 0), Write(2)],
        ),
        (
            false,
            Mine,
            &[Make(2), Fetch(2), CallDir, Pass, Stop(2, 1, 0), During(2)],
        ),
        (
            true,
            Theirs,
            &[
                Make(2),
                Pass,
                Call(2, 0),
                Stop(1, 1, 0),
                Change(0),
                Pass,
                Stop(2, 0, 0),
            ],
        ),
        (
            true,
            Theirs,
            &[
                Make(0),
                Pass,
                Stop(2, 0, 0),
                Call(0, 2),
                Drop(2),
                Make(0),
                Pass,
                Stop(1, 0, 0),
            ],
        ),
        (
            true,
            Theirs,
            &[Make(1), Pass, Call(1, 2), Pass, Stop(2, 0, 0), Change(2)],
        ),
        (
            true,
            Theirs,
            &[Make(3), Pass, Stop(2, 0, 0), Write(2), CallDir],
        ),
        (true, Mine, &[Make(0), Blip, Pass, Stop(1, 2, 0), Empty(0)]),
        (
            true,
            Theirs,
            &[Make(2), Pass, Write(3), CallDir, Tear(3, 1)],
        ),
        (
            true,
            Theirs,
            &[
                Make(0),
                Call(0, 2),
                Pass,
                CallDir,
                Pass,
                Stop(2, 1, 0),
                Pass,
                Stop(2, 0, 0),
                CallDir,
            ],
        ),
        (
            true,
            Mine,
            &[Make(3), Pass, CallDir, Pass, Stop(2, 0, 0), Pass, CallDir],
        ),
        (
            true,
            Theirs,
            &[
                Make(0),
                Pass,
                Stop(2, 0, 0),
                Call(0, 2),
                Drop(2),
                Make(0),
                Pass,
                Stop(1, 0, 0),
                Pass,
            ],
        ),
        (
            true,
            Mine,
            &[
                Make(3),
                Pass,
                Stop(2, 0, 1),
                Blip,
                Make(1),
                Pass,
                Stop(0, 3, 0),
                Drop(3),
            ],
        ),
        (
            true,
            Mine,
            &[Write(2), Pass, Pass, CallDir, Pass, Stop(1, 2, 1), CallDir],
        ),
        (
            true,
            Mine,
            &[Make(2), Pass, Drop(2), Pass, Stop(2, 0, 1), Tear(2, 1)],
        ),
    ];
    for (pinned, choice, steps) in ways {
        assert_eq!(
            broken((pinned, choice), steps),
            None,
            "{pinned} {choice:?} {steps:?}"
        );
    }
}
