//! The `keeper:a2ui/v1` catalog (A2UI/AD-7), as `syncular/a2ui-catalog-v1.json`
//! holds it. keeper's `scripts/gen-a2ui-catalog.ts` writes the file from the
//! renderer's APIs and `check:a2ui-catalog` keeps it closed (INV-1); Rust
//! reads it here and names no component itself.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

/// The catalog file, compiled in.
pub const CATALOG_JSON: &str = include_str!("../../../../syncular/a2ui-catalog-v1.json");

/// The catalog file's fields a reader uses.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    /// `keeper:a2ui/v1`.
    pub catalog_id: String,
    /// The A2UI protocol version, `1.0`.
    pub protocol_version: String,
    /// The components a definition may use, sorted.
    pub components: Vec<String>,
    /// The functions a definition may call, sorted.
    pub functions: Vec<String>,
    /// Each input component's property that binds the person's value, which
    /// binds under `/draft`, never `/state` (A2UI/AD-5).
    pub input_bindings: BTreeMap<String, String>,
    /// What `@a2ui/web_core` reports as the renderer's v1.0 capabilities.
    pub capabilities: Value,
    /// The catalog's self-contained JSON Schema (2020-12), closed: every
    /// component composes `$defs/ComponentCommon` (`id`, `component`,
    /// `@catalogId`, `@accessibility` without `label`) under
    /// `unevaluatedProperties: false`. A validator roots it at
    /// `$defs/anyComponent` (or `components/<Name>`) to check one component.
    pub validation_schema: Value,
}

impl Catalog {
    /// The catalog this build was compiled with.
    ///
    /// # Errors
    /// The compiled file is not a catalog document (its tests rule this out).
    pub fn v1() -> Result<Self, serde_json::Error> {
        Self::parse(CATALOG_JSON)
    }

    /// A catalog document's fields.
    ///
    /// # Errors
    /// `text` is not a catalog document.
    pub fn parse(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }

    /// Whether `name` is one of the catalog's components.
    #[must_use]
    pub fn has_component(&self, name: &str) -> bool {
        self.components.iter().any(|c| c == name)
    }

    /// Whether `name` is one of the catalog's functions.
    #[must_use]
    pub fn has_function(&self, name: &str) -> bool {
        self.functions.iter().any(|f| f == name)
    }

    /// The property of `component` that binds the person's value, when it is
    /// an input component.
    #[must_use]
    pub fn input_binding(&self, component: &str) -> Option<&str> {
        self.input_bindings.get(component).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_compiled_catalog_is_keepers_closed_v1() {
        let catalog = Catalog::v1().expect("the catalog file");
        assert_eq!(catalog.catalog_id, crate::CATALOG_ID);
        assert_eq!(catalog.protocol_version, "1.0");
        assert_eq!(catalog.components.len(), 12);
        for banned in ["Image", "Video", "AudioPlayer", "Tabs"] {
            assert!(!catalog.has_component(banned), "{banned}");
        }
        assert!(!catalog.has_function("openUrl"));
        assert!(catalog.has_component("TextField"));
        assert!(catalog.has_function("required"));
        for component in catalog.input_bindings.keys() {
            assert!(catalog.has_component(component), "{component}");
        }
        assert_eq!(catalog.input_binding("TextField"), Some("value"));
        assert_eq!(catalog.input_binding("Text"), None);
        let schema_components = catalog.validation_schema["components"]
            .as_object()
            .expect("the schema's components");
        let mut names: Vec<&str> = schema_components.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, catalog.components);
    }
}
