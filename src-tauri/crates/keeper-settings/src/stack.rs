//! Settings layer stack and resolved setting view model.

use std::collections::BTreeMap;

use crate::records::Pins;

/// A configuration layer in precedence order, where later variants win.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Layer {
    /// User-wide configuration file (`~/.keeper/keeper.toml`).
    UserFile,
    /// Host-specific user configuration file (`~/.keeper/keeper.<host>.toml`).
    HostFile,
    /// Account pin records applied across every device.
    AccountPin,
    /// Account pin records applied only to this device.
    DevicePin,
    /// Main folder configuration file (`<main>/.keeper/keeper.toml`).
    MainFolder,
    /// Host-specific main folder configuration file (`<main>/.keeper/keeper.<host>.toml`).
    MainFolderHost,
    /// Local folder configuration file (`<folder>/.keeper/keeper.toml`).
    Folder,
    /// Host-specific local folder configuration file (`<folder>/.keeper/keeper.<host>.toml`).
    FolderHost,
}

/// Where a resolved setting value came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// No layer or table row set the key, so the default applies.
    Default,
    /// The value came from the device's synced settings table.
    Table,
    /// The value was pinned by a configuration layer.
    Layer {
        /// The winning layer.
        layer: Layer,
        /// Human-readable location describing where the layer lives.
        place: String,
    },
}

/// A resolved setting value along with where it is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// The setting key that was resolved.
    pub key: String,
    /// The effective value, if any layer, table row, or default provided one.
    pub value: Option<String>,
    /// Where the effective value originated.
    pub origin: Origin,
}

impl Resolved {
    /// Returns whether this setting is pinned by any layer.
    #[must_use]
    pub fn pinned(&self) -> bool {
        matches!(self.origin, Origin::Layer { .. })
    }

    /// Returns a display label explaining which layer pinned this setting, if any.
    #[must_use]
    pub fn label(&self) -> Option<String> {
        match &self.origin {
            Origin::Default | Origin::Table => None,
            Origin::Layer { layer, place } => match layer {
                Layer::AccountPin => Some(String::from("Pinned by your account")),
                Layer::DevicePin => Some(String::from("Pinned by your account on this device")),
                Layer::UserFile
                | Layer::HostFile
                | Layer::MainFolder
                | Layer::MainFolderHost
                | Layer::Folder
                | Layer::FolderHost => Some(format!("Set in {place}")),
            },
        }
    }
}

/// A stack of configuration layers, table rows, and defaults used to resolve settings.
#[derive(Debug, Clone, Default)]
pub struct Stack {
    layers: BTreeMap<Layer, (String, BTreeMap<String, String>)>,
    table: BTreeMap<String, String>,
    defaults: BTreeMap<String, String>,
}

impl Stack {
    /// Creates an empty settings stack.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets or replaces a layer's location label and key-value map.
    #[must_use]
    pub fn layer(mut self, layer: Layer, place: &str, values: BTreeMap<String, String>) -> Self {
        self.layers.insert(layer, (place.to_owned(), values));
        self
    }

    /// Applies account and device pin maps at their respective layers, omitting empty maps.
    #[must_use]
    pub fn pins(mut self, pins: &Pins) -> Self {
        if pins.person.is_empty() {
            self.layers.remove(&Layer::AccountPin);
        } else {
            self = self.layer(Layer::AccountPin, "your account", pins.person.clone());
        }

        if pins.device.is_empty() {
            self.layers.remove(&Layer::DevicePin);
        } else {
            self = self.layer(
                Layer::DevicePin,
                "your account on this device",
                pins.device.clone(),
            );
        }

        self
    }

    /// Sets the device's own settings table, where synced records are applied.
    #[must_use]
    pub fn table(mut self, rows: BTreeMap<String, String>) -> Self {
        self.table = rows;
        self
    }

    /// Registers a fallback default value for a setting key.
    #[must_use]
    pub fn default_value(mut self, key: &str, value: &str) -> Self {
        self.defaults.insert(key.to_owned(), value.to_owned());
        self
    }

    /// Resolves a key from the highest matching layer, falling back to the table and default.
    #[must_use]
    pub fn resolve(&self, key: &str) -> Resolved {
        for (&layer, (place, values)) in self.layers.iter().rev() {
            if let Some(value) = values.get(key) {
                return Resolved {
                    key: key.to_owned(),
                    value: Some(value.clone()),
                    origin: Origin::Layer {
                        layer,
                        place: place.clone(),
                    },
                };
            }
        }

        if let Some(value) = self.table.get(key) {
            return Resolved {
                key: key.to_owned(),
                value: Some(value.clone()),
                origin: Origin::Table,
            };
        }

        Resolved {
            key: key.to_owned(),
            value: self.defaults.get(key).cloned(),
            origin: Origin::Default,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|&(k, v)| (k.to_owned(), v.to_owned()))
            .collect()
    }

