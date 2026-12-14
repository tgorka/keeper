//! App-module UI contribution identifiers and static contribution catalogue.

use keeper_runtime_api::{
    CapabilityFlag, Condition, Contributions, DocumentArea, PanelKindDecl, Requirement,
    SettingsCategoryDecl, SettingsSectionContribution, SlotDecl, SlotFill, ViewContribution,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A primary view of the app module; the frontend's `PrimaryView` union is generated from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum PrimaryView {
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
    /// Sync status and controls view.
    Sync,
    /// Files browser view.
    Files,
    /// Notes view.
    Notes,
    /// Knowledge graph view: nodes, their connections and structure.
    Graph,
    /// Agent sessions view.
    Sessions,
    /// Scheduled tasks view.
    Tasks,
    /// Application settings view.
    Settings,
}

impl PrimaryView {
    /// All primary views in declaration order.
    pub const ALL: [Self; 14] = [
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
        Self::Graph,
        Self::Sessions,
        Self::Tasks,
        Self::Settings,
    ];

    /// Kebab-case identifier matching this variant's serialized form.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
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
            Self::Graph => "graph",
            Self::Sessions => "sessions",
            Self::Tasks => "tasks",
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
    /// Device settings section.
    Device,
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
    /// Agent instances settings section.
    AgentInstances,
    /// Always-allowed tools settings section.
    AlwaysAllowed,
    /// Legacy agent rooms settings section.
    OldAgentRooms,
    /// Voice settings section.
    Voice,
    /// Sessions settings section.
    Sessions,
    /// Capture settings section.
    Capture,
    /// Notes search settings section.
    NotesSearch,
    /// Model providers settings section.
    ModelProviders,
    /// Sync settings section.
    Sync,
    /// Tasks settings section.
    Tasks,
    /// Jobs settings section.
    Jobs,
    /// Git sync settings section.
    SyncGit,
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
    pub const ALL: [Self; 30] = [
        Self::Account,
        Self::DeviceName,
        Self::Device,
        Self::Encryption,
        Self::Setup,
        Self::Notifications,
        Self::Background,
        Self::DefaultAgent,
        Self::AgentsServer,
        Self::LocalApi,
        Self::AgentInstances,
        Self::AlwaysAllowed,
        Self::OldAgentRooms,
        Self::Voice,
        Self::Sessions,
        Self::Capture,
        Self::NotesSearch,
        Self::ModelProviders,
        Self::Sync,
        Self::Tasks,
        Self::Jobs,
        Self::SyncGit,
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
            Self::Device => "device",
            Self::Encryption => "encryption",
            Self::Setup => "setup",
            Self::Notifications => "notifications",
            Self::Background => "background",
            Self::DefaultAgent => "default-agent",
            Self::AgentsServer => "agents-server",
            Self::LocalApi => "local-api",
            Self::AgentInstances => "agent-instances",
            Self::AlwaysAllowed => "always-allowed",
            Self::OldAgentRooms => "old-agent-rooms",
            Self::Voice => "voice",
            Self::Sessions => "sessions",
            Self::Capture => "capture",
            Self::NotesSearch => "notes-search",
            Self::ModelProviders => "model-providers",
            Self::Sync => "sync",
            Self::Tasks => "tasks",
            Self::Jobs => "jobs",
            Self::SyncGit => "sync-git",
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
    /// Run panel.
    Run,
}

impl PanelKind {
    /// All panel kinds in declaration order.
    pub const ALL: [Self; 4] = [Self::Note, Self::File, Self::Recording, Self::Run];

