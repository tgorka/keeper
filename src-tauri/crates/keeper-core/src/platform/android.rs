//! What an Android build says about where it keeps secrets and what protects
//! its files, beside [`super::desktop`]'s for a Mac and for Linux (Keeperbook,
//! story 4.2). The front reads the sentences from the platform facts
//! ([`crate::vm::PlatformVm::android`]) and shows the iPhone's and the Mac's
//! words only where there are none.
//!
//! The facts behind them (`docs/android.md` § *Where keeper keeps its data*):
//! every secret is in one encrypted file in the app's private directory, whose
//! key only this device's Android Keystore opens; `keeper.db` and `archive.db`
//! are ordinary files there, under Android's own storage encryption.

use crate::disclosure::{android_push_line, Device};
use crate::vm::AndroidVm;

/// The sentences of the Android device `device`; `None` for an iPhone.
pub fn facts(device: Device) -> Option<AndroidVm> {
    let noun = device.android_noun()?;
    Some(AndroidVm {
        encryption_explanation: format!(
            "Your Matrix session and crypto state can be encrypted at rest with a passphrase. \
             Turning this on generates a passphrase kept only on this {noun}, locked by its \
             Android Keystore; it applies to every Account you add."
        ),
        storage_honesty: format!(
            "keeper.db and archive.db are not passphrase-encrypted in this version and rely on \
             this {noun}'s own encryption and your screen lock."
        ),
        stores_unencrypted: format!(
            "Matrix stores are not encrypted — this {noun}'s own encryption only."
        ),
        store_passphrase_note: format!(
            "The passphrase this device's Matrix stores are encrypted with: it is on this {noun}, \
             locked by its Android Keystore."
        ),
        recovery_key_save: format!("Save on this {noun}"),
        recovery_key_saved: format!("Saved on this {noun}"),
        recovery_key_not_saved: format!(
            "Couldn't save on this {noun}. Copy the key and store it somewhere safe."
        ),
        archive_backup: format!(
            "This {noun}'s Local Archive is excluded from Android's backup, so it is not copied \
             off the {noun}. keeper on a computer remains the durable, exportable copy this phase."
        ),
        background_sync_title: format!("Syncing on this {noun}"),
        background_sync: android_push_line(noun),
        camera_denied: format!(
            "keeper can't use the camera. Allow it in this {noun}'s Settings › Apps › keeper › \
             Permissions › Camera, or paste the link instead."
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No Apple word reaches an Android screen, each sentence names the device
    /// it is read on, and the voice rules hold.
    #[test]
    fn android_speaks_of_itself() {
        for (device, noun, other) in [
            (Device::AndroidTablet, "tablet", "phone"),
            (Device::AndroidPhone, "phone", "tablet"),
        ] {
            let facts = facts(device).expect("an Android device");
            let sentences = serde_json::to_value(&facts).expect("json");
            for (name, sentence) in sentences.as_object().expect("an object") {
                let sentence = sentence.as_str().expect("a sentence");
                for wrong in [
                    "Mac",
                    "Keychain",
                    "keychain",
                    "FileVault",
                    "iPhone",
                    "iOS",
                    "Apple",
                    "iCloud",
                    "!",
                ] {
                    assert!(!sentence.contains(wrong), "{name} says {wrong}: {sentence}");
                }
                assert!(sentence.contains(noun), "{name}: {sentence}");
                assert!(!sentence.contains(other), "{name}: {sentence}");
            }
        }
    }

    /// The mock shell's tablet and the front's tests read these sentences from
    /// one file; it is this module's, word for word.
    #[test]
    fn the_mock_tablet_says_what_rust_says() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../dev/android-facts-fixture.json");
        let fixture = std::fs::read_to_string(&path).expect("the fixture");
        let said: AndroidVm = serde_json::from_str(&fixture).expect("an AndroidVm");
        assert_eq!(Some(said), facts(Device::AndroidTablet));
    }

    /// The iPhone keeps its own words.
    #[test]
    fn an_iphone_has_none_of_them() {
        assert_eq!(facts(Device::Iphone), None);
    }
}
