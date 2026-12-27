//! What a module adds to the interface, declared as data beside its
//! operations (MA/AD-9, FR-E124-1; story 124.1).
//!
//! A module's [`Contributions`] name its views, its settings categories and
//! sections, its actions, its panel kinds, the slots it hosts and its fills
//! of other modules' slots — every one `&'static` data, checked by
//! `keeper-runtime` when a binary starts (FR-E124-2) and carried to the
//! frontend in one [`ShellRegistryVm`]. Order belongs to the host: an
//! ordered list of ids it declares, with ids it does not name after the
//! named ones, by id. There are no priority numbers.
//!
//! A contribution's [`Condition`] is evaluated where it is drawn — in the
//! frontend against the live capability mirror, and for actions in the
//! shell, per call — never once at fetch.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One flag of keeper's `CapabilitiesVm`, by name: a contract crate may not
/// depend on `keeper-core`, so the flag is named here, and the frontend
/// asserts at type-check time that this union equals `keyof CapabilitiesVm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum CapabilityFlag {
    TrayIcon,
    GlobalHotkey,
    LaunchAtLogin,
    InAppUpdater,
    NativeMenuBar,
    BridgeSidecar,
    RevealInFileManager,
    ShareOut,
    Recording,
    Notes,
    OverlayTitleBar,
    Transcription,
    CompanionInside,
    GraphView,
}

impl CapabilityFlag {
    /// Every flag, in `CapabilitiesVm`'s field order.
    pub const ALL: [Self; 14] = [
        Self::TrayIcon,
        Self::GlobalHotkey,
        Self::LaunchAtLogin,
        Self::InAppUpdater,
        Self::NativeMenuBar,
        Self::BridgeSidecar,
        Self::RevealInFileManager,
        Self::ShareOut,
        Self::Recording,
        Self::Notes,
        Self::OverlayTitleBar,
        Self::Transcription,
        Self::CompanionInside,
        Self::GraphView,
    ];
}

/// The one tier a condition may name: not the reduced (phone) tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Desktop {
    Desktop,
}

/// When a contribution may exist on this build: one optional capability
/// flag and an optional desktop tier, both required when both are set. No
/// `or`, no negation, no expression language. No condition: always present.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Condition {
    pub capability: Option<CapabilityFlag>,
    pub tier: Option<Desktop>,
}

impl Condition {
    /// Present on every build.
    pub const ALWAYS: Self = Self {
        capability: None,
        tier: None,
    };
    /// Present on the desktop tier only.
    pub const DESKTOP: Self = Self {
        capability: None,
        tier: Some(Desktop::Desktop),
    };

    /// Present where `flag` is on.
    #[must_use]
    pub const fn on(flag: CapabilityFlag) -> Self {
        Self {
            capability: Some(flag),
            tier: None,
        }
    }

    /// Whether the condition holds, given each flag's value and whether this
    /// is the desktop tier.
    pub fn holds(&self, flag: impl Fn(CapabilityFlag) -> bool, desktop: bool) -> bool {
        self.capability.is_none_or(flag) && (self.tier.is_none() || desktop)
    }
}

/// Whether the panel strip sits beside a view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum DocumentArea {
    Beside,
    /// Beside the view only while the strip holds a panel.
    BesideWhileHolding,
    None,
}

/// A primary view: a sidebar row and what it switches to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewContribution {
    pub id: &'static str,
    pub title: &'static str,
    /// The icon's id (a lucide icon name in kebab case).
    pub icon: &'static str,
    /// The frontend component that draws it; `None` for the shell's own chat
    /// windows.
    pub component: Option<&'static str>,
    pub document_area: DocumentArea,
    pub condition: Condition,
    /// Whether the view runs in keeper's Web UI too (KD/AD-6): `false` for
    /// every view that needs a platform port (voice, recording, files on
    /// disk) or shows agent surfaces.
    pub web: bool,
}

/// A settings category: its title and the host order of its sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsCategoryDecl {
    pub id: &'static str,
    pub title: &'static str,
    /// Section ids in the order they render; sections it does not name come
    /// after them, by id.
    pub sections: &'static [&'static str],
}

/// A settings section, placed in a declared category.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsSectionContribution {
    pub id: &'static str,
    pub category: &'static str,
    pub component: &'static str,
    pub condition: Condition,
}

/// An action, in the palette registry's own shape (`PaletteActionVm`), with
/// a [`Condition`] in place of `requires_recording`. It joins the palette,
/// the cheat sheet and the native menu — never the tray.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionContribution {
    pub id: &'static str,
    pub title: &'static str,
    pub category: &'static str,
    pub keywords: &'static [&'static str],
    pub shortcut: Option<&'static str>,
    pub requires_open_chat: bool,
    pub toggle_group: Option<&'static str>,
    pub condition: Condition,
}

/// A kind of thing a panel shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelKindDecl {
    pub id: &'static str,
    /// What the panel is called when its target names nothing better.
    pub fallback_name: Option<&'static str>,
    /// `None`: the host says it cannot show this kind yet.
    pub component: Option<&'static str>,
}

