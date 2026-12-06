use std::collections::HashMap;
use std::sync::Arc;

use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica, ReplicaError,
    ReplicaState, RowOp, RowWrites, Source, Unit, UploadRefusal, WindowBase, WindowState,
};
use serde_json::{json, Map, Value};

use super::*;
use crate::protocol::walk::GeneratedField;

struct FakeReplica {
    files_entries: HashMap<String, Map<String, Value>>,
    kg_contents: HashMap<(String, String), Map<String, Value>>,
}

impl Replica for FakeReplica {
    fn mutate(&self, _: Vec<RowOp>) -> Result<String, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        if sql.contains("FROM files_entries") {
            let id = params.first().and_then(Value::as_str).unwrap_or_default();
            return Ok(self.files_entries.get(id).cloned().into_iter().collect());
        }
        if sql.contains("FROM kg_contents") {
            let id = params.first().and_then(Value::as_str).unwrap_or_default();
            let graph = params.get(1).and_then(Value::as_str).unwrap_or_default();
            return Ok(self
                .kg_contents
                .get(&(id.to_owned(), graph.to_owned()))
                .cloned()
                .into_iter()
                .collect());
        }
        Ok(Vec::new())
    }

    fn query_covered(
        &self,
        _: &str,
        _: &[Value],
        _: &WindowBase,
        _: &[String],
    ) -> Result<Covered, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn subscribe(&self, _: Unit) -> Result<(), ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn set_window(&self, _: &WindowBase, _: &[String]) -> Result<(), ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn window_state(&self, _: &WindowBase) -> Result<WindowState, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn set_presence(&self, _: &str, _: Option<Value>) -> Result<(), ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn presence(&self, _: &str) -> Result<Vec<Peer>, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn commit_with_blobs(&self, _: Vec<BlobBody>, _: Vec<RowOp>) -> Result<String, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn fetch_blob(&self, _: &str) -> Result<Vec<u8>, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn cached_blob(&self, _: &str) -> Result<Vec<u8>, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn delivery(&self, _: &str) -> Result<Delivery, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn row_writes(&self, _: &str, _: &str, _: Option<&str>) -> Result<RowWrites, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn refused_commits(&self, _: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn granted(&self, _: &str, _: &str) -> Result<Vec<String>, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn revoked_units(&self, _: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        Vec::new()
    }

    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn mutate_superseding(&self, _: Vec<RowOp>, _: Vec<String>) -> Result<String, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn remote_query(&self, _: &str, _: Value) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn remote_command(&self, _: &str, _: &str, _: Value) -> Result<CommandResult, ReplicaError> {
        Err(ReplicaError::Closed)
    }

    fn sync_now(&self) {}

    fn state(&self) -> ReplicaState {
        unimplemented!("state unused in marks tests")
    }

    fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
        unimplemented!("watch unused in marks tests")
    }

    fn close(&self) {}

    fn join(&self) -> bool {
        true
    }
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().expect("object").clone()
}

fn source_with(files_entries: Vec<(&str, Value)>, kg_contents: Vec<(&str, &str, Value)>) -> Source {
    let replica = FakeReplica {
        files_entries: files_entries
            .into_iter()
            .map(|(id, row)| (id.to_owned(), map(row)))
            .collect(),
        kg_contents: kg_contents
            .into_iter()
            .map(|(id, graph, row)| ((id.to_owned(), graph.to_owned()), map(row)))
            .collect(),
    };
    Source {
        database: "work".into(),
        replica: Arc::new(replica),
        actor: "ana".into(),
        client: "dev1".into(),
    }
}

#[test]
fn entry_path_joins_drive_folder_and_name_stopping_at_self_parented_root() {
    let source = source_with(
        vec![
            (
                "E_ROOT",
                json!({"id": "E_ROOT", "name": "work-drive", "parent_id": "E_ROOT", "revision": "1"}),
            ),
            (
                "E_DIR",
                json!({"id": "E_DIR", "name": "notes", "parent_id": "E_ROOT", "revision": "1"}),
            ),
            (
                "E_FILE",
                json!({"id": "E_FILE", "name": "spec.md", "parent_id": "E_DIR", "revision": "4"}),
            ),
        ],
        vec![],
    );

    assert_eq!(
        entry_path(&source, "E_FILE"),
        Some("work-drive/notes/spec.md".to_owned())
    );
    assert_eq!(entry_path(&source, "E_ROOT"), Some("work-drive".to_owned()));
    assert_eq!(entry_path(&source, "E_MISSING"), None);
}

#[test]
fn node_reading_marks_description_stale_when_document_revision_moved() {
    let node_id = "01JN0000000000000000000001";
    let summary_id = "01JN0000000000000000000011";
    let node = map(json!({
        "id": node_id,
        "kind": "Concept",
        "title": "Spec",
        "description": "Generated description",
        "description_source_id": summary_id,
        "properties": {
            "okf:generator": "okf.describe",
            "okf:model": "test-model",
            "okf:source_content_id": {"entry_id": "E_FILE", "revision": "2"},
            "okf:summary": {
                "$ref": {"entity_type": "content", "id": summary_id, "revision": "1"}
            }
        },
        "lifecycle": "active",
        "merged_into_id": null,
        "revision": "1",
        "lifecycle_revision": "1"
    }));
    let content_row = json!({
        "id": summary_id,
        "owner_node_id": node_id,
        "revision": 1,
        "generated_by": "okf.describe"
    });

    let fresh_source = source_with(
        vec![(
            "E_FILE",
            json!({"id": "E_FILE", "name": "spec.md", "parent_id": "E_FILE", "revision": "2"}),
        )],
        vec![(summary_id, "work", content_row.clone())],
    );
    let fresh = node_reading(&fresh_source, &node);
    assert!(fresh.has(GeneratedField::Description));
    assert!(fresh.has(GeneratedField::Summary));
    assert_eq!(fresh.stale, Some(false));
    assert_eq!(fresh.model.as_deref(), Some("test-model"));
    assert_eq!(
        fresh.source,
        Some(SourceDoc {
            entry_id: "E_FILE".into(),
            revision: "2".into(),
        })
    );

    let stale_source = source_with(
        vec![(
            "E_FILE",
            json!({"id": "E_FILE", "name": "spec.md", "parent_id": "E_FILE", "revision": "5"}),
        )],
        vec![(summary_id, "work", content_row)],
    );
    let stale = node_reading(&stale_source, &node);
    assert!(stale.has(GeneratedField::Description));
    assert_eq!(stale.stale, Some(true));
}
