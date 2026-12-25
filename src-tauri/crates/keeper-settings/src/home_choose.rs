//! Applying a person's channel or feature choice from Home (story home-2.1).
//!
//! Reads the newest personal document (preferring any waiting text of this
//! device over the replica row), edits only the one requested value, validates
//! against organisation locks/allowed channels and delegation, synchronises an
//! existing `settings/<own domain>-channels.toml` / `-features.toml` file
//! FIRST (P1-REQ-08), and then publishes the row under the person's sign-in.

use keeper_ports::Replica;
use keeper_settings_api::home::{
    parse_channels, parse_features, resolve, DeviceFacts, Feature, Layer, LayerKind, CHANNELS_KEY,
    FEATURES_KEY,
};
use keeper_settings_api::home_edit::{edit_channels, edit_features};

use crate::home::{doc_status, HomeChoice, HomeChoiceOutcomeVm};
use crate::left_out::{is_here, text_in};
use crate::publish::{held, refusal, save, Row, Target};
use crate::SettingsError;

/// Synchronises a `settings/<domain>-channels.toml` or `-features.toml` file
/// on the person's drive alongside a Home choice write (P1-REQ-08).
pub trait SettingsFileSync {
    /// If the file exists on the person's drive:
    /// - verifies its current text matches `published_text` (returning
    ///   `Ok(Some(refusal))` pointing at the file if it differs or cannot be
    ///   read, changing nothing);
    /// - otherwise writes `next_text` to the file FIRST (before the row is
    ///   written), returning `Ok(None)` on success or `Ok(Some(refusal))` if
    ///   the file write failed or conflicted.
    ///
    /// If no such file exists, returns `Ok(None)`.
    fn write_if_present(
        &self,
        domain: &str,
        key: &'static str,
        published_text: Option<&str>,
        next_text: &str,
    ) -> Result<Option<HomeChoiceOutcomeVm>, SettingsError>;
}

/// A no-op [`SettingsFileSync`] when no files store is present.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSettingsFile;

impl SettingsFileSync for NoSettingsFile {
    fn write_if_present(
        &self,
        _domain: &str,
        _key: &'static str,
        _published_text: Option<&str>,
        _next_text: &str,
    ) -> Result<Option<HomeChoiceOutcomeVm>, SettingsError> {
        Ok(None)
    }
}

fn refused(sentence: impl Into<String>) -> HomeChoiceOutcomeVm {
    HomeChoiceOutcomeVm {
        accepted: false,
        sentence: Some(sentence.into()),
        file: None,
    }
}

/// Applies `choice` to the person's own home document in `target`.
///
/// # Errors
///
/// Local storage or replica read/write failure.
pub fn choose(
    target: &Target<'_>,
    organisation: Option<&dyn Replica>,
    device: &DeviceFacts,
    choice: &HomeChoice,
    now_ms: i64,
    file_sync: &dyn SettingsFileSync,
) -> Result<HomeChoiceOutcomeVm, SettingsError> {
    let Some(org_replica) = organisation else {
        return Ok(refused("No organisation is configured on this device."));
    };
    if target.removed {
        return Ok(refused(
            "This device was removed from the server and no longer syncs.",
        ));
    }
    if !is_here(target.source.replica.as_ref()) {
        return Ok(refused(
            "Your drive's settings are not on this device yet. They come with its next sync.",
        ));
    }

    let key = match choice {
        HomeChoice::Channel { .. } => CHANNELS_KEY,
        HomeChoice::Feature { .. } => FEATURES_KEY,
    };
    if !target.delegated.iter().any(|k| k == key) {
        let what = if key == CHANNELS_KEY {
            "channel"
        } else {
            "features"
        };
        return Ok(refused(format!(
            "You may not change your {what}. The operator of your keeper server can allow it."
        )));
    }

    let org_layer = Layer {
        domain: String::new(),
        kind: LayerKind::Organisation,
        channels: text_in(org_replica, CHANNELS_KEY)
            .and_then(|text| parse_channels(&text, LayerKind::Organisation).ok()),
        features: text_in(org_replica, FEATURES_KEY)
            .and_then(|text| parse_features(&text, LayerKind::Organisation).ok()),
    };
    let org_resolved = resolve(&[org_layer], device);

    match choice {
        HomeChoice::Channel {
            channel: Some(ch), ..
        } => {
            if !org_resolved.channels_allowed.contains(ch) {
                return Ok(refused("That channel is not allowed by your organisation."));
            }
        }
        HomeChoice::Channel { channel: None, .. } => {}
        HomeChoice::Feature { feature, .. } => {
            let Some(parsed) = Feature::from_id(feature) else {
                return Ok(refused("That feature is not known to this keeper."));
            };
            if parsed == Feature::Settings {
                return Ok(refused(
                    "Settings is always shown so you cannot lock yourself out.",
                ));
            }
            if org_resolved
                .features
                .iter()
                .any(|f| f.feature == parsed && f.locked)
            {
                return Ok(refused("That feature is locked by your organisation."));
            }
        }
    }

    // Read the newest document at the moment of writing: a waiting text of this
    // device is newer than the replica row.
    let current = match held(target.waiting, key)? {
        Some(waiting) => Some(waiting.text),
        None => {
            let row = Row::read(target.source, key)?;
            if row.is_there && row.text.is_none() {
                return Ok(refused(
                    "This document could not be read on this device, so nothing was changed.",
                ));
            }
            row.text
        }
    };

    let edited = match choice {
        HomeChoice::Channel { scope, channel } => {
            edit_channels(current.as_deref(), device, *scope, *channel)
        }
        HomeChoice::Feature {
            feature,
            scope,
            stage,
        } => {
            let Some(parsed) = Feature::from_id(feature) else {
                return Ok(refused("That feature is not known to this keeper."));
            };
            edit_features(current.as_deref(), device, *scope, parsed, *stage)
        }
    };
    let next_text = match edited {
        Ok(Some(text)) => text,
        Ok(None) => {
            return Ok(HomeChoiceOutcomeVm {
                accepted: true,
                sentence: doc_status(target, key).map(|s| s.sentence),
                file: None,
            });
        }
        Err(err) => return Ok(refused(err.to_string())),
    };

    if let Some(why) = refusal(target, key, &next_text) {
        return Ok(refused(why.sentence()));
    }

    // P1-REQ-08: write the settings/ file FIRST so a cut between writing the
    // file and writing the row cannot lose the choice (the file holds the new
    // choice and any retry points at it rather than overwriting it with stale text).
    if let Some(blocked) =
        file_sync.write_if_present(&target.source.database, key, current.as_deref(), &next_text)?
    {
        return Ok(blocked);
    }

    save(target, key, &next_text, now_ms)?;
    Ok(HomeChoiceOutcomeVm {
        accepted: true,
        sentence: doc_status(target, key).map(|s| s.sentence),
        file: None,
    })
}
