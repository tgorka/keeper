//! App-module UI contribution identifiers and static contribution catalogue.

use keeper_runtime_api::{
    ActionContribution, CapabilityFlag, CommandArgument, CommandContribution, Condition,
    Contributions, DocumentArea, PanelKindDecl, Requirement, SettingsCategoryDecl,
    SettingsSectionContribution, SlotDecl, SlotFill, ViewContribution,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A primary view of the app module; the frontend's `PrimaryView` union is generated from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum PrimaryView {
    /// Home: the drives this person may open, and where to start in each.
    Home,
    /// Active chats inbox.
    Inbox,
    /// Archived chats view.
    Archive,
    /// Agents directory and management view.
    Agents,
    /// Pending approvals view.
    Approval,
    /// Messaging bridges view.
    Bridges,
    /// Active recording controls view.
    Recording,
    /// Saved recordings library view.
    Recordings,
    /// Sync view: the drives this device holds and their sync with the server.
    Sync,
    /// Files browser view.
    Files,
    /// Notes view.
    Notes,
    /// Keeperbook: notebooks of pages one writes on by hand.
    Keeperbook,
    /// Knowledge graph view: nodes, their connections and structure.
    Graph,
    /// Application settings view.
    Settings,
}

impl PrimaryView {
    /// All primary views in declaration order.
    pub const ALL: [Self; 14] = [
        Self::Home,
        Self::Inbox,
        Self::Archive,
        Self::Agents,
        Self::Approval,
        Self::Bridges,
        Self::Recording,
        Self::Recordings,
        Self::Sync,
        Self::Files,
        Self::Notes,
        Self::Keeperbook,
        Self::Graph,
        Self::Settings,
    ];

    /// Kebab-case identifier matching this variant's serialized form.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Inbox => "inbox",
            Self::Archive => "archive",
            Self::Agents => "agents",
            Self::Approval => "approval",
            Self::Bridges => "bridges",
            Self::Recording => "recording",
            Self::Recordings => "recordings",
            Self::Sync => "sync",
            Self::Files => "files",
            Self::Notes => "notes",
            Self::Keeperbook => "keeperbook",
            Self::Graph => "graph",
            Self::Settings => "settings",
        }
    }
}

/// Identifier of a settings section contributed by the app module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum SettingsSectionId {
    /// Account settings section.
    Account,
    /// Device name settings section.
    DeviceName,
    /// Encryption settings section.
    Encryption,
    /// Setup settings section.
    Setup,
    /// Notifications settings section.
    Notifications,
    /// Background and dock settings section.
    Background,
    /// Default agent settings section.
    DefaultAgent,
    /// Agents server settings section.
    AgentsServer,
    /// Local socket settings section (123.4).
    LocalApi,
    /// The companion's settings section (CO/AD-10).
    Companion,
    /// Agent instances settings section.
    AgentInstances,
    /// Always-allowed tools settings section.
    AlwaysAllowed,
    /// Legacy agent rooms settings section.
    OldAgentRooms,
    /// Voice settings section.
    Voice,
    /// Capture settings section.
    Capture,
    /// Notes search settings section.
    NotesSearch,
    /// What each drive leaves out of the search (D-60).
    Search,
    /// Model providers settings section.
    ModelProviders,
    /// Sync settings section.
    Sync,
    /// What each drive follows outside keeper (D-88).
    Connections,
    /// Jobs settings section.
    Jobs,
    /// Recording settings section.
    Recording,
    /// Transcription settings section.
    Transcription,
    /// Keyboard shortcuts settings section.
    Shortcuts,
    /// Privacy settings section.
    Privacy,
    /// Storage settings section.
    Storage,
    /// Diagnostics settings section.
    Diagnostics,
    /// Updates and about settings section.
    About,
    /// Configuration sources settings section.
    ConfigSources,
}

impl SettingsSectionId {
    /// All settings sections in declaration order.
    pub const ALL: [Self; 29] = [
        Self::Account,
        Self::DeviceName,
        Self::Encryption,
        Self::Setup,
        Self::Notifications,
        Self::Background,
        Self::DefaultAgent,
        Self::AgentsServer,
        Self::LocalApi,
        Self::Companion,
        Self::AgentInstances,
        Self::AlwaysAllowed,
        Self::OldAgentRooms,
        Self::Voice,
        Self::Capture,
        Self::NotesSearch,
        Self::Search,
        Self::ModelProviders,
        Self::Sync,
        Self::Connections,
        Self::Jobs,
        Self::Recording,
        Self::Transcription,
        Self::Shortcuts,
        Self::Privacy,
        Self::Storage,
        Self::Diagnostics,
        Self::About,
        Self::ConfigSources,
    ];

