//! Which files of this device a window may attach to a message (D-53).
//!
//! A page names a file by its path and Rust reads it. keeper's main window may
//! name any, as it always did; every other window that sends messages may name
//! only a file it was *given*: one the person chose in keeper's own file dialog
//! ([`attachment_pick`]) or dropped on that window ([`heard`]), or the copy an Undo
//! gave back there. Rust sees each of them itself, so a page cannot make keeper
//! read a file nobody handed it. What a window was given ends with the window.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use keeper_core::vm::{IpcError, IpcErrorCode};
use serde::Deserialize;
use tauri::{AppHandle, DragDropEvent, WindowEvent};

use crate::notes_ipc::{native_picker, FilePicker};

/// The native file dialog's title for attaching to a message.
const PICK_TITLE: &str = "Attach files";

/// What the dialog offers to choose, by the files' extensions.
#[derive(Debug, Clone, Deserialize)]
pub struct PickFilter {
    pub name: String,
    pub extensions: Vec<String>,
}

/// The files each window was given, by its label.
#[derive(Default)]
pub(crate) struct Given(Mutex<HashMap<String, HashSet<PathBuf>>>);

/// Every window's, in this process.
static GIVEN: LazyLock<Given> = LazyLock::new(Given::default);

impl Given {
    fn all(&self) -> MutexGuard<'_, HashMap<String, HashSet<PathBuf>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Window `label` was handed `files`. Kept only for a window that needs it:
    /// one, other than the main window, that may send a file by its path at all.
    pub(crate) fn give(&self, label: &str, files: impl IntoIterator<Item = PathBuf>) {
        if crate::core_ipc::is_main_window(label)
            || !crate::window_gate::admits(label, "send_attachment_path")
        {
            return;
        }
        self.all()
            .entry(label.to_owned())
            .or_default()
            .extend(files);
    }

    /// Whether window `label` may name `path`: refused unread otherwise.
    pub(crate) fn admit(&self, label: &str, path: &Path) -> Result<(), IpcError> {
        let given = |files: &HashSet<PathBuf>| files.contains(path);
        if crate::core_ipc::is_main_window(label) || self.all().get(label).is_some_and(given) {
            return Ok(());
        }
        tracing::warn!(
            window = label,
            "attach: a file nobody chose or dropped in this window was refused"
        );
        Err(IpcError {
            code: IpcErrorCode::SendFailed,
            message: "keeper attaches only a file you chose or dropped in this window.".to_owned(),
            account_id: None,
            retriable: false,
        })
    }

    /// What the window's own event means here: a drop gives it the files, and its
    /// end takes back what it was given.
    pub(crate) fn heard(&self, label: &str, event: &WindowEvent) {
        match event {
            WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) => {
                self.give(label, paths.iter().cloned());
            }
            WindowEvent::Destroyed => {
                self.all().remove(label);
            }
            _ => {}
        }
    }
}

/// [`Given::give`], for this process's windows.
pub(crate) fn give(label: &str, files: impl IntoIterator<Item = PathBuf>) {
    GIVEN.give(label, files);
}

/// [`Given::admit`], for this process's windows.
pub(crate) fn admit(label: &str, path: &Path) -> Result<(), IpcError> {
    GIVEN.admit(label, path)
}

/// [`Given::heard`], for this process's windows: `lib.rs` calls it with every
/// event of every window.
pub(crate) fn heard(label: &str, event: &WindowEvent) {
    GIVEN.heard(label, event);
}

/// The files the person chose in `picker`, given to window `label`; `None` when
/// they cancelled. A name that is no text cannot be sent back to the page or
/// attached by it, so it is left out.
async fn picked(picker: &dyn FilePicker, given: &Given, label: &str) -> Option<Vec<String>> {
    let chosen = picker.pick(PICK_TITLE).await?;
    let named = chosen.iter().filter_map(|path| path.to_str());
    let named: Vec<String> = named.map(str::to_owned).collect();
    given.give(label, chosen);
    Some(named)
}

