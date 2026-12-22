//! keeper's home, read from the domains this device opens: the
//! `config_values` rows of [`keeper_settings_api::home`]'s three keys, turned
//! into the view model the window draws.
//!
//! It answers from the replicas' files alone, never from the network. A
//! domain that cannot be read, or a document that is refused, is a fault of
//! that domain; every other one still applies.

use std::collections::BTreeSet;

use keeper_ports::Replica;
use keeper_settings_api::home::{
    device_only_named, parse_card, parse_channels, parse_features, resolve, Card, Channel,
    DeviceFacts, HomeFault, Layer, LayerKind, Origin, OriginKind, ResolvedFeature, Stage, CARD_KEY,
    CHANNELS_KEY, FEATURES_KEY,
};
use keeper_settings_api::write::DomainKind;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::seed::row_text;
use crate::SettingsError;

/// The key a fault names when a domain's rows could not be read at all.
const ROWS: &str = "config_values";

/// The view that draws this: there only for a device in an organisation, so
/// that keeper without one looks as it did before there was a Home.
const HOME_VIEW: &str = "home";

/// One domain this device opens, and its replica.
#[derive(Clone, Copy)]
pub struct DomainSource<'a> {
    pub domain: &'a str,
    pub display_name: &'a str,
    pub kind: DomainKind,
    pub replica: &'a dyn Replica,
}

/// What keeper shows on this device, and the drives it leads to. Visibility
/// only: it grants and protects nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HomeVm {
    /// The general domain's display name; `null` without one.
    pub organisation: Option<String>,
    #[ts(type = "\"latest\" | \"nightly\"")]
    pub channel: Channel,
    pub channel_from: HomeFrom,
    #[ts(type = "Array<\"latest\" | \"nightly\">")]
    pub channels_allowed: Vec<Channel>,
    pub features: Vec<HomeFeatureVm>,
    /// The primary views the window must not draw.
    pub hidden_views: Vec<String>,
    /// Every domain this device opens: personal, group, then general.
    pub drives: Vec<HomeDriveVm>,
    pub faults: Vec<HomeFaultVm>,
}

impl HomeVm {
    /// Whether the organisation's rows did not read: what it hides is then
    /// unknown, and the rest here is only the built-in default.
    #[must_use]
    pub fn organisation_unread(&self) -> bool {
        self.faults.iter().any(|fault| {
            fault.key == ROWS
                && self
                    .drives
                    .iter()
                    .any(|drive| drive.kind == DomainKind::General && drive.domain == fault.domain)
        })
    }
}

/// The layer a value comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HomeFrom {
    #[ts(type = "\"default\" | \"organisation\" | \"group\" | \"you\" | \"device\"")]
    pub kind: OriginKind,
    /// The domain whose document says so; `null` for the default.
    pub domain: Option<String>,
}

/// One feature of keeper on this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HomeFeatureVm {
    pub id: String,
    pub title: String,
    #[ts(type = "\"latest\" | \"nightly\" | \"off\"")]
    pub stage: Stage,
    /// Whether its stage shows it on this device's channel.
    pub shown: bool,
    /// The organisation set it for everyone.
    pub locked: bool,
    pub from: HomeFrom,
}

/// One drive this device opens, and what its card says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HomeDriveVm {
    pub domain: String,
    pub display_name: String,
    #[ts(type = "\"general\" | \"personal\" | \"group\"")]
    pub kind: DomainKind,
    pub purpose: Option<String>,
    pub links: Vec<HomeLinkVm>,
}

/// A place to start in a drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HomeLinkVm {
    pub title: String,
    /// A plain drive-relative path.
    pub path: String,
}

/// A document, or a whole domain, that could not be used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HomeFaultVm {
    pub domain: String,
    /// The document's key, or `config_values` for the whole domain.
    pub key: String,
    /// One line of plain English.
    pub sentence: String,
}

