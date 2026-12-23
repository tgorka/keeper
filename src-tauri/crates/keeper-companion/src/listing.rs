//! What the server last listed, in memory: the index writes it, and history
//! finds a conversation and its project in it. No conversation's text is in
//! it (E01-REQ-09), and titles are as the server wrote them: they pass the
//! redactor when they leave.

use std::collections::BTreeMap;

use keeper_ports::companion::{Change, ProjectRecord, Snapshot, ThreadRecord};

/// The projects and conversations the server listed last.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    /// The home of the server whose list this is.
    environment: String,
    projects: BTreeMap<String, ProjectRecord>,
    threads: BTreeMap<String, ThreadRecord>,
    older_settled: u32,
    sequence: u64,
    as_of_ms: Option<u64>,
    live: bool,
}

impl Listing {
    /// Take the server's whole list in place of this one.
    pub fn replace(&mut self, snapshot: Snapshot, now_ms: u64) {
        let by_id = |row: ThreadRecord| (row.id.clone(), row);
        self.environment = snapshot.environment_id;
        self.threads = snapshot.threads.into_iter().map(by_id).collect();
        self.projects.clear();
        self.add_projects(snapshot.projects);
        self.older_settled = snapshot.older_settled;
        self.sequence = snapshot.sequence;
        self.as_of_ms = Some(now_ms);
    }

    /// Apply one change; `false`, and nothing done, for one older than the
    /// last applied (a replay repeats some).
    pub fn apply(&mut self, sequence: u64, change: Change, now_ms: u64) -> bool {
        if sequence < self.sequence {
            return false;
        }
        match change {
            Change::Row(row) => {
                self.threads.insert(row.id.clone(), *row);
            }
            Change::RowGone(id) => {
                self.threads.remove(&id);
            }
            Change::Project(project) => {
                self.projects.insert(project.id.clone(), project);
            }
            Change::ProjectGone(id) => {
                self.projects.remove(&id);
            }
        }
        self.sequence = sequence;
        self.as_of_ms = Some(now_ms);
        true
    }

    /// Know `projects` too: the archive and older pages name some no
    /// snapshot does.
    pub fn add_projects(&mut self, projects: Vec<ProjectRecord>) {
        self.projects
            .extend(projects.into_iter().map(|p| (p.id.clone(), p)));
    }

    /// Say whether the connection follows the server now, and when it was
    /// last known to.
    pub fn set_live(&mut self, live: bool, now_ms: u64) {
        if live || self.live {
            self.as_of_ms = Some(now_ms);
        }
        self.live = live;
    }

    /// The home of the server that gave the list: empty before the first, when
    /// there is no row and no project either. What a row is of is read here, not
    /// from [`crate::Companion::environment`], which the next server found changes
    /// before its list is there.
    #[must_use]
    pub fn environment(&self) -> &str {
        &self.environment
    }

    #[must_use]
    pub fn thread(&self, id: &str) -> Option<&ThreadRecord> {
        self.threads.get(id)
    }

    /// The active list's rows, subagents' among them, by id.
    pub fn threads(&self) -> impl Iterator<Item = &ThreadRecord> {
        self.threads.values()
    }

    /// How many subagents of the conversation `id` the server lists.
    #[must_use]
    pub fn subagents(&self, id: &str) -> u32 {
        let of = |row: &&ThreadRecord| row.subagent_of.as_deref() == Some(id);
        u32::try_from(self.threads.values().filter(of).count()).unwrap_or(u32::MAX)
    }

    #[must_use]
    pub fn project(&self, id: &str) -> Option<&ProjectRecord> {
        self.projects.get(id)
    }

    /// The projects known, by id.
    pub fn projects(&self) -> impl Iterator<Item = &ProjectRecord> {
        self.projects.values()
    }

    /// How many settled conversations are older than those listed here.
    #[must_use]
    pub fn older_settled(&self) -> u32 {
        self.older_settled
    }

    /// The last sequence applied: what a watch goes on from.
    #[must_use]
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// When this was last the server's own list; `None` before the first.
    #[must_use]
    pub fn as_of_ms(&self) -> Option<u64> {
        self.as_of_ms
    }

    /// Whether the connection follows the server now.
    #[must_use]
    pub fn live(&self) -> bool {
        self.live
    }
}