    /// Kebab-case identifier matching this variant's serialized form.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::DeviceName => "device-name",
            Self::Encryption => "encryption",
            Self::Setup => "setup",
            Self::Notifications => "notifications",
            Self::Background => "background",
            Self::DefaultAgent => "default-agent",
            Self::AgentsServer => "agents-server",
            Self::LocalApi => "local-api",
            Self::Companion => "companion",
            Self::AgentInstances => "agent-instances",
            Self::AlwaysAllowed => "always-allowed",
            Self::OldAgentRooms => "old-agent-rooms",
            Self::Voice => "voice",
            Self::Capture => "capture",
            Self::NotesSearch => "notes-search",
            Self::Search => "search",
            Self::ModelProviders => "model-providers",
            Self::Sync => "sync",
            Self::Connections => "connections",
            Self::Jobs => "jobs",
            Self::Recording => "recording",
            Self::Transcription => "transcription",
            Self::Shortcuts => "shortcuts",
            Self::Privacy => "privacy",
            Self::Storage => "storage",
            Self::Diagnostics => "diagnostics",
            Self::About => "about",
            Self::ConfigSources => "config-sources",
        }
    }
}

/// Identifier of a settings category contributed by the app module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum SettingsCategoryId {
    /// Account and device category.
    Account,
    /// Notifications and dock category.
    Notifications,
    /// Agents and voice category.
    Agents,
    /// Notes category.
    Notes,
    /// Sync and drives category.
    Sync,
    /// Recording and transcription category.
    Recording,
    /// Keyboard shortcuts category.
    Shortcuts,
    /// Privacy and diagnostics category.
    Privacy,
    /// Updates and about category.
    About,
    /// Advanced category.
    Advanced,
}

impl SettingsCategoryId {
    /// All settings categories in declaration order.
    pub const ALL: [Self; 10] = [
        Self::Account,
        Self::Notifications,
        Self::Agents,
        Self::Notes,
        Self::Sync,
        Self::Recording,
        Self::Shortcuts,
        Self::Privacy,
        Self::About,
        Self::Advanced,
    ];

    /// Kebab-case identifier matching this variant's serialized form.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Notifications => "notifications",
            Self::Agents => "agents",
            Self::Notes => "notes",
            Self::Sync => "sync",
            Self::Recording => "recording",
            Self::Shortcuts => "shortcuts",
            Self::Privacy => "privacy",
            Self::About => "about",
            Self::Advanced => "advanced",
        }
    }
}

/// Identifier of a document-area panel kind contributed by the app module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum PanelKind {
    /// Note panel.
    Note,
    /// File panel.
    File,
    /// Recording panel.
    Recording,
}

impl PanelKind {
    /// All panel kinds in declaration order.
    pub const ALL: [Self; 3] = [Self::Note, Self::File, Self::Recording];

    /// Kebab-case identifier matching this variant's serialized form.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::File => "file",
            Self::Recording => "recording",
        }
    }
}

/// Slot: a file panel's own controls, before fold and close (story 124.3).
pub const PANEL_FILE_ACTIONS_SLOT: &str = "panels/file-actions/v1";

/// Slot: Files' header, acting on the current selection (story 124.3).
/// Declared by the `files` module since it is one (story 123.7, MA/AD-10):
/// the `app` module declares only for features that are not modules.
pub const FILES_SELECTION_ACTIONS_SLOT: &str = "files/selection-actions/v1";

/// Fill: Export… on a file panel; its component id is its own id.
pub const EXPORT_FILE_FILL: &str = "export.file";

/// Fill: Attach to note on Files' selection; its component id is its own id.
pub const ATTACH_TO_NOTE_FILL: &str = "notes.attach-to-note";

/// Slot: what a module says on its node, given to the map as data
/// (graph-modules E03 S1). A node's `keeper:module` picks its fills by their
/// ids: `<module>.view` here, `<module>.create`, `.settings` and `.open` in
/// the three below. All four hand every fill one set of props
/// (`NodeSlotProps` in `src/lib/contributions/nodes.tsx`).
pub const NODE_VIEW_SLOT: &str = "node/view/v1";

/// Slot: what a module can make new on its node.
pub const NODE_CREATE_SLOT: &str = "node/create/v1";

/// Slot: a module's settings, on its node.
pub const NODE_SETTINGS_SLOT: &str = "node/settings/v1";

/// Slot: how a module opens a node; the one of the four that draws.
pub const NODE_OPEN_SLOT: &str = "node/open/v1";

/// Fill: what Recordings says on a node of the module `recordings`; its
/// component id is its own id.
pub const RECORDINGS_VIEW_FILL: &str = "recordings.view";

/// Fill: what the calendar says on a node of the module `calendar` (D-62); its
/// component id is its own id.
pub const CALENDAR_VIEW_FILL: &str = "calendar.view";

/// Fill: the start of a recording on such a node, into the drive the person
/// chooses (graph-modules E03 S3); its component id is its own id.
pub const RECORDINGS_CREATE_FILL: &str = "recordings.create";

/// Fill: what waits in the drives' inboxes, said on a node of the module
/// `inbox` (graph-modules E04 S3); its component id is its own id.
pub const INBOX_VIEW_FILL: &str = "inbox.view";

/// Fill: the settings of recordings on such a node, each with the layer its
/// value comes from (graph-modules E03 S4); its component id is its own id.
pub const RECORDINGS_SETTINGS_FILL: &str = "recordings.settings";

/// Fill: a recording in keeper's own player, beside its transcript (graph-modules
/// E03 S5); its component id is its own id.
pub const RECORDINGS_OPEN_FILL: &str = "recordings.open";

/// Fill: what runs in the person's drives, and what each module below the node
/// of `activity` says in one line (D-82); its component id is its own id, as
/// is that of each of the eight after it.
pub const ACTIVITY_VIEW_FILL: &str = "activity.view";

