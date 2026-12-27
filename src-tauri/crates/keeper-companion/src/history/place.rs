//! Where a conversation goes (CO/AD-12, CO/AD-13): the session that binds
//! its project (`t3_projects` in an active session's `README.md`, the newest
//! folder first), else a new flat session made from keeper's template; the
//! file `conversations/<date>-<HHMM>-<slug>-<id8>.md` ([`short_id`]), and its
//! parts.
//!
//! [`write`] is the whole of one write, blocking: it asks the drives whether
//! this device keeps the very file before each one, and before it makes a
//! folder for it; and it writes nowhere but in a session's `conversations/`,
//! and once a new session.

use std::sync::Arc;

use keeper_ports::companion::{DriveFacts, Drives, Redactor, SessionFile, Written};

use super::file::{sha, Folder, Hooks, Swapped};
use super::render::{self, Entry, Meta, Part, Pos};
use crate::health::Stopped;

/// The most characters of a slug.
const SLUG_MAX: usize = 48;

/// `text` as a name's part: lower-case ASCII letters and digits parted by
/// single dashes; `fallback` when nothing is left.
#[must_use]
pub fn slug(text: &str, fallback: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let mut out: String = out.trim_end_matches('-').chars().take(SLUG_MAX).collect();
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        fallback.to_owned()
    } else {
        out
    }
}

/// Whether a name may hold `c` of an id.
fn held(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
}

/// Whether a name may hold `id` as it is.
fn plain_name(id: &str) -> bool {
    !id.is_empty() && id.chars().all(held)
}

/// The eight characters of a conversation's id that tell it from others in a
/// name: a UUID's first. The ids agents make (`mcp:launch:…`,
/// `thread:delegated-task:…`) all begin alike and hold what a name cannot: of
/// such an id it is the digest's first.
#[must_use]
pub fn short_id(id: &str) -> String {
    if plain_name(id) {
        id.chars().take(8).collect()
    } else {
        sha(id.as_bytes())[..8].to_owned()
    }
}

/// The most characters of a conversation's id a name holds whole.
const ID_MAX: usize = 64;

/// A conversation's whole id as a name's part, for when another
/// conversation's file holds the name with [`short_id`]: one a name cannot
/// hold, or a longer one than it can take, is its beginning and its digest.
#[must_use]
pub fn whole_id(id: &str) -> String {
    if plain_name(id) && id.len() <= ID_MAX {
        return id.to_owned();
    }
    let begins = id.chars().take(16);
    let begins: String = begins.map(|c| if held(c) { c } else { '-' }).collect();
    format!("{begins}-{}", &sha(id.as_bytes())[..32])
}

/// Part `k`'s file name of the conversation named `base`.
#[must_use]
pub fn part_name(base: &str, k: u32) -> String {
    if k <= 1 {
        format!("{base}.md")
    } else {
        format!("{base}-{k}.md")
    }
}

/// The base a part's file name was made from.
#[must_use]
pub fn base_of(file: &str, k: u32) -> String {
    let name = file.rsplit('/').next().unwrap_or(file);
    let stem = name.strip_suffix(".md").unwrap_or(name);
    if k > 1 {
        if let Some(base) = stem.strip_suffix(&format!("-{k}")) {
            return base.to_owned();
        }
    }
    stem.to_owned()
}

/// The frontmatter of a markdown file, between its first two `---` lines.
fn frontmatter(text: &str) -> Option<(&str, usize)> {
    let rest = text.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    Some((&rest[..end], 4 + end))
}

/// Whether a session's `README.md` binds `key` (`<environment>/<project>`).
#[must_use]
pub fn binds(readme: &str, key: &str) -> bool {
    let readme = readme.replace("\r\n", "\n");
    let Some((front, _)) = frontmatter(&readme) else {
        return false;
    };
    let unquote = |item: &str| {
        let item = item.trim();
        serde_json::from_str::<String>(item)
            .unwrap_or_else(|_| item.trim_matches(|c| c == '\'' || c == '"').to_owned())
    };
    let mut lines = front.lines();
    while let Some(line) = lines.next() {
        let Some(value) = line.strip_prefix("t3_projects:") else {
            continue;
        };
        let value = value.trim();
        // As keeper writes it, whatever is in an id: a comma parts none.
        if let Ok(keys) = serde_json::from_str::<Vec<String>>(value) {
            return keys.iter().any(|bound| bound == key);
        }
        if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            return inner.split(',').any(|item| unquote(item) == key);
        }
        if !value.is_empty() {
            return unquote(value) == key;
        }
        // A block list: `  - item` lines.
        return lines
            .map_while(|line| line.trim_start().strip_prefix("- "))
            .any(|item| unquote(item) == key);
    }
    false
}

