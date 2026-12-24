//! The Tauri shell's glue for the companion window (CO/AD-8): binds
//! `tauri::AppHandle` to [`keeper_companion_host::companion_window::Host`]
//! via [`AppHost`] and adapts [`OpError`] into [`CoreError`].
//!
//! All pure lifecycle, process, web-data and pairing logic lives in
//! `keeper-companion-host`.

use std::path::PathBuf;

use keeper_companion_api::WindowPlaceVm;
#[cfg(test)]
pub(crate) use keeper_companion_host::companion_window::{data, Host, LABEL};
use keeper_companion_host::companion_window::{own_program, pairing, Host as CompanionHost};
use keeper_core::platform::Platform as _;
use keeper_runtime_api::{ErrorCode, OpError};
use tokio::sync::oneshot;
use url::Url;

use crate::core_ipc::CoreError;

pub(crate) use keeper_companion_host::companion_window::pairing::SignIn;

/// Something that supplies a [`CompanionHost`]: `tauri::AppHandle` (wrapped in
/// [`AppHost`] to satisfy the orphan rule) or a test's own `Host`.
pub(crate) trait IntoHost {
    type Host: CompanionHost;
    fn to_host(&self) -> Self::Host;
}

/// `tauri::AppHandle` adapted as a [`CompanionHost`].
#[derive(Clone)]
pub(crate) struct AppHost(tauri::AppHandle);

impl IntoHost for tauri::AppHandle {
    type Host = AppHost;
    fn to_host(&self) -> AppHost {
        AppHost(self.clone())
    }
}

/// Show `place` in the companion window: whether it is open.
pub(crate) async fn open(app: &tauri::AppHandle, place: WindowPlaceVm) -> Result<bool, CoreError> {
    keeper_companion_host::companion_window::open(&app.to_host(), &place)
        .await
        .map_err(|error| CoreError::from(&error))
}

/// The person disconnected the companion.
pub(crate) async fn disconnected(host: &impl IntoHost) -> Result<(), CoreError> {
    keeper_companion_host::companion_window::disconnected(&host.to_host())
        .await
        .map_err(|error| CoreError::from(&error))
}

/// keeper connected to the companion anew.
pub(crate) async fn connected(host: &impl IntoHost) {
    keeper_companion_host::companion_window::connected(&host.to_host()).await;
}

/// keeper started: remove what earlier connections left, if anything.
pub(crate) async fn tidy(host: &impl IntoHost) {
    keeper_companion_host::companion_window::tidy(&host.to_host()).await;
}

fn op_error(error: CoreError) -> OpError {
    let code = match error.code.as_str() {
        "NOT_FOUND" => ErrorCode::NotFound,
        "INVALID_ARGUMENT" => ErrorCode::InvalidArgument,
        "REFUSED" => ErrorCode::Refused,
        "UNAVAILABLE" => ErrorCode::Unavailable,
        "CONFLICT" => ErrorCode::Conflict,
        "DEADLINE_EXCEEDED" => ErrorCode::DeadlineExceeded,
        "CANCELLED" => ErrorCode::Cancelled,
        "RESOURCE_EXHAUSTED" => ErrorCode::ResourceExhausted,
        _ => ErrorCode::Internal,
    };
    OpError::new(code, error.reason, error.message).retryable(error.retryable)
}

impl CompanionHost for AppHost {
    fn data_dir(&self) -> Option<PathBuf> {
        crate::ipc::DesktopPlatform.data_dir().ok()
    }

    fn program(&self) -> std::io::Result<PathBuf> {
        own_program()
    }

    #[cfg(target_os = "linux")]
    fn decorated(&self) -> bool {
        // Under a tiling compositor no window of keeper's carries the
        // toolkit's title bar (`Session::decorations`), as the journey window.
        crate::desktop_facts::session().decorations()
    }

    fn browse(&self, url: &Url) {
        use tauri_plugin_opener::OpenerExt as _;
        match self.0.opener().open_url(url.as_str(), None::<&str>) {
            Ok(()) => tracing::debug!("companion: a web link went to the browser"),
            // The error may name the address.
            Err(_) => tracing::warn!("companion: the browser did not open a web link"),
        }
    }

    async fn ask(&self) -> bool {
        use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons};
        let (said, answer) = oneshot::channel();
        self.0
            .dialog()
            .message(pairing::ASK_TEXT)
            .title(pairing::ASK_TITLE)
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Sign in".to_owned(),
                "Not now".to_owned(),
            ))
            .show(move |yes| {
                let _ = said.send(yes);
            });
        answer.await.unwrap_or(false)
    }

    async fn sign_in(&self, confirmed: bool) -> Result<SignIn, OpError> {
        crate::companion_ipc::sign_in(confirmed)
            .await
            .map_err(op_error)
    }

    #[cfg(target_os = "macos")]
    async fn forget_store(&self, id: [u8; 16]) -> Result<(), String> {
        let kept = self.0.fetch_data_store_identifiers().await;
        if kept.is_ok_and(|kept| !kept.contains(&id)) {
            return Ok(());
        }
        // WebKit's own processes let go of a store a moment after the window
        // that used it is over.
        let mut left = 10;
        loop {
            match self.0.remove_data_store(id).await {
                Ok(()) => return Ok(()),
                Err(error) if left == 0 => return Err(error.to_string()),
                Err(_) => left -= 1,
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
    }
}
