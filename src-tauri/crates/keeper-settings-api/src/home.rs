//! keeper's home: which channel and features the organisation, a person's
//! groups, the person and the device ask for, and what each drive is.
//!
//! Three TOML documents, the same keys in every domain's `config_values`,
//! each `version = 1`:
//!
//! * [`CHANNELS_KEY`] — which keeper runs: latest or nightly;
//! * [`FEATURES_KEY`] — what keeper shows;
//! * [`CARD_KEY`] — what this drive is, and where to start in it.
//!
//! A document that does not parse or breaks a bound is refused whole
//! ([`HomeFault`]). Unknown keys and feature ids are ignored, so a document
//! may be published before the release that reads it. [`resolve`] layers the
//! rest, weakest first: the built-in default, the organisation, the groups,
//! the person, the device.
//!
//! Visibility only: nothing here grants or protects anything.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use toml::{Table, Value};
use toml_parser::lexer::TokenKind;
use toml_parser::Source;

/// The key of the document naming the channel.
pub const CHANNELS_KEY: &str = "keeper/channels.toml";

/// The key of the document naming the features' stages.
pub const FEATURES_KEY: &str = "keeper/features.toml";

/// The key of a drive's card.
pub const CARD_KEY: &str = "drive/card.toml";

/// Every home document's key. Outside the general domain a person writes one
/// only when the operator delegated it to them
/// ([`crate::config::check_config_write`]).
pub const KEYS: [&str; 3] = [CHANNELS_KEY, FEATURES_KEY, CARD_KEY];

/// The device switches no home document may set (CO/AD-2): a document that
/// names one, as a dotted key or as a table, is used without it, and the key
/// is named ([`device_only_named`]).
pub const DEVICE_ONLY: [&str; 1] = ["companion.enabled"];

/// The one document version this keeper reads.
const VERSION: i64 = 1;

/// How deep one statement may nest: its key's dots and the brackets open
/// around it.
///
/// `toml` bounds the two apart, at 80 each, and they multiply: 1 KB of text
/// overflows a 512 KiB stack. The deepest document this bound admits takes a
/// seventh of that stack in a release build; the ones keeper reads nest two or
/// three deep.
const DEPTH_MAX: usize = 16;

/// The device classes a document may name.
const CLASSES: [&str; 3] = ["desktop", "tablet", "mobile"];

/// Maximum characters of a card's purpose.
const PURPOSE_MAX_CHARS: usize = 280;

/// Maximum characters of a card link's title.
const TITLE_MAX_CHARS: usize = 80;

/// Maximum links on a card.
const LINKS_MAX: usize = 12;

/// Which keeper a device runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// The released keeper.
    Latest,
    /// The nightly build.
    Nightly,
}

impl Channel {
    /// Every channel, in the order a view lists them.
    pub const ALL: [Self; 2] = [Self::Latest, Self::Nightly];

    /// The word documents name it by.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Latest => "latest",
            Self::Nightly => "nightly",
        }
    }

    fn parse(value: &Value) -> Result<Self, HomeFault> {
        match value.as_str() {
            Some("latest") => Ok(Self::Latest),
            Some("nightly") => Ok(Self::Nightly),
            _ => Err(HomeFault::UnknownChannel),
        }
    }
}

/// Where a feature is shown, the most visible first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    /// On both channels.
    Latest,
    /// On the nightly channel only.
    Nightly,
    /// Nowhere.
    Off,
}

impl Stage {
    /// The word documents name it by.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Latest => "latest",
            Self::Nightly => "nightly",
            Self::Off => "off",
        }
    }

    /// Whether a feature at this stage is shown on `channel`.
    #[must_use]
    pub const fn shown_on(self, channel: Channel) -> bool {
        match self {
            Self::Latest => true,
            Self::Nightly => matches!(channel, Channel::Nightly),
            Self::Off => false,
        }
    }
}

/// A part of keeper a document may show or hide: a closed list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Feature {
    Chats,
    Agents,
    Bridges,
    Recordings,
    Sync,
    Files,
    Notes,
    Graph,
    River,
    /// Always shown: a document that names it changes nothing.
    Settings,
    Admin,
    Messages,
}

impl Feature {
    /// Every feature, in the order a view lists them.
    pub const ALL: [Self; 12] = [
        Self::Chats,
        Self::Agents,
        Self::Bridges,
        Self::Recordings,
        Self::Sync,
        Self::Files,
        Self::Notes,
        Self::Graph,
        Self::River,
        Self::Settings,
        Self::Admin,
        Self::Messages,
    ];

    /// The id documents name it by.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Chats => "chats",
            Self::Agents => "agents",
            Self::Bridges => "bridges",
            Self::Recordings => "recordings",
            Self::Sync => "sync",
            Self::Files => "files",
            Self::Notes => "notes",
            Self::Graph => "graph",
            Self::River => "river",
            Self::Settings => "settings",
            Self::Admin => "admin",
            Self::Messages => "messages",
        }
    }

    /// The name a person reads.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Chats => "Chats",
            Self::Agents => "Agents",
            Self::Bridges => "Bridges",
            Self::Recordings => "Recordings",
            Self::Sync => "Sync",
            Self::Files => "Files",
            Self::Notes => "Notes",
            Self::Graph => "Graph",
            Self::River => "River",
            Self::Settings => "Settings",
            Self::Admin => "Admin",
            Self::Messages => "Messages",
        }
    }

    /// The primary views it has. A view of several features is drawn while
    /// any of them is shown: `approval` holds the agents' approvals and the
    /// chats' unsent drafts.
    #[must_use]
    pub const fn views(self) -> &'static [&'static str] {
        match self {
            Self::Chats => &["inbox", "archive", "approval"],
            Self::Agents => &["agents", "approval"],
            Self::Bridges => &["bridges"],
            Self::Recordings => &["recording", "recordings"],
            Self::Sync => &["sync"],
            Self::Files => &["files"],
            Self::Notes => &["notes", "keeperbook"],
            Self::Graph => &["graph"],
            Self::River => &["journey"],
            Self::Settings => &["settings"],
            Self::Admin | Self::Messages => &[],
        }
    }

    /// Its stage when no document names it. `admin` and `messages` have no
    /// view yet.
    const fn default_stage(self) -> Stage {
        match self {
            Self::Admin | Self::Messages => Stage::Off,
            _ => Stage::Latest,
        }
    }

    /// The feature named by `id`, including [`Feature::Settings`].
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|feature| feature.id() == id)
    }

    /// The feature a document may change under `id`: none for an id this
    /// keeper does not know, nor for [`Feature::Settings`].
    fn configurable(id: &str) -> Option<Self> {
        Self::from_id(id).filter(|feature| *feature != Self::Settings)
    }
}

/// Whose documents a layer holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerKind {
    /// The general domain.
    Organisation,
    /// A group domain.
    Group,
    /// The person's own domain.
    Person,
}

/// What a document may name this device by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceFacts {
    /// The device id.
    pub id: String,
    /// The name its person gave it.
    pub name: String,
    /// `desktop`, `tablet` or `mobile`.
    pub class: String,
}

/// One domain's documents. A missing or refused document is `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    pub domain: String,
    pub kind: LayerKind,
    pub channels: Option<ChannelsDoc>,
    pub features: Option<FeaturesDoc>,
}