/// `readme` with `t3_projects: ["<key>"]` in its frontmatter.
#[must_use]
pub fn with_binding(readme: &str, key: &str) -> String {
    let line = format!("t3_projects: [{}]", render::exact(key));
    match frontmatter(readme) {
        Some((_, end)) => format!("{}\n{line}{}", &readme[..end], &readme[end..]),
        None => format!("---\n{line}\n---\n{readme}"),
    }
}

/// What one write needs, all of it read before the disk is touched.
pub struct Job {
    pub drives: Arc<dyn Drives>,
    /// What each part passes once more as it will stand.
    pub redactor: Arc<dyn Redactor>,
    pub drive: DriveFacts,
    /// Whether the person asked for this conversation: what they deleted of
    /// it is written again, and only then.
    pub asked: bool,
    /// The yes it is written under ([`Written::yes_ms`]).
    pub yes_ms: u64,
    /// `<environment>/<project>`, as a session's `t3_projects` names it.
    pub key: String,
    /// The project's title and slug, clean, for a new session.
    pub project_title: String,
    pub project_slug: String,
    /// A new conversation's base name, and the same with the whole id.
    pub base: String,
    pub base_whole: String,
    /// `YYYY-MM-DD` and `YYYY-MM-DD-HHMM`, now, for a new session.
    pub date: String,
    pub stamp: String,
    /// What keeper wrote last for it in this drive.
    pub written: Option<Written>,
    pub meta: Meta,
    pub entries: Vec<Entry>,
    pub hooks: Hooks,
}

/// How a write ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Written; what to remember.
    Wrote(Written),
    /// Nothing changed since keeper last wrote.
    Unchanged,
}

/// An error's own words may be a file's name, which is a conversation's title:
/// a log holds only what kind it is.
fn disk(error: &std::io::Error) -> Stopped {
    tracing::warn!(
        kind = %error.kind(),
        os = error.raw_os_error(),
        "companion: a conversation could not be written"
    );
    Stopped::Disk
}

impl Job {
    /// Whether this device keeps `relative`: a no, or no answer, writes
    /// nothing.
    fn kept(&self, relative: &str) -> Result<(), Stopped> {
        match self.drives.keeps_path(&self.drive.id, relative) {
            Ok(true) => Ok(()),
            Ok(false) => Err(Stopped::ZoneNotKept),
            // The drive's words may be the file's name.
            Err(_) => {
                tracing::debug!("companion: whether a file is kept here was not read");
                Err(Stopped::ZoneNotKept)
            }
        }
    }

    fn zone(&self) -> Result<&str, Stopped> {
        self.drive.sessions.as_deref().ok_or(Stopped::ZoneNotKept)
    }

    /// Part `k` of `entries` from `at`, and where the next one starts. Every
    /// text in it has passed the redactor; the whole does once more, for what
    /// stands beside each other only there.
    fn part(&self, meta: &Meta, entries: &[Entry], k: u32, at: Pos) -> (Part, Option<Pos>) {
        self.part_with_about(meta, entries, k, at, true)
    }

    /// [`Job::part`], optionally omitting `t3_about` to compare a standing
    /// legacy part in its original format (Story 3.4).
    fn part_with_about(
        &self,
        meta: &Meta,
        entries: &[Entry],
        k: u32,
        at: Pos,
        include_about: bool,
    ) -> (Part, Option<Pos>) {
        let clean = |part: &Part| self.redactor.redact(&String::from_utf8_lossy(&part.bytes));
        let (part, next) = render::render_one_with_about(meta, entries, k, at, include_about);
        let found = clean(&part).count;
        if found == 0 {
            return (part, next);
        }
        tracing::warn!("companion: a secret was put together in a conversation's file");
        let meta = Meta {
            redacted: meta.redacted.saturating_add(found),
            ..meta.clone()
        };
        let (mut part, next) = render::render_one_with_about(&meta, entries, k, at, include_about);
        part.bytes = clean(&part).text.into_bytes();
        (part, next)
    }
}

