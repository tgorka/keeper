//! A drive's live tree, read folder by folder as it is asked about.
//!
//! A pass over a drive's folder on this device asks for the entries at the
//! paths it finds there and for the files this device has: some hundreds of
//! folders of a drive that may hold tens of thousands. Each folder is read
//! once, whole, and kept as it was read: what one [`LiveTree`] answered of a
//! folder it answers again, whatever the replica learns meanwhile. So whoever
//! compares the drive with a disk reads the drive's folder first
//! ([`LiveTree::read`]), and an entry deleted elsewhere in between is not taken
//! for a file the person made.
//!
//! A question the replica fails is an error and never "nothing there": what is
//! not in the tree is sent as new, and what is may be deleted.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use keeper_files_api::rows::{Entry, Kind, Lifecycle};
use keeper_paths::names::name_fold;

use crate::{Files, FilesError};

/// Where a tree is read from: the manifest's rows on this device.
pub(crate) trait Rows {
    /// The entry `id`, whatever its lifecycle.
    fn entry(&self, id: &str) -> Result<Option<Entry>, FilesError>;
    /// The live entries of the folder `id`, by fold, then id.
    fn children(&self, id: &str) -> Result<Vec<Entry>, FilesError>;
    /// The live files of the domain, of every drive, that `named` names.
    fn files(&self, named: Named<'_>) -> Result<Vec<Entry>, FilesError>;
}

/// Files by their name, as it is written.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Named<'n> {
    /// It is this one.
    Exactly(&'n str),
    /// This is in it.
    Holding(&'n str),
}

impl Rows for Files {
    fn entry(&self, id: &str) -> Result<Option<Entry>, FilesError> {
        Files::entry(self, id)
    }

    fn children(&self, id: &str) -> Result<Vec<Entry>, FilesError> {
        Files::children(self, id)
    }

    fn files(&self, named: Named<'_>) -> Result<Vec<Entry>, FilesError> {
        self.live_files(named)
    }
}

/// A drive's live tree. Its paths are the drive's, `""` its root's; they are
/// asked for under the fold, segment by segment.
pub(crate) struct LiveTree<'f> {
    rows: &'f dyn Rows,
    root: Rc<Entry>,
    read: RefCell<Read>,
}

#[derive(Default)]
struct Read {
    /// The live children of each folder that was read, by its id.
    folders: HashMap<String, Rc<Folder>>,
    /// Which read folder each live entry was found in.
    parents: HashMap<String, String>,
    /// Where each entry that was asked for lies; `None` for one that is not in
    /// this tree.
    places: HashMap<String, Option<Place>>,
}

#[derive(Clone)]
struct Place {
    path: Rc<str>,
    kind: Kind,
}

/// The live children of one folder, in the manifest's order.
struct Folder {
    children: Vec<Rc<Entry>>,
    /// By the fold of the name. More than one only where the replica is
    /// between two states: a server admits one live child a fold.
    by_fold: HashMap<String, Vec<usize>>,
    by_id: HashMap<String, usize>,
}

impl Folder {
    fn new(children: Vec<Entry>) -> Self {
        let mut by_fold: HashMap<String, Vec<usize>> = HashMap::with_capacity(children.len());
        let mut by_id = HashMap::with_capacity(children.len());
        for (at, child) in children.iter().enumerate() {
            by_fold.entry(name_fold(&child.name)).or_default().push(at);
            by_id.insert(child.id.clone(), at);
        }
        Self {
            children: children.into_iter().map(Rc::new).collect(),
            by_fold,
            by_id,
        }
    }

    fn named<'a>(&'a self, fold: &str) -> impl Iterator<Item = &'a Rc<Entry>> {
        let found = self.by_fold.get(fold).map_or(&[][..], Vec::as_slice);
        found.iter().filter_map(|at| self.children.get(*at))
    }

    fn child(&self, id: &str) -> Option<&Rc<Entry>> {
        self.children.get(*self.by_id.get(id)?)
    }
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

