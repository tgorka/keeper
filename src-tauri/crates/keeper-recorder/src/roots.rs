//! Pure recordings-root planning, refresh-gate coalescing, archive search,
//! recording-note target resolution, and path-containment checks.

#[cfg(not(any(target_os = "ios", target_os = "android")))]
use std::collections::HashSet;
use std::path::{Path, PathBuf};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use std::sync::Arc;
use std::sync::Mutex;

use keeper_core::error::CoreError;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use keeper_core::vm::IpcErrorCode;
use keeper_core::vm::{
    IpcError, RecordingDestinationKind, RecordingFilterVm, RecordingNoteTargetVm, RecordingSearchVm,
};
use keeper_recordings::archive_recordings::recordings::DurabilityProbe;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use keeper_recordings::recording::path_template::PathTemplate;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use keeper_recordings::recording::SessionManifest;

use crate::destination::{DestinationProfileTable, RecordingDestination};
use crate::error::{plain_lock, recording_core_error_to_ipc};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::session::{retitle_session_folder, session_relative_key};

/// One recordings root the archive must follow: where it is, which kind of
/// place it is, and whose profile it is (the archive follows every recordings
/// root).
///
/// The plain shape of one [`keeper_recordings::archive_recordings::RebuildRequest`] short of
/// its probe, its skip set and its neighbours, so the ENUMERATION — which
/// roots, and which are left alone — is a pure function the matrix can be
/// asserted against without an engine, a `git` or a drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingsRootPlan {
    /// The absolute root to walk.
    pub root: PathBuf,
    /// Which kind of place [`Self::root`] is.
    pub kind: RecordingDestinationKind,
    /// The profile the root belongs to, under [`RecordingDestinationKind::Profile`].
    pub profile_id: Option<String>,
}

impl RecordingsRootPlan {
    /// The `root_kind` column word for this root — the wire spelling of
    /// [`RecordingDestinationKind`], which is what every row already stores.
    pub fn root_kind(&self) -> String {
        match self.kind {
            RecordingDestinationKind::Folder => "folder".to_owned(),
            RecordingDestinationKind::Profile => "profile".to_owned(),
        }
    }

    /// This root as the rebuild of another root knows it.
    pub fn known(&self) -> keeper_recordings::archive_recordings::KnownRoot {
        keeper_recordings::archive_recordings::KnownRoot {
            root: self.root.clone(),
            root_kind: self.root_kind(),
            profile_id: self.profile_id.clone(),
        }
    }
}

/// Every recordings root the archive follows right now: the effective
/// destination, then each enabled synced folder that says it holds recordings
/// — each once, and none whose removable volume is not here.
///
/// **A root that is not here is not enumerated, rather than enumerated and
/// found empty.** The rebuild leaves an unreadable root's rows alone anyway,
/// but a removable profile's mountpoint can hold a DIFFERENT volume (Story
/// 27.3's foreign stick), and walking that would index a stranger's disk under
/// the profile's name. `volume::scan` is the one attachment test, and the
/// table's [`DestinationVolume`] already carries its answer; anything but
/// `Attached` — absent, foreign, unreadable — is left out here, the same three
/// answers on which `recording_start` refuses to record there.
///
/// A paused profile is left out too: nothing recorded there is committed, its
/// rows say whatever they said when it was live, and a rebuild that rewrote
/// them as `local` would be reporting a pause as a loss. Its rows stay for the
/// day it resumes.
///
/// **One root, one plan.** The destination is listed first; a profile that IS
/// the destination is not listed twice, and neither is a second profile that
/// resolves to the same root. When the plain-folder destination is a synced
/// folder's recordings root — a hand-edited setting, since the setter refuses
/// it — the PROFILE'S plan replaces the folder's: its repository can answer
/// for durability and a plain folder cannot, and its rows should say so. A
/// root nested inside a root already planned, or enclosing one, is not
/// followed at all, with a warn naming both: two walks over one tree would
/// each re-home the other's sessions on every rebuild.
///
/// An unreadable table (no usable `git`, no engine) is not an error: the
/// destination is still a root, and the profiles are simply not known.
pub fn recordings_roots(
    destination: &RecordingDestination,
    table: &DestinationProfileTable,
) -> Vec<RecordingsRootPlan> {
    let mut plans = vec![RecordingsRootPlan {
        root: destination.root.clone(),
        kind: destination.kind,
        profile_id: destination.profile_id.clone(),
    }];
    let rows = match table {
        Ok(rows) => rows,
        Err(reason) => {
            tracing::debug!(
                %reason,
                "archive rebuild: the synced folders cannot be read, so only the destination is indexed"
            );
            return plans;
        }
    };
    for row in rows {
        let Some(root) = row.recordings_root() else {
            continue;
        };
        if !row.enabled {
            tracing::debug!(
                profile = %row.id,
                "archive rebuild: a paused folder's recordings are not indexed; its rows wait for it"
            );
            continue;
        }
        if let Some(listed) = plans.iter_mut().find(|plan| plan.root == root) {
            if listed.kind == RecordingDestinationKind::Folder {
                tracing::info!(
                    profile = %row.id,
                    "archive rebuild: the plain folder is this synced folder's recordings root; the folder's repository answers for it"
                );
                *listed = RecordingsRootPlan {
                    root: root.to_path_buf(),
                    kind: RecordingDestinationKind::Profile,
                    profile_id: Some(row.id.clone()),
                };
            }
            continue;
        }
        if plans
            .iter()
            .any(|plan| plan.profile_id.as_deref() == Some(row.id.as_str()))
        {
            continue;
        }
        if let Some(other) = plans
            .iter()
            .find(|plan| plan.root.starts_with(root) || root.starts_with(&plan.root))
        {
            tracing::warn!(
                profile = %row.id,
                root = %root.display(),
                other_root = %other.root.display(),
                other_profile = other.profile_id.as_deref().unwrap_or("the plain folder"),
                "archive rebuild: one recordings root is nested inside another; following only the first"
            );
            continue;
        }
        plans.push(RecordingsRootPlan {
            root: root.to_path_buf(),
            kind: RecordingDestinationKind::Profile,
            profile_id: Some(row.id.clone()),
        });
    }
    plans
}

/// One step of a recordings-index refresh, as the trigger path emits it (the
/// archive follows every recordings root).
///
/// The seam between deciding what to do and doing it: production hands each
/// step to the archive writer, a test hands it to a `Vec` and asserts one
/// rebuild per root per trigger.
pub enum RecordingsIndexStep {
    /// Walk one root and reconcile its rows, with its repository's answer for
    /// durability when it has one.
    Rebuild {
        plan: RecordingsRootPlan,
        probe: Option<DurabilityProbe>,
    },
}