/// The folder at `relative` below `folder`; `None` when there is none.
fn there(folder: &Folder, relative: &str) -> Result<Option<Folder>, Stopped> {
    match folder.open(relative, false) {
        Ok(folder) => Ok(Some(folder)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(disk(&error)),
    }
}

/// Write `job`'s conversation: in place while the file is keeper's, in a
/// next part when it is not.
pub fn write(job: &Job) -> Result<Outcome, Stopped> {
    let root_path = job.drive.root.as_deref().ok_or(Stopped::ZoneNotKept)?;
    let zone = job.zone()?;
    let root = Folder::root(root_path).map_err(|error| disk(&error))?;
    let Some(written) = &job.written else {
        let at = Start {
            base: &job.base,
            k: 1,
            from: Pos::default(),
            ours: None,
            whole: Some(&job.base_whole),
        };
        let session = placed(job, &root, zone, &part_name(at.base, at.k))?;
        return parts(job, &session, at).map_err(Failed::stopped);
    };
    if let Some(session) = session_of(job, &root, zone, written)? {
        return continued(job, &session, written);
    }
    // Removed, with every part in it: the conversation goes on where its
    // project is kept now, after what was written, or whole when asked for.
    let base = base_of(&written.file, written.part);
    let (k, from) = if job.asked {
        (1, Pos::default())
    } else {
        let after = render::after(&job.entries, &written.through);
        (written.part + 1, after)
    };
    if from.index >= job.entries.len() {
        return Ok(Outcome::Unchanged);
    }
    let session = placed(job, &root, zone, &part_name(&base, k))?;
    let at = Start {
        base: &base,
        k,
        from,
        ours: None,
        whole: None,
    };
    parts(job, &session, at).map_err(Failed::stopped)
}

/// Why [`parts`] wrote nothing more.
enum Failed {
    Stop(Stopped),
    /// The file keeper wrote last was not its own at the exchange.
    Theirs,
}

impl Failed {
    fn stopped(self) -> Stopped {
        match self {
            Self::Stop(why) => why,
            // Only a replacement is answered so, and the caller handles it.
            Self::Theirs => Stopped::Disk,
        }
    }
}

impl From<Stopped> for Failed {
    fn from(why: Stopped) -> Self {
        Self::Stop(why)
    }
}

/// The session that holds the file of `written`: where it was, or where the
/// sessions' own verbs move it, to `<zone>/archive/<year>/<its name>/` and
/// back to `<zone>/active/<its name>/`. When none holds it, the session where
/// it was, or one of that name that binds the project; `None` when there is
/// neither, and the session was removed.
fn session_of(
    job: &Job,
    root: &Folder,
    zone: &str,
    written: &Written,
) -> Result<Option<Folder>, Stopped> {
    let session = &written.session;
    let name = session.rsplit('/').next().unwrap_or(session);
    let mut places = vec![session.clone(), format!("{zone}/active/{name}")];
    let archive = format!("{zone}/archive");
    if let Some(archived) = there(root, &archive)? {
        let mut years = archived.folders().map_err(|error| disk(&error))?;
        years.sort_unstable_by(|a, b| b.cmp(a));
        places.extend(years.iter().map(|year| format!("{archive}/{year}/{name}")));
    }
    let mut without = None;
    for place in places {
        let Some(found) = there(root, &place)? else {
            continue;
        };
        let held = there(&found, "conversations")?
            .is_some_and(|folder| matches!(folder.read(file_name(written)), Ok(Some(_))));
        if held {
            return Ok(Some(found));
        }
        if without.is_none() && (place == *session || binds_project(job, &found)) {
            without = Some(found);
        }
    }
    Ok(without)
}

/// The file `written` names, within its session's `conversations/`.
fn file_name(written: &Written) -> &str {
    let file = &written.file;
    file.strip_prefix("conversations/").unwrap_or(file)
}

/// The part keeper wrote last goes on, or the next one starts. A part the
/// person deleted is not written again unless they asked.
fn continued(job: &Job, session: &Folder, written: &Written) -> Result<Outcome, Stopped> {
    let name = file_name(written);
    let base = base_of(name, written.part);
    let conversations = there(session, "conversations")?;
    let read = |name: &str| match &conversations {
        Some(folder) => folder.read(name).map_err(|error| disk(&error)),
        None => Ok(None),
    };
    if job.asked {
        let mut standing = Vec::new();
        for k in 1..=written.part {
            standing.push(read(&part_name(&base, k))?);
        }
        if let Some(outcome) = again(job, session, &base, &standing)? {
            return Ok(outcome);
        }
    }
    let now = read(name)?;
    let ours = now
        .as_deref()
        .filter(|bytes| sha(bytes) == written.sha256)
        .and_then(|bytes| {
            let said = render::read_back(bytes)?;
            let from = render::starting_at(&job.entries, &said.from)?;
            Some((from, said.at, render::has_about(bytes)))
        });
    let Some((from, at, had_about)) = ours else {
        // Edited, or gone: keeper's bytes are not there to go on from.
        return next_part(job, session, &base, written);
    };
    let meta = Meta {
        generated_at: at,
        ..job.meta.clone()
    };
    if let (same, None) = job.part_with_about(&meta, &job.entries, written.part, from, had_about) {
        if sha(&same.bytes) == written.sha256 {
            return Ok(Outcome::Unchanged);
        }
    }
    let at = Start {
        base: &base,
        k: written.part,
        from,
        ours: Some(&written.sha256),
        whole: None,
    };
    match parts(job, session, at) {
        Ok(outcome) => Ok(outcome),
        Err(Failed::Theirs) => next_part(job, session, &base, written),
        Err(Failed::Stop(why)) => Err(why),
    }
}

/// Write each part missing of `standing`, what stands of parts `1..` now: a
/// missing one from where the one before it ends to where the next one that
/// stands starts. `Some` when none stands after it, and the conversation is
/// written to its end; else the last part goes on as ever.
fn again(
    job: &Job,
    session: &Folder,
    base: &str,
    standing: &[Option<Vec<u8>>],
) -> Result<Option<Outcome>, Stopped> {
    let said = |bytes: &Option<Vec<u8>>| bytes.as_deref().and_then(render::read_back);
    let mut from = Pos::default();
    for (k, part) in (1..).zip(standing) {
        if part.is_some() {
            if let Some(said) = said(part) {
                from = render::after(&job.entries, &said.through);
            }
            continue;
        }
        let at = Start {
            base,
            k,
            from,
            ours: None,
            whole: None,
        };
        let rest = &standing[k as usize..];
        if rest.iter().all(Option::is_none) {
            return if from.index < job.entries.len() {
                parts(job, session, at).map(Some).map_err(Failed::stopped)
            } else {
                Ok(None)
            };
        }
        let mut next = rest
            .iter()
            .filter_map(|part| render::starting_at(&job.entries, &said(part)?.from));
        // A message the next part goes on with was cut where this one was
        // full, and is again.
        let to = next.next().map_or(job.entries.len(), |to| {
            to.index + usize::from(to.offset > 0)
        });
        let entries = &job.entries[..to];
        if from.index >= entries.len() {
            continue;
        }
        let (part, next) = job.part(&job.meta, entries, k, from);
        let name = part_name(base, k);
        placed_new(job, session, &name, &part)?;
        from = next.unwrap_or(Pos {
            index: entries.len(),
            offset: 0,
        });
    }
    Ok(None)
}

/// Write `part` as the new file `name` of `session`, where this device keeps
/// it; `false`, and nothing written, when the name is taken.
fn placed_new(job: &Job, session: &Folder, name: &str, part: &Part) -> Result<bool, Stopped> {
    conversations(job, session, name)?
        .create(name, &part.bytes, &job.hooks)
        .map_err(|error| disk(&error))
}

/// `session`'s `conversations/`, made where it is missing, for the file
/// `name`: only once this device is known to keep that file.
fn conversations(job: &Job, session: &Folder, name: &str) -> Result<Folder, Stopped> {
    let relative = session_path(job, session)?;
    job.kept(&format!("{relative}/conversations/{name}"))?;
    session
        .open("conversations", true)
        .map_err(|error| disk(&error))
}

/// The part after the one keeper wrote last, from after its last message.
fn next_part(
    job: &Job,
    session: &Folder,
    base: &str,
    written: &Written,
) -> Result<Outcome, Stopped> {
    let from = render::after(&job.entries, &written.through);
    if from.index >= job.entries.len() {
        return Ok(Outcome::Unchanged);
    }
    let at = Start {
        base,
        k: written.part + 1,
        from,
        ours: None,
        whole: None,
    };
    parts(job, session, at).map_err(Failed::stopped)
}

/// The session's path relative to the drive.
fn session_path(job: &Job, session: &Folder) -> Result<String, Stopped> {
    let root = job.drive.root.as_deref().ok_or(Stopped::ZoneNotKept)?;
    let relative = session.path().strip_prefix(root).ok();
    let parts: Option<Vec<&str>> = relative.and_then(|relative| {
        relative
            .components()
            .map(|part| part.as_os_str().to_str())
            .collect()
    });
    Ok(parts.ok_or(Stopped::Disk)?.join("/"))
}

/// Where [`parts`] starts.
struct Start<'a> {
    base: &'a str,
    /// The first part's number.
    k: u32,
    from: Pos,
    /// The SHA-256 of what keeper wrote last as part `k`: the first part
    /// replaces it, while the file is that.
    ours: Option<&'a String>,
    /// A new conversation's base with its whole id, for when another
    /// conversation's file holds the first name.
    whole: Option<&'a String>,
}