impl Files {
    /// `drive`'s live tree. Of the drive itself only its root is read here.
    pub(crate) fn live_tree(&self, drive: &str) -> Result<LiveTree<'_>, FilesError> {
        let found = self.drive(drive)?;
        let root = self
            .entry(&found.root_id)?
            .ok_or_else(|| FilesError::NotFound(format!("drive {drive}")))?;
        Ok(LiveTree::new(self, root))
    }
}

impl<'f> LiveTree<'f> {
    pub(crate) fn new(rows: &'f dyn Rows, root: Entry) -> Self {
        Self {
            rows,
            root: Rc::new(root),
            read: RefCell::default(),
        }
    }

    /// The live children of the folder `id`, read now if they were not.
    fn folder(&self, id: &str) -> Result<Rc<Folder>, FilesError> {
        if let Some(known) = self.read.borrow().folders.get(id) {
            return Ok(Rc::clone(known));
        }
        let folder = Rc::new(Folder::new(self.rows.children(id)?));
        let mut read = self.read.borrow_mut();
        for child in &folder.children {
            read.parents.insert(child.id.clone(), id.to_owned());
        }
        read.folders.insert(id.to_owned(), Rc::clone(&folder));
        Ok(folder)
    }

    /// The live entry at `rel`.
    pub(crate) fn at(&self, rel: &str) -> Result<Option<Rc<Entry>>, FilesError> {
        let folds: Vec<String> = match rel {
            "" => Vec::new(),
            rel => rel.split('/').map(name_fold).collect(),
        };
        self.below(&self.root, &folds)
    }