/// Why a document is refused whole. Its text never quotes the document's own
/// words, which could name something another reader must not learn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeFault {
    /// Not TOML, and the line the parser names. Its message is left out: it
    /// quotes the document.
    Toml(Option<usize>),
    /// A statement nests past its bound.
    TooDeep,
    /// `version` is missing or is not 1.
    Version,
    /// A device table outside the personal document.
    DeviceTable,
    /// The value of this key has the wrong type.
    Type {
        key: &'static str,
        expected: &'static str,
    },
    /// A channel other than latest and nightly.
    UnknownChannel,
    /// The organisation allows no channel.
    NoChannelAllowed,
    /// A known feature with a stage other than latest, nightly and off.
    UnknownStage(Feature),
    /// A purpose over its bound.
    PurposeTooLong,
    /// More links than the bound.
    TooManyLinks,
    /// A link's title over its bound.
    TitleTooLong,
    /// A link's path that is not plain and drive-relative.
    LinkPath,
    /// A device switch no document may set ([`DEVICE_ONLY`]): the key is
    /// ignored and the rest of the document applies.
    DeviceOnly(&'static str),
}

impl fmt::Display for HomeFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Toml(Some(line)) => {
                write!(f, "This is not valid TOML: line {line} cannot be read.")
            }
            Self::Toml(None) => f.write_str("This is not valid TOML."),
            Self::TooDeep => f.write_str("This document is nested too deep."),
            Self::Version => write!(f, "This document must say version = {VERSION}."),
            Self::DeviceTable => {
                f.write_str("Only a person's own document may have a device table.")
            }
            Self::Type { key, expected } => write!(f, "\"{key}\" must be {expected}."),
            Self::UnknownChannel => f.write_str("A channel must be \"latest\" or \"nightly\"."),
            Self::NoChannelAllowed => f.write_str("\"allowed\" must name at least one channel."),
            Self::UnknownStage(feature) => write!(
                f,
                "The stage of \"{}\" must be \"latest\", \"nightly\" or \"off\".",
                feature.id()
            ),
            Self::PurposeTooLong => write!(
                f,
                "The purpose is longer than {PURPOSE_MAX_CHARS} characters."
            ),
            Self::TooManyLinks => write!(f, "There are more than {LINKS_MAX} links."),
            Self::TitleTooLong => write!(
                f,
                "A link's title is longer than {TITLE_MAX_CHARS} characters."
            ),
            Self::LinkPath => f.write_str("A link's path must be a plain path inside the drive."),
            Self::DeviceOnly(key) => write!(
                f,
                "\"{key}\" is switched on each device by its person; no document can set it, so it is ignored."
            ),
        }
    }
}

impl std::error::Error for HomeFault {}

/// What one document asks for: for every device, for a class of devices and
/// for one device.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Choices<T> {
    base: T,
    class: BTreeMap<&'static str, T>,
    device: BTreeMap<String, T>,
}

/// The entry of `devices` naming `device`: by its id, else by its name, else by
/// its name in another case.
///
/// The one matching rule shared by home documents (`keeper/channels.toml`,
/// `keeper/features.toml`) and a person's `settings/keeper.toml`.
#[must_use]
pub fn for_device<'a, T>(devices: &'a BTreeMap<String, T>, device: &DeviceFacts) -> Option<&'a T> {
    let by_id = (!device.id.is_empty())
        .then(|| devices.get(&device.id))
        .flatten();
    if by_id.is_some() {
        return by_id;
    }
    if device.name.is_empty() {
        return None;
    }
    let name = device.name.to_lowercase();
    devices.get(&device.name).or_else(|| {
        devices
            .iter()
            .find_map(|(key, entry)| (key.to_lowercase() == name).then_some(entry))
    })
}

impl<T> Choices<T> {
    fn parse(
        doc: &Table,
        base: T,
        read: impl Fn(&Table) -> Result<T, HomeFault>,
    ) -> Result<Self, HomeFault> {
        let mut class = BTreeMap::new();
        if let Some(classes) = table(doc, "class")? {
            for name in CLASSES {
                if let Some(entry) = table(classes, name)? {
                    class.insert(name, read(entry)?);
                }
            }
        }
        let mut device = BTreeMap::new();
        if let Some(devices) = table(doc, "device")? {
            for (name, entry) in devices {
                let entry = entry.as_table().ok_or(HomeFault::Type {
                    key: "device",
                    expected: "a table of tables",
                })?;
                device.insert(name.clone(), read(entry)?);
            }
        }
        Ok(Self {
            base,
            class,
            device,
        })
    }

    /// The table naming `device`: by its id, else by its name, else by its
    /// name in another case.
    fn for_device(&self, device: &DeviceFacts) -> Option<&T> {
        for_device(&self.device, device)
    }

    /// What applies on `device` in `layer`'s document, weakest first.
    fn on<'a>(
        &'a self,
        layer: &Layer,
        device: &DeviceFacts,
    ) -> impl Iterator<Item = (&'a T, Origin)> {
        let own = Origin::of(layer);
        let on_device = Origin {
            kind: OriginKind::Device,
            ..own.clone()
        };
        [
            Some((&self.base, own.clone())),
            self.class
                .get(device.class.as_str())
                .map(|entry| (entry, own)),
            self.for_device(device).map(|entry| (entry, on_device)),
        ]
        .into_iter()
        .flatten()
    }
}

/// A parsed [`CHANNELS_KEY`] document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelsDoc {
    /// The organisation's only; `None` allows every channel.
    allowed: Option<Vec<Channel>>,
    choices: Choices<Option<Channel>>,
}

impl ChannelsDoc {
    /// The channel chosen for all devices (the top-level `use` key).
    #[must_use]
    pub fn own_all(&self) -> Option<Channel> {
        self.choices.base
    }

    /// The channel chosen in the device table matching `device`.
    #[must_use]
    pub fn own_device(&self, device: &DeviceFacts) -> Option<Channel> {
        self.choices.for_device(device).copied().flatten()
    }
}

/// A parsed [`FEATURES_KEY`] document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeaturesDoc {
    /// The organisation's only.
    locked: BTreeSet<Feature>,
    choices: Choices<BTreeMap<Feature, Stage>>,
}

impl FeaturesDoc {
    /// The stage chosen for `feature` for all devices (`[features]`).
    #[must_use]
    pub fn own_all(&self, feature: Feature) -> Option<Stage> {
        self.choices.base.get(&feature).copied()
    }

    /// The stage chosen for `feature` in the device table matching `device`.
    #[must_use]
    pub fn own_device(&self, device: &DeviceFacts, feature: Feature) -> Option<Stage> {
        self.choices
            .for_device(device)
            .and_then(|stages| stages.get(&feature).copied())
    }
}

/// A parsed [`CARD_KEY`] document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// What the drive is for.
    pub purpose: Option<String>,
    /// Its place among the drives of its kind.
    pub order: i64,
    /// Where to start in it.
    pub links: Vec<Link>,
}

impl Card {
    /// The order of a drive that names none.
    pub const DEFAULT_ORDER: i64 = 100;
}

/// One link of a [`Card`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub title: String,
    /// A plain drive-relative path.
    pub path: String,
}