/// Choose files to attach to a message: Rust opens the native file dialog over the
/// window that asked, gives that window what the person chose and answers the
/// paths; `null` when they cancelled. One dialog a window at a time, and only over
/// one that is on screen, as `notes_attach_pick`.
#[tauri::command]
pub async fn attachment_pick(
    app: AppHandle,
    webview: tauri::Webview,
    filters: Option<Vec<PickFilter>>,
) -> Result<Option<Vec<String>>, IpcError> {
    let filters = filters.unwrap_or_default().into_iter();
    let filters = filters.map(|one| (one.name, one.extensions)).collect();
    let (picker, _open) = native_picker(app, webview.label(), filters)?;
    Ok(picked(&picker, &GIVEN, webview.label()).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MESSAGES: &str = crate::messages_window::LABEL;

    fn dropped(paths: &[&str]) -> WindowEvent {
        WindowEvent::DragDrop(DragDropEvent::Drop {
            paths: paths.iter().map(PathBuf::from).collect(),
            position: tauri::PhysicalPosition::default(),
        })
    }

    struct Chosen(Option<Vec<PathBuf>>);

    impl FilePicker for Chosen {
        fn pick(
            &self,
            _title: &str,
        ) -> keeper_runtime_api::BoxFuture<'static, Option<Vec<PathBuf>>> {
            let chosen = self.0.clone();
            Box::pin(async move { chosen })
        }
    }

    /// D-53: the messages window attaches what was dropped on it, chosen in
    /// keeper's dialog or given back by an Undo, by exactly that path; any other
    /// path is refused before it is read, and closing the window ends it all. The
    /// main window names what it likes, as before.
    #[tokio::test]
    async fn a_window_attaches_only_the_files_it_was_given() {
        let given = Given::default();
        let may = |label: &str, path: &str| given.admit(label, Path::new(path)).is_ok();
        assert!(may("main", "/etc/passwd"));
        assert!(!may(MESSAGES, "/home/ana/plan.pdf"));

        given.heard(MESSAGES, &dropped(&["/home/ana/plan.pdf"]));
        assert!(may(MESSAGES, "/home/ana/plan.pdf"));
        for other in [
            "/home/ana/plan.pdf.key",
            "/home/ana",
            "/home/ana/x/../plan.pdf",
            "plan.pdf",
            "",
        ] {
            assert!(!may(MESSAGES, other), "{other}");
        }

        let chosen = Chosen(Some(vec!["/home/ana/photo.png".into()]));
        let named = picked(&chosen, &given, MESSAGES).await;
        assert_eq!(named, Some(vec!["/home/ana/photo.png".to_owned()]));
        assert!(may(MESSAGES, "/home/ana/photo.png"));
        assert_eq!(picked(&Chosen(None), &given, MESSAGES).await, None);

        given.give(MESSAGES, [PathBuf::from("/data/outbox-files/1/a.txt")]);
        assert!(may(MESSAGES, "/data/outbox-files/1/a.txt"));

        let refused = given
            .admit(MESSAGES, Path::new("/home/ana/secret-name"))
            .expect_err("refused");
        assert!(!refused.message.contains("secret-name"), "{refused:?}");

        given.heard(MESSAGES, &WindowEvent::Focused(false));
        assert!(may(MESSAGES, "/home/ana/plan.pdf"));
        given.heard(MESSAGES, &WindowEvent::Destroyed);
        assert!(!may(MESSAGES, "/home/ana/plan.pdf"));
        assert!(!may(MESSAGES, "/home/ana/photo.png"));
    }

    /// A file dragged over a window and not let go is not given to it; a drop on
    /// the main window or on one that sends nothing gives nobody anything.
    #[test]
    fn only_a_drop_on_the_window_gives_it_the_file() {
        let given = Given::default();
        let path = Path::new("/home/ana/plan.pdf");
        let hovering = WindowEvent::DragDrop(DragDropEvent::Enter {
            paths: vec![path.to_path_buf()],
            position: tauri::PhysicalPosition::default(),
        });
        given.heard(MESSAGES, &hovering);
        given.heard("main", &dropped(&["/home/ana/plan.pdf"]));
        given.heard(
            "journey-0123456789abcdef",
            &dropped(&["/home/ana/plan.pdf"]),
        );
        assert!(given.admit(MESSAGES, path).is_err());
        assert!(given.admit("journey-0123456789abcdef", path).is_err());
        assert!(given.all().is_empty(), "nothing is kept for them");
    }

    /// The commands stand on this: the one that reads a path asks first, the one
    /// that gives a staged copy back says so, and every window's events are heard.
    #[test]
    fn the_shell_asks_before_it_reads_and_hears_every_window() {
        let commands = include_str!("ipc/matrix_chat.rs");
        let body = |name: &str| {
            let from = commands
                .find(&format!("pub async fn {name}("))
                .expect("the command");
            let rest = &commands[from..];
            rest[..rest.find("\n}\n").expect("its end")].to_owned()
        };
        let sends = body("send_attachment_path");
        let asked = sends
            .find("attach_files::admit(webview.label(), ")
            .expect("it asks");
        assert!(asked < sends.find(".send_attachment_path(").expect("it sends"));
        assert!(body("cancel_held_send").contains("attach_files::give(webview.label(), "));

        let shell = include_str!("lib.rs");
        assert_eq!(shell.matches(".on_window_event(").count(), 2);
        let heard = "attach_files::heard(window.label(), event);";
        assert_eq!(shell.matches(heard).count(), 2);
    }
}
