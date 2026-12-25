//! The wet stroke's layer on Android (Keeperbook, story 4.2; KB/AD-16): the
//! Rust half of `WetInkPlugin.kt`, which draws in front of the page with the
//! display's front buffer. `MainActivity` hands it the pen's events; this
//! passes on what the page asks ([`crate::wet_ink_ipc`]) and decides nothing.
//!
//! The commands never block (`run_mobile_plugin_async`): the plugin answers on
//! the activity's thread, which the page's own frames need.

#![cfg(target_os = "android")]

use std::sync::OnceLock;

use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::webview::PageLoadEvent;
use tauri::Wry;

use crate::wet_ink_ipc::WetInkStepVm;

/// The registered `WetInkPlugin`, set once by [`plugin`]'s setup.
static WET_INK: OnceLock<PluginHandle<Wry>> = OnceLock::new();

/// The Tauri plugin that registers the Kotlin `WetInkPlugin` (class
/// `dev.tgorka.keeper.WetInkPlugin` in the app module). A page that loads
/// anew knows nothing of the layer the last one put up, so it is taken down.
pub fn plugin() -> TauriPlugin<Wry> {
    Builder::new("keeper-wet-ink")
        .setup(|_app, api| {
            let handle = api.register_android_plugin("dev.tgorka.keeper", "WetInkPlugin")?;
            let _ = WET_INK.set(handle);
            Ok(())
        })
        .on_page_load(|_webview, payload| {
            if matches!(payload.event(), PageLoadEvent::Started) {
                tauri::async_runtime::spawn(step(WetInkStepVm::Release));
            }
        })
        .build()
}

/// What every command of the plugin answers.
#[derive(serde::Deserialize)]
struct Answer {
    /// Whether the layer draws on this device.
    on: bool,
}

/// Ask the plugin for `step`. A plugin that fails is no layer: the page draws.
pub async fn step(step: WetInkStepVm) -> bool {
    let Some(handle) = WET_INK.get() else {
        return false;
    };
    let none = serde_json::Map::new();
    let answer: Result<Answer, _> = match step {
        WetInkStepVm::Start => handle.run_mobile_plugin_async("start", none).await,
        WetInkStepVm::Look { look } => handle.run_mobile_plugin_async("look", look).await,
        WetInkStepVm::Dried => handle.run_mobile_plugin_async("dried", none).await,
        WetInkStepVm::Release => handle.run_mobile_plugin_async("release", none).await,
    };
    match answer {
        Ok(answer) => answer.on,
        Err(error) => {
            tracing::warn!(%error, "wet ink: the layer did not answer");
            false
        }
    }
}
