//! What the page asks of the system around it, on every target; only Android has
//! something to do (`page_android`, `PagePlugin.kt`).

/// The choices the page keeps in its cookies are written to the disk now. Android's
/// WebView does it up to half a minute later, and a keeper that is ended before then
/// has forgotten them. Answers once they are there.
#[tauri::command]
pub async fn choices_keep() {
    #[cfg(target_os = "android")]
    crate::page_android::ask("keep", serde_json::json!({})).await;
}