/// Why the index is being refreshed, and what the refresh owes besides the
/// walk (the archive follows every recordings root).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingsIndexTrigger {
    /// The trigger, for the log line, and nothing else is carried about it.
    pub reason: &'static str,
}

impl RecordingsIndexTrigger {
    /// A refresh for this reason, owing nothing but the walk.
    pub fn because(reason: &'static str) -> Self {
        Self { reason }
    }

    /// Fold a later trigger into this one: one refresh answers both. The later
    /// reason is the one logged, because it is the one the refresh is now late
    /// for.
    pub fn fold(&mut self, later: Self) {
        self.reason = later.reason;
    }
}

/// Emit the steps one refresh takes, in order: one rebuild per planned root —
/// a profile root's with the probe `probe_for` builds over its repository, the
/// plain folder's with none.
///
/// Pure in the sense that matters: what goes into `sink`, and in what order,
/// depends on `plans` alone, so a test can hand it a fake sink and count.
pub fn recordings_index_steps(
    plans: Vec<RecordingsRootPlan>,
    probe_for: &dyn Fn(&str) -> Option<DurabilityProbe>,
    sink: &dyn Fn(RecordingsIndexStep),
) {
    for plan in plans {
        let probe = plan.profile_id.as_deref().and_then(probe_for);
        sink(RecordingsIndexStep::Rebuild { plan, probe });
    }
}

/// Follow the plain folder recordings go into until somebody chooses a drive, when it is
/// there: what was recorded into it before stays where it was. Only to find and open what
/// the archive already lists; it is not walked, which would take its rows from a plain
/// folder that was chosen by hand.
///
/// Not beside a plain folder that is the destination, since a row does not say which plain
/// folder it is in, and not when it shares a tree with a root that is followed already.
pub fn follow_default_folder(plans: &mut Vec<RecordingsRootPlan>, folder: PathBuf) {
    let taken = plans.iter().any(|plan| {
        plan.kind == RecordingDestinationKind::Folder
            || plan.root.starts_with(&folder)
            || folder.starts_with(&plan.root)
    });
    if !taken && folder.is_dir() {
        plans.push(RecordingsRootPlan {
            root: folder,
            kind: RecordingDestinationKind::Folder,
            profile_id: None,
        });
    }
}

/// Three slots. `running` is the in-flight guard; `pending` is the dirty flag,
/// as the trigger the rerun is owed to (folded, so a burst of five saves
/// during a run is one rerun owing all five forgets); `deferred` is the
/// trigger a recording put off, released by the driver task when the
/// session's folder is. A refresh that panics is caught and logged, and the
/// guard is released the same way, so one bad walk cannot wedge every later
/// one shut.
pub struct RecordingsIndexGate {
    state: Mutex<RecordingsIndexGateState>,
}

struct RecordingsIndexGateState {
    running: bool,
    pending: Option<RecordingsIndexTrigger>,
    deferred: Option<RecordingsIndexTrigger>,
}

impl RecordingsIndexGate {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(RecordingsIndexGateState {
                running: false,
                pending: None,
                deferred: None,
            }),
        }
    }

    /// Take the guard for `trigger`: `Some` to run it now, `None` when a run
    /// is in flight and `trigger` has been folded into the rerun it owes.
    fn claim(&self, trigger: RecordingsIndexTrigger) -> Option<RecordingsIndexTrigger> {
        let mut state = plain_lock(&self.state);
        if state.running {
            match state.pending.as_mut() {
                Some(pending) => pending.fold(trigger),
                None => state.pending = Some(trigger),
            }
            return None;
        }
        state.running = true;
        Some(trigger)
    }

    /// Give the guard back after a run: `Some` is the rerun owed (the guard
    /// stays taken for it), `None` releases it.
    fn release(&self) -> Option<RecordingsIndexTrigger> {
        let mut state = plain_lock(&self.state);
        let next = state.pending.take();
        if next.is_none() {
            state.running = false;
        }
        next
    }

    /// A trigger that arrived while a session was recording: remember it for
    /// the session's end, folded with any other that did.
    pub fn defer(&self, trigger: RecordingsIndexTrigger) {
        let mut state = plain_lock(&self.state);
        match state.deferred.as_mut() {
            Some(deferred) => deferred.fold(trigger),
            None => state.deferred = Some(trigger),
        }
    }

    /// The session ended: the trigger it put off, if any.
    pub fn take_deferred(&self) -> Option<RecordingsIndexTrigger> {
        plain_lock(&self.state).deferred.take()
    }

    /// Run `body` for `trigger` under the guard, then again for whatever was
    /// folded in while it ran, until nothing is owed — or fold `trigger` into
    /// a run already in flight and return at once.
    pub fn run(
        &self,
        trigger: RecordingsIndexTrigger,
        mut body: impl FnMut(&RecordingsIndexTrigger),
    ) {
        let reason = trigger.reason;
        let Some(mut trigger) = self.claim(trigger) else {
            tracing::debug!(
                reason,
                "archive rebuild: a refresh is already running; this one is folded into the next"
            );
            return;
        };
        loop {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                body(&trigger);
            }));
            if let Err(payload) = outcome {
                let message = payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "a panic with no message".to_owned());
                tracing::error!(
                    reason = trigger.reason,
                    panic = %message,
                    "archive rebuild: the refresh panicked; caught, the index is as it was"
                );
            }
            match self.release() {
                Some(next) => trigger = next,
                None => break,
            }
        }
    }
}

impl Default for RecordingsIndexGate {
    fn default() -> Self {
        Self::new()
    }
}

/// The containment check [`recording_open_path`] refuses on, as a function of
/// nothing but the followed roots and a string: both halves are asked of the one root
/// the path is lexically under, so a link may no more lead from one root into another
/// than out of them all. Taking them as arguments is what makes it testable — so the
/// refusal is asserted over a temp directory, which is the only way a security rule is
/// ever actually tested. Returns the resolved path to open.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn contained_recording_path(
    roots: &[keeper_recordings::archive_recordings::KnownRoot],
    path: &str,
) -> Result<PathBuf, IpcError> {
    contained_in_root(roots, Path::new(path)).map(|(_, resolved)| resolved)
}