/// Which layer a resolved value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OriginKind {
    /// Built into keeper.
    Default,
    /// The general domain's document.
    Organisation,
    /// A group domain's document.
    Group,
    /// The personal document, for every device or for this one's class.
    You,
    /// The personal document's table for this device.
    Device,
}

/// The layer a resolved value comes from, and its domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub kind: OriginKind,
    /// `None` for [`OriginKind::Default`] alone.
    pub domain: Option<String>,
}

impl Origin {
    const DEFAULT: Self = Self {
        kind: OriginKind::Default,
        domain: None,
    };

    fn of(layer: &Layer) -> Self {
        Self {
            kind: match layer.kind {
                LayerKind::Organisation => OriginKind::Organisation,
                LayerKind::Group => OriginKind::Group,
                LayerKind::Person => OriginKind::You,
            },
            domain: Some(layer.domain.clone()),
        }
    }
}

/// One feature as the layers resolve it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedFeature {
    pub feature: Feature,
    pub stage: Stage,
    /// Whether the resolved channel shows it.
    pub shown: bool,
    /// Whether the organisation keeps every other layer from changing it.
    pub locked: bool,
    pub from: Origin,
}

/// What the layers resolve to on one device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub channel: Channel,
    pub channel_from: Origin,
    /// In the order of [`Channel::ALL`], each once.
    pub channels_allowed: Vec<Channel>,
    /// In the order of [`Feature::ALL`], each once.
    pub features: Vec<ResolvedFeature>,
}

/// Whether a statement of `text` nests past [`DEPTH_MAX`], told without
/// recursing.
///
/// The tokens are the parser's own, so a string or a comment ends here where
/// it ends there. A bracket is closed by its own kind alone, again as there:
/// otherwise text that is not TOML could end its statement here and go on
/// nesting in the parser, which builds what it can of such text too. For the
/// same reason the dots between two brackets add up, siblings' too.
#[must_use]
pub fn too_deep(text: &str) -> bool {
    let mut open = Vec::new();
    let mut depth = 0;
    for token in Source::new(text).lex() {
        match token.kind() {
            TokenKind::Dot => depth += 1,
            opener @ (TokenKind::LeftSquareBracket | TokenKind::LeftCurlyBracket) => {
                open.push((opener, depth));
                depth += 1;
            }
            closer @ (TokenKind::RightSquareBracket | TokenKind::RightCurlyBracket) => {
                let own = if closer == TokenKind::RightSquareBracket {
                    TokenKind::LeftSquareBracket
                } else {
                    TokenKind::LeftCurlyBracket
                };
                if let Some((_, around)) = open.pop_if(|(opener, _)| *opener == own) {
                    depth = around;
                }
            }
            TokenKind::Newline if open.is_empty() => depth = 0,
            _ => {}
        }
        if depth > DEPTH_MAX {
            return true;
        }
    }
    false
}

/// The TOML of a document of the version this keeper reads.
fn document(text: &str) -> Result<Table, HomeFault> {
    if too_deep(text) {
        return Err(HomeFault::TooDeep);
    }
    let doc: Table = toml::from_str(text).map_err(|err| {
        HomeFault::Toml(err.span().map(|span| {
            let before = text.bytes().take(span.start);
            before.filter(|&byte| byte == b'\n').count() + 1
        }))
    })?;
    match doc.get("version") {
        Some(Value::Integer(VERSION)) => Ok(doc),
        _ => Err(HomeFault::Version),
    }
}

/// A fault naming each of [`DEVICE_ONLY`] that `text` sets, at any depth:
/// `"companion.enabled" = 1`, `companion.enabled = 1`, `[companion]
/// enabled = 1`, or the same under a class or device table. Nothing for text
/// that does not parse: such a document is refused whole anyway.
#[must_use]
pub fn device_only_named(text: &str) -> Vec<HomeFault> {
    if too_deep(text) {
        return Vec::new();
    }
    let Ok(doc) = toml::from_str::<Table>(text) else {
        return Vec::new();
    };
    let mut named = BTreeSet::new();
    walk_device_only(&doc, "", &mut named);
    named.into_iter().map(HomeFault::DeviceOnly).collect()
}

fn walk_device_only(table: &Table, prefix: &str, named: &mut BTreeSet<&'static str>) {
    for (key, value) in table {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        for switch in DEVICE_ONLY {
            let ends = path
                .strip_suffix(switch)
                .is_some_and(|before| before.is_empty() || before.ends_with('.'));
            if ends {
                named.insert(switch);
            }
        }
        match value {
            Value::Table(inner) => walk_device_only(inner, &path, named),
            Value::Array(items) => {
                for item in items {
                    if let Value::Table(inner) = item {
                        walk_device_only(inner, &path, named);
                    }
                }
            }
            _ => {}
        }
    }
}

/// A document only a person may put a device table in.
fn layered_document(text: &str, kind: LayerKind) -> Result<Table, HomeFault> {
    let doc = document(text)?;
    if kind != LayerKind::Person && doc.contains_key("device") {
        return Err(HomeFault::DeviceTable);
    }
    Ok(doc)
}

fn table<'a>(doc: &'a Table, key: &'static str) -> Result<Option<&'a Table>, HomeFault> {
    doc.get(key)
        .map(|value| {
            value.as_table().ok_or(HomeFault::Type {
                key,
                expected: "a table",
            })
        })
        .transpose()
}

fn list<'a>(doc: &'a Table, key: &'static str) -> Result<Option<&'a [Value]>, HomeFault> {
    doc.get(key)
        .map(|value| {
            value.as_array().map(Vec::as_slice).ok_or(HomeFault::Type {
                key,
                expected: "a list",
            })
        })
        .transpose()
}

fn text<'a>(value: Option<&'a Value>, key: &'static str) -> Result<&'a str, HomeFault> {
    value.and_then(Value::as_str).ok_or(HomeFault::Type {
        key,
        expected: "text",
    })
}

