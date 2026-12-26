//! The companion window's native opener (CO/AD-4, CO/AD-8): `companion_open
//! {threadId?, prompt?}` opens the companion window at a conversation, at a
//! new one with its text filled in, or at a conversation with a draft text,
//! and answers only whether it opened. Its answer is a `bool`, or the
//! refusal's sentence: no address, no code and no origin ever reaches a
//! webview (`window_gate::never_a_webviews`).
//!
//! keeper's main window and the detached Atlas may invoke it. What they may
//! not see travels here alone: where the window goes, which issues
//! nothing, and the one-time code that signs it in ([`sign_in`]), asked for
//! only when the window's page stands on the server's sign-in page. Both go
//! through [`crate::core_ipc::native_call`], in process or over `keeperd`'s
//! pair. Neither the conversation's id nor the text is logged.

use crate::core_ipc::CoreError;

/// Open the companion window at `thread_id`, at a new conversation with
/// `prompt` filled in and never sent, at a local or linked workflow run
/// (`workflow_run_id`, optional `environment_id` and `workflow_question_id`),
/// or as it was: answers whether it is open. Rejects with why not when keeper
/// cannot ask the companion server.
#[tauri::command]
pub async fn companion_open(
    webview: tauri::Webview,
    thread_id: Option<String>,
    environment_id: Option<String>,
    prompt: Option<String>,
    workflow_run_id: Option<String>,
    workflow_question_id: Option<String>,
) -> Result<bool, CoreError> {
    crate::core_ipc::admit(webview.label())?;
    // Where keeper hosts no companion: said before the input is looked at.
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (
            &thread_id,
            &environment_id,
            &prompt,
            &workflow_run_id,
            &workflow_question_id,
        );
        return Err(CoreError {
            code: "UNSUPPORTED".to_owned(),
            reason: "desktop_only".to_owned(),
            message: "keeper opens the companion on macOS and Linux only".to_owned(),
            retryable: false,
        });
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use tauri::Manager as _;
        open_target(
            webview.app_handle(),
            thread_id,
            environment_id,
            prompt,
            workflow_run_id,
            workflow_question_id,
        )
        .await
    }
}

/// The view inside keeper's main window (AA/AD-7), whose five commands follow:
/// the main window's alone. `Err` to any other window, and where keeper
/// cannot lay it.
fn admit_inside(label: &str) -> Result<(), CoreError> {
    crate::core_ipc::admit_main(label)?;
    if inside_there() {
        return Ok(());
    }
    Err(CoreError {
        code: "UNSUPPORTED".to_owned(),
        reason: "inside_unsupported".to_owned(),
        message: "keeper cannot show the companion inside its own window here".to_owned(),
        retryable: false,
    })
}

/// Whether the companion's page can stand inside keeper's main window: the
/// capability `companion_inside`.
#[must_use]
pub(crate) fn inside_there() -> bool {
    #[cfg(target_os = "linux")]
    return keeper_companion_host::companion_window::can_lay();
    #[cfg(not(target_os = "linux"))]
    false
}

/// Show the companion's page inside the main window, at what `companion_open`
/// takes or as it was: answers whether it is open. From its own window it comes
/// back at the same conversation, with what nobody sent.
#[tauri::command]
pub async fn companion_inside_open(
    webview: tauri::Webview,
    thread_id: Option<String>,
    environment_id: Option<String>,
    prompt: Option<String>,
    workflow_run_id: Option<String>,
    workflow_question_id: Option<String>,
) -> Result<bool, CoreError> {
    admit_inside(webview.label())?;
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (
            &thread_id,
            &environment_id,
            &prompt,
            &workflow_run_id,
            &workflow_question_id,
        );
        Ok(false)
    }
    #[cfg(target_os = "linux")]
    {
        use tauri::Manager as _;
        let place = linked::place(
            thread_id,
            environment_id,
            prompt,
            workflow_run_id,
            workflow_question_id,
        )
        .await?;
        crate::companion_window::open_inside(webview.app_handle(), place).await
    }
}

/// The view stands at this rectangle of the main window's page, in its CSS
/// pixels, never beyond it; not `shown`, it is hidden and keeps its page.
#[tauri::command]
pub fn companion_inside_place(
    webview: tauri::Webview,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    shown: bool,
) -> Result<(), CoreError> {
    admit_inside(webview.label())?;
    #[cfg(not(target_os = "linux"))]
    let _ = (x, y, width, height, shown);
    #[cfg(target_os = "linux")]
    {
        let rect = keeper_companion_host::companion_window::Rect {
            x,
            y,
            width,
            height,
        };
        keeper_companion_host::companion_window::place_inside(rect, shown);
    }
    Ok(())
}

/// The keyboard goes into the view, once it is on the screen.
#[tauri::command]
pub fn companion_inside_focus(webview: tauri::Webview) -> Result<(), CoreError> {
    admit_inside(webview.label())?;
    #[cfg(target_os = "linux")]
    keeper_companion_host::companion_window::focus_inside();
    Ok(())
}