    fn below(&self, entry: &Rc<Entry>, folds: &[String]) -> Result<Option<Rc<Entry>>, FilesError> {
        let Some((fold, rest)) = folds.split_first() else {
            return Ok(Some(Rc::clone(entry)));
        };
        if entry.kind != Kind::Dir {
            return Ok(None);
        }
        for child in self.folder(&entry.id)?.named(fold) {
            if let Some(found) = self.below(child, rest)? {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// Reads what the drive holds in its folder at `rel`, if it holds one: from
    /// then on nothing that happens to the drive changes what is answered of it.
    pub(crate) fn read(&self, rel: &str) -> Result<(), FilesError> {
        let mut at = vec![Rc::clone(&self.root)];
        let names = rel.split('/').filter(|_| !rel.is_empty());
        for fold in names.map(name_fold) {
            let mut below = Vec::new();
            for folder in at.iter().filter(|entry| entry.kind == Kind::Dir) {
                below.extend(self.folder(&folder.id)?.named(&fold).cloned());
            }
            at = below;
        }
        for folder in at.iter().filter(|entry| entry.kind == Kind::Dir) {
            self.folder(&folder.id)?;
        }
        Ok(())
    }

    /// The path (in the real names) of the live entry `id`; `None` for one that
    /// is not in this tree: not live, below a folder that is not, or another
    /// drive's.
    pub(crate) fn path_of(&self, id: &str) -> Result<Option<Rc<str>>, FilesError> {
        Ok(self.place(id)?.map(|place| place.path))
    }

    fn place(&self, id: &str) -> Result<Option<Place>, FilesError> {
        // Up to a folder whose place is known.
        let mut chain: Vec<(String, String)> = Vec::new();
        let mut climbed: HashSet<String> = HashSet::new();
        let mut current = id.to_owned();
        let mut place = loop {
            if current == self.root.id {
                break Some(Place {
                    path: Rc::from(""),
                    kind: self.root.kind,
                });
            }
            if let Some(known) = self.read.borrow().places.get(&current) {
                break known.clone();
            }
            if !climbed.insert(current.clone()) {
                break None;
            }
            let parent = self.read.borrow().parents.get(&current).cloned();
            let parent = match parent {
                Some(parent) => Some(parent),
                None => self
                    .rows
                    .entry(&current)?
                    .filter(|entry| entry.lifecycle == Lifecycle::Live)
                    .map(|entry| entry.parent_id),
            };
            let Some(parent) = parent else {
                self.read.borrow_mut().places.insert(current, None);
                break None;
            };
            chain.push((current, parent.clone()));
            current = parent;
        };
        // And down again, by what each folder holds.
        for (id, parent) in chain.into_iter().rev() {
            place = match place.filter(|above| above.kind == Kind::Dir) {
                Some(above) => {
                    let folder = self.folder(&parent)?;
                    folder.child(&id).map(|child| Place {
                        path: Rc::from(join(&above.path, &child.name)),
                        kind: child.kind,
                    })
                }
                None => None,
            };
            self.read.borrow_mut().places.insert(id, place.clone());
        }
        Ok(place)
    }

    /// The ids of the live children of the folder `entry` of this tree; `None`
    /// for a file.
    pub(crate) fn children(&self, entry: &Entry) -> Result<Option<Vec<String>>, FilesError> {
        if entry.kind != Kind::Dir {
            return Ok(None);
        }
        let folder = self.folder(&entry.id)?;
        Ok(Some(
            folder
                .children
                .iter()
                .map(|child| child.id.clone())
                .collect(),
        ))
    }

    /// How many live entries are below the folder `entry` of this tree, itself
    /// not among them. It reads all of them.
    pub(crate) fn descendants(&self, entry: &Entry) -> Result<usize, FilesError> {
        // Two folders read at two moments may each hold the other.
        let mut counted: HashSet<String> = HashSet::from([entry.id.clone()]);
        let mut stack = Vec::new();
        if entry.kind == Kind::Dir {
            stack.push(entry.id.clone());
        }
        while let Some(id) = stack.pop() {
            for child in &self.folder(&id)?.children {
                if counted.insert(child.id.clone()) && child.kind == Kind::Dir {
                    stack.push(child.id.clone());
                }
            }
        }
        Ok(counted.len() - 1)
    }

    /// The live files of this tree that `named` names, with their paths.
    pub(crate) fn files(&self, named: Named<'_>) -> Result<Vec<(Rc<str>, Entry)>, FilesError> {
        let mut found = Vec::new();
        for entry in self.rows.files(named)? {
            if let Some(path) = self.path_of(&entry.id)? {
                found.push((path, entry));
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
impl LiveTree<'_> {
    /// How many folders were read.
    pub(crate) fn folders_read(&self) -> usize {
        self.read.borrow().folders.len()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::expect_used)]
    use std::cell::Cell;

    use keeper_files_api::names::FileMode;

    use super::*;
    use crate::writeback::fold_path;

    /// A manifest in memory, which may fail or change while it is read.
    #[derive(Default)]
    pub(crate) struct Manifest {
        rows: RefCell<HashMap<String, Entry>>,
        /// How many questions were asked.
        asked: Cell<usize>,
        /// The question that fails, counted from one.
        fails: Cell<Option<usize>>,
    }

    pub(crate) fn entry(id: &str, parent: &str, name: &str, kind: Kind) -> Entry {
        let file = kind == Kind::File;
        Entry {
            id: id.to_owned(),
            domain: "d".to_owned(),
            drive_key: "k".to_owned(),
            parent_id: parent.to_owned(),
            name: name.to_owned(),
            name_fold: name_fold(name),
            kind,
            content_id: file.then(|| format!("sha256:{id}")),
            size: file.then_some(1),
            media_type: None,
            mtime_ms: None,
            mode: FileMode::Normal,
            revision: "1".to_owned(),
            lifecycle: Lifecycle::Live,
            created_event_id: "e".to_owned(),
            updated_event_id: "e".to_owned(),
            updated_seq: "1".to_owned(),
        }
    }

    impl Manifest {
        pub(crate) fn of(entries: impl IntoIterator<Item = Entry>) -> Self {
            let manifest = Self::default();
            for entry in entries {
                manifest.put(entry);
            }
            manifest
        }

        /// A drive that holds nothing.
        pub(crate) fn empty() -> Self {
            Self::of([entry("root", "root", "drive", Kind::Dir)])
        }

        pub(crate) fn tree(&self) -> LiveTree<'_> {
            let root = self.rows.borrow().get("root").cloned();
            LiveTree::new(self, root.expect("a root"))
        }

        fn put(&self, entry: Entry) {
            self.rows.borrow_mut().insert(entry.id.clone(), entry);
        }

        fn delete(&self, id: &str) {
            let mut rows = self.rows.borrow_mut();
            rows.get_mut(id).expect("an entry").lifecycle = Lifecycle::Deleted;
        }

        fn ask(&self) -> Result<(), FilesError> {
            self.asked.set(self.asked.get() + 1);
            match self.fails.get() {
                Some(at) if at == self.asked.get() => Err(FilesError::Row("it fails".to_owned())),
                _ => Ok(()),
            }
        }

        fn chosen(&self, is: impl Fn(&Entry) -> bool) -> Vec<Entry> {
            let rows = self.rows.borrow();
            let live = rows.values().filter(|e| e.lifecycle == Lifecycle::Live);
            let mut found: Vec<Entry> = live.filter(|e| is(e)).cloned().collect();
            found.sort_by(|a, b| (&a.name_fold, &a.id).cmp(&(&b.name_fold, &b.id)));
            found
        }
    }

    impl Rows for Manifest {
        fn entry(&self, id: &str) -> Result<Option<Entry>, FilesError> {
            self.ask()?;
            Ok(self.rows.borrow().get(id).cloned())
        }

        fn children(&self, id: &str) -> Result<Vec<Entry>, FilesError> {
            self.ask()?;
            Ok(self.chosen(|e| e.parent_id == id && e.id != id))
        }

        fn files(&self, named: Named<'_>) -> Result<Vec<Entry>, FilesError> {
            self.ask()?;
            let is = |name: &str| match named {
                Named::Exactly(exactly) => name == exactly,
                Named::Holding(part) => name.contains(part),
            };
            Ok(self.chosen(|e| e.kind == Kind::File && is(&e.name)))
        }
    }

    /// The whole tree read at once, as a pass did before 5.11: the measure.
    struct Whole {
        by_fold: HashMap<String, Entry>,
        path_of: HashMap<String, String>,
        children: HashMap<String, Vec<String>>,
    }

    impl Whole {
        fn of(rows: &dyn Rows, root: Entry) -> Self {
            let mut tree = Self {
                by_fold: HashMap::new(),
                path_of: HashMap::new(),
                children: HashMap::new(),
            };
            let mut stack = vec![(root, String::new())];
            while let Some((entry, rel)) = stack.pop() {
                if entry.kind == Kind::Dir {
                    let children = rows.children(&entry.id).expect("children");
                    let ids = children.iter().map(|child| child.id.clone()).collect();
                    tree.children.insert(entry.id.clone(), ids);
                    for child in children {
                        let child_rel = join(&rel, &child.name);
                        stack.push((child, child_rel));
                    }
                }
                tree.path_of.insert(entry.id.clone(), rel.clone());
                tree.by_fold.insert(fold_path(&rel), entry);
            }
            tree
        }

        fn descendants(&self, id: &str) -> usize {
            let below = self.children.get(id).into_iter().flatten();
            below.map(|child| 1 + self.descendants(child)).sum()
        }
    }

    struct Random(u64);

    impl Random {
        fn below(&mut self, most: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            usize::try_from(self.0 % most as u64).expect("a number")
        }
    }

    const NAMES: [&str; 11] = [
        "notes",
        "Notes",
        "NOTES",
        "a.md",
        "A.md",
        "Żagiel",
        "żagiel",
        "straße",
        "b.sync-conflict-20260725-120000-laptop.md",
        "deep",
        ".keeper",
    ];

    /// Some folders and files, live and not, under one another in any way: in
    /// another drive, under a file, under what is gone, round in a circle, and
    /// more than one of a name.
    fn random(seed: u64) -> Manifest {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let many = 3 + random.below(38);
        let manifest = Manifest::of([
            entry("root", "root", "drive", Kind::Dir),
            entry("other", "other", "another", Kind::Dir),
        ]);
        for n in 0..many {
            let parent = match random.below(12) {
                0 => "other".to_owned(),
                1..=3 => "root".to_owned(),
                4 => format!("e{:02}", random.below(many)),
                5 => "nowhere".to_owned(),
                _ if n == 0 => "root".to_owned(),
                _ => format!("e{:02}", random.below(n)),
            };
            let kind = match random.below(5) {
                0..=2 => Kind::Dir,
                _ => Kind::File,
            };
            let name = NAMES[random.below(NAMES.len())];
            let mut one = entry(&format!("e{n:02}"), &parent, name, kind);
            if random.below(8) == 0 {
                one.lifecycle = Lifecycle::Deleted;
            }
            manifest.put(one);
        }
        manifest
    }

    /// Whatever is asked and in whatever order, it answers as the whole tree
    /// does.
    #[test]
    fn it_answers_as_the_whole_tree_does() {
        // How many of the questions had an answer.
        let mut answered = [0; 5];
        for seed in 1..=3_000 {
            let manifest = random(seed);
            let mut random = Random(seed);
            let root = manifest.rows.borrow()["root"].clone();
            let whole = Whole::of(&manifest, root);
            let tree = manifest.tree();
            let ids: Vec<String> = manifest.rows.borrow().keys().cloned().collect();
            let mut paths: Vec<String> = whole.path_of.values().cloned().collect();
            paths.sort();
            for _ in 0..60 {
                let id = &ids[random.below(ids.len())];
                // A path there is, or one with a name more, or fewer, or in
                // other capitals.
                let mut rel = paths[random.below(paths.len())].clone();
                match random.below(4) {
                    0 => rel = join(&rel, NAMES[random.below(NAMES.len())]),
                    1 => rel = rel.rsplit_once('/').map_or("", |(up, _)| up).to_owned(),
                    2 => rel = rel.to_uppercase(),
                    _ => {}
                }
                let question = random.below(5);
                let known = whole.by_fold.contains_key(&fold_path(&rel));
                answered[question] += usize::from(match question {
                    0 => whole.path_of.contains_key(id),
                    _ => known,
                });
                match question {
                    0 => assert_eq!(
                        tree.path_of(id).expect("read").as_deref(),
                        whole.path_of.get(id).map(String::as_str),
                        "{seed}: where {id} is"
                    ),
                    1 => tree.read(&rel).expect("read"),
                    2 => {
                        let Some(entry) = whole.by_fold.get(&fold_path(&rel)) else {
                            continue;
                        };
                        let children = tree.children(entry).expect("read");
                        assert_eq!(children.as_ref(), whole.children.get(&entry.id), "{seed}");
                    }
                    3 => {
                        let Some(entry) = whole.by_fold.get(&fold_path(&rel)) else {
                            continue;
                        };
                        let below = tree.descendants(entry).expect("read");
                        assert_eq!(below, whole.descendants(&entry.id), "{seed}: below {rel}");
                    }
                    _ => assert_eq!(
                        tree.at(&rel).expect("read").as_deref(),
                        whole.by_fold.get(&fold_path(&rel)),
                        "{seed}: at {rel:?}"
                    ),
                }
            }
            let named = Named::Holding(".sync-conflict-");
            let mut copies: Vec<(String, String)> = tree
                .files(named)
                .expect("read")
                .into_iter()
                .map(|(path, entry)| (path.to_string(), entry.id))
                .collect();
            copies.sort();
            let files = whole.path_of.iter().filter(|(id, path)| {
                path.contains(".sync-conflict-")
                    && manifest.rows.borrow()[*id].kind == Kind::File
                    && manifest.rows.borrow()[*id].name.contains(".sync-conflict-")
            });
            let mut expected: Vec<(String, String)> =
                files.map(|(id, path)| (path.clone(), id.clone())).collect();
            expected.sort();
            assert_eq!(copies, expected, "{seed}: the copies");
        }
        assert!(answered.iter().all(|found| *found > 5_000), "{answered:?}");
    }

    /// Whichever question fails, whoever asked is told, and never that there is
    /// nothing. Asked again, it answers right.
    #[test]
    fn a_question_that_fails_is_no_absence() {
        for seed in 1..=400 {
            let manifest = random(seed);
            let root = manifest.rows.borrow()["root"].clone();
            let whole = Whole::of(&manifest, root);
            let mut fail = 1;
            loop {
                let tree = manifest.tree();
                manifest.asked.set(0);
                manifest.fails.set(Some(fail));
                let mut failed = 0;
                for (id, path) in &whole.path_of {
                    match tree.path_of(id) {
                        Ok(found) => assert_eq!(found.as_deref(), Some(path.as_str()), "{seed}"),
                        Err(_) => failed += 1,
                    }
                    match tree.at(path) {
                        Ok(found) => {
                            assert_eq!(found.as_deref(), whole.by_fold.get(&fold_path(path)));
                        }
                        Err(_) => failed += 1,
                    }
                }
                manifest.fails.set(None);
                if failed == 0 {
                    break;
                }
                assert_eq!(failed, 1, "{seed}: the failure is not kept");
                fail += 1;
            }
        }
    }

    /// What was read stays as it was read, and what is asked about later is
    /// asked of the folder that was read.
    #[test]
    fn a_folder_is_what_it_was_when_it_was_read() {
        let manifest = Manifest::of([
            entry("root", "root", "drive", Kind::Dir),
            entry("dir", "root", "notes", Kind::Dir),
            entry("old", "dir", "old.md", Kind::File),
        ]);
        let tree = manifest.tree();
        tree.read("notes").expect("read");
        manifest.delete("old");
        manifest.put(entry("new", "dir", "new.md", Kind::File));
        let at = |rel: &str| tree.at(rel).expect("read").map(|found| found.id.clone());
        assert_eq!(at("notes/old.md").as_deref(), Some("old"));
        assert_eq!(at("notes/new.md"), None);
        assert_eq!(
            tree.path_of("old").expect("read").as_deref(),
            Some("notes/old.md")
        );
        assert_eq!(tree.path_of("new").expect("read"), None);
        let next = manifest.tree();
        assert_eq!(next.path_of("old").expect("read"), None);
        assert!(next.at("notes/new.md").expect("read").is_some());
    }

    /// Two folders that are moved into one another between their readings hold
    /// each other, and what is below them is still counted once.
    #[test]
    fn folders_that_hold_each_other_are_counted_to_an_end() {
        let manifest = Manifest::of([
            entry("root", "root", "drive", Kind::Dir),
            entry("x", "root", "x", Kind::Dir),
            entry("d", "x", "d", Kind::Dir),
            entry("f", "x", "f", Kind::File),
        ]);
        let tree = manifest.tree();
        assert!(tree.path_of("f").expect("read").is_some());
        manifest.put(entry("d", "root", "d", Kind::Dir));
        manifest.put(entry("x", "d", "x", Kind::Dir));
        let x = tree.at("x").expect("read").expect("x");
        assert_eq!(tree.descendants(&x).expect("read"), 2);
    }

    /// Of two folders of one name both are read before the disk is.
    #[test]
    fn every_folder_of_a_name_is_read() {
        let manifest = Manifest::of([
            entry("root", "root", "drive", Kind::Dir),
            entry("one", "root", "notes", Kind::Dir),
            entry("two", "root", "Notes", Kind::Dir),
            entry("old", "two", "old.md", Kind::File),
        ]);
        let tree = manifest.tree();
        tree.read("NOTES").expect("read");
        manifest.delete("old");
        let found = tree.at("notes/old.md").expect("read");
        assert_eq!(found.map(|found| found.id.clone()).as_deref(), Some("old"));
    }

    /// Only the folders on the way are read, and each once.
    #[test]
    fn it_reads_the_folders_it_is_asked_about() {
        let mut rows = vec![entry("root", "root", "drive", Kind::Dir)];
        for n in 0..500 {
            rows.push(entry(
                &format!("d{n}"),
                "root",
                &format!("folder {n}"),
                Kind::Dir,
            ));
            rows.push(entry(
                &format!("f{n}"),
                &format!("d{n}"),
                "a.md",
                Kind::File,
            ));
        }
        let manifest = Manifest::of(rows);
        let tree = manifest.tree();
        for _ in 0..3 {
            assert!(tree.at("folder 7/a.md").expect("read").is_some());
            assert!(tree.at("folder 7/b.md").expect("read").is_none());
            assert_eq!(
                tree.path_of("f9").expect("read").as_deref(),
                Some("folder 9/a.md")
            );
        }
        assert_eq!(tree.folders_read(), 3, "the root and two of its folders");
        // Three folders, and where `f9` is.
        assert_eq!(manifest.asked.get(), 4);
    }
}
