//! How long a drive keeps old versions (D-76, D-97), as a person sees and changes
//! it: [`read`] says which document speaks and what it says, and [`change`]
//! writes the drive's own `drive/versions.toml` as that person.
//!
//! Which versions may go by it, and which of them did, is the server's to say
//! (`keeper-files`, `files.old_versions`): nothing here removes one, and a
//! setting that covers more only has the server list anew. What waits for the
//! link, and what the server refused, is as for every document this device
//! publishes ([`crate::publish`]).
//!
//! **Whose it is to change.** The drive's owner's, and no device is told who that
//! is (D-88): the server judges a write. Once it refused one of this person's for
//! that, the setting is read-only here, and the next one that is taken opens it
//! again. The general domain's document is its operator's, and nothing is ever
//! written there.

use keeper_files_api::retention::{Layer, Scope, Setting, KEEP_DAYS, OFFERED};
use keeper_ports::{Replica, CONFLICT};
use keeper_settings_api::versions::{parse, render, VERSIONS_KEY};
use keeper_settings_api::write::DomainKind;
use keeper_settings_api::Refusal;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::left_out::{is_here, text_in, General};
use crate::publish::{connected, held, refusal, save, NotPublished, Row, Target, TABLE};
use crate::SettingsError;

/// How long replaced versions stay, and of which files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct OldVersionsKeepVm {
    /// 0 keeps every one.
    pub keep_days: u32,
    #[ts(type = "\"media\" | \"all\"")]
    pub scope: Scope,
}

impl From<&Setting> for OldVersionsKeepVm {
    fn from(setting: &Setting) -> Self {
        Self {
            keep_days: setting.keep_days(),
            scope: setting.scope(),
        }
    }
}

/// One drive's setting, as the documents on this device have it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OldVersionsSettingVm {
    pub domain: String,
    pub display_name: String,
    /// Whose document speaks; `null`: nobody's, and every version is kept.
    #[ts(type = "\"drive\" | \"general\" | null")]
    pub layer: Option<Layer>,
    /// What it says; `null` without one, and for one that does not read here.
    pub keeps: Option<OldVersionsKeepVm>,
    /// Whether `keeps` is what the drive goes by. If not, `layer`'s document does
    /// not read here, or, without a `layer`, not every document is here yet.
    pub known: bool,
    /// The days that may be chosen, and what keeper offers where there is no
    /// setting.
    pub choices: Vec<u32>,
    pub offered: OldVersionsKeepVm,
    /// Why it cannot be changed here, in a sentence that says who may; `null` when
    /// it can.
    pub fixed: Option<String>,
    /// `fixed` is what the server said of this person once: they may try again.
    pub again: bool,
    /// What became of the last change made here.
    pub said: Option<String>,
    /// A change made here is not with the server yet: what the server says is
    /// still by the setting before it.
    pub waits: bool,
}

/// A drive's document as this device holds it.
struct Held {
    layer: Option<Layer>,
    keeps: Option<OldVersionsKeepVm>,
    /// Why nothing begins with it.
    unsure: Option<&'static str>,
}

const NOT_HERE: &str =
    "This drive's settings are not on this device yet. They come with its next sync.";
const NOT_READ: &str =
    "This keeper cannot read the setting of this drive, so it does not write over \
     it. Nothing is removed by a setting that cannot be read.";

impl Held {
    /// What waits to be sent, else the drive's row, else the general domain's.
    fn of(target: &Target<'_>, general: General<'_>) -> Result<Self, SettingsError> {
        let own = match held(target.waiting, VERSIONS_KEY)? {
            Some(waiting) => Some(waiting.text),
            None => {
                let row = Row::read(target.source, VERSIONS_KEY)?;
                // A row whose text does not read is no missing one.
                row.text.or(row.is_there.then(String::new))
            }
        };
        let here = target.kind == DomainKind::General
            || general.is_none_or(|general: &dyn Replica| is_here(general));
        let common = || general.and_then(|general| text_in(general, VERSIONS_KEY));
        let (layer, text) = match own {
            Some(text) => (Some(Layer::Drive), Some(text)),
            None => {
                let text = common();
                (text.is_some().then_some(Layer::General), text)
            }
        };
        let read = text.as_deref().map(parse);
        Ok(Self {
            unsure: match (&read, layer) {
                (Some(Err(_)), Some(Layer::Drive)) => Some(NOT_READ),
                // What a drive goes by is not known while the default may be there.
                (None, _) if !here => Some(NOT_HERE),
                _ => None,
            },
            layer,
            keeps: read
                .and_then(Result::ok)
                .map(|setting| OldVersionsKeepVm::from(&setting)),
        })
    }
}