/// The one followed root `target` is under, by both halves of the check, and `target`
/// with every link resolved.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn contained_in_root<'a>(
    roots: &'a [keeper_recordings::archive_recordings::KnownRoot],
    target: &Path,
) -> Result<(&'a Path, PathBuf), IpcError> {
    let refuse = |reason: &str| {
        Err(IpcError {
            code: IpcErrorCode::Internal,
            message: format!("\"{}\" {reason}", target.display()),
            account_id: None,
            retriable: false,
        })
    };
    let Some(root) = roots
        .iter()
        .map(|known| known.root.as_path())
        .find(|root| session_relative_key(root, target).is_some())
    else {
        return refuse("is not inside a recordings folder of this device");
    };
    let (Ok(canonical_root), Ok(canonical_target)) = (root.canonicalize(), target.canonicalize())
    else {
        return refuse("could not be resolved on disk, so there is nothing there");
    };
    if !canonical_target.starts_with(&canonical_root) {
        return refuse("resolves outside its recordings folder");
    }
    Ok((root, canonical_target))
}

/// [`retitle_session_folder`] in the followed root `folder` is under, which is the one it
/// stays in. A folder under none is refused before anything moves: a session is renamed
/// by this, never carried into another drive.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn retitle_where_it_is(
    reserved: &Arc<Mutex<HashSet<PathBuf>>>,
    roots: &[keeper_recordings::archive_recordings::KnownRoot],
    template: &PathTemplate,
    folder: &Path,
    title: Option<&str>,
) -> Result<(SessionManifest, PathBuf, PathBuf), IpcError> {
    let (root, _) = contained_in_root(roots, folder)?;
    let (manifest, destination) = retitle_session_folder(reserved, root, template, folder, title)?;
    Ok((manifest, destination, root.to_path_buf()))
}

/// The whole of [`search_recordings`] except the two answers only the app state
/// can give, so every rule above is asserted over a temp directory with no
/// Tauri app, no registry and no `git` — including the first-run one, which is
/// exactly the machine that has neither.
pub fn search_recordings_in(
    data_dir: &Path,
    roots: &[keeper_recordings::archive_recordings::KnownRoot],
    filter: RecordingFilterVm,
) -> Result<RecordingSearchVm, IpcError> {
    if !keeper_core::archive::db::db_path(data_dir).exists() {
        // No archive is zero sessions, and zero is a number the surface prints.
        return Ok(RecordingSearchVm {
            rows: Vec::new(),
            total: 0,
        });
    }
    let conn = keeper_core::archive::db::open_readonly_archive_db(data_dir)
        .map_err(CoreError::from)
        .map_err(recording_core_error_to_ipc)?;
    let domain_filter = keeper_recordings::archive_recordings::RecordingFilter::from(filter);
    keeper_recordings::archive_recordings::recordings_fts::search_recording_vms(
        &conn,
        &domain_filter,
        roots,
    )
    .map_err(CoreError::from)
    .map_err(recording_core_error_to_ipc)
}

