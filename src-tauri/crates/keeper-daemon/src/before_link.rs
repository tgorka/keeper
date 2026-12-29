//! What keeper does with a domain's replica before it first asks its server
//! anything: `keeperd`'s, and that of an app which holds its domains itself.

use std::sync::Arc;

use keeper_files::live_draft::any_kept;
use keeper_files::live_waiting::keep_what_waits;
use keeper_files::Layout;
use keeper_hq_client::databases::files_beside;
use keeper_ports::{BeforeLink, Replica, ReplicaSpec, Source};

/// The last words of a live file that only the outbox has get their draft, and
/// the drafts that are there lose what arrived ([`keep_what_waits`]).
pub struct LastWords;

impl BeforeLink for LastWords {
    fn has_more(&self, spec: &ReplicaSpec) -> bool {
        files_beside(spec).is_some_and(|beside| any_kept(&Layout::under(&beside.state)))
    }

    fn look(&self, spec: &ReplicaSpec, replica: &Arc<dyn Replica>, still: &dyn Fn() -> bool) {
        let (Some(beside), Some(client)) = (files_beside(spec), spec.client_id.clone()) else {
            return;
        };
        let source = Source {
            database: spec.database.clone(),
            replica: Arc::clone(replica),
            actor: beside.actor,
            client,
        };
        let layout = Layout::under(&beside.state);
        match keep_what_waits(&beside.server, &source, &layout, still) {
            Ok(0) => {}
            Ok(kept) => {
                tracing::info!(domain = %spec.database, kept, "live files whose last words were in the outbox alone have a draft");
            }
            Err(error) => {
                tracing::warn!(domain = %spec.database, %error, "the last words of live files were not looked for");
            }
        }
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use std::path::Path;

    use keeper_files::live_editor::LiveCrdtDoc;
    use keeper_files_api::live_file::LiveTextSplice;
    use keeper_hq_client::databases::{files_state, replica};
    use keeper_ports::server::ServerUrl;
    use keeper_ports::{Link, Opener as _, RowOp, StoreSlot};
    use keeper_replica::SyncularOpener;
    use serde_json::{json, Value};

    use super::*;

    const ENTRY: &str = "01J0000000000000000000KB01";

    /// A live file as the server sent it last, with an edit over it that waits, in the replica
    /// that `spec` names.
    fn killed(spec: &ReplicaSpec) {
        let away = ReplicaSpec {
            link: None,
            ..spec.clone()
        };
        std::fs::create_dir_all(spec.path.parent().expect("a folder")).expect("made");
        let ended = |replica: Arc<dyn Replica>| {
            replica.close();
            replica.join();
        };
        ended(SyncularOpener.open(away.clone()).expect("opens"));
        let mut document = LiveCrdtDoc::from_seed_text("one\n");
        let file = rusqlite::Connection::open(&spec.path).expect("the replica");
        for table in ["_syncular_base_files_live", "files_live"] {
            file.execute(
                &format!(
                    "INSERT INTO \"{table}\" (id, domain, live_key, drive_key, base_revision, \
                     base_content_id, crdt, opened_by_actor, opened_at_ms, updated_at_ms, \
                     author_actor, author_client, _syncular_version) \
                     VALUES (?1, 'alpha', 'k', 'alpha/notes', '1', 'sha256:0', ?2, 'ben', 7, 7, \
                     'ben', 'ben.1', 3)"
                ),
                rusqlite::params![ENTRY, document.encode_full_state()],
            )
            .expect("a row");
        }
        drop(file);
        let before = document.state_vector();
        let typed = LiveTextSplice {
            from: 4,
            to: 4,
            insert: "typed last\n".to_owned(),
        };
        document.apply_local_splices(&[typed]).expect("typed");
        let update = document.encode_delta_since(&before);
        let hex: String = update.iter().map(|byte| format!("{byte:02x}")).collect();
        let Value::Object(values) = json!({ "id": ENTRY, "crdt": { "$bytes": hex } }) else {
            unreachable!("a literal object");
        };
        let replica = SyncularOpener.open(away).expect("opens");
        let patch = RowOp::Patch {
            table: "files_live".to_owned(),
            values,
            base_version: None,
        };
        replica.mutate(vec![patch]).expect("in the outbox");
        ended(replica);
    }

    fn drafts(state: &Path) -> Vec<Value> {
        let Ok(items) = std::fs::read_dir(state.join("live-drafts")) else {
            return Vec::new();
        };
        let paths = items.flatten().map(|item| item.path());
        paths
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .map(|path| serde_json::from_slice(&std::fs::read(path).expect("reads")).expect("json"))
            .collect()
    }

    /// The draft lies where this person's files of that server and domain look for theirs, and
    /// says whose it is.
    #[test]
    fn the_last_words_get_a_draft_where_their_person_finds_it() {
        let data = tempfile::tempdir().expect("dir");
        let server = ServerUrl::parse("http://127.0.0.1:9/keeper").expect("parses");
        let server = server.expect("an address");
        let spec = ReplicaSpec {
            database: "alpha".to_owned(),
            path: replica(data.path(), &server, "alpha", "ana.b"),
            client_id: Some("ana.dev".to_owned()),
            link: Some(Link {
                base_url: server.mount("alpha"),
                token: "0123456789abcdef".to_owned(),
                store: StoreSlot::default(),
            }),
            units: Vec::new(),
            watch_presence: None,
        };
        killed(&spec);
        let away = ReplicaSpec {
            link: None,
            ..spec.clone()
        };
        let replica = SyncularOpener.open(away).expect("opens");
        assert!(!LastWords.has_more(&spec));
        LastWords.look(&spec, &replica, &|| true);
        assert!(LastWords.has_more(&spec));
        let drafts = drafts(&files_state(data.path(), &server, "alpha", "ana.b"));
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0]["text"], "one\ntyped last\n");
        assert_eq!(drafts[0]["synced_text"], "one\n");
        assert_eq!(drafts[0]["actor"], "ana.b");
        assert_eq!(drafts[0]["domain"], "alpha");
        assert_eq!(drafts[0]["membership"], 0);
        // And so they are a draft of the very domain that the files are opened as.
        let source = Source {
            database: "alpha".to_owned(),
            replica: Arc::clone(&replica),
            actor: "ana.b".to_owned(),
            client: "ana.dev".to_owned(),
        };
        let layout = Layout::under(&files_state(data.path(), &server, "alpha", "ana.b"));
        let again = keep_what_waits(server.as_str(), &source, &layout, &|| true);
        assert_eq!(again.expect("looks"), 0, "it is known for theirs");
        replica.close();
        replica.join();
    }

    /// Whoever holds a person's domains and has their live files looks first. A new opener of
    /// these replicas belongs into this list.
    #[test]
    fn both_that_hold_live_files_look_first() {
        let app = concat!(env!("CARGO_MANIFEST_DIR"), "/../keeper/src/hq_ipc.rs");
        let app = std::fs::read_to_string(app).expect("the app's opener");
        for opener in [include_str!("daemon_hq.rs"), &app] {
            assert_eq!(opener.matches("with_exclusion_policy(").count(), 1);
            assert_eq!(opener.matches("before_link::LastWords").count(), 1);
        }
    }
}
