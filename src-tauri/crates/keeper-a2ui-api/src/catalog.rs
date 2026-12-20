//! The `keeper:a2ui/v1` catalog (A2UI/AD-7), as `syncular/a2ui-catalog-v1.json`
//! holds it. keeper's `scripts/gen-a2ui-catalog.ts` writes the file from the
//! renderer's APIs and `check:a2ui-catalog` keeps it closed (INV-1); Rust
//! reads it here and names no component itself.
//!
//! The file carries the catalog's `digest` and its `digests` history,
//! oldest first (E03-REQ-28): the SHA-256, lowercase hex, of the canonical
//! JSON of its `catalogId`, `protocolVersion`, `components`, `functions`,
//! `inputBindings` and `validationSchema`. A definition records the digest of
//! the catalog that validated it, and a keeper draws only the digests of its
//! own history (A2UI/AD-7); the first is the baseline, which a definition
//! records by leaving the key out (E03-REQ-31).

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
    /// The catalog's SHA-256, 64 lowercase hex characters.
    pub digest: String,
    /// Every digest the catalog has had, oldest first; the last is
    /// [`Catalog::digest`], the first the baseline.
    pub digests: Vec<String>,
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

    /// The first digest of the history: what a definition that records no
    /// digest was validated at.
    #[must_use]
    pub fn baseline(&self) -> &str {
        self.digests
            .first()
            .map_or(self.digest.as_str(), String::as_str)
    }

    /// Whether `digest` is one of the catalog's history: a definition
    /// validated at it validates under this catalog too, since within v1
    /// the catalog only grows (A2UI/AD-7).
    #[must_use]
    pub fn knows_digest(&self, digest: &str) -> bool {
        self.digests.iter().any(|known| known == digest)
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

    fn is_digest(text: &str) -> bool {
        text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }

    /// E03-REQ-28: the file's digest is 64 lowercase hex characters, and
    /// its history is a list of such digests, without a repeat, ending
    /// with it; the baseline is its first.
    #[test]
    fn the_catalog_carries_its_digest_and_history() {
        let catalog = Catalog::v1().expect("the catalog file");
        assert!(is_digest(&catalog.digest), "{}", catalog.digest);
        assert!(!catalog.digests.is_empty());
        for digest in &catalog.digests {
            assert!(is_digest(digest), "{digest}");
        }
        let unique: std::collections::BTreeSet<&String> = catalog.digests.iter().collect();
        assert_eq!(unique.len(), catalog.digests.len(), "no digest twice");
        assert_eq!(catalog.digests.last(), Some(&catalog.digest));
        assert_eq!(catalog.baseline(), catalog.digests[0]);
        // The baseline never changes within v1: a key-less stored definition means it.
        assert_eq!(
            catalog.baseline(),
            "45ef99fa5e5726eac4d3fcb94e8da27092cce0ca6803c837022c3806b1a6dd99"
        );
        assert!(catalog.knows_digest(&catalog.digest));
        assert!(catalog.knows_digest(catalog.baseline()));
        assert!(!catalog.knows_digest(&"0".repeat(64)));
        assert!(!catalog.knows_digest(""));
    }
}
