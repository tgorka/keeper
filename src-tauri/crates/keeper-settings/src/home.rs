//! keeper's home, read from the domains this device opens: the
//! `config_values` rows of [`keeper_settings_api::home`]'s three keys, turned
//! into the view model the window draws.
//!
//! It answers from the replicas' files alone, never from the network. A
//! domain that cannot be read, or a document that is refused, is a fault of
//! that domain; every other one still applies.

use std::collections::BTreeSet;

use keeper_ports::{Replica, CONFLICT};
use keeper_settings_api::home::{
    device_only_named, parse_card, parse_channels, parse_features, resolve, Card, Channel,
    ChannelsDoc, DeviceFacts, Feature, FeaturesDoc, HomeFault, Layer, LayerKind, Origin,
    OriginKind, ResolvedFeature, Stage, CARD_KEY, CHANNELS_KEY, FEATURES_KEY,
};
use keeper_settings_api::home_edit::HomeScope;
use keeper_settings_api::write::DomainKind;
use keeper_settings_api::Refusal;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::left_out::is_here;
use crate::publish::{connected, held, Target, TABLE};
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
    /// Whether and how this person may change their own channel and features
    /// in Home (story home-2.1).
    pub choices: HomeChoicesVm,
}

/// Whether and how this person may change their own channel and features in Home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HomeChoicesVm {
    pub channels: HomeChoiceStateVm,
    pub features: HomeChoiceStateVm,
    /// The channel explicitly chosen in the person's own document for all devices.
    #[ts(type = "\"latest\" | \"nightly\" | null")]
    pub channel_all: Option<Channel>,
    /// The channel explicitly chosen in the person's own document for this device.
    #[ts(type = "\"latest\" | \"nightly\" | null")]
    pub channel_device: Option<Channel>,
    /// Features explicitly set in the person's own document (all devices and/or this device).
    pub feature_own: Vec<HomeFeatureOwnVm>,
}

/// Explicit personal choices for one feature, by scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HomeFeatureOwnVm {
    pub id: String,
    #[ts(type = "\"latest\" | \"nightly\" | \"off\" | null")]
    pub all: Option<Stage>,
    #[ts(type = "\"latest\" | \"nightly\" | \"off\" | null")]
    pub device: Option<Stage>,
}

/// Whether one of the person's own documents (`channels` or `features`) may be
/// changed in Home right now, and how its latest change stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HomeChoiceStateVm {
    pub allowed: bool,
    /// Why it cannot be changed here; `null` when it may.
    pub reason: Option<String>,
    /// Waiting, publishing, or refused status of the latest change made here.
    pub status: Option<HomeChoiceStatusVm>,
}

/// Publication state of the latest choice made in Home.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum HomeChoiceStatusKind {
    Waiting,
    Publishing,
    Refused,
}

/// Status line for a personal home document's latest change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HomeChoiceStatusVm {
    pub state: HomeChoiceStatusKind,
    pub sentence: String,
}

/// A settings file on the person's own drive that holds unpublished changes (P1-REQ-08).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HomeSettingsFileVm {
    pub domain: String,
    /// Drive-relative path, e.g. `settings/alpha-features.toml`.
    pub path: String,
}

/// One change a person asks for in Home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(export)]
pub enum HomeChoice {
    Channel {
        #[ts(type = "\"all\" | \"device\"")]
        scope: HomeScope,
        #[ts(type = "\"latest\" | \"nightly\" | null")]
        channel: Option<Channel>,
    },
    Feature {
        feature: String,
        #[ts(type = "\"all\" | \"device\"")]
        scope: HomeScope,
        #[ts(type = "\"latest\" | \"nightly\" | \"off\" | null")]
        stage: Option<Stage>,
    },
}

/// What became of a person's choice in Home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HomeChoiceOutcomeVm {
    pub accepted: bool,
    pub sentence: Option<String>,
    pub file: Option<HomeSettingsFileVm>,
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

    /// This home, with `domain` as one of its drives that nothing could be read
    /// of, and why.
    #[must_use]
    pub fn with_closed(
        mut self,
        domain: &str,
        display_name: &str,
        kind: DomainKind,
        why: &str,
    ) -> HomeVm {
        self.drives.push(HomeDriveVm {
            domain: domain.to_owned(),
            display_name: display_name.to_owned(),
            kind,
            purpose: None,
            links: Vec::new(),
        });
        // The organisation is there all the same, and so is the view that says
        // what became of its drive.
        if kind == DomainKind::General {
            self.organisation = Some(display_name.to_owned());
            self.hidden_views.retain(|view| view != HOME_VIEW);
        }
        self.faults.push(HomeFaultVm {
            domain: domain.to_owned(),
            key: ROWS.to_owned(),
            sentence: why.to_owned(),
        });
        self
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
    read_with_personal(domains, device, None)
}

