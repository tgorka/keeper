//! The store's tests against a real `a2ui.db` and real Loro documents: the
//! I/O matrix of E01 story 2, the shared vectors, the merge fuzz and the
//! benchmark. Shared helpers live here.

mod bench;
mod fuzz;
#[cfg(feature = "module")]
mod module;
mod store;
mod sync;
mod vectors;

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use keeper_a2ui_api::op::SurfaceUpsertInput;
use serde_json::{json, Map, Value};

use crate::{Clock, Store};

/// A clock a test moves.
#[derive(Debug, Default)]
pub(crate) struct ManualClock(AtomicU64);

impl ManualClock {
    pub(crate) fn at(ms: u64) -> Arc<Self> {
        Arc::new(Self(AtomicU64::new(ms)))
    }

    pub(crate) fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// 2026-12-18, in ms.
pub(crate) const T0: u64 = 1_766_016_000_000;

pub(crate) fn open(dir: &Path, clock: &Arc<ManualClock>) -> Store {
    let clock: Arc<dyn Clock> = clock.clone();
    Store::open_local(dir, clock).expect("the store opens")
}

pub(crate) fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

/// A two-component definition reading `/state/title`.
pub(crate) fn upsert(surface_id: &str) -> SurfaceUpsertInput {
    SurfaceUpsertInput {
        surface_id: surface_id.to_owned(),
        owner_token: None,
        title: Some("Orders".to_owned()),
        catalog_id: keeper_a2ui_api::CATALOG_ID.to_owned(),
        components: vec![
            object(json!({"id": "root", "component": "Column", "children": ["heading", "send"]})),
            object(
                json!({"id": "heading", "component": "Text", "text": {"@path": "/state/title"}}),
            ),
            object(json!({"id": "send", "component": "Button", "label": "Send",
                "action": {"event": {"name": "send"}}})),
        ],
        state: None,
        send_data_model: None,
    }
}
