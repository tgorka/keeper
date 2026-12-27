//! What the Android build knows about the device it runs on, and the
//! Keystore half of its secret store (Epic 98, story 98.3; AD-414).
//!
//! # Facts from `MainActivity`
//!
//! `AppState::new` runs inside `run()`, before Tauri has an app handle or a
//! plugin to ask — and on Android `run()` starts from `Rust.create()`, which
//! the activity's `super.onCreate` triggers. So `MainActivity.onCreate`
//! (`gen/android/app/src/main/java/dev/tgorka/keeper/MainActivity.kt`) writes
//! the four facts keeper needs that early into the process environment with
//! `android.system.Os.setenv` *before* `super.onCreate`: the app's private
//! files directory, the device class, the model and the device's name. They
//! are not secrets.
//!
//! # The data key
//!
//! The secrets themselves are `crate::secret_file`'s: one AEAD file in
//! the data directory. Its key comes from `KeystorePlugin.kt`, a Tauri plugin
//! in the app module that generates a random data key once, keeps it only
//! wrapped by a non-exportable AES key in the Android Keystore, and unwraps
//! it on request. [`KeystoreKey`] asks once per process and holds the answer.
//! It is never `keyring`, which off Apple and desktop Linux is a mock store
//! that forgets every secret at exit (`check:android-graph` keeps it out of
//! the Android build altogether).

#![cfg(target_os = "android")]

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, PoisonError};

use crate::secret_file::{key_from_hex, KeyProvider, KEY_LEN};
use keeper_core::error::CoreError;
use keeper_core::org_account::layout::DeviceClass;
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::Wry;

/// The app's private files directory (`Context.getFilesDir()`).
const FILES_DIR_ENV: &str = "KEEPER_ANDROID_FILES_DIR";
/// `tablet` when the smallest screen width is at least 600 dp, else `mobile`.
const DEVICE_CLASS_ENV: &str = "KEEPER_ANDROID_DEVICE_CLASS";
/// `Build.MODEL`.
const MODEL_ENV: &str = "KEEPER_ANDROID_MODEL";
/// `Settings.Global.DEVICE_NAME`: what the person called the device in Android.
const NAME_ENV: &str = "KEEPER_ANDROID_DEVICE_NAME";

/// The data directory: the app's private files directory, which Android
/// removes with the app and which the manifest keeps out of every backup and
/// device transfer. `None` when the activity did not say (a build whose
/// `MainActivity` lost its `setenv`) — never a guessed `/data/data/…` path.
pub fn files_dir() -> Option<PathBuf> {
    std::env::var_os(FILES_DIR_ENV)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// This device's class (AD-314): a tablet by Android's own 600 dp rule.
pub fn device_class() -> DeviceClass {
    match std::env::var(DEVICE_CLASS_ENV).as_deref() {
        Ok("tablet") => DeviceClass::Tablet,
        _ => DeviceClass::Mobile,
    }
}

/// This device's model as Android names it; "android" when unknown.
pub fn device_model() -> String {
    std::env::var(MODEL_ENV)
        .ok()
        .filter(|model| !model.trim().is_empty())
        .unwrap_or_else(|| "android".to_owned())
}

/// What Android calls this device ([`keeper_core::device_name::android_name`]).
pub fn device_name() -> String {
    let given = std::env::var(NAME_ENV).ok();
    keeper_core::device_name::android_name(given.as_deref(), &device_model())
}

/// The registered `KeystorePlugin`, set once by [`keystore_plugin`]'s setup.
static KEYSTORE: OnceLock<PluginHandle<Wry>> = OnceLock::new();

/// The Tauri plugin that registers the Kotlin `KeystorePlugin` (class
/// `dev.tgorka.keeper.KeystorePlugin` in the app module). Added to the
/// builder on Android only, before any account restores.
pub fn keystore_plugin() -> TauriPlugin<Wry> {
    Builder::new("keeper-keystore")
        .setup(|_app, api| {
            let handle = api.register_android_plugin("dev.tgorka.keeper", "KeystorePlugin")?;
            let _ = KEYSTORE.set(handle);
            Ok(())
        })
        .build()
}

/// What `KeystorePlugin.dataKey` answers.
#[derive(serde::Deserialize)]
struct DataKey {
    /// 64 hex digits.
    key: String,
}

/// The data key of the secret file, asked of the Keystore once per process.
#[derive(Default)]
pub struct KeystoreKey {
    held: Mutex<Option<[u8; KEY_LEN]>>,
}

impl KeyProvider for KeystoreKey {
    /// Blocks on the plugin's answer, which Android runs on the activity's
    /// thread: never call it from that thread (keeper reads secrets from its
    /// async tasks, never from the UI thread).
    fn key(&self) -> Result<[u8; KEY_LEN], CoreError> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(key) = *held {
            return Ok(key);
        }
        let handle = KEYSTORE.get().ok_or_else(|| {
            CoreError::Unsupported(
                "the Android Keystore is not reachable before keeper has started".to_owned(),
            )
        })?;
        let answer: DataKey = handle
            .run_mobile_plugin("dataKey", serde_json::Map::new())
            .map_err(|error| {
                CoreError::from(keeper_core::error::PlatformError::Keystore(format!(
                    "the Android Keystore did not hand over keeper's key: {error}"
                )))
            })?;
        let key = key_from_hex(&answer.key)?;
        *held = Some(key);
        Ok(key)
    }
}