/// Write the parts from `at` on. A part that is not a replacement is a new
/// file; a name taken passes to the whole id once, then to the next number.
fn parts(job: &Job, session: &Folder, at: Start<'_>) -> Result<Outcome, Failed> {
    let session_relative = session_path(job, session)?;
    let Start {
        base,
        mut k,
        from,
        mut ours,
        mut whole,
    } = at;
    let mut base = base.to_owned();
    let mut from = Some(from);
    let mut last: Option<Written> = None;
    while let Some(at) = from {
        let (part, next) = job.part(&job.meta, &job.entries, k, at);
        // What was placed is remembered even when a later part fails: it
        // goes on from there next time, rather than taking keeper's own file
        // for someone's edit.
        let partly = |why: Failed, last: Option<Written>| match (why, last) {
            (Failed::Stop(why), Some(written)) => {
                tracing::warn!(?why, "companion: a conversation was written in part");
                Ok(Outcome::Wrote(written))
            }
            (why, _) => Err(why),
        };
        let name = part_name(&base, k);
        let conversations = match conversations(job, session, &name) {
            Ok(folder) => folder,
            Err(why) => return partly(why.into(), last),
        };
        let placed = match ours.take() {
            Some(ours) => match conversations.replace(&name, &part.bytes, ours, &job.hooks) {
                Ok(Swapped::Done) => true,
                Ok(Swapped::Theirs) => return Err(Failed::Theirs),
                Err(error) => return partly(disk(&error).into(), last),
            },
            None => match conversations.create(&name, &part.bytes, &job.hooks) {
                Ok(placed) => placed,
                Err(error) => return partly(disk(&error).into(), last),
            },
        };
        if !placed {
            // Another conversation's file holds the name.
            match whole.take() {
                Some(other) if *other != base => base.clone_from(other),
                _ => k += 1,
            }
            continue;
        }
        whole = None;
        last = Some(Written {
            drive: job.drive.id.clone(),
            session: session_relative.clone(),
            file: format!("conversations/{name}"),
            part: k,
            sha256: sha(&part.bytes),
            through: part.through.clone(),
            yes_ms: job.yes_ms,
        });
        from = next;
        k += 1;
    }
    Ok(last.map_or(Outcome::Unchanged, Outcome::Wrote))
}