/// Fill: how each drive stands with its server, on a node of `sync`.
pub const SYNC_VIEW_FILL: &str = "sync.view";

/// Fill: what this device keeps of each drive.
pub const SYNC_SETTINGS_FILL: &str = "sync.settings";

/// Fill: a file that was changed here and at the source it is followed from, its
/// two texts and the choice between them (graph-modules E12 S4, D-95).
pub const SYNC_OPEN_FILL: &str = "sync.open";

/// Fill: what this device uses now, on a node of `devices`.
pub const DEVICES_VIEW_FILL: &str = "devices.view";

/// Fill: this device's name.
pub const DEVICES_SETTINGS_FILL: &str = "devices.settings";

/// Fill: which logs the person's devices have, on a node of `logs` in the
/// person's own drive alone (D-94).
pub const LOGS_VIEW_FILL: &str = "logs.view";

/// Fill: whether this device sends its log, on such a node.
pub const LOGS_SETTINGS_FILL: &str = "logs.settings";

/// Fill: a log opens over the map: its newest lines, as text.
pub const LOGS_OPEN_FILL: &str = "logs.open";

/// Fill: the tokens agents' answers recorded, on a node of `tokens` in the
/// person's own drive (graph-modules E05 S4, D-87).
pub const TOKENS_VIEW_FILL: &str = "tokens.view";

/// Fill: the jobs that run, wait or failed, on a node of `jobs`. Their section
/// of Settings is a press away, so they have no settings of their own.
pub const JOBS_VIEW_FILL: &str = "jobs.view";

/// Fill: what needs the person, on a node of `notifications`.
pub const NOTIFICATIONS_VIEW_FILL: &str = "notifications.view";

/// Fill: the switches of notifications.
pub const NOTIFICATIONS_SETTINGS_FILL: &str = "notifications.settings";

/// Fill: how long each drive keeps old versions and what may go, on a node of
/// `versions`, *Old versions* under `settings` (graph-modules E09 S5, D-97); its
/// component id is its own id, as is that of each of the three after it.
pub const VERSIONS_VIEW_FILL: &str = "versions.view";

/// Fill: the page of one drive: what may go, by which setting, and its owner's
/// start of the removal.
pub const VERSIONS_OPEN_FILL: &str = "versions.open";

/// Fill: the same setting on a node of `media`, whose old versions it is for.
pub const MEDIA_VIEW_FILL: &str = "media.view";

/// Fill: that setting to be changed there, as among the settings of recordings.
pub const MEDIA_SETTINGS_FILL: &str = "media.settings";

/// Fill: the address of what a node stands for outside keeper, where nothing
/// opens it at once (graph-modules E07 S1, D-83). `source` is no module of a
/// drive's: the map asks for it by the node's `$locator`. Its component id is
/// its own id.
pub const SOURCE_OPEN_FILL: &str = "source.open";

/// Fill: a domain room opened over the map (`node/open/v1`, story 6.3, CV/AD-10).
pub const ROOMS_OPEN_FILL: &str = "rooms.open";

/// The modules whose slots the app module fills: `files`, the host of
/// Files' header (story 123.7), optional so a list without it still starts.
pub static REQUIRES: &[Requirement] = &[Requirement {
    module: "files",
    optional: true,
}];