/// The view, as it is, goes on in a window of its own: whether there was one.
#[tauri::command]
pub async fn companion_inside_detach(webview: tauri::Webview) -> Result<bool, CoreError> {
    admit_inside(webview.label())?;
    #[cfg(not(target_os = "linux"))]
    return Ok(false);
    #[cfg(target_os = "linux")]
    {
        use tauri::Manager as _;
        crate::companion_window::detach(webview.app_handle()).await
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
type Inside = keeper_companion_api::CompanionInsideVm;
/// A phone links nothing of the companion's (`check:ios-graph`,
/// `check:android-graph`): it says "no view" in the same words.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
type Inside = serde_json::Value;

/// How the view is now; no view where there cannot be one.
#[tauri::command]
pub fn companion_inside_state(webview: tauri::Webview) -> Result<Inside, CoreError> {
    crate::core_ipc::admit_main(webview.label())?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    return Ok(keeper_companion_host::companion_window::inside());
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    Ok(no_view())
}

/// What a computer without a view answers, for a phone.
#[cfg(any(test, not(any(target_os = "macos", target_os = "linux"))))]
fn no_view() -> serde_json::Value {
    serde_json::json!({
        "state": "none", "place": "inside", "threadId": null, "environmentId": null,
    })
}

/// Open the companion window at a local or linked target from keeper's own
/// process (used by `companion_open` and `pinned_companion`).
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) async fn open_target(
    app: &tauri::AppHandle,
    thread_id: Option<String>,
    environment_id: Option<String>,
    prompt: Option<String>,
    workflow_run_id: Option<String>,
    workflow_question_id: Option<String>,
) -> Result<bool, CoreError> {
    let place = linked::place(
        thread_id,
        environment_id,
        prompt,
        workflow_run_id,
        workflow_question_id,
    )
    .await?;
    crate::companion_window::open(app, place).await
}

/// `operation` was dispatched for a page through `core_call`, and was `done`
/// or failed. Once the person disconnects, the companion window ends and its
/// web data goes, even when the server could not be told, since keeper's own
/// credential is gone either way; what could not be removed is an error. Once
/// keeper connected, nothing of the connection before is used. In whichever
/// mode keeper runs the window is this process's.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) async fn tried(
    host: &impl crate::companion_window::IntoHost,
    operation: &str,
    done: bool,
) -> Result<(), CoreError> {
    match operation {
        keeper_companion_api::DISCONNECT => crate::companion_window::disconnected(host).await,
        keeper_companion_api::CONNECT if done => {
            crate::companion_window::connected(host).await;
            Ok(())
        }
        _ => Ok(()),
    }
}

/// keeper hosts no companion here.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) async fn tried(_: &tauri::AppHandle, _: &str, _: bool) -> Result<(), CoreError> {
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use linked::{loopback, needs};
// The window asks for them when its page stands on the server's sign-in page
// (`companion_window::pairing`).
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use keeper_companion_host::companion_window::pairing::SignIn;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use linked::sign_in;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod linked {
    use keeper_companion_api::{
        CompanionNeedsVm, CompanionNoInput, CompanionSettingsVm, NeedsInput, WindowInput,
        WindowPlaceVm, WindowSignInInput, ASK_FIRST, NEEDS, SETTINGS, WINDOW, WINDOW_SIGN_IN,
    };
    use serde::Serialize;
    use serde_json::Value;

    use super::SignIn;
    use crate::core_ipc::{native_call, person_call, CoreError};

    /// How long the list of destinations waits for the companion's answer.
    const LOOPBACK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

    fn sent(input: impl Serialize) -> Value {
        // The contract's inputs always serialize.
        serde_json::to_value(input).unwrap_or(Value::Null)
    }

    /// Where the window goes: an address no command answers.
    pub(super) async fn place(
        thread_id: Option<String>,
        environment_id: Option<String>,
        prompt: Option<String>,
        workflow_run_id: Option<String>,
        workflow_question_id: Option<String>,
    ) -> Result<WindowPlaceVm, CoreError> {
        native_call(
            WINDOW,
            sent(WindowInput {
                thread_id,
                environment_id,
                prompt,
                workflow_run_id,
                workflow_question_id,
            }),
        )
        .await?
        .read()
    }

    /// A one-time code for the window whose page stands on the server's
    /// sign-in page; `confirmed` once the person said yes.
    pub(crate) async fn sign_in(confirmed: bool) -> Result<SignIn, CoreError> {
        match native_call(WINDOW_SIGN_IN, sent(WindowSignInInput { confirmed })).await {
            Ok(answer) => answer.read().map(SignIn::At),
            Err(refused) if refused.reason == ASK_FIRST => Ok(SignIn::AskFirst),
            Err(refused) => Err(refused),
        }
    }

    /// Which conversations wait for the person, once that is not what `seen`
    /// names: for keeper's own notices (`crate::companion_needs`).
    pub(crate) async fn needs(seen: Option<String>) -> Result<CompanionNeedsVm, CoreError> {
        native_call(NEEDS, sent(NeedsInput { seen })).await?.read()
    }

    /// The loopback origin keeper speaks to the companion server on now, for
    /// Settings' list of destinations; none while the switch is off or no
    /// server is found. Bounded: while keeper is still starting there is no
    /// connection to name, and the list does not wait for one.
    pub(crate) async fn loopback() -> Option<String> {
        let asked = person_call(SETTINGS, sent(CompanionNoInput {}));
        let answer = tokio::time::timeout(LOOPBACK_WAIT, asked)
            .await
            .ok()?
            .ok()?;
        let settings: CompanionSettingsVm = serde_json::from_value(answer).ok()?;
        settings.server.map(|server| server.origin)
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[path = "companion_ipc_tests.rs"]
mod tests;