/// The session that binds the project, or a new one, for the file `name`. A
/// drive nobody made a session in yet has no folder of the zone's name.
fn placed(job: &Job, root: &Folder, zone: &str, name: &str) -> Result<Folder, Stopped> {
    if let Some(folder) = there(root, zone)? {
        if let Some(session) = bound(job, &folder)? {
            return Ok(session);
        }
    }
    made(job, root, zone, name)
}

/// Whether `session`'s record binds the project.
fn binds_project(job: &Job, session: &Folder) -> bool {
    match session.read("README.md") {
        Ok(Some(readme)) => binds(&String::from_utf8_lossy(&readme), &job.key),
        _ => false,
    }
}

/// The newest active session whose record binds the project.
fn bound(job: &Job, zone: &Folder) -> Result<Option<Folder>, Stopped> {
    let Some(active) = there(zone, "active")? else {
        return Ok(None);
    };
    let mut names = active.folders().map_err(|error| disk(&error))?;
    names.sort_unstable_by(|a, b| b.cmp(a));
    for name in names {
        let Ok(session) = active.open(&name, false) else {
            continue;
        };
        if binds_project(job, &session) {
            return Ok(Some(session));
        }
    }
    Ok(None)
}

/// The template's entries in a new `session`, its record binding the project.
fn fill(job: &Job, session: &Folder, template: &[SessionFile]) -> Result<(), Stopped> {
    for file in template {
        // A flat entry, or none.
        if keeper_paths::plain_segments(&file.name).map(|names| names.len()) != Ok(1) {
            continue;
        }
        match &file.content {
            None => {
                session.make(&file.name).map_err(|error| disk(&error))?;
            }
            Some(content) => {
                let content = if file.name == "README.md" {
                    with_binding(content, &job.key)
                } else {
                    content.clone()
                };
                session
                    .create(&file.name, content.as_bytes(), &job.hooks)
                    .map_err(|error| disk(&error))?;
            }
        }
    }
    if !template.iter().any(|file| file.name == "README.md") {
        let readme = with_binding(&format!("# {}\n", job.project_title), &job.key);
        session
            .create("README.md", readme.as_bytes(), &job.hooks)
            .map_err(|error| disk(&error))?;
    }
    Ok(())
}