/// The app module's contributions: today's interface, declared on behalf of features that are not modules (MA/AD-10).
pub static CONTRIBUTIONS: Contributions = Contributions {
    view_order: &[
        PrimaryView::Home.id(),
        PrimaryView::Inbox.id(),
        PrimaryView::Archive.id(),
        PrimaryView::Agents.id(),
        PrimaryView::Approval.id(),
        PrimaryView::Bridges.id(),
        PrimaryView::Recording.id(),
        PrimaryView::Recordings.id(),
        PrimaryView::Sync.id(),
        PrimaryView::Files.id(),
        PrimaryView::Notes.id(),
        PrimaryView::Keeperbook.id(),
        PrimaryView::Graph.id(),
        // The graph module's River view (E02-REQ-48): not one of the app's
        // `PrimaryView`s, placed after Graph when the graph module is present.
        "journey",
        PrimaryView::Settings.id(),
    ],
    category_order: &[
        SettingsCategoryId::Account.id(),
        SettingsCategoryId::Notifications.id(),
        SettingsCategoryId::Agents.id(),
        SettingsCategoryId::Notes.id(),
        SettingsCategoryId::Sync.id(),
        SettingsCategoryId::Recording.id(),
        SettingsCategoryId::Shortcuts.id(),
        SettingsCategoryId::Privacy.id(),
        SettingsCategoryId::About.id(),
        SettingsCategoryId::Advanced.id(),
    ],
    views: &[
        ViewContribution {
            id: PrimaryView::Home.id(),
            title: "Home",
            icon: "house",
            component: Some(PrimaryView::Home.id()),
            document_area: DocumentArea::None,
            condition: Condition::ALWAYS,
            web: false,
        },
        ViewContribution {
            id: PrimaryView::Inbox.id(),
            title: "Chats",
            icon: "message-square",
            component: None,
            document_area: DocumentArea::None,
            condition: Condition::ALWAYS,
            web: false,
        },
        ViewContribution {
            id: PrimaryView::Archive.id(),
            title: "Archive",
            icon: "archive",
            component: None,
            document_area: DocumentArea::None,
            condition: Condition::ALWAYS,
            web: false,
        },
        ViewContribution {
            id: PrimaryView::Agents.id(),
            title: "Agents",
            icon: "hexagon",
            component: Some(PrimaryView::Agents.id()),
            document_area: DocumentArea::None,
            condition: Condition::ALWAYS,
            web: false,
        },
        ViewContribution {
            id: PrimaryView::Approval.id(),
            title: "Approvals",
            icon: "stamp",
            component: Some(PrimaryView::Approval.id()),
            document_area: DocumentArea::None,
            condition: Condition::ALWAYS,
            web: false,
        },
        ViewContribution {
            id: PrimaryView::Bridges.id(),
            title: "Bridges",
            icon: "cable",
            component: Some(PrimaryView::Bridges.id()),
            document_area: DocumentArea::None,
            condition: Condition::ALWAYS,
            web: false,
        },
        ViewContribution {
            id: PrimaryView::Recording.id(),
            title: "Recording",
            icon: "monitor-dot",
            component: Some(PrimaryView::Recording.id()),
            document_area: DocumentArea::None,
            condition: Condition::on(CapabilityFlag::Recording),
            web: false,
        },
        ViewContribution {
            id: PrimaryView::Recordings.id(),
            title: "Recordings",
            icon: "film",
            component: Some(PrimaryView::Recordings.id()),
            document_area: DocumentArea::None,
            condition: Condition::on(CapabilityFlag::Recording),
            web: false,
        },
        ViewContribution {
            id: PrimaryView::Sync.id(),
            title: "Sync",
            icon: "folder-sync",
            component: Some(PrimaryView::Sync.id()),
            document_area: DocumentArea::None,
            condition: Condition::ALWAYS,
            web: false,
        },
        ViewContribution {
            id: PrimaryView::Files.id(),
            title: "Files",
            icon: "folder-tree",
            component: Some(PrimaryView::Files.id()),
            document_area: DocumentArea::Beside,
            condition: Condition::ALWAYS,
            web: false,
        },
        ViewContribution {
            id: PrimaryView::Notes.id(),
            title: "Notes",
            icon: "notebook-pen",
            component: Some(PrimaryView::Notes.id()),
            document_area: DocumentArea::None,
            condition: Condition::on(CapabilityFlag::Notes),
            web: false,
        },
        ViewContribution {
            id: PrimaryView::Keeperbook.id(),
            title: "Keeperbook",
            icon: "library",
            component: Some(PrimaryView::Keeperbook.id()),
            document_area: DocumentArea::None,
            condition: Condition::on(CapabilityFlag::Notes),
            web: false,
        },
        ViewContribution {
            id: PrimaryView::Graph.id(),
            title: "Graph",
            icon: "waypoints",
            component: Some(PrimaryView::Graph.id()),
            document_area: DocumentArea::None,
            condition: Condition::on(CapabilityFlag::GraphView),
            web: false,
        },
        ViewContribution {
            id: PrimaryView::Settings.id(),
            title: "Settings",
            icon: "settings",
            component: Some(PrimaryView::Settings.id()),
            document_area: DocumentArea::None,
            condition: Condition::ALWAYS,
            web: false,
        },
    ],
    categories: &[
        SettingsCategoryDecl {
            id: SettingsCategoryId::Account.id(),
            title: "Account & device",
            sections: &[
                SettingsSectionId::Account.id(),
                SettingsSectionId::DeviceName.id(),
                SettingsSectionId::Encryption.id(),
                SettingsSectionId::Setup.id(),
            ],
        },
        SettingsCategoryDecl {
            id: SettingsCategoryId::Notifications.id(),
            title: "Notifications & dock",
            sections: &[
                SettingsSectionId::Notifications.id(),
                SettingsSectionId::Background.id(),
            ],
        },
        SettingsCategoryDecl {
            id: SettingsCategoryId::Agents.id(),
            title: "Agents & voice",
            sections: &[
                SettingsSectionId::DefaultAgent.id(),
                SettingsSectionId::AgentsServer.id(),
                SettingsSectionId::LocalApi.id(),
                SettingsSectionId::Companion.id(),
                SettingsSectionId::AgentInstances.id(),
                SettingsSectionId::AlwaysAllowed.id(),
                SettingsSectionId::OldAgentRooms.id(),
                SettingsSectionId::Voice.id(),
            ],
        },
        SettingsCategoryDecl {
            id: SettingsCategoryId::Notes.id(),
            title: "Notes",
            sections: &[
                SettingsSectionId::Capture.id(),
                SettingsSectionId::NotesSearch.id(),
                SettingsSectionId::Search.id(),
                SettingsSectionId::ModelProviders.id(),
            ],
        },
        SettingsCategoryDecl {
            id: SettingsCategoryId::Sync.id(),
            title: "Sync & drives",
            sections: &[
                SettingsSectionId::Sync.id(),
                SettingsSectionId::Connections.id(),
                SettingsSectionId::Jobs.id(),
            ],
        },
        SettingsCategoryDecl {
            id: SettingsCategoryId::Recording.id(),
            title: "Recording & transcription",
            sections: &[
                SettingsSectionId::Recording.id(),
                SettingsSectionId::Transcription.id(),
            ],
        },
        SettingsCategoryDecl {
            id: SettingsCategoryId::Shortcuts.id(),
            title: "Shortcuts",
            sections: &[SettingsSectionId::Shortcuts.id()],
        },
        SettingsCategoryDecl {
            id: SettingsCategoryId::Privacy.id(),
            title: "Privacy & diagnostics",
            sections: &[
                SettingsSectionId::Privacy.id(),
                SettingsSectionId::Storage.id(),
                SettingsSectionId::Diagnostics.id(),
            ],
        },
        SettingsCategoryDecl {
            id: SettingsCategoryId::About.id(),
            title: "Updates & about",
            sections: &[SettingsSectionId::About.id()],
        },
        SettingsCategoryDecl {
            id: SettingsCategoryId::Advanced.id(),
            title: "Advanced",
            sections: &[SettingsSectionId::ConfigSources.id()],
        },
    ],
    sections: &[
        SettingsSectionContribution {
            id: SettingsSectionId::Account.id(),
            category: SettingsCategoryId::Account.id(),
            component: SettingsSectionId::Account.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::DeviceName.id(),
            category: SettingsCategoryId::Account.id(),
            component: SettingsSectionId::DeviceName.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Encryption.id(),
            category: SettingsCategoryId::Account.id(),
            component: SettingsSectionId::Encryption.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Setup.id(),
            category: SettingsCategoryId::Account.id(),
            component: SettingsSectionId::Setup.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Notifications.id(),
            category: SettingsCategoryId::Notifications.id(),
            component: SettingsSectionId::Notifications.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Background.id(),
            category: SettingsCategoryId::Notifications.id(),
            component: SettingsSectionId::Background.id(),
            condition: Condition::DESKTOP,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::DefaultAgent.id(),
            category: SettingsCategoryId::Agents.id(),
            component: SettingsSectionId::DefaultAgent.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::AgentsServer.id(),
            category: SettingsCategoryId::Agents.id(),
            component: SettingsSectionId::AgentsServer.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::LocalApi.id(),
            category: SettingsCategoryId::Agents.id(),
            component: SettingsSectionId::LocalApi.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Companion.id(),
            category: SettingsCategoryId::Agents.id(),
            component: SettingsSectionId::Companion.id(),
            condition: Condition::DESKTOP,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::AgentInstances.id(),
            category: SettingsCategoryId::Agents.id(),
            component: SettingsSectionId::AgentInstances.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::AlwaysAllowed.id(),
            category: SettingsCategoryId::Agents.id(),
            component: SettingsSectionId::AlwaysAllowed.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::OldAgentRooms.id(),
            category: SettingsCategoryId::Agents.id(),
            component: SettingsSectionId::OldAgentRooms.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Voice.id(),
            category: SettingsCategoryId::Agents.id(),
            component: SettingsSectionId::Voice.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Capture.id(),
            category: SettingsCategoryId::Notes.id(),
            component: SettingsSectionId::Capture.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::NotesSearch.id(),
            category: SettingsCategoryId::Notes.id(),
            component: SettingsSectionId::NotesSearch.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Search.id(),
            category: SettingsCategoryId::Notes.id(),
            component: SettingsSectionId::Search.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::ModelProviders.id(),
            category: SettingsCategoryId::Notes.id(),
            component: SettingsSectionId::ModelProviders.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Sync.id(),
            category: SettingsCategoryId::Sync.id(),
            component: SettingsSectionId::Sync.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Connections.id(),
            category: SettingsCategoryId::Sync.id(),
            component: SettingsSectionId::Connections.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Jobs.id(),
            category: SettingsCategoryId::Sync.id(),
            component: SettingsSectionId::Jobs.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Recording.id(),
            category: SettingsCategoryId::Recording.id(),
            component: SettingsSectionId::Recording.id(),
            condition: Condition::on(CapabilityFlag::Recording),
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Transcription.id(),
            category: SettingsCategoryId::Recording.id(),
            component: SettingsSectionId::Transcription.id(),
            condition: Condition::on(CapabilityFlag::Transcription),
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Shortcuts.id(),
            category: SettingsCategoryId::Shortcuts.id(),
            component: SettingsSectionId::Shortcuts.id(),
            condition: Condition::on(CapabilityFlag::GlobalHotkey),
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Privacy.id(),
            category: SettingsCategoryId::Privacy.id(),
            component: SettingsSectionId::Privacy.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Storage.id(),
            category: SettingsCategoryId::Privacy.id(),
            component: SettingsSectionId::Storage.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Diagnostics.id(),
            category: SettingsCategoryId::Privacy.id(),
            component: SettingsSectionId::Diagnostics.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::About.id(),
            category: SettingsCategoryId::About.id(),
            component: SettingsSectionId::About.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::ConfigSources.id(),
            category: SettingsCategoryId::Advanced.id(),
            component: SettingsSectionId::ConfigSources.id(),
            condition: Condition::ALWAYS,
        },
    ],
    // Navigation actions for app views not already listed in `keeper_core::palette`
    // (all-in-river E01-REQ-10), each gated with the exact `Condition` of its
    // `ViewContribution`. `open-notes` advertises `⌘6` (`Alt+6` on Linux, safely
    // outside the River's `Alt+1..5` flags), matching `use-notes-shortcut.ts`; the
    // rest carry `shortcut: None` because no shipped JS hook binds them.
    actions: &[
        ActionContribution {
            id: "open-home",
            title: "Open Home",
            category: "Navigation",
            keywords: &["home", "drives", "start"],
            shortcut: None,
            requires_open_chat: false,
            toggle_group: None,
            condition: Condition::ALWAYS,
        },
        ActionContribution {
            id: "open-agents",
            title: "Open Agents",
            category: "Navigation",
            keywords: &["agents", "sessions", "ai"],
            shortcut: None,
            requires_open_chat: false,
            toggle_group: None,
            condition: Condition::ALWAYS,
        },
        ActionContribution {
            id: "open-sync",
            title: "Open Sync",
            category: "Navigation",
            keywords: &["sync", "drives", "replication"],
            shortcut: None,
            requires_open_chat: false,
            toggle_group: None,
            condition: Condition::ALWAYS,
        },
        ActionContribution {
            id: "open-files",
            title: "Open Files",
            category: "Navigation",
            keywords: &["files", "folders", "documents"],
            shortcut: None,
            requires_open_chat: false,
            toggle_group: None,
            condition: Condition::ALWAYS,
        },
        ActionContribution {
            id: "open-notes",
            title: "Open Notes",
            category: "Navigation",
            keywords: &["notes", "vault", "markdown"],
            shortcut: Some("⌘6"),
            requires_open_chat: false,
            toggle_group: None,
            condition: Condition::on(CapabilityFlag::Notes),
        },
        ActionContribution {
            id: "open-keeperbook",
            title: "Open Keeperbook",
            category: "Navigation",
            keywords: &["keeperbook", "notebooks", "handwriting", "ink"],
            shortcut: None,
            requires_open_chat: false,
            toggle_group: None,
            condition: Condition::on(CapabilityFlag::Notes),
        },
        ActionContribution {
            id: "open-graph",
            title: "Open Graph",
            category: "Navigation",
            keywords: &["graph", "knowledge", "nodes"],
            shortcut: None,
            requires_open_chat: false,
            toggle_group: None,
            condition: Condition::on(CapabilityFlag::GraphView),
        },
        ActionContribution {
            id: "open-settings",
            title: "Open Settings",
            category: "Navigation",
            keywords: &["settings", "preferences", "config"],
            shortcut: None,
            requires_open_chat: false,
            toggle_group: None,
            condition: Condition::ALWAYS,
        },
    ],
    panel_kinds: &[
        PanelKindDecl {
            id: PanelKind::Note.id(),
            fallback_name: Some("Note"),
            component: Some(PanelKind::Note.id()),
        },
        PanelKindDecl {
            id: PanelKind::File.id(),
            fallback_name: None,
            component: Some(PanelKind::File.id()),
        },
        PanelKindDecl {
            id: PanelKind::Recording.id(),
            fallback_name: Some("Recording"),
            component: None,
        },
    ],
    slots: &[
        // The file panel's controls, before fold and close; given `{ profileId, relativePath }`.
        SlotDecl {
            id: PANEL_FILE_ACTIONS_SLOT,
            agents: false,
            order: &[EXPORT_FILE_FILL],
        },
        // A node's four, declared here because neither the map nor a feature
        // that stands on it is a module of the runtime.
        SlotDecl {
            id: NODE_VIEW_SLOT,
            agents: false,
            order: &[
                RECORDINGS_VIEW_FILL,
                CALENDAR_VIEW_FILL,
                INBOX_VIEW_FILL,
                ACTIVITY_VIEW_FILL,
                SYNC_VIEW_FILL,
                DEVICES_VIEW_FILL,
                TOKENS_VIEW_FILL,
                JOBS_VIEW_FILL,
                NOTIFICATIONS_VIEW_FILL,
                LOGS_VIEW_FILL,
                MEDIA_VIEW_FILL,
                VERSIONS_VIEW_FILL,
            ],
        },
        SlotDecl {
            id: NODE_CREATE_SLOT,
            agents: false,
            order: &[RECORDINGS_CREATE_FILL],
        },
        SlotDecl {
            id: NODE_SETTINGS_SLOT,
            agents: false,
            order: &[
                RECORDINGS_SETTINGS_FILL,
                SYNC_SETTINGS_FILL,
                DEVICES_SETTINGS_FILL,
                NOTIFICATIONS_SETTINGS_FILL,
                LOGS_SETTINGS_FILL,
                MEDIA_SETTINGS_FILL,
            ],
        },
        SlotDecl {
            id: NODE_OPEN_SLOT,
            agents: false,
            order: &[
                RECORDINGS_OPEN_FILL,
                LOGS_OPEN_FILL,
                ROOMS_OPEN_FILL,
                SOURCE_OPEN_FILL,
                SYNC_OPEN_FILL,
                VERSIONS_OPEN_FILL,
            ],
        },
    ],
    fills: &[
        SlotFill {
            id: EXPORT_FILE_FILL,
            slot: PANEL_FILE_ACTIONS_SLOT,
            component: EXPORT_FILE_FILL,
            condition: Condition::ALWAYS,
        },
        // Renders nothing without an open vault: the vault rule is notes' own.
        SlotFill {
            id: ATTACH_TO_NOTE_FILL,
            slot: FILES_SELECTION_ACTIONS_SLOT,
            component: ATTACH_TO_NOTE_FILL,
            condition: Condition::ALWAYS,
        },
        // Always: it says by itself what this device can record and holds.
        SlotFill {
            id: RECORDINGS_VIEW_FILL,
            slot: NODE_VIEW_SLOT,
            component: RECORDINGS_VIEW_FILL,
            condition: Condition::ALWAYS,
        },
        // Always: without a node of its module it is not on this device.
        SlotFill {
            id: CALENDAR_VIEW_FILL,
            slot: NODE_VIEW_SLOT,
            component: CALENDAR_VIEW_FILL,
            condition: Condition::ALWAYS,
        },
        // Always, as its view: where nothing can be recorded it says why.
        SlotFill {
            id: RECORDINGS_CREATE_FILL,
            slot: NODE_CREATE_SLOT,
            component: RECORDINGS_CREATE_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: INBOX_VIEW_FILL,
            slot: NODE_VIEW_SLOT,
            component: INBOX_VIEW_FILL,
            condition: Condition::ALWAYS,
        },
        // Always: a setting that only some devices follow says so by itself.
        SlotFill {
            id: RECORDINGS_SETTINGS_FILL,
            slot: NODE_SETTINGS_SLOT,
            component: RECORDINGS_SETTINGS_FILL,
            condition: Condition::ALWAYS,
        },
        // Always: each of what keeper does says by itself what this device has of it,
        // and stands on a stone of its own where no drive has its node (D-82).
        SlotFill {
            id: ACTIVITY_VIEW_FILL,
            slot: NODE_VIEW_SLOT,
            component: ACTIVITY_VIEW_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: SYNC_VIEW_FILL,
            slot: NODE_VIEW_SLOT,
            component: SYNC_VIEW_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: SYNC_SETTINGS_FILL,
            slot: NODE_SETTINGS_SLOT,
            component: SYNC_SETTINGS_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: DEVICES_VIEW_FILL,
            slot: NODE_VIEW_SLOT,
            component: DEVICES_VIEW_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: DEVICES_SETTINGS_FILL,
            slot: NODE_SETTINGS_SLOT,
            component: DEVICES_SETTINGS_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: TOKENS_VIEW_FILL,
            slot: NODE_VIEW_SLOT,
            component: TOKENS_VIEW_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: JOBS_VIEW_FILL,
            slot: NODE_VIEW_SLOT,
            component: JOBS_VIEW_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: NOTIFICATIONS_VIEW_FILL,
            slot: NODE_VIEW_SLOT,
            component: NOTIFICATIONS_VIEW_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: NOTIFICATIONS_SETTINGS_FILL,
            slot: NODE_SETTINGS_SLOT,
            component: NOTIFICATIONS_SETTINGS_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: LOGS_VIEW_FILL,
            slot: NODE_VIEW_SLOT,
            component: LOGS_VIEW_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: LOGS_SETTINGS_FILL,
            slot: NODE_SETTINGS_SLOT,
            component: LOGS_SETTINGS_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: LOGS_OPEN_FILL,
            slot: NODE_OPEN_SLOT,
            component: LOGS_OPEN_FILL,
            condition: Condition::ALWAYS,
        },
        // Always: a recording listed here plays here, or says what is missing.
        SlotFill {
            id: RECORDINGS_OPEN_FILL,
            slot: NODE_OPEN_SLOT,
            component: RECORDINGS_OPEN_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: MEDIA_VIEW_FILL,
            slot: NODE_VIEW_SLOT,
            component: MEDIA_VIEW_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: MEDIA_SETTINGS_FILL,
            slot: NODE_SETTINGS_SLOT,
            component: MEDIA_SETTINGS_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: VERSIONS_VIEW_FILL,
            slot: NODE_VIEW_SLOT,
            component: VERSIONS_VIEW_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: VERSIONS_OPEN_FILL,
            slot: NODE_OPEN_SLOT,
            component: VERSIONS_OPEN_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: SOURCE_OPEN_FILL,
            slot: NODE_OPEN_SLOT,
            component: SOURCE_OPEN_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: SYNC_OPEN_FILL,
            slot: NODE_OPEN_SLOT,
            component: SYNC_OPEN_FILL,
            condition: Condition::ALWAYS,
        },
        SlotFill {
            id: ROOMS_OPEN_FILL,
            slot: NODE_OPEN_SLOT,
            component: ROOMS_OPEN_FILL,
            condition: Condition::ALWAYS,
        },
    ],
    commands: &[
        CommandContribution {
            module: "recordings",
            action: "new",
            aliases: &["recording", "/recording"],
            argument: CommandArgument::Drive,
        },
        CommandContribution {
            module: "app",
            action: "nixi",
            aliases: &["/nixi"],
            argument: CommandArgument::Text,
        },
    ],
};

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn assert_enum_ids<T: Copy + Serialize>(all: &[T], id_of: fn(T) -> &'static str) {
        let mut seen = HashSet::with_capacity(all.len());
        for &variant in all {
            let id = id_of(variant);
            assert!(seen.insert(id), "duplicate id: {id}");
            assert_eq!(
                serde_json::to_value(variant).ok(),
                Some(serde_json::Value::String(id.to_owned())),
                "serde representation does not match id() for {id}",
            );
        }
    }

    #[test]
    fn enum_ids_match_serde_and_are_unique() {
        assert_enum_ids(&PrimaryView::ALL, PrimaryView::id);
        assert_enum_ids(&SettingsSectionId::ALL, SettingsSectionId::id);
        assert_enum_ids(&SettingsCategoryId::ALL, SettingsCategoryId::id);
        assert_enum_ids(&PanelKind::ALL, PanelKind::id);
    }

    #[test]
    fn every_section_belongs_to_exactly_one_matching_category() {
        for section in CONTRIBUTIONS.sections {
            let mut owners = Vec::new();
            for cat in CONTRIBUTIONS.categories {
                for &listed in cat.sections {
                    if listed == section.id {
                        owners.push(cat.id);
                    }
                }
            }
            assert_eq!(
                owners,
                vec![section.category],
                "section `{}` expected once in category `{}`, found in {owners:?}",
                section.id,
                section.category,
            );
        }

        let section_ids: HashSet<&str> = CONTRIBUTIONS.sections.iter().map(|s| s.id).collect();
        for cat in CONTRIBUTIONS.categories {
            for &id in cat.sections {
                assert!(
                    section_ids.contains(id),
                    "category `{}` references unknown section `{id}`",
                    cat.id,
                );
            }
        }
    }

    #[test]
    fn contribution_counts_match_expected_totals() {
        assert_eq!(PrimaryView::ALL.len(), 14);
        // The app's fourteen and the graph module's River view.
        assert_eq!(CONTRIBUTIONS.view_order.len(), 15);
        assert_eq!(CONTRIBUTIONS.views.len(), 14);
        assert_eq!(SettingsCategoryId::ALL.len(), 10);
        assert_eq!(CONTRIBUTIONS.category_order.len(), 10);
        assert_eq!(CONTRIBUTIONS.categories.len(), 10);
        assert_eq!(SettingsSectionId::ALL.len(), 29);
        assert_eq!(CONTRIBUTIONS.sections.len(), 29);
        assert_eq!(PanelKind::ALL.len(), 3);
        assert_eq!(CONTRIBUTIONS.panel_kinds.len(), 3);
        // Files' header slot is the files module's since 123.7; a node has four.
        assert_eq!(CONTRIBUTIONS.slots.len(), 5);
        // A file's export and attach, what Recordings, the Calendar and Inbox say on a node, a new recording,
        // the settings of recordings, how one opens, the address of what is outside keeper, and a file in two
        // texts; what keeper does: seven views, four settings, and how a log opens; old versions: two
        // views, a page, a setting; and how a room opens.
        assert_eq!(CONTRIBUTIONS.fills.len(), 27);
        assert_eq!(CONTRIBUTIONS.actions.len(), 8);
        assert_eq!(CONTRIBUTIONS.commands.len(), 2);
    }

    #[test]
    fn contributed_navigation_actions_match_their_view_conditions() {
        let mut seen = HashSet::new();
        for action in CONTRIBUTIONS.actions {
            assert!(seen.insert(action.id), "duplicate action id: {}", action.id);
            assert_eq!(action.category, "Navigation", "{}", action.id);
            let expected_shortcut = (action.id == "open-notes").then_some("⌘6");
            assert_eq!(action.shortcut, expected_shortcut, "{}", action.id);
            let view_id = action
                .id
                .strip_prefix("open-")
                .expect("navigation action id starts with open-");
            let view = CONTRIBUTIONS
                .views
                .iter()
                .find(|v| v.id == view_id)
                .unwrap_or_else(|| panic!("no view matching {}", action.id));
            assert_eq!(
                action.condition, view.condition,
                "condition mismatch for {}",
                action.id
            );
        }
    }

    /// E03-REQ-01, E03-REQ-03: a node's four slots take modules' fills alone,
    /// and each fill is named by the `keeper:module` it draws and by its slot.
    /// `source` is no drive's module ([`SOURCE_OPEN_FILL`]) and is named alike.
    #[test]
    fn a_node_has_four_slots_and_its_module_names_their_fills() {
        let node: Vec<&SlotDecl> = CONTRIBUTIONS
            .slots
            .iter()
            .filter(|slot| slot.id.starts_with("node/"))
            .collect();
        let ids: Vec<&str> = node.iter().map(|slot| slot.id).collect();
        assert_eq!(
            ids,
            [
                "node/view/v1",
                "node/create/v1",
                "node/settings/v1",
                "node/open/v1"
            ],
        );
        assert!(node.iter().all(|slot| !slot.agents));
        let fills: Vec<&SlotFill> = CONTRIBUTIONS
            .fills
            .iter()
            .filter(|fill| ids.contains(&fill.slot))
            .collect();
        assert!(!fills.is_empty());
        for fill in fills {
            let (module, place) = fill.id.split_once('.').expect("<module>.<place>");
            assert_eq!(fill.slot, format!("node/{place}/v1"), "{}", fill.id);
            // The contract's grammar of a `keeper:module`.
            assert!(
                module.starts_with(|c: char| c.is_ascii_lowercase())
                    && module
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
                "{}",
                fill.id,
            );
        }
    }
}