/// Reads keeper's home from `domains` as `device` sees it, overlaying any
/// waiting personal documents and computing whether this person may change
/// their own channel and features in Home.
#[must_use]
pub fn read_with_personal(
    domains: &[DomainSource<'_>],
    device: &DeviceFacts,
    personal_target: Option<&Target<'_>>,
) -> HomeVm {
    let mut faults = Vec::new();
    let mut layers = Vec::new();
    let mut drives = Vec::new();
    let personal_count = domains
        .iter()
        .filter(|source| source.kind == DomainKind::Personal)
        .count();
    let mut personal_channels: Option<ChannelsDoc> = None;
    let mut personal_features: Option<FeaturesDoc> = None;
    let mut personal_channels_fault: Option<String> = None;
    let mut personal_features_fault: Option<String> = None;

    for source in domains {
        let kind = match source.kind {
            DomainKind::General => LayerKind::Organisation,
            DomainKind::Group => LayerKind::Group,
            DomainKind::Personal => LayerKind::Person,
        };
        let rows = rows(source, &mut faults);
        // A person may be a member of someone else's personal domain, and the
        // kind does not say whose it is: of several, none is applied.
        if kind == LayerKind::Person && personal_count > 1 {
            faults.push(fault(
                source,
                ROWS,
                "This device opens more than one personal drive, so no personal settings are applied."
                    .to_owned(),
            ));
        } else {
            let waiting = (kind == LayerKind::Person)
                .then_some(personal_target)
                .flatten()
                .filter(|target| target.source.database == source.domain)
                .map(|target| target.waiting);
            let ch =
                document_with_waiting(source, &rows, CHANNELS_KEY, waiting, &mut faults, |text| {
                    parse_channels(text, kind)
                });
            let feat =
                document_with_waiting(source, &rows, FEATURES_KEY, waiting, &mut faults, |text| {
                    parse_features(text, kind)
                });
            if kind == LayerKind::Person {
                personal_channels_fault = ch.1;
                personal_features_fault = feat.1;
                personal_channels = ch.0.clone();
                personal_features = feat.0.clone();
            }
            layers.push(Layer {
                domain: source.domain.to_owned(),
                kind,
                channels: ch.0,
                features: feat.0,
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
    let choices = choices_vm(
        organisation.is_some(),
        personal_count,
        personal_target,
        device,
        personal_channels.as_ref(),
        personal_features.as_ref(),
        personal_channels_fault.as_deref(),
        personal_features_fault.as_deref(),
    );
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
        choices,
    }
}

#[allow(clippy::too_many_arguments)]
fn choices_vm(
    has_organisation: bool,
    personal_count: usize,
    personal_target: Option<&Target<'_>>,
    device: &DeviceFacts,
    personal_channels: Option<&ChannelsDoc>,
    personal_features: Option<&FeaturesDoc>,
    channels_fault: Option<&str>,
    features_fault: Option<&str>,
) -> HomeChoicesVm {
    let channel_all = personal_channels.and_then(ChannelsDoc::own_all);
    let channel_device = personal_channels.and_then(|doc| doc.own_device(device));
    let feature_own = personal_features.map_or_else(Vec::new, |doc| {
        Feature::ALL
            .into_iter()
            .filter_map(|feature| {
                let all = doc.own_all(feature);
                let dev = doc.own_device(device, feature);
                (all.is_some() || dev.is_some()).then(|| HomeFeatureOwnVm {
                    id: feature.id().to_owned(),
                    all,
                    device: dev,
                })
            })
            .collect()
    });

    let blocked = |reason: Option<&str>| {
        let state = HomeChoiceStateVm {
            allowed: false,
            reason: reason.map(str::to_owned),
            status: None,
        };
        HomeChoicesVm {
            channels: state.clone(),
            features: state,
            channel_all,
            channel_device,
            feature_own: feature_own.clone(),
        }
    };

    if !has_organisation {
        return HomeChoicesVm {
            channels: HomeChoiceStateVm {
                allowed: false,
                reason: None,
                status: None,
            },
            features: HomeChoiceStateVm {
                allowed: false,
                reason: None,
                status: None,
            },
            channel_all: None,
            channel_device: None,
            feature_own: Vec::new(),
        };
    }
    if personal_count > 1 {
        return blocked(Some(
            "This device opens more than one personal drive, so keeper cannot tell which is yours.",
        ));
    }
    let Some(target) = personal_target else {
        let reason = if personal_count == 0 {
            Some("You do not have a personal drive on this device yet, so you cannot change these settings here.")
        } else {
            None
        };
        return blocked(reason);
    };
    if target.removed {
        return blocked(Some(
            "The server does not recognise this device, so nothing syncs.",
        ));
    }
    if !is_here(target.source.replica.as_ref()) {
        return blocked(Some(
            "Your drive's settings are not on this device yet. They come with its next sync.",
        ));
    }

    HomeChoicesVm {
        channels: choice_state_for_key(target, CHANNELS_KEY, channels_fault),
        features: choice_state_for_key(target, FEATURES_KEY, features_fault),
        channel_all,
        channel_device,
        feature_own,
    }
}

fn choice_state_for_key(
    target: &Target<'_>,
    key: &'static str,
    parse_fault: Option<&str>,
) -> HomeChoiceStateVm {
    let status = doc_status(target, key);
    let delegated = target.delegated.iter().any(|k| k == key);
    if !delegated {
        let what = if key == CHANNELS_KEY {
            "channel"
        } else {
            "features"
        };
        return HomeChoiceStateVm {
            allowed: false,
            reason: Some(format!(
                "You may not change your {what}. The operator of your keeper server can allow it."
            )),
            status,
        };
    }
    if let Some(fault) = parse_fault {
        return HomeChoiceStateVm {
            allowed: false,
            reason: Some(format!("{fault} Nothing can be changed until it is fixed.")),
            status,
        };
    }
    HomeChoiceStateVm {
        allowed: true,
        reason: None,
        status,
    }
}

pub(crate) fn doc_status(target: &Target<'_>, key: &'static str) -> Option<HomeChoiceStatusVm> {
    match held(target.waiting, key) {
        Ok(Some(_)) => {
            return Some(if connected(target.source) {
                HomeChoiceStatusVm {
                    state: HomeChoiceStatusKind::Publishing,
                    sentence: "Publishing…".to_owned(),
                }
            } else {
                HomeChoiceStatusVm {
                    state: HomeChoiceStatusKind::Waiting,
                    sentence: "Waiting. It is published when this device is online.".to_owned(),
                }
            });
        }
        Ok(None) => {}
        Err(err) => {
            tracing::warn!(
                domain = %target.source.database,
                key,
                error = %err,
                "home: waiting document could not be read"
            );
            return Some(HomeChoiceStatusVm {
                state: HomeChoiceStatusKind::Refused,
                sentence: "Not published. This waiting document could not be read on this device."
                    .to_owned(),
            });
        }
    }
    let writes = target.source.replica.row_writes(TABLE, key, None).ok()?;
    if !writes.pending.is_empty() {
        return Some(if connected(target.source) {
            HomeChoiceStatusVm {
                state: HomeChoiceStatusKind::Publishing,
                sentence: "Publishing…".to_owned(),
            }
        } else {
            HomeChoiceStatusVm {
                state: HomeChoiceStatusKind::Waiting,
                sentence: "Waiting. It is published when this device is online.".to_owned(),
            }
        });
    }
    let refused = writes.refused.first()?;
    let what = if key == CHANNELS_KEY {
        "channel"
    } else {
        "features"
    };
    let sentence = match refused.rejection.code.as_str() {
        CONFLICT => {
            "Not published. These settings were changed elsewhere first. Make your change again."
                .to_owned()
        }
        code if code == Refusal::ConfigNotDelegated.code()
            || code == Refusal::ConfigWriterRefused.code() =>
        {
            format!(
                "Not published. You may not change your {what}. The operator of your keeper server can allow it."
            )
        }
        _ => "Not published. The server did not accept this change.".to_owned(),
    };
    Some(HomeChoiceStatusVm {
        state: HomeChoiceStatusKind::Refused,
        sentence,
    })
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
    document_with_waiting(source, rows, key, None, faults, parse).0
}

/// Like [`document`], preferring a waiting local file over the replica row when
/// present (so offline changes made on this device are shown right away), and
/// also returning the parse fault sentence if the document failed to parse.
fn document_with_waiting<T>(
    source: &DomainSource<'_>,
    rows: &[Map<String, Value>],
    key: &str,
    waiting_dir: Option<&std::path::Path>,
    faults: &mut Vec<HomeFaultVm>,
    parse: impl FnOnce(&str) -> Result<T, HomeFault>,
) -> (Option<T>, Option<String>) {
    let waiting_result = match waiting_dir {
        Some(dir) => match held(dir, key) {
            Ok(Some(waiting)) => Some(Ok(waiting.text)),
            Ok(None) => None,
            Err(err) => {
                tracing::warn!(
                    domain = source.domain,
                    key,
                    error = %err,
                    "home: waiting document could not be read"
                );
                Some(Err(
                    "This waiting document could not be read on this device.".to_owned(),
                ))
            }
        },
        None => None,
    };
    let raw: Result<String, String> = match waiting_result {
        Some(result) => result,
        None => {
            let Some(row) = rows
                .iter()
                .find(|row| row.get("key").and_then(Value::as_str) == Some(key))
            else {
                return (None, None);
            };
            row_text(row, |blob| source.replica.cached_blob(blob)).map_err(|err| {
                tracing::debug!(domain = source.domain, key, error = %err, "home: row not read");
                match err {
                    SettingsError::Replica(_) => "This document could not be read on this device.",
                    _ => "This document has no readable text.",
                }
                .to_owned()
            })
        }
    };
    let parsed = raw.and_then(|text| {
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
            (Some(document), None)
        }
        Err(sentence) => {
            faults.push(fault(source, key, sentence.clone()));
            (None, Some(sentence))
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
