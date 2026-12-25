//! The wet stroke's layer on Android (Keeperbook, story 4.2; KB/AD-16): the
//! Rust half of `WetInkPlugin.kt`, which draws in front of the page with the
//! display's front buffer. `MainActivity` hands it the pen's events; this
//! passes on what the page asks ([`crate::wet_ink_ipc`]) and what the layer says
//! of itself, and decides nothing.
//!
//! The commands never block (`run_mobile_plugin_async`): the plugin answers on
//! the activity's thread, which the page's own frames need.

#![cfg(target_os = "android")]

use std::sync::OnceLock;

use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::webview::PageLoadEvent;
use tauri::{Emitter, Wry};

use crate::wet_ink_ipc::{WetInkStateVm, WetInkStepVm, STATE_EVENT};

/// The registered `WetInkPlugin`, set once by [`plugin`]'s setup.
static WET_INK: OnceLock<PluginHandle<Wry>> = OnceLock::new();

/// The channel the layer says its state through, for the life of the process.
static EVENTS: OnceLock<Channel<WetInkStateVm>> = OnceLock::new();

/// The Tauri plugin that registers the Kotlin `WetInkPlugin` (class
/// `dev.tgorka.keeper.WetInkPlugin` in the app module). A page that loads
/// anew knows nothing of the layer the last one put up, so it is taken down.
pub fn plugin() -> TauriPlugin<Wry> {
    Builder::new("keeper-wet-ink")
        .setup(|app, api| {
            let handle = api.register_android_plugin("dev.tgorka.keeper", "WetInkPlugin")?;
            let _ = WET_INK.set(handle);
            let app = app.clone();
            let events = EVENTS.get_or_init(|| {
                Channel::new(move |body: InvokeResponseBody| {
                    match body.deserialize::<WetInkStateVm>() {
                        Ok(state) => {
                            if let Err(error) = app.emit(STATE_EVENT, state) {
                                tracing::warn!(%error, "wet ink: the page was not told");
                            }
                        }
                        Err(error) => {
                            tracing::warn!(%error, "wet ink: a state keeper cannot read");
                        }
                    }
                    Ok(())
                })
            });
            // Asked off this thread: it is the activity's, which answers.
            tauri::async_runtime::spawn(ask("listen", serde_json::json!({ "events": events })));
            Ok(())
        })
        .on_page_load(|_webview, payload| {
            if matches!(payload.event(), PageLoadEvent::Started) {
                tauri::async_runtime::spawn(ask("release", serde_json::json!({})));
            }
        })
        .build()
}

/// One call of the plugin. One that fails is no layer: the page draws.
async fn ask(command: &'static str, payload: serde_json::Value) -> WetInkStateVm {
    let Some(handle) = WET_INK.get() else {
        return WetInkStateVm::default();
    };
    match handle.run_mobile_plugin_async(command, payload).await {
        Ok(state) => state,
        Err(error) => {
            tracing::warn!(command, %error, "wet ink: the layer did not answer");
            WetInkStateVm::default()
        }
    }
}

/// Ask the plugin for `step`, and answer how the layer stands then.
pub async fn step(step: WetInkStepVm) -> WetInkStateVm {
    let none = serde_json::json!({});
    match step {
        WetInkStepVm::Start => ask("start", none).await,
        WetInkStepVm::Look { look } => ask("look", serde_json::json!(look)).await,
        WetInkStepVm::Dried => ask("dried", none).await,
        WetInkStepVm::Hide => ask("hide", none).await,
        WetInkStepVm::Release => ask("release", none).await,
    }
}
