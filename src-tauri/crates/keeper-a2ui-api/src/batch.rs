//! What the shell streams to the webview (A2UI/AD-12): per surface, its
//! monotonic `revision` and the standard A2UI v1.0 agent-to-renderer
//! messages that bring the renderer to it. The webview feeds them to
//! `@a2ui/web_core`'s `MessageProcessor` as they are.
//!
//! The messages are A2UI's own, in its `camelCase`: `{"version": "1.0",
//! "createSurface": {…}}`. `createSurface` carries no `sendDataModel`: an
//! action sends only its bound context (A2UI/AD-5, I4).
//!
//! What is keeper's own rides on the batch, never inside a message
//! (E03-REQ-40): the panel's `title`, `newerCatalog` on a surface drawn
//! from a catalog this keeper does not know, the `slot` a surface asks
//! for (RJ/AD-7) and who drew it as it was told, its `origin` (A2UI/AD-19).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use crate::origin::A2uiPanelOrigin;

/// An agent's request that the person save this panel (Story 3.1, A2UI/AD-17,
/// AD-20). Lives in memory alone and reaches the person's window alone; never
/// persisted, never replicated, and never delivered to an agent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct A2uiSaveAsk {
    /// Monotonic sequence number within this process, so the window tells a
    /// new ask from an older one even when the proposed name is absent or equal.
    #[ts(type = "number")]
    pub seq: u64,
    /// Optional proposed name from the agent, already cleaned to one plain line
    /// within the saved-state name bounds. Absent when the agent proposed none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
}

/// One surface's step: the messages that take a renderer from the
/// revision before to `revision`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct A2uiBatchVm {
    pub surface_id: String,
    /// What the `a2ui` panel's chrome calls the surface. Present on a batch
    /// that creates the surface or changes its definition (the full batch a
    /// subscription opens with included), omitted on a `/state`-only one: a
    /// renderer keeps the title it last saw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    /// The surface's revision after these messages; strictly increasing per
    /// surface. A renderer drops a batch whose revision it has seen.
    #[ts(type = "number")]
    pub revision: u64,
    pub messages: Vec<A2uiMessage>,
    /// `true` on a batch that creates (or redefines) a surface drawn from a
    /// catalog this keeper does not know: a newer `keeper:a2ui/vN` id, or a
    /// digest outside its history (E03-REQ-33, E03-REQ-34). Such a batch
    /// carries `createSurface` and `/state` but no `updateComponents`, and
    /// the panel says keeper needs an update. Omitted otherwise. Rust decides
    /// it (INV-4); the webview only mirrors it. Left out of the operation's
    /// schema, as the catalogue snapshot stands (the field is optional).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "catalogue", schemars(skip))]
    #[ts(optional)]
    pub newer_catalog: Option<bool>,
    /// The declared slot the surface asks for (RJ/AD-7), on a batch that
    /// carries its definition: the full batch and a definition change. Absent
    /// on such a batch, the surface has no slot and opens in the Panel
    /// Strip; on a `/state`-only batch a renderer keeps the slot it last
    /// saw. Left out of the operation's schema, as `newer_catalog` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "catalogue", schemars(skip))]
    #[ts(optional)]
    pub slot: Option<String>,
    /// `true` on a batch that carries the definition of a surface the person
    /// restored from a saved state (D-125): no agent listens to it, and
    /// `a2ui.action_emit` refuses it, so its buttons rest. Omitted otherwise;
    /// on a `/state`-only batch a renderer keeps what it last saw. Left out of
    /// the operation's schema, as `newer_catalog` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "catalogue", schemars(skip))]
    #[ts(optional)]
    pub restored: Option<bool>,
    /// `true` on a batch that carries the definition of a surface no agent can hear
    /// of here: a restored one, or one that came from another device, whose row
    /// has no owner token. `a2ui.action_emit` refuses both, so its buttons rest
    /// (D-125). Omitted otherwise; on a `/state`-only batch a renderer keeps what
    /// it last saw. Left out of the operation's schema, as `newer_catalog` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "catalogue", schemars(skip))]
    #[ts(optional)]
    pub unheard: Option<bool>,
    // The active signed-in account and panel document turn token for this
    // live surface, delivered to the person's local watch stream only so the
    // renderer can invalidate stale drafts immediately on account or document
    // changes. Omitted on deletion batches and never delivered to agents. Left
    // out of the operation's schema, as `newer_catalog` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "catalogue", schemars(skip))]
    #[ts(optional, type = "number")]
    pub turn: Option<u64>,
    // Who drew the surface, as it was told, on a batch that carries its
    // definition (A2UI/AD-19): absent on such a one, that is not known; on a
    // `/state`-only batch a renderer keeps what it last saw. For the person's
    // own window, never delivered to an agent. Left out of the operation's
    // schema, as `turn` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "catalogue", schemars(skip))]
    #[ts(optional)]
    pub origin: Option<A2uiPanelOrigin>,
    // `true` where what stands in the surface came from a saved state, beside
    // or in the surface's own place, until its agent draws it anew: `origin` is
    // then what the saved state says and nobody's word else, T3's neither. On
    // the batches `origin` is on, and like it never delivered to an agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "catalogue", schemars(skip))]
    #[ts(optional)]
    pub from_saved: Option<bool>,
    // What the panel's agent asked to save (Story 3.1, A2UI/AD-17, AD-20), on
    // a definition batch and on an empty-messages batch emitted when an ask is
    // set, replaced or cleared. Lives in memory alone, for the person's own
    // window, and never delivered to an agent. Left out of the operation's
    // schema, as `origin` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "catalogue", schemars(skip))]
    #[ts(optional)]
    pub save_ask: Option<A2uiSaveAsk>,
}