#[cfg(feature = "module")]
impl HomeVm {
    /// This home as `app.home` answers it, to a caller that may read none of
    /// the domains it was resolved from. No name, drive, card or sentence is
    /// carried over: only flags, a count and keeper's own closed lists.
    #[must_use]
    pub fn answer(&self) -> keeper_app_api::AppHomeVm {
        use keeper_app_api::{AppHomeChannel, AppHomeFeatureVm, AppHomeLayer, AppHomeStage};

        let layer = |from: &HomeFrom| match from.kind {
            OriginKind::Default => AppHomeLayer::Default,
            OriginKind::Organisation => AppHomeLayer::Organisation,
            OriginKind::Group => AppHomeLayer::Group,
            OriginKind::You => AppHomeLayer::You,
            OriginKind::Device => AppHomeLayer::Device,
        };
        keeper_app_api::AppHomeVm {
            organisation: self.organisation.is_some(),
            channel: match self.channel {
                Channel::Latest => AppHomeChannel::Latest,
                Channel::Nightly => AppHomeChannel::Nightly,
            },
            channel_from: layer(&self.channel_from),
            features: self
                .features
                .iter()
                .map(|feature| AppHomeFeatureVm {
                    id: feature.id.clone(),
                    stage: match feature.stage {
                        Stage::Latest => AppHomeStage::Latest,
                        Stage::Nightly => AppHomeStage::Nightly,
                        Stage::Off => AppHomeStage::Off,
                    },
                    shown: feature.shown,
                    locked: feature.locked,
                    from: layer(&feature.from),
                })
                .collect(),
            // Without an organisation no document is used, broken or not.
            unused_documents: if self.organisation.is_some() {
                u32::try_from(self.faults.len()).unwrap_or(u32::MAX)
            } else {
                0
            },
        }
    }
}

impl From<Origin> for HomeFrom {
    fn from(origin: Origin) -> Self {
        Self {
            kind: origin.kind,
            domain: origin.domain,
        }
    }
}