/// The whole of [`recording_note_targets`] except the two answers only the app
/// state can give — [`search_recordings_in`]'s split, and for its reason: the
/// rules above are then asserted over a temp directory with no Tauri app and
/// no registry, including the first-run one.
///
/// `pub(crate)` because the `keeper-recording://` handler resolves through this
/// too (Story 42.4): a protocol handler that answered from its own lookup would
/// be a second opinion on where a session's files are, and the note's actions
/// and its embedded player would drift apart after a Story 40.4 retitle.
pub fn recording_note_targets_in(
    data_dir: &Path,
    roots: &[keeper_recordings::archive_recordings::KnownRoot],
    session_id: &str,
) -> Result<Option<Vec<RecordingNoteTargetVm>>, IpcError> {
    if !keeper_core::archive::db::db_path(data_dir).exists() {
        return Ok(None);
    }
    let conn = keeper_core::archive::db::open_readonly_archive_db(data_dir)
        .map_err(CoreError::from)
        .map_err(recording_core_error_to_ipc)?;
    keeper_recordings::archive_recordings::recordings_fts::session_note_targets(
        &conn, session_id, roots,
    )
    .map_err(CoreError::from)
    .map_err(recording_core_error_to_ipc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::destination::{DestinationProfileRow, RecordingsPlace};
    use crate::session::tests::scan_temp_dir;
    #[cfg(all(not(any(target_os = "ios", target_os = "android")), unix))]
    use crate::session::tests::{local_at, parsed, reserved_set, seed_session, RETITLE_ID};
    use keeper_core::vm::RecordingDurabilityState;
    #[cfg(all(not(any(target_os = "ios", target_os = "android")), unix))]
    use keeper_recordings::recording::path_template::DEFAULT_TEMPLATE;
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    use keeper_recordings::recording::{CaptureTarget, SessionDevices, SessionManifest};

    fn flagged_row(id: &str, name: &str, local: &str) -> DestinationProfileRow {
        let local_path = PathBuf::from(local);
        let root = local_path.join("recordings");
        DestinationProfileRow {
            id: id.to_owned(),
            name: name.to_owned(),
            local_path,
            recordings: Some(RecordingsPlace {
                root,
                subfolder: "recordings".to_owned(),
            }),
            enabled: true,
        }
    }

    // --- The archive follows every recordings root ---------------------------

    /// The plan for one plain folder root.
    fn folder_plan(root: &str) -> RecordingsRootPlan {
        RecordingsRootPlan {
            root: PathBuf::from(root),
            kind: RecordingDestinationKind::Folder,
            profile_id: None,
        }
    }

    /// The plan for one profile's root.
    fn profile_plan(id: &str, root: &str) -> RecordingsRootPlan {
        RecordingsRootPlan {
            root: PathBuf::from(root),
            kind: RecordingDestinationKind::Profile,
            profile_id: Some(id.to_owned()),
        }
    }

    /// The destination a table row resolves to, volume and all.
    fn destination_of(row: &DestinationProfileRow) -> RecordingDestination {
        RecordingDestination {
            root: row.recordings_root().expect("a flagged row").to_path_buf(),
            kind: RecordingDestinationKind::Profile,
            profile_id: Some(row.id.clone()),
            profile_name: Some(row.name.clone()),
            missed: None,
        }
    }

    /// Multi-folder case: the primary destination is one flagged drive and a
    /// second flagged drive also holds recordings. Both roots are followed,
    /// each under its own profile, and the destination is not listed twice.
    #[test]
    fn recordings_roots_follow_the_destination_and_every_other_flagged_folder() {
        let tgdrive = flagged_row("tgdrive", "tgdrive", "/Volumes/tg");
        let mut neuradrive = flagged_row("neuradrive", "neuradrive", "/Volumes/neura");
        neuradrive.recordings = Some(RecordingsPlace {
            root: PathBuf::from("/Volumes/neura/70-comms/meetings"),
            subfolder: "70-comms/meetings".to_owned(),
        });
        let mut unflagged = flagged_row("work", "work notes", "/Users/x/work");
        unflagged.recordings = None;
        let table = Ok(vec![tgdrive.clone(), unflagged, neuradrive]);

        assert_eq!(
            recordings_roots(&destination_of(&tgdrive), &table),
            vec![
                profile_plan("tgdrive", "/Volumes/tg/recordings"),
                profile_plan("neuradrive", "/Volumes/neura/70-comms/meetings"),
            ],
            "the destination first, then every other folder that holds recordings, once each"
        );

        // A plain-folder destination beside the same table: the folder, then
        // both profiles.
        let folder = RecordingDestination {
            root: PathBuf::from("/Users/x/Movies/keeper"),
            kind: RecordingDestinationKind::Folder,
            profile_id: None,
            profile_name: None,
            missed: None,
        };
        assert_eq!(
            recordings_roots(&folder, &table),
            vec![
                folder_plan("/Users/x/Movies/keeper"),
                profile_plan("tgdrive", "/Volumes/tg/recordings"),
                profile_plan("neuradrive", "/Volumes/neura/70-comms/meetings"),
            ]
        );
    }

    /// A paused profile's root is not indexed — those rows stay as they are.
    #[test]
    fn recordings_roots_leave_out_a_paused_folder() {
        let mut paused = flagged_row("old", "old stick", "/Volumes/old");
        paused.enabled = false;
        let here = flagged_row("ssd", "ssd", "/Volumes/ssd");
        let folder = RecordingDestination {
            root: PathBuf::from("/Users/x/Movies/keeper"),
            kind: RecordingDestinationKind::Folder,
            profile_id: None,
            profile_name: None,
            missed: None,
        };
        let table = Ok(vec![paused, here]);
        assert_eq!(
            recordings_roots(&folder, &table),
            vec![
                folder_plan("/Users/x/Movies/keeper"),
                profile_plan("ssd", "/Volumes/ssd/recordings"),
            ],
            "only the plain folder and the enabled drive"
        );
    }

    /// No engine — no usable `git`, or iOS — is not a failure: the destination
    /// is still a root, and it is the only one there is.
    #[test]
    fn recordings_roots_are_just_the_destination_when_the_folders_cannot_be_read() {
        let folder = RecordingDestination {
            root: PathBuf::from("/Users/x/Movies/keeper"),
            kind: RecordingDestinationKind::Folder,
            profile_id: None,
            profile_name: None,
            missed: None,
        };
        let table: DestinationProfileTable = Err("no usable git".to_owned());
        assert_eq!(
            recordings_roots(&folder, &table),
            vec![folder_plan("/Users/x/Movies/keeper")]
        );
    }

    /// The column word a plan writes is the wire word every row already stores.
    #[test]
    fn a_root_plan_spells_its_kind_the_way_the_rows_do() {
        assert_eq!(folder_plan("/x").root_kind(), "folder");
        assert_eq!(profile_plan("p", "/x").root_kind(), "profile");
    }

    /// A root nested inside a planned root, or enclosing one, is not followed
    /// — in either direction — and a root beside them still is.
    #[test]
    fn recordings_roots_leave_out_a_root_nested_inside_another_either_way() {
        let tgdrive = flagged_row("tgdrive", "tgdrive", "/Volumes/tg");
        // Its recordings root sits INSIDE tgdrive's.
        let deep = flagged_row("deep", "deep", "/Volumes/tg/recordings");
        // Its recordings root ENCLOSES tgdrive's.
        let mut wide = flagged_row("wide", "wide", "/Volumes");
        wide.recordings = Some(RecordingsPlace {
            root: PathBuf::from("/Volumes/tg"),
            subfolder: "tg".to_owned(),
        });
        let beside = flagged_row("beside", "beside", "/Volumes/other");
        let table = Ok(vec![deep, wide, tgdrive.clone(), beside]);
        assert_eq!(
            recordings_roots(&destination_of(&tgdrive), &table),
            vec![
                profile_plan("tgdrive", "/Volumes/tg/recordings"),
                profile_plan("beside", "/Volumes/other/recordings"),
            ],
            "the destination, then only the root that shares no tree with it"
        );

        // The same in the other direction: a plain-folder destination with a
        // synced folder's root underneath it.
        let folder = RecordingDestination {
            root: PathBuf::from("/Users/x/Movies/keeper"),
            kind: RecordingDestinationKind::Folder,
            profile_id: None,
            profile_name: None,
            missed: None,
        };
        let under = flagged_row("under", "under", "/Users/x/Movies/keeper");
        let table = Ok(vec![
            under,
            flagged_row("beside", "beside", "/Volumes/other"),
        ]);
        assert_eq!(
            recordings_roots(&folder, &table),
            vec![
                folder_plan("/Users/x/Movies/keeper"),
                profile_plan("beside", "/Volumes/other/recordings"),
            ]
        );
    }

    /// When the plain-folder destination IS a synced folder's recordings root,
    /// the profile's plan wins — once — because its repository can answer for
    /// durability and the plain folder cannot.
    #[test]
    fn recordings_roots_let_the_profile_win_a_root_the_plain_folder_shares() {
        let tgdrive = flagged_row("tgdrive", "tgdrive", "/Volumes/tg");
        let folder = RecordingDestination {
            root: PathBuf::from("/Volumes/tg/recordings"),
            kind: RecordingDestinationKind::Folder,
            profile_id: None,
            profile_name: None,
            missed: None,
        };
        let table = Ok(vec![tgdrive]);
        assert_eq!(
            recordings_roots(&folder, &table),
            vec![profile_plan("tgdrive", "/Volumes/tg/recordings")]
        );
    }

    /// A fake sink for the trigger path: one line per step, in order.
    fn recording_sink(lines: &Mutex<Vec<String>>) -> impl Fn(RecordingsIndexStep) + '_ {
        move |step| {
            let line = match step {
                RecordingsIndexStep::Rebuild { plan, probe } => format!(
                    "rebuild {} {} {}",
                    plan.root_kind(),
                    plan.root.display(),
                    if probe.is_some() {
                        "probed"
                    } else {
                        "unprobed"
                    }
                ),
            };
            lines.lock().expect("lock the sink").push(line);
        }
    }

    /// A probe for every profile, answering nothing in particular.
    fn a_probe(_profile_id: &str) -> Option<DurabilityProbe> {
        Some(DurabilityProbe(Box::new(|_folder: &Path| {
            Some(RecordingDurabilityState::Local)
        })))
    }

    /// One trigger is one refresh: every forget it owes first, then one
    /// rebuild per planned root — a profile root's with a probe, the plain
    /// folder's without.
    #[test]
    fn a_refresh_emits_the_forgets_then_one_rebuild_per_root() {
        let plans = vec![
            folder_plan("/Users/x/Movies/keeper"),
            profile_plan("tgdrive", "/Volumes/tg/recordings"),
            profile_plan("neuradrive", "/Volumes/neura/70-comms/meetings"),
        ];
        let lines = Mutex::new(Vec::new());
        recordings_index_steps(plans, &a_probe, &recording_sink(&lines));
        assert_eq!(
            lines.into_inner().expect("sink lines"),
            vec![
                "rebuild folder /Users/x/Movies/keeper unprobed".to_owned(),
                "rebuild profile /Volumes/tg/recordings probed".to_owned(),
                "rebuild profile /Volumes/neura/70-comms/meetings probed".to_owned(),
            ]
        );
    }

    /// A burst of triggers during a refresh runs one refresh now and one
    /// after — never one per trigger — and the one after owes every forget
    /// the burst carried.
    #[test]
    fn a_burst_of_triggers_during_a_refresh_runs_exactly_one_more() {
        let gate = RecordingsIndexGate::new();
        let plans = vec![
            folder_plan("/Users/x/Movies/keeper"),
            profile_plan("tgdrive", "/Volumes/tg/recordings"),
        ];
        let lines = Mutex::new(Vec::new());
        let mut runs = Vec::new();
        gate.run(
            RecordingsIndexTrigger::because("the recording settings were saved"),
            |trigger| {
                runs.push(trigger.clone());
                if runs.len() == 1 {
                    // Three saves land while the first refresh is walking.
                    for _ in 0..3 {
                        let folded = gate.claim(RecordingsIndexTrigger::because(
                            "a synced folder was removed",
                        ));
                        assert!(
                            folded.is_none(),
                            "a trigger during a run is folded, not run"
                        );
                    }
                }
                recordings_index_steps(plans.clone(), &|_profile_id| None, &recording_sink(&lines));
            },
        );
        assert_eq!(runs.len(), 2, "one refresh now and one after, never four");
        assert_eq!(
            runs[1],
            RecordingsIndexTrigger {
                reason: "a synced folder was removed",
            },
            "the rerun carries the folded trigger reason"
        );
        let lines = lines.into_inner().expect("sink lines");
        assert_eq!(lines.len(), 2 + 2, "two rebuilds, then two rebuilds");
        // And the gate is open again afterwards.
        assert!(
            gate.claim(RecordingsIndexTrigger::because("later"))
                .is_some(),
            "the guard is released when nothing more is owed"
        );
    }

    /// A trigger that lands while a session is recording waits for the
    /// session — folded with any other that lands meanwhile — and is handed
    /// back once, when the session ends.
    #[test]
    fn a_trigger_during_a_recording_is_deferred_and_folded() {
        let gate = RecordingsIndexGate::new();
        assert_eq!(gate.take_deferred(), None, "nothing waits at first");
        gate.defer(RecordingsIndexTrigger::because("a synced folder was saved"));
        gate.defer(RecordingsIndexTrigger::because(
            "a synced folder was removed",
        ));
        assert_eq!(
            gate.take_deferred(),
            Some(RecordingsIndexTrigger {
                reason: "a synced folder was removed",
            })
        );
        assert_eq!(gate.take_deferred(), None, "handed back once");
    }

    /// A refresh that panics is caught, and the guard is released so the
    /// next trigger can run — one bad walk cannot wedge the gate shut.
    #[test]
    fn a_refresh_that_panics_releases_the_gate() {
        let gate = RecordingsIndexGate::new();
        let mut runs = 0;
        gate.run(
            RecordingsIndexTrigger::because("keeper started"),
            |_trigger| {
                runs += 1;
                panic!("the walk fell over");
            },
        );
        assert_eq!(runs, 1);
        assert!(
            gate.claim(RecordingsIndexTrigger::because("later"))
                .is_some(),
            "the guard was given back on the way out of the panic"
        );
    }

    // --- the recordings browser (Story 42.3) --------------------------------

    /// Index one session, with one 4 KiB screen segment, into a real
    /// `archive.db` under `data_dir`.
    fn index_browsable_session(data_dir: &Path, session_id: &str, title: &str) {
        let conn = keeper_recordings::archive_recordings::open_recordings_archive_db(data_dir)
            .expect("open the archive");
        let row = browsable_row(session_id, title);
        keeper_recordings::archive_recordings::recordings::upsert_recording(&conn, &row)
            .expect("index the session");
        keeper_recordings::archive_recordings::recordings::upsert_segment(
            &conn,
            &keeper_recordings::archive_recordings::RecordingSegmentRow {
                session_id: session_id.to_owned(),
                index: 0,
                track: "screen".to_owned(),
                relative_path: format!("2026/{title}/screen-0000.mov"),
                bytes: 4_096,
                pts_start: None,
                pts_end: None,
                closed_ts: None,
            },
        )
        .expect("index the segment");
    }

    fn browsable_row(
        session_id: &str,
        title: &str,
    ) -> keeper_recordings::archive_recordings::RecordingRow {
        keeper_recordings::archive_recordings::RecordingRow {
            session_id: session_id.to_owned(),
            device_id: None,
            relative_path: format!("2026/{title}"),
            root_kind: "folder".to_owned(),
            profile_id: None,
            started_ts: Some(1_000),
            ended_ts: Some(61_000),
            title: Some(title.to_owned()),
            participants_json: None,
            note: None,
            tags_json: None,
            custom_json: None,
            codec: None,
            width: None,
            height: None,
            fps: None,
            durability: "local".to_owned(),
            manifest_version: 1,
            outside_json: None,
        }
    }

    /// A plain folder as the one root keeper follows.
    fn only_folder(root: &Path) -> [keeper_recordings::archive_recordings::KnownRoot; 1] {
        [folder_plan(&root.to_string_lossy()).known()]
    }

    /// Story 42.3, matrix row 1: a machine that has never recorded — or never
    /// synced — has no `archive.db` at all, and browsing it is an empty list,
    /// not the `SQLITE_CANTOPEN` a read-only open of a missing file would
    /// raise. This is `search_archive`'s rule and the first thing a fresh
    /// install does.
    #[test]
    fn browsing_recordings_with_no_archive_yields_no_rows_and_no_error() {
        let data_dir = scan_temp_dir("rec-42-3-no-archive");

        let found = search_recordings_in(
            &data_dir,
            &only_folder(&data_dir.join("Movies")),
            RecordingFilterVm {
                query: String::new(),
                tags: Vec::new(),
                participant: None,
                start_ts: None,
                end_ts: None,
                durability: None,
                profile_id: None,
                folders: None,
                limit: None,
            },
        )
        .expect("an absent archive is an empty answer, never an error");

        assert!(found.rows.is_empty());
        assert_eq!(
            found.total, 0,
            "no archive is zero sessions, said as a number (Story 44.11)"
        );
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Story 42.3: with an archive, the command answers the filter it was given
    /// and resolves each row against the destination root the shell passed in —
    /// the row's Reveal target, composed in Rust and nowhere else (AD-65).
    #[test]
    fn browsing_recordings_returns_rows_resolved_against_the_destination_root() {
        let base = scan_temp_dir("rec-42-3-browse");
        let data_dir = base.join("data");
        let destination_root = base.join("Movies").join("keeper");
        index_browsable_session(&data_dir, "01DEVICE-01STANDUP", "Standup");
        let filter = |query: &str| RecordingFilterVm {
            query: query.to_owned(),
            tags: Vec::new(),
            participant: None,
            start_ts: None,
            end_ts: None,
            durability: None,
            profile_id: None,
            folders: None,
            limit: None,
        };

        let rows = search_recordings_in(
            &data_dir,
            &only_folder(&destination_root),
            filter("standup"),
        )
        .expect("browse the archive");
        let missing = search_recordings_in(
            &data_dir,
            &only_folder(&destination_root),
            filter("retrospective"),
        )
        .expect("browse the archive");

        assert_eq!(rows.rows.len(), 1);
        assert_eq!(
            rows.total, 1,
            "the count travels with the page (Story 44.11)"
        );
        assert_eq!(rows.rows[0].session_id, "01DEVICE-01STANDUP");
        assert_eq!(rows.rows[0].duration_ms, Some(60_000));
        assert_eq!(rows.rows[0].total_bytes, 4_096);
        let expected_folder = destination_root.join("2026").join("Standup");
        let expected_file = expected_folder
            .join("screen-0000.mov")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            rows.rows[0].absolute_path,
            expected_folder.to_string_lossy()
        );
        assert_eq!(
            rows.rows[0].playable_path.as_deref(),
            Some(expected_file.as_str())
        );
        assert!(
            missing.rows.is_empty(),
            "a filter that matches nothing is an empty list, not an error"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    // --- a recording note's file actions (Story 42.4) -----------------------

    /// Story 42.4: the note's reader gets the session folder and every file in
    /// it, each resolved against the destination root the shell passed in —
    /// the only place a root and a subfolder are ever joined (AD-65) — and
    /// only a video is marked as something Preview can open.
    #[test]
    fn a_recording_note_resolves_its_session_folder_and_files_against_the_destination_root() {
        use keeper_core::vm::RecordingNoteTargetKind;

        let base = scan_temp_dir("rec-42-4-targets");
        let data_dir = base.join("data");
        let destination_root = base.join("Movies").join("keeper");
        index_browsable_session(&data_dir, "01DEVICE-01STANDUP", "Standup");
        let folder = destination_root.join("2026").join("Standup");
        std::fs::create_dir_all(&folder).expect("the session folder");
        for name in ["screen-0000.mov", "manifest.json"] {
            std::fs::write(folder.join(name), b"bytes").expect("a session file");
        }

        let targets = recording_note_targets_in(
            &data_dir,
            &only_folder(&destination_root),
            "01DEVICE-01STANDUP",
        )
        .expect("a known session resolves")
        .expect("a session on disk has targets");

        assert_eq!(
            targets
                .iter()
                .map(|target| (target.relative_path.as_str(), target.kind))
                .collect::<Vec<_>>(),
            vec![
                ("2026/Standup", RecordingNoteTargetKind::Folder),
                ("2026/Standup/manifest.json", RecordingNoteTargetKind::File),
                (
                    "2026/Standup/screen-0000.mov",
                    RecordingNoteTargetKind::Video
                ),
            ]
        );
        assert_eq!(
            targets[0].absolute_path,
            folder.to_string_lossy(),
            "Reveal opens the folder the recorder wrote to, composed here and nowhere else"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Story 42.4: a note can outlive the archive that knows its session — a
    /// fresh install syncing an old vault has the note and no `archive.db` at
    /// all. That is `None`, not `SQLITE_CANTOPEN`, so the surface renders the
    /// note's own text and offers nothing that would open nothing.
    #[test]
    fn a_recording_note_on_a_machine_with_no_archive_has_no_targets_and_no_error() {
        let data_dir = scan_temp_dir("rec-42-4-no-archive");

        let targets = recording_note_targets_in(
            &data_dir,
            &only_folder(&data_dir.join("Movies")),
            "01DEVICE-01STANDUP",
        )
        .expect("an absent archive is an empty answer, never an error");

        assert_eq!(targets, None);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Story 42.3, the security-relevant one: a command that opened whatever
    /// path the webview named would launch the user's default application on
    /// any readable file. Every way out of the recordings root is refused —
    /// a sibling directory, a `..` walk that lexically strips clean, and a
    /// symlink inside the root that no string test can catch — and the refusal
    /// is non-retriable, because retrying will not make it contained.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn opening_a_recording_refuses_every_path_outside_the_destination_root() {
        let base = scan_temp_dir("rec-42-3-containment");
        let root = base.join("Movies").join("keeper");
        let session = root.join("2026").join("Standup");
        std::fs::create_dir_all(&session).expect("the session folder");
        let inside = session.join("screen-0000.mov");
        std::fs::write(&inside, b"bytes").expect("the segment");
        let secret = base.join("secret.txt");
        std::fs::write(&secret, b"private").expect("the secret");

        // The honest case still works, and resolves to the file itself.
        assert_eq!(
            contained_recording_path(&only_folder(&root), &inside.to_string_lossy())
                .expect("a file inside the root is opened"),
            inside.canonicalize().expect("canonical segment")
        );

        for outside in [
            secret.to_string_lossy().into_owned(),
            root.join("..")
                .join("secret.txt")
                .to_string_lossy()
                .into_owned(),
            session
                .join("..")
                .join("..")
                .join("..")
                .join("secret.txt")
                .to_string_lossy()
                .into_owned(),
            "/etc/passwd".to_owned(),
            root.to_string_lossy().into_owned(),
        ] {
            let refusal = contained_recording_path(&only_folder(&root), &outside)
                .expect_err(&format!("{outside} was opened from outside the root"));
            assert_eq!(refusal.code, IpcErrorCode::Internal);
            assert!(!refusal.retriable);
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    /// Story 42.3: the lexical half of the check cannot see a symlink, so the
    /// canonicalizing half is what actually refuses one — a link planted inside
    /// the recordings folder pointing at a file outside it passes every string
    /// test there is.
    #[cfg(all(not(any(target_os = "ios", target_os = "android")), unix))]
    #[test]
    fn opening_a_recording_refuses_a_symlink_that_escapes_the_destination_root() {
        let base = scan_temp_dir("rec-42-3-symlink");
        let root = base.join("Movies").join("keeper");
        std::fs::create_dir_all(&root).expect("the root");
        let secret = base.join("secret.txt");
        std::fs::write(&secret, b"private").expect("the secret");
        let link = root.join("escape.mov");
        std::os::unix::fs::symlink(&secret, &link).expect("the planted symlink");

        let refusal = contained_recording_path(&only_folder(&root), &link.to_string_lossy())
            .expect_err("a symlink out of the root was followed");

        assert_eq!(refusal.code, IpcErrorCode::Internal);
        assert!(!refusal.retriable);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A recording is made into one drive and the next one into another, which makes that
    /// the destination. The note of the first still plays it, by the same answer the list
    /// gives, and a session of a root that is not followed is nowhere.
    #[test]
    fn a_notes_player_finds_a_recording_of_another_drive() {
        let base = scan_temp_dir("rec-note-other-drive");
        let data = base.join("data");
        let (monday, tuesday) = (base.join("tg/rec"), base.join("neura/rec"));
        for folder in [&data, &tuesday.join("2026/call"), &monday.join("2026/call")] {
            std::fs::create_dir_all(folder).expect("folder");
        }
        let segment = monday.join("2026/call/screen-0000.mov");
        std::fs::write(&segment, b"sound").expect("a segment");
        index_browsable_session(&data, "01DEVICE-01CALL", "call");
        let conn = keeper_recordings::archive_recordings::open_recordings_archive_db(&data)
            .expect("archive");
        let mut row = keeper_recordings::archive_recordings::RecordingRow {
            root_kind: "profile".to_owned(),
            profile_id: Some("files-tg".to_owned()),
            ..browsable_row("01DEVICE-01CALL", "call")
        };
        keeper_recordings::archive_recordings::recordings::upsert_recording(&conn, &row)
            .expect("a drive's");
        let roots = [
            profile_plan("files-neura", &tuesday.to_string_lossy()).known(),
            profile_plan("files-tg", &monday.to_string_lossy()).known(),
        ];
        let targets = |session: &str| {
            recording_note_targets_in(&data, &roots, session)
                .expect("asked")
                .map(|targets| {
                    targets
                        .into_iter()
                        .map(|target| PathBuf::from(target.absolute_path))
                        .collect::<Vec<_>>()
                })
        };
        assert_eq!(
            targets("01DEVICE-01CALL"),
            Some(vec![monday.join("2026/call"), segment.clone()])
        );

        // A plain folder that is not followed any more: the same path in the drive the
        // recordings go into now is another recording.
        row.root_kind = "folder".to_owned();
        row.profile_id = None;
        keeper_recordings::archive_recordings::recordings::upsert_recording(&conn, &row)
            .expect("a folder's");
        assert_eq!(targets("01DEVICE-01CALL"), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A recording is made into the default plain folder and then a drive becomes the
    /// destination: the row, the note's player and Play still have it where it is. The
    /// folder beside it is as closed as it was.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn a_recording_of_the_default_folder_is_found_after_a_drive_is_chosen() {
        let base = scan_temp_dir("rec-default-folder");
        let (data, videos) = (base.join("data"), base.join("Videos"));
        let (default, drive) = (videos.join("keeper"), base.join("tg/rec"));
        let segment = default.join("2026/call/screen-0000.mov");
        for folder in [&data, &drive.join("2026/call"), &default.join("2026/call")] {
            std::fs::create_dir_all(folder).expect("folder");
        }
        std::fs::write(&segment, b"sound").expect("a segment");
        std::fs::write(videos.join("private.mov"), b"private").expect("beside it");
        index_browsable_session(&data, "01DEVICE-01CALL", "call");
        let drives = || vec![profile_plan("files-tg", &drive.to_string_lossy())];
        let known = |plans: &[RecordingsRootPlan]| {
            plans
                .iter()
                .map(RecordingsRootPlan::known)
                .collect::<Vec<_>>()
        };

        let mut plans = drives();
        follow_default_folder(&mut plans, default.clone());
        let roots = known(&plans);
        let every = RecordingFilterVm {
            query: String::new(),
            tags: Vec::new(),
            participant: None,
            start_ts: None,
            end_ts: None,
            durability: None,
            profile_id: None,
            folders: None,
            limit: None,
        };
        let row = search_recordings_in(&data, &roots, every.clone())
            .expect("listed")
            .rows
            .remove(0);
        assert_eq!(
            row.absolute_path,
            default.join("2026/call").to_string_lossy()
        );
        let played = row.playable_path.expect("it plays");
        assert_eq!(played, segment.to_string_lossy());
        assert!(contained_recording_path(&roots, &played).is_ok());
        let targets = recording_note_targets_in(&data, &roots, "01DEVICE-01CALL").expect("asked");
        assert_eq!(targets.expect("its note plays it").len(), 2);
        for outside in [
            videos.join("private.mov"),
            default.join("../private.mov"),
            videos.clone(),
        ] {
            assert!(
                contained_recording_path(&roots, &outside.to_string_lossy()).is_err(),
                "{outside:?} was opened"
            );
        }

        // Another recording is at that path in the folder: this row's is not there.
        SessionManifest::create_with_meta(
            default.join("2026/other"),
            CaptureTarget::audio_only(),
            SessionDevices {
                system_audio: false,
                microphone: true,
                camera: false,
            },
            Some(keeper_recordings::recording::SessionMeta {
                session_id: Some("01DEVICE-02OTHER".to_owned()),
                ..Default::default()
            }),
            None,
        )
        .expect("another session");
        std::fs::copy(
            default.join("2026/other/manifest.json"),
            default.join("2026/call/manifest.json"),
        )
        .expect("in its place");
        let row = search_recordings_in(&data, &roots, every)
            .expect("listed")
            .rows
            .remove(0);
        assert_eq!(
            (row.absolute_path.as_str(), row.playable_path),
            ("2026/call", None)
        );
        assert_eq!(
            recording_note_targets_in(&data, &roots, "01DEVICE-01CALL").expect("asked"),
            None
        );

        // Not followed: a folder that is not there, one that shares a tree with a drive's,
        // and one beside a plain folder that is the destination.
        for folder in [
            base.join("nowhere"),
            drive.join("2026"),
            base.join("tg"),
            drive.clone(),
        ] {
            let mut plans = drives();
            follow_default_folder(&mut plans, folder);
            assert_eq!(plans, drives());
        }
        let chosen = || vec![folder_plan(&base.join("chosen").to_string_lossy())];
        let mut plans = chosen();
        follow_default_folder(&mut plans, default.clone());
        assert_eq!(plans, chosen());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A recording of another drive than the present destination is renamed where it is,
    /// and one of no followed root is not touched: a rename never carries a session from
    /// one root into another.
    #[cfg(all(not(any(target_os = "ios", target_os = "android")), unix))]
    #[test]
    fn a_retitle_stays_in_the_root_it_was_recorded_into() {
        let base = scan_temp_dir("retitle-other-root");
        let (here, there, gone) = (base.join("here"), base.join("there"), base.join("gone"));
        for root in [&here, &there, &gone] {
            std::fs::create_dir_all(root).expect("a root");
        }
        let template = parsed(DEFAULT_TEMPLATE);
        let at = local_at(2026, 8, 5, 14, 32);
        let roots = [
            profile_plan("here", &here.to_string_lossy()).known(),
            profile_plan("there", &there.to_string_lossy()).known(),
        ];
        let retitle = |folder: &Path| {
            retitle_where_it_is(&reserved_set(), &roots, &template, folder, Some("Standup"))
        };
        let folder = seed_session(&there, &template, &at, &at, None, RETITLE_ID);
        let (manifest, moved, root) = retitle(&folder).expect("the retitle");
        assert_eq!(root, there);
        assert!(moved.starts_with(&there) && moved != folder, "{moved:?}");
        assert!(!folder.exists() && moved.is_dir());
        assert_eq!(manifest.folder(), moved);
        assert_eq!(std::fs::read_dir(&here).expect("here").count(), 0);

        let stranger = seed_session(&gone, &template, &at, &at, None, RETITLE_ID);
        let link = here.join("link");
        std::os::unix::fs::symlink(&stranger, &link).expect("a planted link");
        for refused in [stranger.clone(), link, there.clone(), there.join("../gone")] {
            assert!(retitle(&refused).is_err(), "{refused:?} was renamed");
        }
        assert!(stranger.join("manifest.json").is_file());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// What a page could name to get out of the followed roots, and the few spellings of
    /// a recording that are one.
    #[cfg(all(not(any(target_os = "ios", target_os = "android")), unix))]
    #[test]
    fn nothing_a_page_names_leads_out_of_the_followed_roots() {
        use std::os::unix::fs::symlink;
        let base = scan_temp_dir("rec-confined");
        let (here, private) = (base.join("drive/recordings"), base.join("private"));
        for folder in [
            &here.join("2026"),
            &private,
            &base.join("drive/recordings-old"),
        ] {
            std::fs::create_dir_all(folder).expect("folder");
        }
        for file in [
            here.join("2026/a.m4a"),
            private.join("key"),
            base.join("drive/recordings-old/a.m4a"),
            base.join("drive/secret"),
        ] {
            std::fs::write(file, b"x").expect("file");
        }
        symlink(&private, here.join("folder")).expect("link");
        symlink(here.join("folder"), here.join("chain")).expect("link");
        symlink("../secret", here.join("up")).expect("link");
        symlink(here.join("nowhere"), here.join("dangling")).expect("link");
        symlink(here.join("2026/a.m4a"), here.join("inside")).expect("link");
        let roots = [profile_plan("d", &here.to_string_lossy()).known()];
        let root = here.to_string_lossy().into_owned();
        for named in [
            format!("{root}/folder/key"),
            format!("{root}/folder"),
            format!("{root}/chain/key"),
            format!("{root}/up"),
            format!("{root}/dangling"),
            format!("{root}/../secret"),
            format!("{root}/2026/../../secret"),
            format!("{root}/2026/../2026/a.m4a"),
            format!("{root}-old/a.m4a"),
            format!("{root}/"),
            format!("{root}/."),
            root.clone(),
            format!("file://{root}/2026/a.m4a"),
            format!("{root}/2026/a.m4a\0/../../../secret"),
            "2026/a.m4a".to_owned(),
            "../secret".to_owned(),
            String::new(),
            "/".to_owned(),
            private.join("key").to_string_lossy().into_owned(),
        ] {
            assert!(
                contained_recording_path(&roots, &named).is_err(),
                "{named:?} was opened"
            );
        }
        for named in [
            format!("{root}/2026/a.m4a"),
            format!("{root}//2026/./a.m4a"),
            format!("{root}/inside"),
        ] {
            let opened = contained_recording_path(&roots, &named).expect("a recording");
            assert!(opened.ends_with("2026/a.m4a"), "{opened:?}");
        }
        // A root that is itself a link is a drive this device's person put elsewhere.
        let linked = base.join("linked");
        symlink(&here, &linked).expect("link");
        let roots = [profile_plan("l", &linked.to_string_lossy()).known()];
        let named = linked.join("2026/a.m4a");
        assert!(contained_recording_path(&roots, &named.to_string_lossy()).is_ok());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Every root keeper follows is opened from, each by the same check: a drive that is
    /// not the present destination, and neither a folder beside the roots nor a link that
    /// leads from one root into another.
    #[cfg(all(not(any(target_os = "ios", target_os = "android")), unix))]
    #[test]
    fn opening_a_recording_is_contained_in_the_one_root_it_is_under() {
        let base = scan_temp_dir("rec-followed-roots");
        let here = base.join("here/recordings");
        let there = base.join("there/media/recordings");
        let gone = base.join("gone/recordings");
        for root in [&here, &there, &gone] {
            std::fs::create_dir_all(root).expect("a root");
            std::fs::write(root.join("audio-0000.m4a"), b"bytes").expect("a segment");
        }
        let link = here.join("across.m4a");
        std::os::unix::fs::symlink(there.join("audio-0000.m4a"), &link).expect("a planted link");
        let roots = [
            profile_plan("here", &here.to_string_lossy()).known(),
            profile_plan("there", &there.to_string_lossy()).known(),
        ];

        for root in [&here, &there] {
            let file = root.join("audio-0000.m4a");
            assert_eq!(
                contained_recording_path(&roots, &file.to_string_lossy()).expect("opened"),
                file.canonicalize().expect("canonical")
            );
        }
        for refused in [
            gone.join("audio-0000.m4a"),
            there.join("../../../gone/recordings/audio-0000.m4a"),
            link,
        ] {
            assert!(
                contained_recording_path(&roots, &refused.to_string_lossy()).is_err(),
                "{} was opened",
                refused.display()
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Story 42.3, matrix row 8: a session whose folder is gone — moved or
    /// deleted outside keeper — is an honest refusal rather than a path handed
    /// to the opener to fail on in its own words.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn opening_a_recording_that_no_longer_exists_is_refused_honestly() {
        let base = scan_temp_dir("rec-42-3-gone");
        let root = base.join("Movies").join("keeper");
        std::fs::create_dir_all(&root).expect("the root");

        let refusal = contained_recording_path(
            &only_folder(&root),
            &root.join("gone.mov").to_string_lossy(),
        )
        .expect_err("a path that does not resolve was opened");

        assert_eq!(refusal.code, IpcErrorCode::Internal);
        assert!(!refusal.retriable);
        let _ = std::fs::remove_dir_all(&base);
    }
}