/// The A2UI protocol version every message names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[ts(export)]
pub enum A2uiVersion {
    #[default]
    #[serde(rename = "1.0")]
    V1_0,
}

/// One A2UI v1.0 message from the store to the renderer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(untagged)]
#[ts(export)]
pub enum A2uiMessage {
    CreateSurface {
        version: A2uiVersion,
        #[serde(rename = "createSurface")]
        #[ts(rename = "createSurface")]
        create_surface: A2uiCreateSurface,
    },
    UpdateComponents {
        version: A2uiVersion,
        #[serde(rename = "updateComponents")]
        #[ts(rename = "updateComponents")]
        update_components: A2uiUpdateComponents,
    },
    UpdateDataModel {
        version: A2uiVersion,
        #[serde(rename = "updateDataModel")]
        #[ts(rename = "updateDataModel")]
        update_data_model: A2uiUpdateDataModel,
    },
    DeleteSurface {
        version: A2uiVersion,
        #[serde(rename = "deleteSurface")]
        #[ts(rename = "deleteSurface")]
        delete_surface: A2uiDeleteSurface,
    },
}

/// `createSurface`: the surface exists, drawn from `catalogId`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct A2uiCreateSurface {
    pub surface_id: String,
    pub catalog_id: String,
}

/// `updateComponents`: the surface's components, each an A2UI component
/// object (`{"id", "component", …}`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct A2uiUpdateComponents {
    pub surface_id: String,
    #[ts(type = "Array<Record<string, unknown>>")]
    pub components: Vec<serde_json::Map<String, Value>>,
}

/// `updateDataModel`: the value at `path`, which is `/state` or under it.
/// `value` is always present: `null` deletes. The whole state is replaced at
/// `"/state"` (with an object), never at the data-model root: a root
/// replacement would wipe the person's `/draft` (A2UI/AD-5, INV-5), so the
/// path is never omitted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct A2uiUpdateDataModel {
    pub surface_id: String,
    /// An RFC 6901 pointer: `/state` or under it.
    pub path: String,
    #[ts(type = "unknown")]
    pub value: Value,
}

/// `deleteSurface`: the surface is gone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct A2uiDeleteSurface {
    pub surface_id: String,
}

impl A2uiMessage {
    /// `createSurface` of `surface_id` from `catalog_id`.
    #[must_use]
    pub fn create_surface(surface_id: &str, catalog_id: &str) -> Self {
        Self::CreateSurface {
            version: A2uiVersion::V1_0,
            create_surface: A2uiCreateSurface {
                surface_id: surface_id.to_owned(),
                catalog_id: catalog_id.to_owned(),
            },
        }
    }