/// Reads keeper's home from `domains` as `device` sees it.
#[must_use]
pub fn read(domains: &[DomainSource<'_>], device: &DeviceFacts) -> HomeVm {
    let mut faults = Vec::new();
    let mut layers = Vec::new();
    let mut drives = Vec::new();
    let personal = domains
        .iter()
        .filter(|source| source.kind == DomainKind::Personal)
        .count();
    for source in domains {
        let kind = match source.kind {
            DomainKind::General => LayerKind::Organisation,
            DomainKind::Group => LayerKind::Group,
            DomainKind::Personal => LayerKind::Person,
        };
        let rows = rows(source, &mut faults);
        // A person may be a member of someone else's personal domain, and the
        // kind does not say whose it is: of several, none is applied.
        if kind == LayerKind::Person && personal > 1 {
            faults.push(fault(
                source,
                ROWS,
                "This device opens more than one personal drive, so no personal settings are applied."
                    .to_owned(),
            ));
        } else {
            layers.push(Layer {
                domain: source.domain.to_owned(),
                kind,
                channels: document(source, &rows, CHANNELS_KEY, &mut faults, |text| {
                    parse_channels(text, kind)
                }),
                features: document(source, &rows, FEATURES_KEY, &mut faults, |text| {
                    parse_features(text, kind)
                }),
            });
        }
        drives.push((
            source,
            document(source, &rows, CARD_KEY, &mut faults, parse_card),
        ));
    }
    drives.sort_by_key(|(source, card)| {
        let rank = match source.kind {
            DomainKind::Personal => 0,
            DomainKind::Group => 1,
            DomainKind::General => 2,
        };
        let order = card.as_ref().map_or(Card::DEFAULT_ORDER, |card| card.order);
        (rank, order, source.display_name, source.domain)
    });

    let resolved = resolve(&layers, device);
    let organisation = domains
        .iter()
        .find(|source| source.kind == DomainKind::General)
        .map(|source| source.display_name.to_owned());
    let mut hidden_views = hidden_views(&resolved.features);
    if organisation.is_none() {
        hidden_views.push(HOME_VIEW.to_owned());
    }
    HomeVm {
        organisation,
        channel: resolved.channel,
        channel_from: resolved.channel_from.into(),
        channels_allowed: resolved.channels_allowed,
        hidden_views,
        features: resolved
            .features
            .into_iter()
            .map(|feature| HomeFeatureVm {
                id: feature.feature.id().to_owned(),
                title: feature.feature.title().to_owned(),
                stage: feature.stage,
                shown: feature.shown,
                locked: feature.locked,
                from: feature.from.into(),
            })
            .collect(),
        drives: drives
            .into_iter()
            .map(|(source, card)| drive(source, card))
            .collect(),
        faults,
    }
}

/// The views no shown feature has, each once.
fn hidden_views(features: &[ResolvedFeature]) -> Vec<String> {
    let views = |shown: bool| {
        features
            .iter()
            .filter(move |feature| feature.shown == shown)
            .flat_map(|feature| feature.feature.views().iter().copied())
    };
    let mut seen: BTreeSet<&str> = views(true).collect();
    views(false)
        .filter(|&view| seen.insert(view))
        .map(str::to_owned)
        .collect()
}

fn drive(source: &DomainSource<'_>, card: Option<Card>) -> HomeDriveVm {
    let (purpose, links) = card.map_or((None, Vec::new()), |card| (card.purpose, card.links));
    HomeDriveVm {
        domain: source.domain.to_owned(),
        display_name: source.display_name.to_owned(),
        kind: source.kind,
        purpose,
        links: links
            .into_iter()
            .map(|link| HomeLinkVm {
                title: link.title,
                path: link.path,
            })
            .collect(),
    }
}

/// The domain's rows of the three keys; none, and one fault, when its replica
/// fails.
fn rows(source: &DomainSource<'_>, faults: &mut Vec<HomeFaultVm>) -> Vec<Map<String, Value>> {
    let keys = [CHANNELS_KEY, FEATURES_KEY, CARD_KEY].map(Value::from);
    source
        .replica
        .query(
            "SELECT key, value, value_blob FROM config_values WHERE key IN (?, ?, ?)",
            &keys,
        )
        .unwrap_or_else(|err| {
            tracing::debug!(domain = source.domain, error = %err, "home: rows not read");
            faults.push(fault(
                source,
                ROWS,
                "This drive's configuration could not be read on this device.".to_owned(),
            ));
            Vec::new()
        })
}

/// The document of `key` among `rows`; `None` when there is none, or, with a
/// fault, when it cannot be used.
fn document<T>(
    source: &DomainSource<'_>,
    rows: &[Map<String, Value>],
    key: &str,
    faults: &mut Vec<HomeFaultVm>,
    parse: impl FnOnce(&str) -> Result<T, HomeFault>,
) -> Option<T> {
    let row = rows
        .iter()
        .find(|row| row.get("key").and_then(Value::as_str) == Some(key))?;
    let parsed = row_text(row, |blob| source.replica.cached_blob(blob))
        .map_err(|err| {
            tracing::debug!(domain = source.domain, key, error = %err, "home: row not read");
            match err {
                SettingsError::Replica(_) => "This document could not be read on this device.",
                _ => "This document has no readable text.",
            }
            .to_owned()
        })
        .and_then(|text| {
            parse(&text)
                .map(|document| (document, device_only_named(&text)))
                .map_err(|refused| refused.to_string())
        });
    match parsed {
        // A device switch the document names is ignored, and named (CO/AD-2);
        // the rest of the document applies.
        Ok((document, named)) => {
            faults.extend(
                named
                    .into_iter()
                    .map(|named| fault(source, key, named.to_string())),
            );
            Some(document)
        }
        Err(sentence) => {
            faults.push(fault(source, key, sentence));
            None
        }
    }
}

fn fault(source: &DomainSource<'_>, key: &str, sentence: String) -> HomeFaultVm {
    HomeFaultVm {
        domain: source.domain.to_owned(),
        key: key.to_owned(),
        sentence,
    }
}
