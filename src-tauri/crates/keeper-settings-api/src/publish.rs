//! Which file of a person's own drive is a domain's home document, and
//! whether its text may be published as one.
//!
//! `settings/<domain>-<card|channels|features>.toml`, to the letter, is
//! `<domain>`'s [`CARD_KEY`], [`CHANNELS_KEY`] or [`FEATURES_KEY`]. The text
//! is held to the parsers that read the document afterwards ([`crate::home`]).

use crate::home::{
    parse_card, parse_channels, parse_features, HomeFault, LayerKind, CARD_KEY, CHANNELS_KEY,
    FEATURES_KEY,
};

/// The domain and the key of the document the file at `path` is, a
/// drive-relative path; `None` for any other file.
#[must_use]
pub fn document_at(path: &str) -> Option<(&str, &'static str)> {
    let name = path.strip_prefix("settings/")?.strip_suffix(".toml")?;
    let (domain, document) = name.rsplit_once('-')?;
    if domain.is_empty() || domain.contains('/') {
        return None;
    }
    let key = match document {
        "card" => CARD_KEY,
        "channels" => CHANNELS_KEY,
        "features" => FEATURES_KEY,
        _ => return None,
    };
    Some((domain, key))
}

/// `path` once its file is called `name`: only ever compared
/// ([`document_at`]), never opened.
#[must_use]
pub fn renamed(path: &str, name: &str) -> String {
    match path.rsplit_once('/') {
        Some((folder, _)) => format!("{folder}/{name}"),
        None => name.to_owned(),
    }
}

/// Whether `text` reads as the document of `key` in a domain of `kind`.
///
/// # Errors
///
/// The reader's own fault.
pub fn check_document(key: &str, text: &str, kind: LayerKind) -> Result<(), HomeFault> {
    match key {
        CHANNELS_KEY => parse_channels(text, kind).map(drop),
        FEATURES_KEY => parse_features(text, kind).map(drop),
        _ => parse_card(text).map(drop),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_is_named_to_the_letter() {
        assert_eq!(
            document_at("settings/crew-card.toml"),
            Some(("crew", CARD_KEY))
        );
        assert_eq!(
            document_at("settings/crew-channels.toml"),
            Some(("crew", CHANNELS_KEY))
        );
        assert_eq!(
            document_at("settings/crew-features.toml"),
            Some(("crew", FEATURES_KEY))
        );
        for other in [
            "crew-card.toml",
            "notes/crew-card.toml",
            "notes/settings/crew-card.toml",
            "/settings/crew-card.toml",
            "settings/old/crew-card.toml",
            "Settings/crew-card.toml",
            "settings/crew-Card.toml",
            "settings/crew-card.toml.bak",
            "settings/crew-card (1).toml",
            "settings/crew_card.toml",
            "settings/-card.toml",
            "settings/card.toml",
            "settings/keeper.toml",
            "settings/delegate.toml",
            "settings/crew-access.toml",
        ] {
            assert_eq!(document_at(other), None, "{other}");
        }
    }

    #[test]
    fn a_renamed_file_stays_in_its_folder() {
        assert_eq!(renamed("settings/a.toml", "b.toml"), "settings/b.toml");
        assert_eq!(renamed("a.toml", "b.toml"), "b.toml");
    }

    #[test]
    fn a_document_is_read_by_its_own_reader() {
        let line = check_document(CARD_KEY, "version = 1\norder = \n", LayerKind::Group);
        assert_eq!(line, Err(HomeFault::Toml(Some(2))));
        let stage = "version = 1\n[features]\nnotes = \"soon\"\n";
        assert!(check_document(FEATURES_KEY, stage, LayerKind::Group).is_err());
        assert_eq!(check_document(CARD_KEY, stage, LayerKind::Group), Ok(()));
        let device = "version = 1\n[device.one]\nuse = \"nightly\"\n";
        assert_eq!(
            check_document(CHANNELS_KEY, device, LayerKind::Person),
            Ok(())
        );
        assert_eq!(
            check_document(CHANNELS_KEY, device, LayerKind::Group),
            Err(HomeFault::DeviceTable)
        );
    }
}