    #[test]
    fn account_pin_wins_over_user_and_host_files() {
        let pins = Pins {
            person: map(&[("theme", "account")]),
            device: BTreeMap::new(),
        };
        let stack = Stack::new()
            .layer(
                Layer::UserFile,
                "~/.keeper/keeper.toml",
                map(&[("theme", "user")]),
            )
            .layer(
                Layer::HostFile,
                "~/.keeper/keeper.workstation.toml",
                map(&[("theme", "host")]),
            )
            .pins(&pins);

        let resolved = stack.resolve("theme");
        assert_eq!(resolved.value.as_deref(), Some("account"));
        assert_eq!(
            resolved.origin,
            Origin::Layer {
                layer: Layer::AccountPin,
                place: String::from("your account"),
            }
        );
        assert!(resolved.pinned());
    }

    #[test]
    fn main_folder_wins_over_account_pin() {
        let pins = Pins {
            person: map(&[("sync", "account")]),
            device: BTreeMap::new(),
        };
        let stack = Stack::new().pins(&pins).layer(
            Layer::MainFolder,
            "/main/.keeper/keeper.toml",
            map(&[("sync", "main")]),
        );

        let resolved = stack.resolve("sync");
        assert_eq!(resolved.value.as_deref(), Some("main"));
        assert_eq!(
            resolved.origin,
            Origin::Layer {
                layer: Layer::MainFolder,
                place: String::from("/main/.keeper/keeper.toml"),
            }
        );
    }

    #[test]
    fn device_pin_wins_over_account_pin() {
        let pins = Pins {
            person: map(&[("mode", "account")]),
            device: map(&[("mode", "device")]),
        };
        let stack = Stack::new().pins(&pins);

        let resolved = stack.resolve("mode");
        assert_eq!(resolved.value.as_deref(), Some("device"));
        assert_eq!(
            resolved.origin,
            Origin::Layer {
                layer: Layer::DevicePin,
                place: String::from("your account on this device"),
            }
        );
        assert_eq!(
            resolved.label().as_deref(),
            Some("Pinned by your account on this device")
        );
    }

    #[test]
    fn pins_win_over_table_value() {
        let pins = Pins {
            person: map(&[("a", "account-pin")]),
            device: map(&[("b", "device-pin")]),
        };
        let stack = Stack::new()
            .table(map(&[("a", "table-a"), ("b", "table-b")]))
            .pins(&pins);

        let resolved_a = stack.resolve("a");
        assert_eq!(resolved_a.value.as_deref(), Some("account-pin"));
        assert!(resolved_a.pinned());

        let resolved_b = stack.resolve("b");
        assert_eq!(resolved_b.value.as_deref(), Some("device-pin"));
        assert!(resolved_b.pinned());
    }

    #[test]
    fn table_wins_over_default() {
        let stack = Stack::new()
            .default_value("color", "blue")
            .default_value("fallback", "yes")
            .table(map(&[("color", "green")]));

        let from_table = stack.resolve("color");
        assert_eq!(from_table.value.as_deref(), Some("green"));
        assert_eq!(from_table.origin, Origin::Table);
        assert!(!from_table.pinned());
        assert_eq!(from_table.label(), None);

        let from_default = stack.resolve("fallback");
        assert_eq!(from_default.value.as_deref(), Some("yes"));
        assert_eq!(from_default.origin, Origin::Default);
        assert!(!from_default.pinned());
        assert_eq!(from_default.label(), None);

        let missing = stack.resolve("unknown");
        assert_eq!(missing.value, None);
        assert_eq!(missing.origin, Origin::Default);
    }

    #[test]
    fn labels_for_account_pin_and_file_layer() {
        let pins = Pins {
            person: map(&[("pinned_key", "on")]),
            device: BTreeMap::new(),
        };
        let stack = Stack::new()
            .layer(
                Layer::UserFile,
                "~/.keeper/keeper.toml",
                map(&[("file_key", "local")]),
            )
            .pins(&pins);

        assert_eq!(
            stack.resolve("pinned_key").label().as_deref(),
            Some("Pinned by your account")
        );
        assert_eq!(
            stack.resolve("file_key").label().as_deref(),
            Some("Set in ~/.keeper/keeper.toml")
        );
    }

    #[test]
    fn empty_pins_adds_nothing() {
        let pins = Pins {
            person: BTreeMap::new(),
            device: BTreeMap::new(),
        };
        let stack = Stack::new().pins(&pins);

        assert!(stack.layers.is_empty());
        let resolved = stack.resolve("any");
        assert_eq!(resolved.value, None);
        assert_eq!(resolved.origin, Origin::Default);
        assert!(!resolved.pinned());
    }
}
