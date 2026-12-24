//! Opening what a node of the map stands for outside keeper, where that is no
//! web page (graph-modules E07 S2 and S5, D-89, D-93): a path in the file
//! manager, and an address by the program this computer has for it.
//!
//! What may leave, and when the person is asked, is
//! [`keeper_core::platform::open_source`]'s. This reads the node, does the step and says
//! what came of it.
//!
//! - **The page names a node, never an address.** The address, its kind and who
//!   wrote it come from this device's own copy of the graph, so no window can
//!   have keeper open a text of its own. No operation of the catalogue opens
//!   anything, so no program can ask for it.
//! - **A path is looked at once the person said yes**, and not before: a look at
//!   one may mount a folder of another computer.
//! - **No line of the log has an address**, nor what a system's opener said, which
//!   may repeat it.
//!
//! What is allowed without a question stands in this window's own `keeper.db`, as
//! the map's flags do (`journey_places`), also where `keeperd` holds the graph.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use keeper_core::error::{CoreError, NotOpened};
use keeper_core::platform::open_source::{
    step, way, Allowed, Named, SourceAgreedVm, SourceOpenedVm, Step, Way,
};
use keeper_core::vm::{IpcError, IpcErrorCode};

use crate::ipc::AppState;

/// The settings row; `keeper_settings_api::keys` says who may set it (nobody).
const ALLOWED_KEY: &str = "sources.allowed_schemes";

/// Held from the read of the row to its write.
static KEPT: Mutex<()> = Mutex::new(());

/// What the system does with what leaves keeper.
trait Hands {
    /// Whether keeper opens anything on such a computer: on a phone, nobody is
    /// asked about what is not going to happen.
    const OPENS: bool = true;
    /// Show `path` in the file manager. It is not opened.
    fn show(&self, path: &Path) -> Result<(), NotOpened>;
    /// What the system calls the program for `scheme`, where it tells.
    fn program(&self, scheme: &str) -> Option<String>;
    /// Give `address`, as it is and as one argument, to the program for `scheme`.
    fn hand_over(&self, scheme: &str, address: &str) -> Result<(), NotOpened>;
}

fn allowed(dir: &Path) -> Result<Allowed, CoreError> {
    let stored = keeper_core::registry::get_setting(dir, ALLOWED_KEY)?;
    Ok(Allowed::read(stored.as_deref()))
}

fn change_allowed(dir: &Path, change: impl FnOnce(&mut Allowed)) -> Result<(), CoreError> {
    let _one_at_a_time = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    let mut allowed = allowed(dir)?;
    change(&mut allowed);
    keeper_core::registry::set_setting(dir, ALLOWED_KEY, &allowed.text())
}

/// Whether `path` is on this computer.
fn is_here(path: &Path) -> Result<bool, NotOpened> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if matches!(error.kind(), NotFound | NotADirectory) => Ok(false),
        Err(error) => Err(NotOpened::of_io(&error)),
    }
}

/// The next step with what a node names: a question, or what came of it.
fn open<H: Hands>(
    dir: &Path,
    named: &Named,
    agreed: Option<&SourceAgreedVm>,
    hands: &H,
) -> Result<SourceOpenedVm, NotOpened> {
    if !H::OPENS {
        return Ok(SourceOpenedVm::Nothing);
    }
    let allowed = allowed(dir).unwrap_or_else(|error| {
        tracing::warn!(%error, "sources: what is allowed could not be read; the person is asked");
        Allowed::default()
    });
    let (go, path) = match step(named, &allowed, agreed) {
        Step::Answer(SourceOpenedVm::Asks { mut question }) => {
            // A path goes to no program.
            if !matches!(way(&named.kind, &named.address), Way::Show(_)) {
                question.program = hands.program(&question.scheme);
            }
            return Ok(SourceOpenedVm::Asks { question });
        }
        Step::Answer(answer) => return Ok(answer),
        Step::Show { path, go } => (go, Some(path)),
        Step::HandOver { go } => (go, None),
    };
    if go.allow {
        if let Err(error) = change_allowed(dir, |allowed| allowed.allow(&go.scheme)) {
            tracing::warn!(%error, "sources: a scheme was not kept; the person is asked again");
        }
    }
    let done = match &path {
        Some(path) if !is_here(path)? => return Ok(SourceOpenedVm::NotHere),
        Some(path) => hands.show(path),
        None => hands.hand_over(&go.scheme, &named.address),
    };
    match done {
        Ok(()) => Ok(SourceOpenedVm::Opened {
            scheme: go.scheme,
            always: go.always,
        }),
        Err(NotOpened::NoHandler) if path.is_none() => {
            Ok(SourceOpenedVm::NoProgram { scheme: go.scheme })
        }
        Err(kind) => Err(kind),
    }
}

fn failed(error: impl std::fmt::Display) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: error.to_string(),
        account_id: None,
        retriable: true,
    }
}

