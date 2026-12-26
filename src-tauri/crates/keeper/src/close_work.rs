//! Work the window can report without sending editor text or file identities.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

pub(crate) struct Activity(AtomicUsize);
pub(crate) struct Busy(&'static AtomicUsize);

impl Activity {
    pub(crate) fn enter(&'static self) -> Busy {
        self.0.fetch_add(1, Ordering::SeqCst);
        Busy(&self.0)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) static RECORDINGS: Activity = Activity(AtomicUsize::new(0));
pub(crate) static UPLOADS: Activity = Activity(AtomicUsize::new(0));

/// Only the native quit question reads these categories. No typed words
/// or identifiers are needed to say what the person would lose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    File,
    Page,
    Node,
    Comments,
    Note,
    Session,
    Thread,
    Message,
    Attachments,
    Transcript,
    Recording,
    Approval,
}

struct Edits {
    files: u32,
    drafts: u32,
    kinds: BTreeSet<Kind>,
}

static EDITS: Mutex<BTreeMap<String, Edits>> = Mutex::new(BTreeMap::new());

#[tauri::command]
pub fn window_report_edits(
    webview: tauri::Webview,
    files: u32,
    drafts: u32,
    kinds: BTreeSet<Kind>,
) {
    report(webview.label(), files, drafts, kinds);
}

fn report(label: &str, files: u32, drafts: u32, kinds: BTreeSet<Kind>) {
    EDITS.lock().unwrap_or_else(PoisonError::into_inner).insert(
        label.to_owned(),
        Edits {
            files,
            drafts,
            kinds,
        },
    );
}

#[cfg(desktop)]
pub(crate) fn at_risk() -> Vec<&'static str> {
    let reports = EDITS.lock().unwrap_or_else(PoisonError::into_inner);
    let kinds: BTreeSet<_> = reports.values().flat_map(|edits| &edits.kinds).collect();
    kinds
        .into_iter()
        .map(|kind| match kind {
            Kind::File => "file edits",
            Kind::Page => "Keeperbook pages",
            Kind::Node => "graph node edits",
            Kind::Comments => "passage comments",
            Kind::Note => "recording notes",
            Kind::Session => "agent session text",
            Kind::Thread => "thread text or attachments",
            Kind::Message => "message edits",
            Kind::Attachments => "unsent attachments",
            Kind::Transcript => "transcript edits",
            Kind::Recording => "recording details",
            Kind::Approval => "approval edits",
        })
        .collect()
}

#[cfg(desktop)]
pub(crate) fn gone(label: &str) {
    EDITS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(label);
}

/// An editing window that has not reported yet cannot be counted as empty.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn totals<'a>(labels: impl Iterator<Item = &'a str>) -> Option<(u32, u32)> {
    let reports = EDITS.lock().ok()?;
    labels
        .filter(|label| {
            *label == "main"
                || *label == crate::messages_window::LABEL
                || crate::journey_window::is_journey_label(label)
        })
        .try_fold((0u32, 0u32), |(files, drafts), label| {
            let edits = reports.get(label)?;
            Some((
                files.checked_add(edits.files)?,
                drafts.checked_add(edits.drafts)?,
            ))
        })
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use crate::daemon_shell::close_facts;

    #[test]
    fn safe_to_close_counts_every_window_until_its_own_destruction() {
        let other = "journey-0123456789abcdef";
        let both = || close_facts(["main", other, "capture"].into_iter());
        report("main", 1, 3, BTreeSet::new());
        assert_eq!(both().unsaved_files, None);
        report(other, 2, 1, BTreeSet::new());
        assert_eq!(both().unsaved_files, Some(3));
        assert_eq!(both().unsaved_drafts, Some(4));
        report("main", 0, 0, BTreeSet::new());
        assert_eq!(both().unsaved_files, Some(2));
        gone("main");
        assert_eq!(both().unsaved_files, None);
        assert_eq!(close_facts([other].into_iter()).unsaved_files, Some(2));
        gone(other);
        assert_eq!(close_facts([other].into_iter()).unsaved_files, None);
    }

    #[test]
    fn safe_to_close_names_losses_only_in_the_quit_question() {
        let labels = || close_facts(["main", "messages"].into_iter());
        report(
            "main",
            1,
            1,
            BTreeSet::from([Kind::Comments, Kind::Session]),
        );
        assert_eq!(labels().unsaved_drafts, None);
        report(
            "messages",
            0,
            2,
            BTreeSet::from([Kind::Thread, Kind::Attachments]),
        );
        assert_eq!(labels().unsaved_drafts, Some(3));
        let question = crate::window_launch::quit_confirm_message(false).expect("ask");
        let socket = serde_json::to_string(&labels()).expect("facts");
        for what in [
            "passage comments",
            "session text",
            "thread text",
            "unsent attachments",
        ] {
            assert!(question.contains(what), "{question}");
            assert!(!socket.contains(what));
        }
        gone("messages");
        assert_eq!(labels().unsaved_drafts, None);
        gone("main");
        assert_eq!(crate::window_launch::quit_confirm_message(false), None);
    }

    #[test]
    fn safe_to_close_wires_destruction_for_every_label() {
        let source = include_str!("lib.rs");
        let (_, handler) = source
            .split_once(".on_window_event(|window, event|")
            .expect("window events");
        let (_, destroyed) = handler
            .split_once("if matches!(event, WindowEvent::Destroyed) {")
            .expect("all windows");
        let (body, _) = destroyed.split_once('}').expect("end");
        assert!(body.contains("close_work::gone(window.label());"));
    }

    #[test]
    fn safe_to_close_follows_the_driver_and_embedded_upload_lifetimes() {
        let facts = || close_facts(std::iter::empty());
        assert_eq!(facts().recording, Some(false));
        let driver = RECORDINGS.enter();
        let second_start = RECORDINGS.enter();
        drop(second_start);
        assert_eq!(facts().recording, Some(true));
        let upload = UPLOADS.enter();
        assert_eq!(facts().waiting_uploads, Some(1));
        drop(driver);
        assert_eq!(facts().recording, Some(false));
        drop(upload);
        assert_eq!(facts().waiting_uploads, Some(0));
    }
}