/// A place the declaring module hosts, whose content it does not choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotDecl {
    /// `<host module>/<place>/v<n>`: a change to what a slot hands its fills
    /// is a new version.
    pub id: &'static str,
    /// Whether an agent's A2UI surface may ask for this slot (RJ/AD-7): a
    /// place keeper draws one agent surface in, inside its own chrome. A
    /// slot without it hosts only modules' fills, and the a2ui store
    /// refuses a surface that names it (`a2ui_slot`).
    pub agents: bool,
    /// Fill ids in the order they render; fills it does not name come after
    /// them, by id.
    pub order: &'static [&'static str],
}

/// What a module puts into a slot (its own or one of a module it requires).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotFill {
    pub id: &'static str,
    pub slot: &'static str,
    pub component: &'static str,
    pub condition: Condition,
}

/// What follows a command in the river's search bar (epic-commands, CV/AD-6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum CommandArgument {
    /// Takes no argument (`cypher`, `graph::cypher`).
    None,
    /// Optional drive suffix (`module::action[::drive]`, e.g. `recordings::new[::drive]`).
    Drive,
    /// Draft text after a conversation command (`/name <text>`, e.g. `/nixi <text>`).
    Text,
}

/// A command declared in the compiled manifest (epic-commands, CV/AD-6):
/// grammar `module::action[::drive]`, and `/name text` for conversations.
/// Never read from a drive; a node only decides which drives Tab offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandContribution {
    pub module: &'static str,
    pub action: &'static str,
    pub aliases: &'static [&'static str],
    pub argument: CommandArgument,
}

/// Everything one module adds to the interface.
///
/// The host lists of views and categories (`view_order`,
/// `category_order`) are the `app` module's: any other module that declares
/// one is refused at start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contributions {
    pub view_order: &'static [&'static str],
    pub category_order: &'static [&'static str],
    pub views: &'static [ViewContribution],
    pub categories: &'static [SettingsCategoryDecl],
    pub sections: &'static [SettingsSectionContribution],
    pub actions: &'static [ActionContribution],
    pub panel_kinds: &'static [PanelKindDecl],
    pub slots: &'static [SlotDecl],
    pub fills: &'static [SlotFill],
    pub commands: &'static [CommandContribution],
}

impl Contributions {
    /// A module that adds nothing to the interface.
    pub const NONE: Self = Self {
        view_order: &[],
        category_order: &[],
        views: &[],
        categories: &[],
        sections: &[],
        actions: &[],
        panel_kinds: &[],
        slots: &[],
        fills: &[],
        commands: &[],
    };
}

/// A present view, as the frontend receives it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RegistryViewVm {
    pub id: String,
    pub module: String,
    pub title: String,
    pub icon: String,
    pub component: Option<String>,
    pub document_area: DocumentArea,
    pub condition: Condition,
    /// Whether the view runs in keeper's Web UI too (KD/AD-6); absent in an
    /// older registry, which reads `false`.
    #[serde(default)]
    pub web: bool,
}

/// A present settings section.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RegistrySectionVm {
    pub id: String,
    pub module: String,
    pub component: String,
    pub condition: Condition,
}

/// A present settings category with its sections, in host order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RegistryCategoryVm {
    pub id: String,
    pub module: String,
    pub title: String,
    pub sections: Vec<RegistrySectionVm>,
}

/// A present panel kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RegistryPanelKindVm {
    pub id: String,
    pub module: String,
    pub fallback_name: Option<String>,
    pub component: Option<String>,
}

/// A present fill of one slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RegistryFillVm {
    pub id: String,
    pub module: String,
    pub component: String,
    pub condition: Condition,
}

/// A present slot with its fills, in host order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RegistrySlotVm {
    pub id: String,
    pub module: String,
    pub fills: Vec<RegistryFillVm>,
}

/// A present bar command, as the frontend receives it (epic-commands, CV/AD-6).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RegistryCommandVm {
    /// The runtime module whose manifest declared this command.
    pub declared_by: String,
    pub module: String,
    pub action: String,
    pub aliases: Vec<String>,
    pub argument: CommandArgument,
}

/// What the present modules add to the interface, in host order, with each
/// contribution's condition for the frontend to evaluate. Built only by the
/// app's `shell_registry` command (and the test that writes its snapshot).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ShellRegistryVm {
    pub views: Vec<RegistryViewVm>,
    pub categories: Vec<RegistryCategoryVm>,
    pub panel_kinds: Vec<RegistryPanelKindVm>,
    pub slots: Vec<RegistrySlotVm>,
    #[serde(default)]
    pub commands: Vec<RegistryCommandVm>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_condition_needs_both_of_its_parts() {
        let on = |flag| flag == CapabilityFlag::Recording;
        assert!(Condition::ALWAYS.holds(|_| false, false));
        assert!(Condition::on(CapabilityFlag::Recording).holds(on, false));
        assert!(!Condition::on(CapabilityFlag::Notes).holds(on, true));
        assert!(Condition::DESKTOP.holds(|_| false, true));
        assert!(!Condition::DESKTOP.holds(|_| true, false));
        let both = Condition {
            capability: Some(CapabilityFlag::Recording),
            tier: Some(Desktop::Desktop),
        };
        assert!(both.holds(on, true));
        assert!(!both.holds(on, false));
        assert!(!both.holds(|_| false, true));
    }
}
