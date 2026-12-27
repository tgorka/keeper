//! What the page asks of the Android around it: the Rust half of `PagePlugin.kt`.
//! It passes on and decides nothing.

#![cfg(target_os = "android")]

use std::sync::OnceLock;

use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::Wry;

/// The registered `PagePlugin`, set once by [`plugin`]'s setup.
static PAGE: OnceLock<PluginHandle<Wry>> = OnceLock::new();

/// The Tauri plugin that registers the Kotlin `PagePlugin` (class
/// `dev.tgorka.keeper.PagePlugin` in the app module).
pub fn plugin() -> TauriPlugin<Wry> {
    Builder::new("keeper-page")
        .setup(|_app, api| {
            let handle = api.register_android_plugin("dev.tgorka.keeper", "PagePlugin")?;
            let _ = PAGE.set(handle);
            Ok(())
        })
        .build()
}

/// One call of the plugin. One that fails is logged: the page goes on without it.
pub async fn ask(command: &'static str, payload: serde_json::Value) {
    let Some(handle) = PAGE.get() else {
        return;
    };
    if let Err(error) = handle
        .run_mobile_plugin_async::<serde_json::Value>(command, payload)
        .await
    {
        tracing::warn!(command, %error, "page: Android did not do what the page asked");
    }
}