fn data_dir(state: &AppState) -> Result<PathBuf, IpcError> {
    state.platform.data_dir().map_err(failed)
}

/// Open what node `node` of `domain` stands for outside keeper, or answer the
/// question the person has to be asked first; `agreed` is what they said to it.
/// Rejects where the node cannot be read, or the system did not do it.
#[tauri::command]
pub async fn source_open(
    state: tauri::State<'_, AppState>,
    server: String,
    domain: String,
    node: String,
    agreed: Option<SourceAgreedVm>,
) -> Result<SourceOpenedVm, IpcError> {
    let dir = data_dir(&state)?;
    let asked = serde_json::json!({
        "target": {"server": server, "domain": domain}, "node": node,
    });
    let view = crate::core_ipc::person_call("graph.view_node", asked)
        .await
        .map_err(|error| failed(error.message))?;
    let named = Named::read(&view["locator"]);
    tauri::async_runtime::spawn_blocking(move || {
        open(&dir, &named, agreed.as_ref(), &System).map_err(|kind| {
            tracing::warn!(%kind, "sources: the system did not open what a node names");
            failed(kind)
        })
    })
    .await
    .map_err(failed)?
}

/// The person is asked about addresses of `scheme` again on this device.
#[tauri::command]
pub async fn source_ask_again(
    state: tauri::State<'_, AppState>,
    scheme: String,
) -> Result<(), IpcError> {
    let dir = data_dir(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        change_allowed(&dir, |allowed| allowed.ask_again(&scheme))
    })
    .await
    .map_err(failed)?
    .map_err(failed)
}

/// This computer.
struct System;

impl Hands for System {
    const OPENS: bool = cfg!(any(target_os = "macos", target_os = "linux"));

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn show(&self, path: &Path) -> Result<(), NotOpened> {
        // A folder too: in macOS an application is one, and would start.
        tauri_plugin_opener::reveal_item_in_dir(path).map_err(|_| NotOpened::Failed)
    }

    #[cfg(target_os = "linux")]
    fn program(&self, scheme: &str) -> Option<String> {
        use gtk::gio::{prelude::AppInfoExt as _, AppInfo};
        let name = AppInfo::default_for_uri_scheme(scheme)?.name();
        Some(name.trim().to_owned()).filter(|name| !name.is_empty())
    }

    /// The application Launch Services has for the scheme, by its file's name.
    #[cfg(target_os = "macos")]
    fn program(&self, scheme: &str) -> Option<String> {
        use objc2_app_kit::NSWorkspace;
        use objc2_foundation::{NSString, NSURL};
        let any = NSURL::URLWithString(&NSString::from_str(&format!("{scheme}://")))?;
        let application = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&any)?;
        let name = application
            .URLByDeletingPathExtension()?
            .lastPathComponent()?;
        Some(name.to_string())
    }

    /// By the application that says it takes the scheme, and by no other:
    /// `xdg-open` gives an address nobody takes to the browser.
    #[cfg(target_os = "linux")]
    fn hand_over(&self, scheme: &str, address: &str) -> Result<(), NotOpened> {
        use gtk::gio::{prelude::AppInfoExt as _, AppInfo, AppLaunchContext};
        AppInfo::default_for_uri_scheme(scheme)
            .ok_or(NotOpened::NoHandler)?
            .launch_uris(&[address], AppLaunchContext::NONE)
            .map_err(|_| NotOpened::Failed)
    }

    #[cfg(target_os = "macos")]
    fn hand_over(&self, _scheme: &str, address: &str) -> Result<(), NotOpened> {
        by_open(Path::new("/usr/bin/open"), address)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn show(&self, _path: &Path) -> Result<(), NotOpened> {
        Err(NotOpened::Unavailable)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn program(&self, _scheme: &str) -> Option<String> {
        None
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn hand_over(&self, _scheme: &str, _address: &str) -> Result<(), NotOpened> {
        Err(NotOpened::Unavailable)
    }
}

/// Hand `address` over by `open`, macOS's own: Launch Services finds the
/// application, and `open` says by its number when there is none.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn by_open(open: &Path, address: &str) -> Result<(), NotOpened> {
    /// `kLSApplicationNotFoundErr`.
    const NO_APPLICATION: &[u8] = b"-10814";
    let done = std::process::Command::new(open)
        .arg(address)
        // Where no name of a file can be taken for the address.
        .current_dir("/")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| NotOpened::of_io(&error))?;
    if done.status.success() {
        return Ok(());
    }
    let nobody = done
        .stderr
        .windows(NO_APPLICATION.len())
        .any(|said| said == NO_APPLICATION);
    Err(if nobody {
        NotOpened::NoHandler
    } else {
        NotOpened::Failed
    })
}

#[cfg(test)]
#[path = "source_ipc_tests.rs"]
mod tests;