/// Parses a [`CHANNELS_KEY`] document of a `kind` domain.
///
/// # Errors
///
/// The first [`HomeFault`] found: the document is to be ignored whole.
pub fn parse_channels(text: &str, kind: LayerKind) -> Result<ChannelsDoc, HomeFault> {
    let doc = layered_document(text, kind)?;
    let allowed = if kind == LayerKind::Organisation {
        list(&doc, "allowed")?
            .map(|names| {
                names
                    .iter()
                    .map(Channel::parse)
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
    } else {
        None
    };
    if allowed.as_ref().is_some_and(Vec::is_empty) {
        return Err(HomeFault::NoChannelAllowed);
    }
    let used = |table: &Table| table.get("use").map(Channel::parse).transpose();
    Ok(ChannelsDoc {
        allowed,
        choices: Choices::parse(&doc, used(&doc)?, used)?,
    })
}

/// Parses a [`FEATURES_KEY`] document of a `kind` domain.
///
/// # Errors
///
/// The first [`HomeFault`] found: the document is to be ignored whole.
pub fn parse_features(text: &str, kind: LayerKind) -> Result<FeaturesDoc, HomeFault> {
    let doc = layered_document(text, kind)?;
    let mut locked = BTreeSet::new();
    if kind == LayerKind::Organisation {
        for id in list(&doc, "locked")?.unwrap_or_default() {
            let id = id.as_str().ok_or(HomeFault::Type {
                key: "locked",
                expected: "a list of feature ids",
            })?;
            locked.extend(Feature::configurable(id));
        }
    }
    let base = table(&doc, "features")?
        .map(stages)
        .transpose()?
        .unwrap_or_default();
    Ok(FeaturesDoc {
        locked,
        choices: Choices::parse(&doc, base, stages)?,
    })
}

/// The stages a table of features names.
fn stages(table: &Table) -> Result<BTreeMap<Feature, Stage>, HomeFault> {
    table
        .iter()
        .filter_map(|(id, value)| Some((Feature::configurable(id)?, value)))
        .map(|(feature, value)| match value.as_str() {
            Some("latest") => Ok((feature, Stage::Latest)),
            Some("nightly") => Ok((feature, Stage::Nightly)),
            Some("off") => Ok((feature, Stage::Off)),
            _ => Err(HomeFault::UnknownStage(feature)),
        })
        .collect()
}

/// Parses a [`CARD_KEY`] document.
///
/// # Errors
///
/// The first [`HomeFault`] found: the document is to be ignored whole.
pub fn parse_card(text: &str) -> Result<Card, HomeFault> {
    let doc = document(text)?;
    let purpose = match doc.get("purpose") {
        None => None,
        value => Some(self::text(value, "purpose")?.to_owned()),
    };
    if purpose
        .as_ref()
        .is_some_and(|purpose| purpose.chars().count() > PURPOSE_MAX_CHARS)
    {
        return Err(HomeFault::PurposeTooLong);
    }
    let order = match doc.get("order") {
        None => Card::DEFAULT_ORDER,
        Some(value) => value.as_integer().ok_or(HomeFault::Type {
            key: "order",
            expected: "a whole number",
        })?,
    };
    let links = list(&doc, "links")?.unwrap_or_default();
    if links.len() > LINKS_MAX {
        return Err(HomeFault::TooManyLinks);
    }
    Ok(Card {
        purpose,
        order,
        links: links.iter().map(link).collect::<Result<_, _>>()?,
    })
}

fn link(value: &Value) -> Result<Link, HomeFault> {
    let title = text(value.get("title"), "title")?;
    if title.chars().count() > TITLE_MAX_CHARS {
        return Err(HomeFault::TitleTooLong);
    }
    let path = text(value.get("path"), "path")?;
    // The path leaf reads "" as the drive's root.
    if path.is_empty() || keeper_paths::plain_segments(path).is_err() {
        return Err(HomeFault::LinkPath);
    }
    Ok(Link {
        title: title.to_owned(),
        path: path.to_owned(),
    })
}

/// What `layers` come to on `device`, whatever order they are given in.
///
/// Without an organisation layer every other layer is ignored: keeper looks
/// exactly as it does with no configuration at all. Of several personal
/// layers none applies: one may be another person's.
#[must_use]
pub fn resolve(layers: &[Layer], device: &DeviceFacts) -> Resolved {
    let organisation = layers
        .iter()
        .find(|layer| layer.kind == LayerKind::Organisation);
    let layers = if organisation.is_some() { layers } else { &[] };
    let mut persons = layers
        .iter()
        .filter(|layer| layer.kind == LayerKind::Person);
    let person = persons.next().filter(|_| persons.next().is_none());

    let (channel, channel_from, channels_allowed) = channel(organisation, person, device);
    let locked = organisation
        .and_then(|layer| layer.features.as_ref())
        .map(|doc| &doc.locked);
    let features = Feature::ALL
        .into_iter()
        .map(|feature| {
            let locked = locked.is_some_and(|locked| locked.contains(&feature));
            let asked = |layer: &Layer| stage(layer, feature, device);
            let by_organisation = organisation.and_then(asked);
            let stronger = if locked {
                None
            } else {
                person.and_then(asked).or_else(|| {
                    layers
                        .iter()
                        .filter(|layer| layer.kind == LayerKind::Group)
                        .filter_map(asked)
                        .min_by(|(a, a_from), (b, b_from)| {
                            (a, &a_from.domain).cmp(&(b, &b_from.domain))
                        })
                })
            };
            let (stage, from) = stronger
                .or(by_organisation)
                .unwrap_or((feature.default_stage(), Origin::DEFAULT));
            ResolvedFeature {
                feature,
                stage,
                shown: stage.shown_on(channel),
                locked,
                from,
            }
        })
        .collect();
    Resolved {
        channel,
        channel_from,
        channels_allowed,
        features,
    }
}

/// The channel, where it comes from and the channels allowed. A group never
/// changes it: a drive does not own its members' devices.
fn channel(
    organisation: Option<&Layer>,
    person: Option<&Layer>,
    device: &DeviceFacts,
) -> (Channel, Origin, Vec<Channel>) {
    let named = organisation
        .and_then(|layer| layer.channels.as_ref())
        .and_then(|doc| doc.allowed.as_ref());
    let allowed: Vec<Channel> = Channel::ALL
        .into_iter()
        .filter(|channel| named.is_none_or(|named| named.contains(channel)))
        .collect();
    let chosen = [organisation, person]
        .into_iter()
        .flatten()
        .filter_map(|layer| Some((layer, layer.channels.as_ref()?)))
        .flat_map(|(layer, doc)| doc.choices.on(layer, device))
        .filter_map(|(choice, from)| Some(((*choice)?, from)))
        .filter(|(choice, _)| allowed.contains(choice))
        .last();
    let (channel, from) = chosen.unwrap_or_else(|| match (allowed.first(), organisation) {
        (Some(&first), Some(layer)) if first != Channel::Latest => (first, Origin::of(layer)),
        _ => (Channel::Latest, Origin::DEFAULT),
    });
    (channel, from, allowed)
}

/// The stage `layer`'s document gives `feature` on `device`.
fn stage(layer: &Layer, feature: Feature, device: &DeviceFacts) -> Option<(Stage, Origin)> {
    layer
        .features
        .as_ref()?
        .choices
        .on(layer, device)
        .filter_map(|(stages, from)| Some((*stages.get(&feature)?, from)))
        .last()
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: &str = "version = 1\n";

    /// E01-REQ-03 (story companion E01 S1): a document naming the
    /// companion's switch, in any spelling, is named by a fault; the rest of
    /// it still parses as before, and a document without it names nothing.
    #[test]
    fn the_companion_switch_is_named_in_any_spelling() {
        for text in [
            "version = 1\n\"companion.enabled\" = 1\n[features]\nnotes = \"off\"\n",
            "version = 1\ncompanion.enabled = 1\n[features]\nnotes = \"off\"\n",
            "version = 1\n[features]\nnotes = \"off\"\n[companion]\nenabled = true\n",
            "version = 1\n[features]\nnotes = \"off\"\n[device.01PHONE.companion]\nenabled = 1\n",
        ] {
            assert_eq!(
                device_only_named(text),
                vec![HomeFault::DeviceOnly("companion.enabled")],
                "{text}"
            );
            let features = parse_features(text, LayerKind::Person).expect(text);
            assert_eq!(
                features.choices.base.get(&Feature::Notes),
                Some(&Stage::Off),
                "{text}"
            );
            assert!(HomeFault::DeviceOnly("companion.enabled")
                .to_string()
                .contains("\"companion.enabled\""));
        }
        for text in [
            "version = 1\n[features]\nnotes = \"off\"\n",
            "version = 1\n[companion]\nother = 1\n",
            "version = 1\nmycompanion.enabled = 1\n",
            "not toml [",
        ] {
            assert!(device_only_named(text).is_empty(), "{text}");
        }
    }

    fn mobile() -> DeviceFacts {
        DeviceFacts {
            id: "01PHONE".to_owned(),
            name: "asteria".to_owned(),
            class: "mobile".to_owned(),
        }
    }

    /// A layer of `kind` in `domain`; an empty text is no document.
    fn layer(domain: &str, kind: LayerKind, channels: &str, features: &str) -> Layer {
        let doc = |text: &str| (!text.is_empty()).then(|| format!("{V1}{text}"));
        Layer {
            domain: domain.to_owned(),
            kind,
            channels: doc(channels).map(|text| parse_channels(&text, kind).expect("channels")),
            features: doc(features).map(|text| parse_features(&text, kind).expect("features")),
        }
    }

    fn organisation(channels: &str, features: &str) -> Layer {
        layer("org", LayerKind::Organisation, channels, features)
    }

    fn group(domain: &str, features: &str) -> Layer {
        layer(domain, LayerKind::Group, "", features)
    }

    fn person(channels: &str, features: &str) -> Layer {
        layer("me", LayerKind::Person, channels, features)
    }

    fn origin(kind: OriginKind, domain: &str) -> Origin {
        Origin {
            kind,
            domain: Some(domain.to_owned()),
        }
    }

    fn feature(resolved: &Resolved, feature: Feature) -> &ResolvedFeature {
        resolved
            .features
            .iter()
            .find(|entry| entry.feature == feature)
            .expect("every feature is resolved")
    }

    fn stage_and_from(layers: &[Layer], of: Feature) -> (Stage, Origin) {
        let resolved = resolve(layers, &mobile());
        let entry = feature(&resolved, of);
        (entry.stage, entry.from.clone())
    }

    fn channel_and_from(layers: &[Layer]) -> (Channel, Origin) {
        let resolved = resolve(layers, &mobile());
        (resolved.channel, resolved.channel_from)
    }

    fn channels_fault(text: &str, kind: LayerKind) -> HomeFault {
        parse_channels(text, kind).expect_err("refused channels")
    }

    fn features_fault(text: &str, kind: LayerKind) -> HomeFault {
        parse_features(text, kind).expect_err("refused features")
    }

    fn card_fault(text: &str) -> HomeFault {
        parse_card(&format!("{V1}{text}")).expect_err("refused card")
    }

    #[test]
    fn the_features_are_a_closed_list_with_ids_titles_and_views() {
        let listed: Vec<(&str, &str, &[&str])> = Feature::ALL
            .into_iter()
            .map(|feature| (feature.id(), feature.title(), feature.views()))
            .collect();
        let expected: Vec<(&str, &str, &[&str])> = vec![
            ("chats", "Chats", &["inbox", "archive", "approval"]),
            ("agents", "Agents", &["agents", "approval"]),
            ("bridges", "Bridges", &["bridges"]),
            ("recordings", "Recordings", &["recording", "recordings"]),
            ("sync", "Sync", &["sync"]),
            ("files", "Files", &["files"]),
            ("notes", "Notes", &["notes", "keeperbook"]),
            ("graph", "Graph", &["graph"]),
            ("river", "River", &["journey"]),
            ("settings", "Settings", &["settings"]),
            ("admin", "Admin", &[]),
            ("messages", "Messages", &[]),
        ];
        assert_eq!(listed, expected);
    }

    #[test]
    fn with_no_documents_everything_but_admin_and_messages_is_latest() {
        let resolved = resolve(&[organisation("", "")], &mobile());
        assert_eq!(resolved.channel, Channel::Latest);
        assert_eq!(resolved.channel_from, Origin::DEFAULT);
        assert_eq!(resolved.channels_allowed, Channel::ALL);
        for entry in &resolved.features {
            let off = matches!(entry.feature, Feature::Admin | Feature::Messages);
            assert_eq!(entry.stage, if off { Stage::Off } else { Stage::Latest });
            assert_eq!(entry.shown, !off);
            assert!(!entry.locked);
            assert_eq!(entry.from, Origin::DEFAULT);
        }
    }

    #[test]
    fn the_strongest_layer_naming_a_feature_wins_and_is_named() {
        let layers = [
            person(
                "",
                "[features]\ngraph = \"off\"\nsync = \"off\"\n[device.asteria]\nsync = \"nightly\"\n",
            ),
            group(
                "team",
                "[features]\nnotes = \"off\"\ngraph = \"nightly\"\nsync = \"latest\"\n",
            ),
            organisation(
                "",
                "[features]\nfiles = \"off\"\nnotes = \"nightly\"\ngraph = \"latest\"\nsync = \"latest\"\n",
            ),
        ];
        let of = |feature| stage_and_from(&layers, feature);
        assert_eq!(of(Feature::Chats), (Stage::Latest, Origin::DEFAULT));
        assert_eq!(
            of(Feature::Files),
            (Stage::Off, origin(OriginKind::Organisation, "org"))
        );
        assert_eq!(
            of(Feature::Notes),
            (Stage::Off, origin(OriginKind::Group, "team"))
        );
        assert_eq!(
            of(Feature::Graph),
            (Stage::Off, origin(OriginKind::You, "me"))
        );
        assert_eq!(
            of(Feature::Sync),
            (Stage::Nightly, origin(OriginKind::Device, "me"))
        );
    }

    #[test]
    fn the_channel_follows_the_organisation_then_the_person_then_the_device() {
        let org = organisation("use = \"nightly\"", "");
        assert_eq!(
            channel_and_from(std::slice::from_ref(&org)),
            (Channel::Nightly, origin(OriginKind::Organisation, "org"))
        );
        let you = person("use = \"latest\"", "");
        assert_eq!(
            channel_and_from(&[you, org.clone()]),
            (Channel::Latest, origin(OriginKind::You, "me"))
        );
        let device = person("use = \"latest\"\n[device.asteria]\nuse = \"nightly\"", "");
        assert_eq!(
            channel_and_from(&[org, device]),
            (Channel::Nightly, origin(OriginKind::Device, "me"))
        );
    }

    #[test]
    fn in_one_document_the_device_wins_over_the_class_over_the_base() {
        let base = "[features]\nnotes = \"off\"\ngraph = \"off\"\nsync = \"off\"\n";
        let class = "[class.mobile]\ngraph = \"nightly\"\nsync = \"nightly\"\n";
        let device = "[device.asteria]\nsync = \"latest\"\n";
        let others = "[class.desktop]\nnotes = \"latest\"\n[device.other]\nnotes = \"latest\"\n";
        let layers = [
            organisation("", ""),
            person("", &format!("{base}{class}{device}{others}")),
        ];
        let of = |feature| stage_and_from(&layers, feature);
        assert_eq!(
            of(Feature::Notes),
            (Stage::Off, origin(OriginKind::You, "me"))
        );
        assert_eq!(
            of(Feature::Graph),
            (Stage::Nightly, origin(OriginKind::You, "me"))
        );
        assert_eq!(
            of(Feature::Sync),
            (Stage::Latest, origin(OriginKind::Device, "me"))
        );

        let channels = "use = \"latest\"\n[class.mobile]\nuse = \"nightly\"\n\
                        [class.desktop]\nuse = \"latest\"\n[device.other]\nuse = \"latest\"\n";
        assert_eq!(
            channel_and_from(&[organisation("", ""), person(channels, "")]),
            (Channel::Nightly, origin(OriginKind::You, "me"))
        );
    }

    #[test]
    fn a_class_applies_in_the_organisations_and_a_groups_document() {
        let layers = [
            organisation("", "[class.mobile]\nnotes = \"off\"\n"),
            group("team", "[class.mobile]\ngraph = \"off\"\n"),
        ];
        assert_eq!(
            stage_and_from(&layers, Feature::Notes),
            (Stage::Off, origin(OriginKind::Organisation, "org"))
        );
        assert_eq!(
            stage_and_from(&layers, Feature::Graph),
            (Stage::Off, origin(OriginKind::Group, "team"))
        );
    }

    #[test]
    fn a_device_is_found_by_its_id_alone_else_by_its_name_in_any_case() {
        let both = person(
            "",
            "[device.asteria]\nnotes = \"off\"\ngraph = \"off\"\n[device.01PHONE]\nnotes = \"nightly\"\n",
        );
        let layers = [organisation("", ""), both];
        assert_eq!(
            stage_and_from(&layers, Feature::Notes),
            (Stage::Nightly, origin(OriginKind::Device, "me"))
        );
        assert_eq!(
            stage_and_from(&layers, Feature::Graph),
            (Stage::Latest, Origin::DEFAULT)
        );

        let cased = person("", "[device.ASTERIA]\nnotes = \"off\"\n");
        assert_eq!(
            stage_and_from(&[organisation("", ""), cased], Feature::Notes),
            (Stage::Off, origin(OriginKind::Device, "me"))
        );
    }

    #[test]
    fn of_several_groups_the_most_visible_stage_wins_in_any_order() {
        let off = group("a", "[features]\nnotes = \"off\"\n");
        let nightly = group("b", "[features]\nnotes = \"nightly\"\n");
        let latest = group("c", "[features]\nnotes = \"latest\"\n");
        let org = organisation("", "");
        let won = |groups: &[&Layer]| {
            let mut layers: Vec<Layer> = groups.iter().map(|&layer| layer.clone()).collect();
            layers.push(org.clone());
            stage_and_from(&layers, Feature::Notes)
        };
        for groups in [
            [&off, &nightly, &latest],
            [&latest, &nightly, &off],
            [&nightly, &latest, &off],
        ] {
            assert_eq!(
                won(&groups),
                (Stage::Latest, origin(OriginKind::Group, "c"))
            );
        }
        for groups in [[&off, &nightly], [&nightly, &off]] {
            assert_eq!(
                won(&groups),
                (Stage::Nightly, origin(OriginKind::Group, "b"))
            );
        }

        let tied = group("d", "[features]\nnotes = \"latest\"\n");
        for groups in [[&tied, &latest], [&latest, &tied]] {
            assert_eq!(won(&groups).1, origin(OriginKind::Group, "c"));
        }
    }

    #[test]
    fn a_group_never_changes_the_channel() {
        let team = layer("team", LayerKind::Group, "use = \"nightly\"", "");
        assert_eq!(
            channel_and_from(&[organisation("", ""), team]),
            (Channel::Latest, Origin::DEFAULT)
        );
    }

    #[test]
    fn a_channel_the_organisation_does_not_allow_is_skipped() {
        let only_latest = organisation("allowed = [\"latest\"]\nuse = \"latest\"", "");
        let resolved = resolve(&[only_latest, person("use = \"nightly\"", "")], &mobile());
        assert_eq!(resolved.channel, Channel::Latest);
        assert_eq!(
            resolved.channel_from,
            origin(OriginKind::Organisation, "org")
        );
        assert_eq!(resolved.channels_allowed, [Channel::Latest]);

        // Skipped step by step: the person's base stands under their device.
        let steps = person("use = \"latest\"\n[device.asteria]\nuse = \"nightly\"", "");
        assert_eq!(
            channel_and_from(&[organisation("allowed = [\"latest\"]", ""), steps]),
            (Channel::Latest, origin(OriginKind::You, "me"))
        );
    }

    #[test]
    fn when_latest_is_not_allowed_the_default_is_the_allowed_channel() {
        let org = organisation("allowed = [\"nightly\"]", "");
        assert_eq!(
            channel_and_from(&[org, person("use = \"latest\"", "")]),
            (Channel::Nightly, origin(OriginKind::Organisation, "org"))
        );
    }

    #[test]
    fn the_channels_allowed_are_in_one_order_without_repeats() {
        let org = organisation("allowed = [\"nightly\", \"latest\", \"nightly\"]", "");
        assert_eq!(
            resolve(&[org], &mobile()).channels_allowed,
            [Channel::Latest, Channel::Nightly]
        );
    }

    #[test]
    fn the_nightly_stage_is_shown_on_the_nightly_channel_only() {
        let features = "[features]\nnotes = \"nightly\"\ngraph = \"off\"\n";
        for (channel, shown) in [("latest", false), ("nightly", true)] {
            let org = organisation(&format!("use = \"{channel}\""), features);
            let resolved = resolve(&[org], &mobile());
            assert_eq!(feature(&resolved, Feature::Notes).shown, shown);
            assert!(!feature(&resolved, Feature::Graph).shown);
            assert!(feature(&resolved, Feature::Chats).shown);
        }
    }

    #[test]
    fn no_other_layer_changes_a_feature_the_organisation_locks() {
        let others = |org: Layer| {
            [
                org,
                group("team", "[features]\nmessages = \"latest\"\n"),
                person(
                    "",
                    "[features]\nmessages = \"latest\"\n[device.asteria]\nmessages = \"latest\"\n",
                ),
            ]
        };
        let set = others(organisation(
            "",
            "locked = [\"messages\"]\n[features]\nmessages = \"nightly\"\n",
        ));
        let resolved = resolve(&set, &mobile());
        let messages = feature(&resolved, Feature::Messages);
        assert!(messages.locked);
        assert_eq!(messages.stage, Stage::Nightly);
        assert_eq!(messages.from, origin(OriginKind::Organisation, "org"));
        assert!(!feature(&resolved, Feature::Notes).locked);

        let unset = others(organisation("", "locked = [\"messages\"]"));
        let resolved = resolve(&unset, &mobile());
        let messages = feature(&resolved, Feature::Messages);
        assert!(messages.locked);
        assert_eq!(messages.stage, Stage::Off);
        assert_eq!(messages.from, Origin::DEFAULT);
    }

    #[test]
    fn allowed_and_locked_are_the_organisations_alone_and_no_fault_elsewhere() {
        for kind in [LayerKind::Group, LayerKind::Person] {
            let other = layer("other", kind, "allowed = []", "locked = [\"notes\"]");
            let org = organisation("use = \"nightly\"", "[features]\nnotes = \"off\"\n");
            let resolved = resolve(&[org, other], &mobile());
            assert_eq!(resolved.channels_allowed, Channel::ALL);
            assert_eq!(resolved.channel, Channel::Nightly);
            assert!(!feature(&resolved, Feature::Notes).locked);
        }
    }

    #[test]
    fn without_an_organisation_every_other_layer_is_ignored() {
        let device = "use = \"nightly\"\n[device.asteria]\nuse = \"nightly\"\n";
        let layers = [
            person(device, "[features]\nnotes = \"off\"\n"),
            group("team", "[features]\ngraph = \"off\"\nadmin = \"latest\"\n"),
        ];
        assert_eq!(resolve(&layers, &mobile()), resolve(&[], &mobile()));
        let resolved = resolve(&layers, &mobile());
        assert_eq!(resolved.channel, Channel::Latest);
        assert_eq!(resolved.channel_from, Origin::DEFAULT);
        assert!(resolved
            .features
            .iter()
            .all(|entry| entry.from == Origin::DEFAULT));
        let hidden: Vec<Feature> = resolved
            .features
            .iter()
            .filter(|entry| !entry.shown)
            .map(|entry| entry.feature)
            .collect();
        assert_eq!(hidden, [Feature::Admin, Feature::Messages]);
    }

    #[test]
    fn of_several_personal_layers_none_applies() {
        let mine = person("use = \"nightly\"", "[features]\nnotes = \"off\"\n");
        let theirs = layer("them", LayerKind::Person, "", "");
        let org = organisation("", "");
        for layers in [
            [org.clone(), mine.clone(), theirs.clone()],
            [theirs, mine, org.clone()],
        ] {
            assert_eq!(
                resolve(&layers, &mobile()),
                resolve(std::slice::from_ref(&org), &mobile())
            );
        }
    }

    #[test]
    fn settings_is_always_shown_and_never_locked() {
        let org = organisation(
            "",
            "locked = [\"settings\"]\n[features]\nsettings = \"off\"\n[class.mobile]\nsettings = 3\n",
        );
        let resolved = resolve(
            &[org, person("", "[device.asteria]\nsettings = \"off\"\n")],
            &mobile(),
        );
        let settings = feature(&resolved, Feature::Settings);
        assert_eq!(settings.stage, Stage::Latest);
        assert!(settings.shown);
        assert!(!settings.locked);
        assert_eq!(settings.from, Origin::DEFAULT);
    }

    #[test]
    fn unknown_ids_and_keys_change_nothing_and_are_no_fault() {
        let org = organisation(
            "colour = \"red\"\n[class.watch]\nuse = \"beta\"\n",
            "colour = 1\nlocked = [\"hologram\"]\n[features]\nhologram = { on = true }\nteleport = \"beta\"\n",
        );
        assert_eq!(
            resolve(&[org], &mobile()),
            resolve(&[organisation("", "")], &mobile())
        );
        let card = parse_card(&format!(
            "{V1}colour = 1\n[device.asteria]\norder = 1\n[[links]]\ntitle = \"T\"\npath = \"a.md\"\nicon = 3\n"
        ))
        .expect("card");
        assert_eq!(card.order, Card::DEFAULT_ORDER);
        assert_eq!(card.links.len(), 1);
    }

    #[test]
    fn a_document_that_is_not_toml_is_refused_by_its_line_and_never_quoted() {
        for (text, line) in [
            ("version = ", 1),
            ("version = 1\r\n[features\r\n", 2),
            ("a = 1\na = 2\n", 2),
            ("version = 1\n\norder = 99999999999999999999999\n", 3),
            ("version = 1\npurpose = \"\"\"\nżółw\n\"\"\" secret\n", 4),
        ] {
            let faults = [
                channels_fault(text, LayerKind::Person),
                features_fault(text, LayerKind::Organisation),
                parse_card(text).expect_err("refused card"),
            ];
            for fault in faults {
                assert_eq!(fault, HomeFault::Toml(Some(line)), "{text}");
                assert_eq!(
                    fault.to_string(),
                    format!("This is not valid TOML: line {line} cannot be read.")
                );
            }
        }
    }

    /// Parses `text` as each of the three documents on the smallest stack
    /// keeper may read one on; an overflow aborts the test.
    fn on_a_small_stack(text: String) -> [Option<HomeFault>; 3] {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || {
                [
                    parse_channels(&text, LayerKind::Person).err(),
                    parse_features(&text, LayerKind::Person).err(),
                    parse_card(&text).err(),
                ]
            })
            .expect("a thread")
            .join()
            .expect("parsed")
    }

    #[test]
    fn a_document_nested_too_deep_is_refused_before_it_is_parsed() {
        // Each opens and never closes what a line of it nests.
        let key = vec!["k"; 79].join(".");
        let shapes = [
            // On one line.
            ("", format!("{key}={{")),
            ("a=", "[".to_owned()),
            ("", "k.".to_owned()),
            // Over several lines inside an array.
            ("a=[", format!("\n{{{key}=[")),
            ("a=[", "\n{k.k=[ # ]}\n".to_owned()),
            // Through a table's header.
            ("[", "h.".to_owned()),
            ("[[", "h.".to_owned()),
            ("[h.h.h.h]\n", format!("{key}={{")),
            // A bracket of the other kind closes nothing.
            ("a=", "{k.k.k.k={]]\nk=".to_owned()),
            ("a=[", "{k.k.k.k=[}}\n".to_owned()),
        ];
        for (start, unit) in shapes {
            for size in [1_600, 4_096, 16_384] {
                let count = (size - V1.len() - start.len()) / unit.len();
                let text = format!("{V1}{start}{}", unit.repeat(count));
                assert_eq!(
                    on_a_small_stack(text),
                    [const { Some(HomeFault::TooDeep) }; 3],
                    "{start}{unit}"
                );
            }
        }

        // Valid but for its depth: every bracket is closed.
        let closed = format!(
            "{V1}{}{key}=1{}\n",
            format!("{key}={{").repeat(79),
            "}".repeat(79)
        );
        assert_eq!(
            on_a_small_stack(closed),
            [const { Some(HomeFault::TooDeep) }; 3]
        );
    }

    #[test]
    fn the_deepest_document_admitted_fits_a_small_stack() {
        // A list of tables nests two levels a segment.
        let headers: String = (1..DEPTH_MAX)
            .map(|segments| format!("[[{}]]\n", vec!["h"; segments].join(".")))
            .collect();
        let deepest = |depth: usize| {
            let (open, close) = ("k=[{".repeat(depth / 2), "}]".repeat(depth / 2));
            format!("{V1}{headers}{open}{close}\n")
        };
        assert_eq!(on_a_small_stack(deepest(DEPTH_MAX)), [const { None }; 3]);
        assert_eq!(
            on_a_small_stack(deepest(DEPTH_MAX + 2)),
            [const { Some(HomeFault::TooDeep) }; 3]
        );
    }

    #[test]
    fn dots_and_brackets_in_strings_comments_and_siblings_nest_nothing() {
        let many = "a.b[{(".repeat(40);
        let siblings = "{ title = \"T\", path = \"a.md\" }, ".repeat(LINKS_MAX);
        for text in [
            format!("# {many}\npurpose = \"x\" # {many}\n"),
            format!("purpose = \"\\\"{many}\\\\\"\n"),
            format!("purpose = '{many}\\'\n"),
            format!("purpose = \"\"\"\n\"\" {many}\n\\\"\"\" {many}\"\"\"\"\"\n"),
            format!("purpose = '''\n'' {many}\n\\'''''\n"),
            format!("\"{many}\" = 1\n[device.'{many}']\norder = 1\n"),
            format!("links = [ # {many}\n{siblings}\n]\n"),
            "[[links]]\ntitle = \"T\"\npath = \"a.md\"\n".repeat(LINKS_MAX),
            "[class.mobile]\n[class.tablet.x]\n[class.desktop]\n".to_owned(),
        ] {
            let text = format!("{V1}{text}");
            assert!(
                !matches!(
                    parse_card(&text),
                    Err(HomeFault::TooDeep | HomeFault::Toml(_))
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn a_missing_or_other_version_is_refused_before_anything_else() {
        for version in ["", "version = 2\n", "version = \"1\"\n", "version = 1.0\n"] {
            let text = format!("{version}use = \"beta\"\n[device.x]\nnotes = \"beta\"\n");
            assert_eq!(
                channels_fault(&text, LayerKind::Organisation),
                HomeFault::Version
            );
            assert_eq!(features_fault(&text, LayerKind::Group), HomeFault::Version);
            assert_eq!(
                parse_card(version).expect_err("refused card"),
                HomeFault::Version
            );
        }
    }

    #[test]
    fn a_device_table_outside_the_personal_document_is_refused() {
        let channels = format!("{V1}use = \"beta\"\n[device.x]\nuse = \"nightly\"\n");
        let features = format!("{V1}[features]\nnotes = 1\n[device.x]\nnotes = \"off\"\n");
        for kind in [LayerKind::Organisation, LayerKind::Group] {
            assert_eq!(channels_fault(&channels, kind), HomeFault::DeviceTable);
            assert_eq!(features_fault(&features, kind), HomeFault::DeviceTable);
        }
    }

    #[test]
    fn an_unknown_channel_is_refused_wherever_it_stands() {
        for text in [
            "use = \"beta\"",
            "use = 1",
            "[class.desktop]\nuse = \"beta\"",
            "[device.other]\nuse = \"beta\"",
        ] {
            assert_eq!(
                channels_fault(&format!("{V1}{text}"), LayerKind::Person),
                HomeFault::UnknownChannel
            );
        }
        assert_eq!(
            channels_fault(
                &format!("{V1}allowed = [\"latest\", \"beta\"]"),
                LayerKind::Organisation
            ),
            HomeFault::UnknownChannel
        );
    }

    #[test]
    fn an_organisation_that_allows_no_channel_is_refused() {
        assert_eq!(
            channels_fault(&format!("{V1}allowed = []"), LayerKind::Organisation),
            HomeFault::NoChannelAllowed
        );
    }

    #[test]
    fn a_known_features_unknown_stage_is_refused_wherever_it_stands() {
        for text in [
            "[features]\nnotes = \"beta\"",
            "[features]\nnotes = true",
            "[class.desktop]\nnotes = \"beta\"",
            "[device.other]\nnotes = \"beta\"",
        ] {
            assert_eq!(
                features_fault(&format!("{V1}{text}"), LayerKind::Person),
                HomeFault::UnknownStage(Feature::Notes)
            );
        }
    }

    #[test]
    fn a_known_key_of_the_wrong_type_is_refused() {
        for text in ["class = 1", "[class]\nmobile = \"latest\"", "device = 1"] {
            let text = format!("{V1}{text}");
            let kind = LayerKind::Person;
            assert!(matches!(
                channels_fault(&text, kind),
                HomeFault::Type { .. }
            ));
            assert!(matches!(
                features_fault(&text, kind),
                HomeFault::Type { .. }
            ));
        }
        for text in ["features = 1", "locked = \"notes\"", "locked = [1]"] {
            let fault = features_fault(&format!("{V1}{text}"), LayerKind::Organisation);
            assert!(matches!(fault, HomeFault::Type { .. }), "{fault:?}");
        }
        for text in [
            "purpose = 1",
            "order = \"first\"",
            "links = 1",
            "links = [1]",
            "[[links]]\ntitle = \"T\"",
            "[[links]]\npath = \"a.md\"",
        ] {
            let fault = card_fault(text);
            assert!(matches!(fault, HomeFault::Type { .. }), "{fault:?}");
        }
    }

    #[test]
    fn a_card_reads_its_purpose_order_and_links() {
        let text = format!(
            "{V1}purpose = \"What it is for.\"\norder = 10\n\
             [[links]]\ntitle = \"Start here\"\npath = \"00-start/README.md\"\n"
        );
        assert_eq!(
            parse_card(&text).expect("card"),
            Card {
                purpose: Some("What it is for.".to_owned()),
                order: 10,
                links: vec![Link {
                    title: "Start here".to_owned(),
                    path: "00-start/README.md".to_owned(),
                }],
            }
        );
        assert_eq!(
            parse_card(V1).expect("an empty card"),
            Card {
                purpose: None,
                order: 100,
                links: Vec::new(),
            }
        );
    }

    #[test]
    fn a_cards_bounds_hold_at_the_limit_and_refuse_one_past_it() {
        // Characters, not bytes.
        let purpose = |count: usize| format!("purpose = \"{}\"\n", "ż".repeat(count));
        assert!(parse_card(&format!("{V1}{}", purpose(280))).is_ok());
        assert_eq!(card_fault(&purpose(281)), HomeFault::PurposeTooLong);

        let title = |count: usize| {
            format!(
                "[[links]]\ntitle = \"{}\"\npath = \"a\"\n",
                "ż".repeat(count)
            )
        };
        assert!(parse_card(&format!("{V1}{}", title(80))).is_ok());
        assert_eq!(card_fault(&title(81)), HomeFault::TitleTooLong);

        let links = |count: usize| "[[links]]\ntitle = \"T\"\npath = \"a\"\n".repeat(count);
        assert!(parse_card(&format!("{V1}{}", links(12))).is_ok());
        assert_eq!(card_fault(&links(13)), HomeFault::TooManyLinks);
    }

    #[test]
    fn a_links_path_must_be_plain_and_relative() {
        for path in [
            "",
            "/",
            "/etc/passwd",
            "../a",
            "a/../b",
            "./a",
            "a//b",
            "a/",
        ] {
            assert_eq!(
                card_fault(&format!("[[links]]\ntitle = \"T\"\npath = \"{path}\"\n")),
                HomeFault::LinkPath,
                "{path}"
            );
        }
    }

    #[test]
    fn for_device_matches_by_id_then_exact_name_then_case_insensitive_name() {
        let mut map = BTreeMap::new();
        map.insert("id-1".to_owned(), "by-id");
        map.insert("Alpha".to_owned(), "by-exact");
        map.insert("beta".to_owned(), "by-lower");
        map.insert(String::new(), "empty");

        let d = |id: &str, name: &str| DeviceFacts {
            id: id.to_owned(),
            name: name.to_owned(),
            class: "desktop".to_owned(),
        };
        assert_eq!(for_device(&map, &d("id-1", "Alpha")), Some(&"by-id"));
        assert_eq!(for_device(&map, &d("other", "Alpha")), Some(&"by-exact"));
        assert_eq!(for_device(&map, &d("other", "ALPHA")), Some(&"by-exact"));
        assert_eq!(for_device(&map, &d("other", "Beta")), Some(&"by-lower"));
        assert_eq!(for_device(&map, &d("", "")), None);
        assert_eq!(for_device(&map, &d("other", "gamma")), None);
    }
}