/// End the process, as Android ends its own: at once, without the C and C++
/// cleanup of an ordinary exit.
///
/// Called last, when keeper's last window has closed and everything keeper does
/// before an end is done (`RunEvent::ExitRequested` stops the accounts' sync,
/// `RunEvent::Exit` settles the sign-in). `tao` would then call
/// `std::process::exit` from its own thread, which destroys the C++ globals of
/// every library in the process, Android's among them, while Android's UI
/// thread still uses them: "pthread_mutex_lock called on a destroyed mutex", in
/// `libhwui.so` or `libjavacore.so`, in four of ten closings (Android 17,
/// 2026-12-25). Android's `Process.killProcess` is this same signal.
///
/// Nothing is lost by it that an ordinary exit would keep: no Rust static is
/// dropped by either, and what was written to a file or committed to a database
/// is the system's already, not the process's.
pub fn end_process() {
    use rustix::process::{getpid, kill_process, Signal};
    if let Err(error) = kill_process(getpid(), Signal::KILL) {
        // The ordinary exit follows.
        tracing::warn!(%error, "android: the process could not end itself at once");
    }
}

/// The registered `AuthTabPlugin`, set once by [`auth_tab_plugin`]'s setup.
static AUTH_TAB: OnceLock<PluginHandle<Wry>> = OnceLock::new();

/// The Tauri plugin that registers the Kotlin `AuthTabPlugin` (class
/// `dev.tgorka.keeper.AuthTabPlugin` in the app module), through which a
/// sign-in's authorization page opens in an Auth Tab (`web_auth::start_in`).
pub fn auth_tab_plugin() -> TauriPlugin<Wry> {
    Builder::new("keeper-auth-tab")
        .setup(|_app, api| {
            let handle = api.register_android_plugin("dev.tgorka.keeper", "AuthTabPlugin")?;
            let _ = AUTH_TAB.set(handle);
            Ok(())
        })
        .build()
}

/// Open `url` in an Auth Tab that returns on `scheme`, and wait for how it
/// ended — for as long as the person takes, without holding a thread.
pub async fn auth_tab(url: &str, scheme: &str) -> Result<crate::web_auth::AuthTabAnswer, String> {
    let handle = AUTH_TAB
        .get()
        .ok_or_else(|| "the sign-in tab is not available before keeper has started".to_owned())?;
    handle
        .run_mobile_plugin_async("start", serde_json::json!({ "url": url, "scheme": scheme }))
        .await
        .map_err(|error| format!("the sign-in tab did not answer: {error}"))
}