    /// Kebab-case identifier matching this variant's serialized form.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::File => "file",
            Self::Recording => "recording",
            Self::Run => "run",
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

/// The modules whose slots the app module fills: `files`, the host of
/// Files' header (story 123.7), optional so a list without it still starts.
pub static REQUIRES: &[Requirement] = &[Requirement {
    module: "files",
    optional: true,
}];

/// The app module's contributions: today's interface, declared on behalf of features that are not modules (MA/AD-10).
pub static CONTRIBUTIONS: Contributions = Contributions {
    view_order: &[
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
        PrimaryView::Graph.id(),
        PrimaryView::Sessions.id(),
        PrimaryView::Tasks.id(),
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
            id: PrimaryView::Inbox.id(),
            title: "Chats",
            icon: "message-square",
            component: None,
            document_area: DocumentArea::None,
            condition: Condition::ALWAYS,
        },
        ViewContribution {
            id: PrimaryView::Archive.id(),
            title: "Archive",
            icon: "archive",
            component: None,
            document_area: DocumentArea::None,
            condition: Condition::ALWAYS,
        },
        ViewContribution {
            id: PrimaryView::Agents.id(),
            title: "Agents",
            icon: "hexagon",
            component: Some(PrimaryView::Agents.id()),
            document_area: DocumentArea::None,
            condition: Condition::ALWAYS,
        },
        ViewContribution {
            id: PrimaryView::Approval.id(),
            title: "Approvals",
            icon: "stamp",
            component: Some(PrimaryView::Approval.id()),
            document_area: DocumentArea::None,
            condition: Condition::ALWAYS,
        },
        ViewContribution {
            id: PrimaryView::Bridges.id(),
            title: "Bridges",
            icon: "cable",
            component: Some(PrimaryView::Bridges.id()),
            document_area: DocumentArea::None,
            condition: Condition::ALWAYS,
        },
        ViewContribution {
            id: PrimaryView::Recording.id(),
            title: "Recording",
            icon: "monitor-dot",
            component: Some(PrimaryView::Recording.id()),
            document_area: DocumentArea::None,
            condition: Condition::on(CapabilityFlag::Recording),
        },
        ViewContribution {
            id: PrimaryView::Recordings.id(),
            title: "Recordings",
            icon: "film",
            component: Some(PrimaryView::Recordings.id()),
            document_area: DocumentArea::None,
            condition: Condition::on(CapabilityFlag::Recording),
        },
        ViewContribution {
            id: PrimaryView::Sync.id(),
            title: "Sync",
            icon: "folder-sync",
            component: Some(PrimaryView::Sync.id()),
            document_area: DocumentArea::None,
            condition: Condition::on(CapabilityFlag::Sync),
        },
        ViewContribution {
            id: PrimaryView::Files.id(),
            title: "Files",
            icon: "folder-tree",
            component: Some(PrimaryView::Files.id()),
            document_area: DocumentArea::Beside,
            condition: Condition::on(CapabilityFlag::Sync),
        },
        ViewContribution {
            id: PrimaryView::Notes.id(),
            title: "Notes",
            icon: "notebook-pen",
            component: Some(PrimaryView::Notes.id()),
            document_area: DocumentArea::None,
            condition: Condition::on(CapabilityFlag::Notes),
        },
        ViewContribution {
            id: PrimaryView::Graph.id(),
            title: "Graph",
            icon: "waypoints",
            component: Some(PrimaryView::Graph.id()),
            document_area: DocumentArea::None,
            condition: Condition::on(CapabilityFlag::Sync),
        },
        ViewContribution {
            id: PrimaryView::Sessions.id(),
            title: "Sessions",
            icon: "flask-conical",
            component: Some(PrimaryView::Sessions.id()),
            document_area: DocumentArea::Beside,
            condition: Condition::on(CapabilityFlag::Sessions),
        },
        ViewContribution {
            id: PrimaryView::Tasks.id(),
            title: "Tasks",
            icon: "calendar-clock",
            component: Some(PrimaryView::Tasks.id()),
            document_area: DocumentArea::BesideWhileHolding,
            condition: Condition::on(CapabilityFlag::Sessions),
        },
        ViewContribution {
            id: PrimaryView::Settings.id(),
            title: "Settings",
            icon: "settings",
            component: Some(PrimaryView::Settings.id()),
            document_area: DocumentArea::None,
            condition: Condition::ALWAYS,
        },
    ],
    categories: &[
        SettingsCategoryDecl {
            id: SettingsCategoryId::Account.id(),
            title: "Account & device",
            sections: &[
                SettingsSectionId::Account.id(),
                SettingsSectionId::DeviceName.id(),
                SettingsSectionId::Device.id(),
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
                SettingsSectionId::AgentInstances.id(),
                SettingsSectionId::AlwaysAllowed.id(),
                SettingsSectionId::OldAgentRooms.id(),
                SettingsSectionId::Voice.id(),
                SettingsSectionId::Sessions.id(),
            ],
        },
        SettingsCategoryDecl {
            id: SettingsCategoryId::Notes.id(),
            title: "Notes",
            sections: &[
                SettingsSectionId::Capture.id(),
                SettingsSectionId::NotesSearch.id(),
                SettingsSectionId::ModelProviders.id(),
            ],
        },
        SettingsCategoryDecl {
            id: SettingsCategoryId::Sync.id(),
            title: "Sync & drives",
            sections: &[
                SettingsSectionId::Sync.id(),
                SettingsSectionId::Tasks.id(),
                SettingsSectionId::Jobs.id(),
                SettingsSectionId::SyncGit.id(),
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
            id: SettingsSectionId::Device.id(),
            category: SettingsCategoryId::Account.id(),
            component: SettingsSectionId::Device.id(),
            condition: Condition::on(CapabilityFlag::Sync),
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
            id: SettingsSectionId::Sessions.id(),
            category: SettingsCategoryId::Agents.id(),
            component: SettingsSectionId::Sessions.id(),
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
            id: SettingsSectionId::ModelProviders.id(),
            category: SettingsCategoryId::Notes.id(),
            component: SettingsSectionId::ModelProviders.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Sync.id(),
            category: SettingsCategoryId::Sync.id(),
            component: SettingsSectionId::Sync.id(),
            condition: Condition::on(CapabilityFlag::Sync),
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Tasks.id(),
            category: SettingsCategoryId::Sync.id(),
            component: SettingsSectionId::Tasks.id(),
            condition: Condition::on(CapabilityFlag::Sync),
        },
        SettingsSectionContribution {
            id: SettingsSectionId::Jobs.id(),
            category: SettingsCategoryId::Sync.id(),
            component: SettingsSectionId::Jobs.id(),
            condition: Condition::ALWAYS,
        },
        SettingsSectionContribution {
            id: SettingsSectionId::SyncGit.id(),
            category: SettingsCategoryId::Sync.id(),
            component: SettingsSectionId::SyncGit.id(),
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
    // Keeper's own actions stay in `keeper_core::palette`.
    actions: &[],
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
        PanelKindDecl {
            id: PanelKind::Run.id(),
            fallback_name: None,
            component: Some(PanelKind::Run.id()),
        },
    ],
    slots: &[
        // The file panel's controls, before fold and close; given `{ profileId, relativePath }`.
        SlotDecl {
            id: PANEL_FILE_ACTIONS_SLOT,
            order: &[EXPORT_FILE_FILL],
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
        assert_eq!(CONTRIBUTIONS.view_order.len(), 14);
        assert_eq!(CONTRIBUTIONS.views.len(), 14);
        assert_eq!(SettingsCategoryId::ALL.len(), 10);
        assert_eq!(CONTRIBUTIONS.category_order.len(), 10);
        assert_eq!(CONTRIBUTIONS.categories.len(), 10);
        assert_eq!(SettingsSectionId::ALL.len(), 30);
        assert_eq!(CONTRIBUTIONS.sections.len(), 30);
        assert_eq!(PanelKind::ALL.len(), 4);
        assert_eq!(CONTRIBUTIONS.panel_kinds.len(), 4);
        // Files' header slot is the files module's since 123.7.
        assert_eq!(CONTRIBUTIONS.slots.len(), 1);
        assert_eq!(CONTRIBUTIONS.fills.len(), 2);
    }
}
