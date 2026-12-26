//! Work the window can report without sending editor text or file identities.

use std::collections::BTreeMap;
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

static EDITS: Mutex<BTreeMap<String, (u32, u32)>> = Mutex::new(BTreeMap::new());

/// A page can replace only its own counts. Tauri supplies its label.
#[tauri::command]
pub fn window_report_edits(webview: tauri::Webview, files: u32, drafts: u32) {
    report(webview.label(), files, drafts);
}

fn report(label: &str, files: u32, drafts: u32) {
    EDITS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(label.to_owned(), (files, drafts));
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
        .filter(|label| *label == "main" || crate::journey_window::is_journey_label(label))
        .try_fold((0u32, 0u32), |(files, drafts), label| {
            let (f, d) = reports.get(label)?;
            Some((files.checked_add(*f)?, drafts.checked_add(*d)?))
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
        report("main", 1, 3);
        assert_eq!(both().unsaved_files, None);
        report(other, 2, 1);
        assert_eq!(both().unsaved_files, Some(3));
        assert_eq!(both().unsaved_drafts, Some(4));
        report("main", 0, 0);
        assert_eq!(both().unsaved_files, Some(2));
        gone("main");
        assert_eq!(both().unsaved_files, None);
        assert_eq!(close_facts([other].into_iter()).unsaved_files, Some(2));
        gone(other);
        assert_eq!(close_facts([other].into_iter()).unsaved_files, None);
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