/// A new session `<zone>/active/<date>-<project slug>[-n]/` from the
/// template, its record binding the project, for the conversation's file
/// `file`.
fn made(job: &Job, root: &Folder, zone: &str, file: &str) -> Result<Folder, Stopped> {
    let template = job
        .drives
        .session_template(&job.project_title, &job.date, &job.stamp);
    let stem = format!("{}-{}", job.date, job.project_slug);
    for n in 1..1000_u32 {
        let name = if n == 1 {
            stem.clone()
        } else {
            format!("{stem}-{n}")
        };
        let relative = format!("{zone}/active/{name}");
        // Asked for the very files before the folder is made.
        job.kept(&format!("{relative}/conversations/{file}"))?;
        for file in template.iter().filter(|file| file.content.is_some()) {
            job.kept(&format!("{relative}/{}", file.name))?;
        }
        // `fill` writes a record when the template has none.
        job.kept(&format!("{relative}/README.md"))?;
        let active = root.open(&format!("{zone}/active"), true);
        let active = active.map_err(|error| disk(&error))?;
        if !active.make(&name).map_err(|error| disk(&error))? {
            continue;
        }
        let session = active.open(&name, false).map_err(|error| disk(&error))?;
        if let Err(why) = fill(job, &session, &template) {
            // Half a session binds nothing and would only push the next one's
            // name on: it goes.
            if let Err(error) = active.remove_tree(&name) {
                tracing::warn!(kind = %error.kind(), "companion: a half-made session could not be removed");
            }
            return Err(why);
        }
        return Ok(session);
    }
    Err(Stopped::Disk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain() {
        assert_eq!(slug("Fix the Login — bug!!", "x"), "fix-the-login-bug");
        assert_eq!(slug("Żółw ćma", "x"), "w-ma");
        assert_eq!(slug("…", "conversation"), "conversation");
        assert_eq!(slug(&"a ".repeat(60), "x").len(), SLUG_MAX - 1);
        assert_eq!(whole_id("abcdefgh-0001"), "abcdefgh-0001");
        let (one, two) = ("a".repeat(400), "a".repeat(401));
        assert!(whole_id(&one).len() <= ID_MAX);
        assert_ne!(whole_id(&one), whole_id(&two));
        assert_eq!(part_name("b", 1), "b.md");
        assert_eq!(part_name("b", 3), "b-3.md");
        assert_eq!(base_of("conversations/b-3.md", 3), "b");
        assert_eq!(base_of("b-3.md", 1), "b-3");
    }

    /// A UUID gives its first eight characters, as ever; the ids agents make
    /// begin alike, and what a name cannot hold tells them apart all the same.
    #[test]
    fn eight_characters_tell_one_id_from_another() {
        let uuid = "20000000-0000-4000-8000-000000000002";
        assert_eq!(
            (short_id(uuid).as_str(), whole_id(uuid)),
            ("20000000", uuid.to_owned())
        );
        assert_eq!(short_id("0123456789abcdef"), "01234567");
        let ids = [
            format!("mcp:{uuid}"),
            format!("mcp:launch:{}", "9f2c".repeat(16)),
            format!("mcp:launch:{}", "9f2d".repeat(16)),
            format!("thread:delegated-task:command%3Amcp%3A{uuid}"),
            "thread:delegated-task:command%3Amcp%3A20000000-0000-4000-8000-000000000003".to_owned(),
            "a:b".to_owned(),
            "a/b".to_owned(),
            "a-b ".to_owned(),
            "..".to_owned(),
        ];
        let mut names = std::collections::BTreeSet::new();
        for id in &ids {
            let (short, whole) = (short_id(id), whole_id(id));
            assert_eq!(short.len(), 8, "{id}: {short}");
            assert!(whole.len() <= ID_MAX, "{id}: {whole}");
            for name in [short, whole] {
                assert!(plain_name(&name), "{id}: {name}");
                assert!(names.insert(name.clone()), "{id}: {name} is another's too");
            }
        }
    }

    #[test]
    fn a_record_binds_its_projects() {
        let key = "env/p1";
        for (readme, bound) in [
            ("---\nt3_projects: [\"env/p1\"]\n---\n# x\n", true),
            ("---\nt3_projects: [env/p0, 'env/p1']\n---\n", true),
            ("---\nt3_projects:\n  - env/p1\n---\n", true),
            ("---\nt3_projects: env/p1\n---\n", true),
            ("---\nt3_projects: [\"env/p2\"]\n---\n", false),
            ("t3_projects: [\"env/p1\"]\n", false),
            ("---\ntags: [about]\n---\nt3_projects: [env/p1]\n", false),
        ] {
            assert_eq!(binds(readme, key), bound, "{readme}");
        }
        let bound = with_binding("---\ntags: [about]\n---\n# x\n", key);
        assert_eq!(
            bound,
            "---\ntags: [about]\nt3_projects: [\"env/p1\"]\n---\n# x\n"
        );
        assert!(binds(&bound, key));
        let bare = with_binding("# x\n", key);
        assert!(binds(&bare, key), "{bare}");
    }

    /// T3's project ids are any text: what keeper wrote it finds again, and
    /// takes no id for a list of others.
    #[test]
    fn a_record_binds_any_project_id_of_t3s() {
        for id in [
            "mcp:20000000-0000-4000-8000-000000000002",
            "a, b",
            "[a]",
            "it's \"one\"",
            "two  spaces",
            "a\u{200b}b",
            "100% # ü",
        ] {
            let key = format!("env/{id}");
            let bound = with_binding("---\ntags: [about]\n---\n# x\n", &key);
            assert!(binds(&bound, &key), "{bound}");
            let line = bound.lines().nth(2).expect("the binding");
            assert!(line.starts_with("t3_projects: [\"env/"), "{line}");
            assert!(!line.contains('\u{200b}'), "what is not drawn is escaped");
        }
        let two = with_binding("# x\n", "env/a, env/b");
        assert!(!binds(&two, "env/b"), "{two}");
    }
}