/// What `target`, which a person calls `display_name`, keeps.
///
/// # Errors
///
/// This device's own copy does not read.
pub fn read(
    target: &Target<'_>,
    display_name: &str,
    general: General<'_>,
) -> Result<OldVersionsSettingVm, SettingsError> {
    let held = Held::of(target, general)?;
    let last = last(target)?;
    let fixed = fixed(target).or(held.unsure);
    let again = fixed.is_none() && last.not_owner;
    let reads = held.layer.is_none() || held.keeps.is_some();
    Ok(OldVersionsSettingVm {
        domain: target.source.database.clone(),
        display_name: display_name.to_owned(),
        layer: held.layer,
        keeps: held.keeps,
        known: held.unsure.is_none() && reads,
        choices: KEEP_DAYS.to_vec(),
        offered: (&OFFERED).into(),
        fixed: fixed
            .or(again.then_some(sentence(&NotPublished::NotOwner)))
            .map(str::to_owned),
        again,
        said: last.said.map(str::to_owned),
        waits: last.waits,
    })
}

/// Writes `keep` as `target`'s own document, where the setting is still `was`,
/// which the person was shown. A sentence where nothing was written.
///
/// # Errors
///
/// It could not be written on this device.
pub fn change(
    target: &Target<'_>,
    general: General<'_>,
    was: Option<OldVersionsKeepVm>,
    keep: OldVersionsKeepVm,
    now_ms: i64,
) -> Result<Option<String>, SettingsError> {
    let no = |why: &str| Ok(Some(why.to_owned()));
    let held = Held::of(target, general)?;
    if let Some(why) = fixed(target).or(held.unsure) {
        return no(why);
    }
    if held.keeps != was {
        return no(sentence(&NotPublished::ChangedElsewhere));
    }
    let Some(setting) = Setting::new(keep.keep_days, keep.scope, Vec::new()) else {
        return no("Not saved. Old versions are kept for 30, 90, 180 or 365 days, or for ever.");
    };
    let text = render(&setting);
    if let Some(why) = refusal(target, VERSIONS_KEY, &text) {
        return no(sentence(&why));
    }
    save(target, VERSIONS_KEY, &text, now_ms)?;
    Ok(None)
}

/// Whether the last change made here is on its way.
#[must_use]
pub fn saving(target: &Target<'_>) -> bool {
    last(target).is_ok_and(|last| last.saving)
}

/// Why nobody at this device changes `target`'s setting.
fn fixed(target: &Target<'_>) -> Option<&'static str> {
    match target.kind {
        _ if target.removed => Some(sentence(&NotPublished::DeviceRemoved)),
        DomainKind::General => Some(sentence(&NotPublished::OperatorOnly)),
        DomainKind::Personal | DomainKind::Group => None,
    }
}

/// What became of the last change made here.
#[derive(Default)]
struct Last {
    said: Option<&'static str>,
    /// The server did not judge it yet.
    waits: bool,
    /// It is about to.
    saving: bool,
    /// The server refused it because this person is no owner of the drive.
    not_owner: bool,
}

fn last(target: &Target<'_>) -> Result<Last, SettingsError> {
    let connected = connected(target.source);
    let waits = held(target.waiting, VERSIONS_KEY)?.is_some();
    let writes = target
        .source
        .replica
        .row_writes(TABLE, VERSIONS_KEY, None)?;
    if waits && !connected {
        return Ok(Last {
            said: Some("Waiting. It is saved when this device is online."),
            waits: true,
            ..Last::default()
        });
    }
    if waits || !writes.pending.is_empty() {
        return Ok(Last {
            said: Some("Saving…"),
            waits: true,
            saving: connected,
            not_owner: false,
        });
    }
    let Some(refused) = writes.refused.first() else {
        return Ok(Last::default());
    };
    let not_owner = refused.rejection.code == Refusal::ConfigWriterRefused.code();
    let why = match refused.rejection.code.as_str() {
        CONFLICT => NotPublished::ChangedElsewhere,
        _ => NotPublished::Refused,
    };
    Ok(Last {
        // That they are no owner is said of the setting itself.
        said: (!not_owner).then(|| sentence(&why)),
        not_owner,
        ..Last::default()
    })
}

/// Why a change was not taken, in the words of this setting.
fn sentence(why: &NotPublished) -> &'static str {
    match why {
        NotPublished::NotOwner => {
            "Only an owner of this drive changes this, and the server says you are none."
        }
        NotPublished::OperatorOnly => {
            "Only the operator of your keeper server changes this. It holds for every drive that \
             has no setting of its own."
        }
        NotPublished::DeviceRemoved => {
            "The server does not recognise this device, so nothing can be changed here."
        }
        NotPublished::ChangedElsewhere => {
            "Not saved. The setting was changed elsewhere first. This is how it stands; make your \
             change again."
        }
        _ => "Not saved. The server did not accept it.",
    }
}