    /// `updateComponents` of `surface_id`.
    #[must_use]
    pub fn update_components(
        surface_id: &str,
        components: Vec<serde_json::Map<String, Value>>,
    ) -> Self {
        Self::UpdateComponents {
            version: A2uiVersion::V1_0,
            update_components: A2uiUpdateComponents {
                surface_id: surface_id.to_owned(),
                components,
            },
        }
    }

    /// `updateDataModel` of `surface_id`: `value` at `path`, which is
    /// `/state` (the whole state, an object) or under it; `null` deletes.
    #[must_use]
    pub fn update_data_model(surface_id: &str, path: &str, value: Value) -> Self {
        Self::UpdateDataModel {
            version: A2uiVersion::V1_0,
            update_data_model: A2uiUpdateDataModel {
                surface_id: surface_id.to_owned(),
                path: path.to_owned(),
                value,
            },
        }
    }

    /// `deleteSurface` of `surface_id`.
    #[must_use]
    pub fn delete_surface(surface_id: &str) -> Self {
        Self::DeleteSurface {
            version: A2uiVersion::V1_0,
            delete_surface: A2uiDeleteSurface {
                surface_id: surface_id.to_owned(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_batch_is_a2ui_v1_0_messages_in_camel_case() {
        let batch = A2uiBatchVm {
            surface_id: "orders".to_owned(),
            title: Some("Orders".to_owned()),
            revision: 3,
            messages: vec![
                A2uiMessage::create_surface("orders", crate::CATALOG_ID),
                A2uiMessage::update_components(
                    "orders",
                    vec![json!({"id": "root", "component": "Text", "text": "hi"})
                        .as_object()
                        .cloned()
                        .expect("an object")],
                ),
                A2uiMessage::update_data_model("orders", "/state/total", Value::Null),
                A2uiMessage::update_data_model("orders", "/state", json!({"total": 1})),
                A2uiMessage::delete_surface("orders"),
            ],
            newer_catalog: None,
            slot: None,
            restored: None,
            unheard: None,
            turn: None,
            origin: None,
            from_saved: None,
            save_ask: None,
        };
        let wire = serde_json::to_value(&batch).expect("json");
        assert_eq!(
            wire,
            json!({
                "surfaceId": "orders",
                "title": "Orders",
                "revision": 3,
                "messages": [
                    {"version": "1.0", "createSurface": {"surfaceId": "orders", "catalogId": "keeper:a2ui/v1"}},
                    {"version": "1.0", "updateComponents": {"surfaceId": "orders", "components": [
                        {"id": "root", "component": "Text", "text": "hi"}
                    ]}},
                    {"version": "1.0", "updateDataModel": {"surfaceId": "orders", "path": "/state/total", "value": null}},
                    {"version": "1.0", "updateDataModel": {"surfaceId": "orders", "path": "/state", "value": {"total": 1}}},
                    {"version": "1.0", "deleteSurface": {"surfaceId": "orders"}},
                ],
            })
        );
        let back: A2uiBatchVm = serde_json::from_value(wire).expect("round trip");
        assert_eq!(back, batch);
        assert!(!serde_json::to_string(&batch)
            .expect("json")
            .contains("sendDataModel"));
    }

    /// A `/state`-only batch carries no title, and an `updateDataModel`
    /// without a path is no message of ours: the root is never replaced.
    #[test]
    fn a_state_batch_has_no_title_and_every_data_write_a_path() {
        let batch = A2uiBatchVm {
            surface_id: "orders".to_owned(),
            title: None,
            revision: 4,
            messages: vec![A2uiMessage::update_data_model(
                "orders",
                "/state/total",
                json!(2),
            )],
            newer_catalog: None,
            slot: None,
            restored: None,
            unheard: None,
            turn: None,
            origin: None,
            from_saved: None,
            save_ask: None,
        };
        let wire = serde_json::to_value(&batch).expect("json");
        assert!(wire.get("title").is_none());
        assert_eq!(
            serde_json::from_value::<A2uiBatchVm>(wire).expect("round trip"),
            batch
        );
        let rootless =
            json!({"version": "1.0", "updateDataModel": {"surfaceId": "orders", "value": {}}});
        assert!(serde_json::from_value::<A2uiMessage>(rootless).is_err());
    }

    /// E03-REQ-34, E03-REQ-40: a newer catalog's batch carries
    /// `newerCatalog` on the batch alone; its messages stay standard A2UI
    /// v1.0 (`createSurface` and `/state`, no `updateComponents`), and a
    /// batch without the flag serializes no key for it.
    #[test]
    fn a_newer_catalog_rides_on_the_batch_only() {
        let batch = A2uiBatchVm {
            surface_id: "orders".to_owned(),
            title: Some("Orders".to_owned()),
            revision: 2,
            messages: vec![
                A2uiMessage::create_surface("orders", "keeper:a2ui/v2"),
                A2uiMessage::update_data_model("orders", "/state", json!({})),
            ],
            newer_catalog: Some(true),
            slot: None,
            restored: None,
            unheard: None,
            turn: None,
            origin: None,
            from_saved: None,
            save_ask: None,
        };
        let wire = serde_json::to_value(&batch).expect("json");
        assert_eq!(
            wire,
            json!({
                "surfaceId": "orders",
                "title": "Orders",
                "revision": 2,
                "messages": [
                    {"version": "1.0", "createSurface": {"surfaceId": "orders", "catalogId": "keeper:a2ui/v2"}},
                    {"version": "1.0", "updateDataModel": {"surfaceId": "orders", "path": "/state", "value": {}}},
                ],
                "newerCatalog": true,
            })
        );
        for message in wire["messages"].as_array().expect("messages") {
            let text = message.to_string();
            assert!(
                !text.contains("newerCatalog") && !text.contains("digest"),
                "{text}"
            );
        }
        assert_eq!(
            serde_json::from_value::<A2uiBatchVm>(wire).expect("round trip"),
            batch
        );
        let known = A2uiBatchVm {
            newer_catalog: None,
            ..batch
        };
        let wire = serde_json::to_value(&known).expect("json");
        assert!(wire.get("newerCatalog").is_none());
        let back: A2uiBatchVm = serde_json::from_value(wire).expect("round trip");
        assert_eq!(back.newer_catalog, None);
    }

    /// RJ/AD-7: a slotted definition batch carries `slot` on the batch, and
    /// a batch without one serializes no key for it.
    #[test]
    fn a_slot_rides_on_the_batch_only() {
        let batch = A2uiBatchVm {
            surface_id: "finder".to_owned(),
            title: Some("Finder help".to_owned()),
            revision: 1,
            messages: vec![A2uiMessage::create_surface(
                "finder",
                crate::GRAPH_CATALOG_ID,
            )],
            newer_catalog: None,
            slot: Some("graph/journey-finder-agent/v1".to_owned()),
            restored: None,
            unheard: None,
            turn: None,
            origin: None,
            from_saved: None,
            save_ask: None,
        };
        let wire = serde_json::to_value(&batch).expect("json");
        assert_eq!(wire["slot"], json!("graph/journey-finder-agent/v1"));
        assert!(!wire["messages"].to_string().contains("slot"));
        assert_eq!(
            serde_json::from_value::<A2uiBatchVm>(wire).expect("round trip"),
            batch
        );
        let unslotted = A2uiBatchVm {
            slot: None,
            ..batch
        };
        assert!(serde_json::to_value(&unslotted)
            .expect("json")
            .get("slot")
            .is_none());
    }

    /// D-125: a restored surface's batch says so on the batch alone, and any
    /// other serializes no key for it.
    #[test]
    fn a_restored_mark_rides_on_the_batch_only() {
        let batch = A2uiBatchVm {
            surface_id: "again".to_owned(),
            title: None,
            revision: 1,
            messages: vec![A2uiMessage::create_surface("again", crate::CATALOG_ID)],
            newer_catalog: None,
            slot: None,
            restored: Some(true),
            unheard: Some(true),
            turn: None,
            origin: None,
            from_saved: None,
            save_ask: None,
        };
        let wire = serde_json::to_value(&batch).expect("json");
        assert_eq!(wire["restored"], json!(true));
        assert_eq!(wire["unheard"], json!(true));
        let messages = wire["messages"].to_string();
        assert!(!messages.contains("restored") && !messages.contains("unheard"));
        assert_eq!(
            serde_json::from_value::<A2uiBatchVm>(wire).expect("round trip"),
            batch
        );
        let drawn = A2uiBatchVm {
            restored: None,
            unheard: None,
            ..batch
        };
        let wire = serde_json::to_value(&drawn).expect("json");
        assert!(wire.get("restored").is_none() && wire.get("unheard").is_none());
    }

    /// Story 1.4: the local account/document turn token rides on the batch
    /// alone when present, and a batch without one serializes no key for it.
    #[test]
    fn a_turn_rides_on_the_batch_only() {
        let batch = A2uiBatchVm {
            surface_id: "orders".to_owned(),
            title: None,
            revision: 5,
            messages: vec![A2uiMessage::update_data_model(
                "orders",
                "/state/total",
                json!(3),
            )],
            newer_catalog: None,
            slot: None,
            restored: None,
            unheard: None,
            turn: Some(42),
            origin: None,
            from_saved: None,
            save_ask: None,
        };
        let wire = serde_json::to_value(&batch).expect("json");
        assert_eq!(wire["turn"], json!(42));
        assert!(!wire["messages"].to_string().contains("turn"));
        assert_eq!(
            serde_json::from_value::<A2uiBatchVm>(wire).expect("round trip"),
            batch
        );
        let without_turn = A2uiBatchVm {
            turn: None,
            ..batch
        };
        assert!(serde_json::to_value(&without_turn)
            .expect("json")
            .get("turn")
            .is_none());
    }

    /// A2UI/AD-19: who drew a surface rides on the batch alone, and a batch
    /// without it serializes no key for it.
    #[test]
    fn an_origin_rides_on_the_batch_only() {
        let batch = A2uiBatchVm {
            surface_id: "orders".to_owned(),
            title: None,
            revision: 1,
            messages: vec![A2uiMessage::create_surface("orders", crate::CATALOG_ID)],
            newer_catalog: None,
            slot: None,
            restored: None,
            unheard: None,
            turn: None,
            origin: Some(A2uiPanelOrigin {
                told_by: crate::A2uiToldBy::T3,
                agent: None,
                t3_environment: None,
                t3_thread: Some("thread-1".to_owned()),
            }),
            from_saved: Some(true),
            save_ask: None,
        };
        let wire = serde_json::to_value(&batch).expect("json");
        assert_eq!(
            wire["origin"],
            json!({"told_by": "t3", "t3_thread": "thread-1"})
        );
        assert!(!wire["messages"].to_string().contains("thread-1"));
        assert_eq!(wire["fromSaved"], json!(true));
        assert_eq!(
            serde_json::from_value::<A2uiBatchVm>(wire).expect("round trip"),
            batch
        );
        let unknown = A2uiBatchVm {
            origin: None,
            from_saved: None,
            ..batch
        };
        let unknown = serde_json::to_value(&unknown).expect("json");
        assert!(unknown.get("origin").is_none() && unknown.get("fromSaved").is_none());
    }

    /// Story 3.1: an agent's ask to save rides on the batch alone, and a batch
    /// without one serializes no key for it.
    #[test]
    fn a_save_ask_rides_on_the_batch_only() {
        let batch = A2uiBatchVm {
            surface_id: "orders".to_owned(),
            title: None,
            revision: 2,
            messages: Vec::new(),
            newer_catalog: None,
            slot: None,
            restored: None,
            unheard: None,
            turn: None,
            origin: None,
            from_saved: None,
            save_ask: Some(A2uiSaveAsk {
                seq: 3,
                name: Some("Before review".to_owned()),
            }),
        };
        let wire = serde_json::to_value(&batch).expect("json");
        assert_eq!(
            wire,
            json!({
                "surfaceId": "orders",
                "revision": 2,
                "messages": [],
                "saveAsk": {"seq": 3, "name": "Before review"},
            })
        );
        assert_eq!(
            serde_json::from_value::<A2uiBatchVm>(wire).expect("round trip"),
            batch
        );
        let cleared = A2uiBatchVm {
            save_ask: None,
            ..batch
        };
        assert!(serde_json::to_value(&cleared)
            .expect("json")
            .get("saveAsk")
            .is_none());
    }
}
