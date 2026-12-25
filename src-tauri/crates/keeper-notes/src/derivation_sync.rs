//! Online reconciliation of one accepted file. Only the trusted grant and the
//! replica's exact source participate. Private drafts use a separate index and
//! never enter this path. A headless worker resumes by scanning again with a
//! fresh grant, without an outbox of text or pending vectors.

use std::collections::BTreeMap;
use std::path::Path;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};

use super::{
    chunk,
    derivation::{dimensions, from_bytes, raw, Index},
};

const MAX_CHUNKS: usize = 64;
type Vectors = BTreeMap<String, Vec<f32>>;

/// The launcher supplies this entire binding, including the expected access
/// partition. There is deliberately no device role or permission switch.
#[derive(Clone)]
pub struct Grant {
    pub domain: String,
    pub partition: String,
    pub entry_id: String,
    pub execution_id: String,
    pub profile: String,
}

impl Grant {
    /// Open the accepted replica beneath a root separate from the draft index.
    pub fn open_accepted(&self, root: &Path) -> Result<Index, Error> {
        self.validate()?;
        Index::open_scoped(&root.join("accepted"), &self.domain, &self.partition, true)
            .map_err(|_| Error::Index)
    }

    fn validate(&self) -> Result<(), Error> {
        if [
            &self.domain,
            &self.partition,
            &self.entry_id,
            &self.execution_id,
        ]
        .into_iter()
        .any(|s| s.len() > 512 || s.trim().is_empty() || s.contains(char::is_control))
            || dimensions(&self.profile).is_err()
        {
            return Err(Error::Grant);
        }
        Ok(())
    }
}

/// Status counts are per final binding, work counts per distinct input.
#[derive(Debug, Default)]
pub struct Report {
    /// Valid vectors generated during this pass.
    pub encoded: usize,
    /// Publications still canonical on the confirmation pull.
    pub published: usize,
    pub ready: usize,
    pub missing: usize,
    pub quarantined: usize,
    /// Raw vector bytes received across all pulls, including repeated bindings.
    pub downloaded_bytes: usize,
    pub can_publish: bool,
}

// Avoid forwarding remote messages, wire payloads or paths to callers.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid derivation grant")]
    Grant,
    #[error("derivation temporarily unavailable")]
    Offline,
    #[error("derivation refused or inconsistent")]
    Refused,
    #[error("accepted index unavailable")]
    Index,
}

/// Minimal remote transport seam for online derivation reconciliation.
///
/// Keeping this trait free of `keeper-ports` keeps `keeper-notes` free of
/// `tokio` and network crates while allowing any replica adapter to plug in.
pub trait RemoteStore {
    fn remote_query(
        &self,
        operation: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, Error>;

    fn remote_command(
        &self,
        operation: &str,
        request_id: &str,
        params: Value,
    ) -> Result<String, Error>;
}

fn query(replica: &dyn RemoteStore, operation: &str, params: Value) -> Result<Value, Error> {
    let [row]: [_; 1] = replica
        .remote_query(operation, params)?
        .try_into()
        .map_err(|_| Error::Refused)?;
    Ok(Value::Object(row))
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

struct Source {
    body: String,
    revision: String,
    content_id: String,
    chunks: Vec<chunk::Chunk>,
}

impl Source {
    fn read(replica: &dyn RemoteStore, grant: &Grant) -> Result<Self, Error> {
        let row = query(
            replica,
            "context.vector_source",
            json!({
                "version":1, "execution_id":grant.execution_id, "entry_id":grant.entry_id
            }),
        )?;
        Self::decode(row, grant)
    }

    fn decode(row: Value, grant: &Grant) -> Result<Self, Error> {
        let body = row["excerpt"].as_str().ok_or(Error::Refused)?;
        let revision = row["citation"]["revision"].as_str().ok_or(Error::Refused)?;
        if body.len() > 4096
            || revision.is_empty()
            || revision.len() > 64
            || !revision.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(Error::Refused);
        }
        let content_id = format!("sha256:{}", digest(body.as_bytes()));
        if row
            != json!({"partition":grant.partition,"profile":grant.profile,"excerpt":body,"citation":{
                "domain":grant.domain,"entry_id":grant.entry_id,"revision":revision,
                "content_id":content_id,"byte_start":0,"byte_end":body.len()
            }})
        {
            return Err(Error::Refused);
        }
        let chunks = chunk::chunk_body(body);
        if chunks.len() > MAX_CHUNKS {
            return Err(Error::Refused);
        }
        Ok(Self {
            body: body.to_owned(),
            revision: revision.to_owned(),
            content_id,
            chunks,
        })
    }

    fn check(&self, replica: &dyn RemoteStore, grant: &Grant) -> Result<(), Error> {
        let decision = query(
            replica,
            "files.context_check",
            json!({
                "version":1,"execution_id":grant.execution_id,"entry_id":grant.entry_id,
                "revision":self.revision,"content_id":self.content_id
            }),
        )?;
        if decision != json!({"allowed":true}) {
            return Err(Error::Refused);
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pull {
    version: u8,
    domain: String,
    partition: String,
    entry_id: String,
    revision: String,
    content_id: String,
    title: String,
    profile: String,
    can_publish: bool,
    bindings: Vec<Binding>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    ordinal: u32,
    byte_start: usize,
    byte_end: usize,
    input_digest: String,
    status: String,
    // Required, including when null.
    vector_digest: Value,
    vector: Value,
}

/// Queries and artifacts have the same canonical representation but bind
/// different digests. Check the encoded size before allocating a buffer.
pub(super) fn wire_bytes(profile: &str, encoded: &str) -> Option<Vec<u8>> {
    let len = dimensions(profile).ok()? * size_of::<f32>();
    if encoded.len() != len.div_ceil(3) * 4 {
        return None;
    }
    let bytes = STANDARD.decode(encoded).ok()?;
    (bytes.len() == len && STANDARD.encode(&bytes) == encoded).then_some(bytes)
}

impl Binding {
    fn ready(
        &self,
        profile: &str,
        known: &Vectors,
        downloaded: &mut usize,
    ) -> Result<Vec<f32>, Error> {
        let id = self.vector_digest.as_str().ok_or(Error::Refused)?;
        if let Some(local) = known.get(id) {
            return self
                .vector
                .is_null()
                .then(|| local.clone())
                .ok_or(Error::Refused);
        }
        let encoded = self.vector.as_str().ok_or(Error::Refused)?;
        let bytes = wire_bytes(profile, encoded).ok_or(Error::Refused)?;
        if digest(&bytes) != id {
            return Err(Error::Refused);
        }
        let vector = from_bytes(profile, &bytes).ok_or(Error::Refused)?;
        *downloaded += bytes.len();
        Ok(vector)
    }
}

struct Snapshot {
    title: String,
    artifacts: Vectors,
    work: Vec<(usize, String)>,
    report: Report,
}

fn pull(
    replica: &dyn RemoteStore,
    grant: &Grant,
    source: &Source,
    known: &Vectors,
) -> Result<Snapshot, Error> {
    let row = query(
        replica,
        "context.vector_pull",
        json!({
            "version":1, "execution_id":grant.execution_id, "entry_id":grant.entry_id,
            "profile":grant.profile, "known":known.keys().collect::<Vec<_>>()
        }),
    )?;
    decode_pull(row, grant, source, known)
}

fn decode_pull(
    row: Value,
    grant: &Grant,
    source: &Source,
    known: &Vectors,
) -> Result<Snapshot, Error> {
    // Serde also accepts positional arrays for structs.
    let bindings = row["bindings"].as_array().ok_or(Error::Refused)?;
    if bindings.len() != source.chunks.len() || !bindings.iter().all(Value::is_object) {
        return Err(Error::Refused);
    }
    let answer: Pull = serde_json::from_value(row).map_err(|_| Error::Refused)?;
    if answer.version != 1
        || answer.domain != grant.domain
        || answer.partition != grant.partition
        || answer.entry_id != grant.entry_id
        || answer.profile != grant.profile
        || answer.revision != source.revision
        || answer.content_id != source.content_id
        || answer.title.is_empty()
        || answer.title.len() > 4096
    {
        return Err(Error::Refused);
    }
    let mut report = Report {
        can_publish: answer.can_publish,
        ..Report::default()
    };
    let mut artifacts = Vectors::new();
    let mut work = Vec::new();
    let mut seen = BTreeMap::new();
    for (i, (binding, section)) in answer.bindings.iter().zip(&source.chunks).enumerate() {
        let input = chunk::embedding_text(&answer.title, section);
        if binding.ordinal != section.ordinal
            || binding.byte_start != section.byte_start
            || binding.byte_end != section.byte_end
            || binding.input_digest != digest(input.as_bytes())
        {
            return Err(Error::Refused);
        }
        let identity = (&binding.status, &binding.vector_digest);
        let previous = seen.insert(&binding.input_digest, identity);
        if previous.is_some_and(|prior| prior != identity) {
            return Err(Error::Refused);
        }
        match binding.status.as_str() {
            "ready" => {
                let vector = binding.ready(&grant.profile, known, &mut report.downloaded_bytes)?;
                artifacts.insert(binding.input_digest.clone(), vector);
                report.ready += 1;
            }
            "missing" | "quarantined"
                if binding.vector.is_null() && binding.vector_digest.is_null() =>
            {
                if binding.status == "missing" {
                    if previous.is_none() {
                        work.push((i, binding.input_digest.clone()));
                    }
                    report.missing += 1;
                } else {
                    report.quarantined += 1;
                }
            }
            _ => return Err(Error::Refused),
        }
    }
    Ok(Snapshot {
        title: answer.title,
        artifacts,
        work,
        report,
    })
}

/// Reuse the exact single-source verification for a compound snapshot. The
/// caller must still recheck the complete authority before releasing a result.
pub(super) fn verified_pair(
    grant: &Grant,
    source: Value,
    manifest: Value,
) -> Result<(String, String, String, Vectors, Report), Error> {
    grant.validate()?;
    let source = Source::decode(source, grant)?;
    let confirmed = decode_pull(manifest, grant, &source, &Vectors::new())?;
    if confirmed.report.can_publish {
        return Err(Error::Refused);
    }
    Ok((
        source.revision,
        confirmed.title,
        source.body,
        confirmed.artifacts,
        confirmed.report,
    ))
}

fn known_vectors(profile: &str, artifacts: &Vectors) -> Vectors {
    artifacts
        .values()
        .filter_map(|v| Some((digest(&raw(profile, v)?), v.clone())))
        .take(MAX_CHUNKS)
        .collect()
}

fn scan(
    replica: &dyn RemoteStore,
    index: &Index,
    grant: &Grant,
    budget: usize,
    mut encode: impl FnMut(&str) -> Option<Vec<f32>>,
) -> Result<(Source, Snapshot), Error> {
    let source = Source::read(replica, grant)?;
    let local = index
        .accepted_cache(&grant.entry_id, &grant.profile)
        .map_err(|_| Error::Index)?;
    let profile = grant.profile.as_str();
    let mut snapshot = pull(replica, grant, &source, &known_vectors(profile, &local))?;
    if snapshot.report.can_publish {
        let mut sent = Vectors::new();
        for (i, input_digest) in snapshot.work.iter().take(budget) {
            let section = &source.chunks[*i];
            let input = chunk::embedding_text(&snapshot.title, section);
            let Some(vector) = encode(&input) else {
                continue;
            };
            let Some(bytes) = raw(profile, &vector) else {
                continue;
            };
            let request_id = ulid::Ulid::new().to_string();
            let params = json!({
                "version":1, "execution_id":grant.execution_id, "entry_id":grant.entry_id,
                "revision":source.revision, "content_id":source.content_id, "profile":grant.profile,
                "ordinal":section.ordinal, "byte_start":section.byte_start, "byte_end":section.byte_end,
                "input_digest":input_digest, "vector":STANDARD.encode(bytes)
            });
            let ack_request_id =
                replica.remote_command("context.vector_publish", &request_id, params)?;
            if ack_request_id != request_id {
                return Err(Error::Refused);
            }
            sent.insert(input_digest.clone(), vector);
        }
        if !sent.is_empty() {
            // A cached or racing command may have been superseded or
            // quarantined. Only the subsequent live snapshot is installed.
            let mut known = known_vectors(profile, &snapshot.artifacts);
            known.extend(known_vectors(profile, &sent));
            let mut confirmed = pull(replica, grant, &source, &known)?;
            if confirmed.title != snapshot.title {
                return Err(Error::Refused);
            }
            confirmed.report.downloaded_bytes += snapshot.report.downloaded_bytes;
            confirmed.report.encoded = sent.len();
            confirmed.report.published = sent
                .iter()
                .filter(|(key, vector)| {
                    confirmed
                        .artifacts
                        .get(*key)
                        .is_some_and(|v| raw(profile, v) == raw(profile, vector))
                })
                .count();
            snapshot = confirmed;
        }
    }
    source.check(replica, grant)?;
    Ok((source, snapshot))
}

/// Reconcile one file using the accepted-source index opened for this grant
/// (see [Grant::open_accepted]). Never pass a draft index. A zero budget is
/// pull-only. Each distinct missing input costs at most one encoder call, and
/// returning None leaves that input available for a future scan. Acceptance
/// selects the granted profile in the same transaction as the source revision.
pub fn reconcile(
    replica: &dyn RemoteStore,
    index: &mut Index,
    grant: &Grant,
    budget: usize,
    encode: impl FnMut(&str) -> Option<Vec<f32>>,
) -> Result<Report, Error> {
    grant.validate()?;
    if !index.is_accepted() || !index.matches_scope(&grant.domain, &grant.partition) {
        return Err(Error::Grant);
    }
    let (source, snapshot) = match scan(replica, index, grant, budget, encode) {
        Ok(result) => result,
        Err(Error::Refused) => {
            index.purge(&grant.entry_id).map_err(|_| Error::Index)?;
            return Err(Error::Refused);
        }
        Err(error) => return Err(error),
    };
    index
        .accept(
            &grant.entry_id,
            &source.revision,
            &snapshot.title,
            &source.body,
            &grant.profile,
            &snapshot.artifacts,
        )
        .map_err(|_| Error::Index)?;
    Ok(snapshot.report)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::derivation::{E5_SMALL, TEST_DIM, V1, V2};

    const BYTES: usize = TEST_DIM * size_of::<f32>();

    #[derive(Default)]
    struct FakeRemote {
        answers: RefCell<BTreeMap<String, Vec<Map<String, Value>>>>,
        calls: RefCell<Vec<(String, Value)>>,
    }

    impl FakeRemote {
        fn set_answer(&self, key: &str, rows: Vec<Map<String, Value>>) {
            self.answers.borrow_mut().insert(key.to_owned(), rows);
        }

        fn remote_calls(&self) -> Vec<(String, Value)> {
            self.calls.borrow().clone()
        }
    }

    impl RemoteStore for FakeRemote {
        fn remote_query(
            &self,
            operation: &str,
            params: Value,
        ) -> Result<Vec<Map<String, Value>>, Error> {
            self.calls.borrow_mut().push((operation.to_owned(), params));
            self.answers
                .borrow()
                .get(&format!("{operation}:"))
                .cloned()
                .ok_or(Error::Refused)
        }

        fn remote_command(
            &self,
            operation: &str,
            request_id: &str,
            params: Value,
        ) -> Result<String, Error> {
            self.calls.borrow_mut().push((operation.to_owned(), params));
            Ok(request_id.to_owned())
        }
    }

    fn answer(remote: &FakeRemote, operation: &str, row: &Value) {
        remote.set_answer(
            &format!("{operation}:"),
            vec![row.as_object().expect("row").clone()],
        );
    }

    fn fixture(body: &str) -> (FakeRemote, Grant, Value) {
        fixture_for(body, V1)
    }

    fn fixture_for(body: &str, profile: &str) -> (FakeRemote, Grant, Value) {
        let remote = FakeRemote::default();
        let grant = Grant {
            domain: "demo".into(),
            partition: "one".into(),
            entry_id: "file".into(),
            execution_id: "run".into(),
            profile: profile.into(),
        };
        let id = format!("sha256:{}", digest(body.as_bytes()));
        answer(
            &remote,
            "context.vector_source",
            &json!({"partition":"one","profile":profile,"excerpt":body,"citation":{
                "domain":"demo","entry_id":"file","revision":"7","content_id":id,
                "byte_start":0,"byte_end":body.len()
            }}),
        );
        answer(&remote, "files.context_check", &json!({"allowed":true}));
        let bindings = chunk::chunk_body(body)
            .iter()
            .map(|c| {
                json!({
                    "ordinal":c.ordinal, "byte_start":c.byte_start, "byte_end":c.byte_end,
                    "input_digest":digest(chunk::embedding_text("Title", c).as_bytes()),
                    "status":"missing","vector_digest":null,"vector":null
                })
            })
            .collect::<Vec<_>>();
        let pull = json!({
            "version":1,"domain":"demo","partition":"one","entry_id":"file","revision":"7",
            "content_id":id,"title":"Title","profile":profile,"bindings":bindings,"can_publish":false
        });
        (remote, grant, pull)
    }

    fn unit() -> Vec<f32> {
        vec![0.25; TEST_DIM]
    }

    fn ready(binding: &mut Value, bytes: &[u8]) {
        binding["status"] = json!("ready");
        binding["vector_digest"] = json!(digest(bytes));
        binding["vector"] = json!(STANDARD.encode(bytes));
    }

    fn never(_: &str) -> Option<Vec<f32>> {
        panic!("unexpected encoder call")
    }

    #[test]
    fn consumer_resumes_with_only_scoped_vector_digests_and_purges_on_final_denial() {
        let (remote, grant, mut pull) = fixture("# A\nŁódź\n# B\nmore");
        let root = tempfile::tempdir().expect("root");
        let mut draft = Index::open(root.path(), "demo", "one").expect("draft");
        draft.apply("file", "8", "Draft", "unsynced").expect("edit");
        assert!(matches!(
            reconcile(&remote, &mut draft, &grant, 1, never),
            Err(Error::Grant)
        ));
        assert!(remote.remote_calls().is_empty());
        let mut index = grant.open_accepted(root.path()).expect("open");
        let bytes = raw(V1, &unit()).expect("unit");
        ready(&mut pull["bindings"][0], &bytes);
        answer(&remote, "context.vector_pull", &pull);
        let first = reconcile(&remote, &mut index, &grant, 64, never).expect("first");
        assert_eq!(
            (first.ready, first.missing, first.downloaded_bytes),
            (1, 1, BYTES)
        );
        assert_eq!(remote.remote_calls()[1].1["known"], json!([]));
        drop(index);
        let mut index = grant.open_accepted(root.path()).expect("reopen");
        pull["bindings"][0]["vector"] = Value::Null;
        answer(&remote, "context.vector_pull", &pull);
        let next = reconcile(&remote, &mut index, &grant, 64, never).expect("resume");
        assert_eq!((next.ready, next.downloaded_bytes), (1, 0));
        assert_eq!(remote.remote_calls()[4].1["known"], json!([digest(&bytes)]));
        answer(&remote, "files.context_check", &json!({"allowed":false}));
        assert!(reconcile(&remote, &mut index, &grant, 64, never).is_err());
        assert!(index.vectors("file", "7", V1).expect("vectors").is_empty());
        assert!(index.search("more", None, 3).expect("search").is_empty());
        assert!(!draft
            .search("unsynced", None, 3)
            .expect("search")
            .is_empty());
    }

    #[test]
    fn e5_sync_keeps_exact_bytes_on_resume_and_refuses_wrong_width() {
        let (remote, grant, mut pull) = fixture_for("words", E5_SMALL);
        let root = tempfile::tempdir().expect("root");
        let mut index = grant.open_accepted(root.path()).expect("open");
        let mut bytes = [0_u8; 1536];
        bytes[1532..].copy_from_slice(&(-0.99995_f32).to_le_bytes());
        ready(&mut pull["bindings"][0], &bytes);
        answer(&remote, "context.vector_pull", &pull);
        let first = reconcile(&remote, &mut index, &grant, 0, never).expect("pull");
        assert_eq!((first.ready, first.downloaded_bytes), (1, 1536));
        drop(index);
        let mut index = grant.open_accepted(root.path()).expect("reopen");
        pull["bindings"][0]["vector"] = Value::Null;
        answer(&remote, "context.vector_pull", &pull);
        let next = reconcile(&remote, &mut index, &grant, 0, never).expect("resume");
        assert_eq!((next.ready, next.downloaded_bytes), (1, 0));
        assert_eq!(remote.remote_calls()[4].1["known"], json!([digest(&bytes)]));
        ready(
            &mut pull["bindings"][0],
            &raw(V1, &unit()).expect("fixture"),
        );
        answer(&remote, "context.vector_pull", &pull);
        assert!(matches!(
            reconcile(&remote, &mut index, &grant, 0, never),
            Err(Error::Refused)
        ));
        assert!(index
            .vectors("file", "7", E5_SMALL)
            .expect("purged")
            .is_empty());
    }

    #[test]
    fn producer_bounds_unique_work_and_only_credits_confirmed_publications() {
        let (remote, grant, mut pull) = fixture("# A\nx\n# B\ny\n# A\nx\n# C\nz\n");
        let root = tempfile::tempdir().expect("root");
        let mut index = grant.open_accepted(root.path()).expect("open");
        pull["can_publish"] = json!(true);
        answer(&remote, "context.vector_pull", &pull);
        let mut calls = 0;
        let scan = reconcile(&remote, &mut index, &grant, 2, |_| {
            calls += 1;
            // Simulate a concurrent conflict on B before the confirmation pull.
            for i in [0, 2] {
                ready(&mut pull["bindings"][i], &raw(V1, &unit()).expect("unit"));
                pull["bindings"][i]["vector"] = Value::Null;
            }
            pull["bindings"][1]["status"] = json!("quarantined");
            answer(&remote, "context.vector_pull", &pull);
            Some(unit())
        })
        .expect("scan");
        assert_eq!((calls, scan.encoded, scan.published), (2, 2, 1));
        assert_eq!((scan.ready, scan.missing, scan.quarantined), (2, 1, 1));
        assert_eq!(index.vectors("file", "7", V1).expect("vectors").len(), 1);
        let again = reconcile(&remote, &mut index, &grant, 0, never).expect("read only");
        assert_eq!((again.ready, again.quarantined), (2, 1));
    }

    #[test]
    fn repeated_inputs_and_invalid_encoder_results_do_not_create_pending_work() {
        let (remote, grant, mut pull) = fixture("# A\nx\n# B\ny\n# A\nx\n");
        let root = tempfile::tempdir().expect("root");
        let mut index = grant.open_accepted(root.path()).expect("open");
        pull["can_publish"] = json!(true);
        answer(&remote, "context.vector_pull", &pull);
        let mut calls = 0;
        let report = reconcile(&remote, &mut index, &grant, usize::MAX, |_| {
            calls += 1;
            (calls == 1).then(|| vec![f32::NAN; TEST_DIM])
        })
        .expect("lexical only");
        assert_eq!(
            (calls, report.encoded, report.published, report.missing),
            (2, 0, 0, 3)
        );
        assert_eq!(remote.remote_calls().len(), 3);
        assert!(!index.search("Title", None, 3).expect("lexical").is_empty());
    }

    #[test]
    fn partition_is_confirmed_before_disclosing_local_digests() {
        let (remote, mut grant, _) = fixture("words");
        grant.partition = "other".into();
        let root = tempfile::tempdir().expect("root");
        let mut index = grant.open_accepted(root.path()).expect("open");
        assert!(matches!(
            reconcile(&remote, &mut index, &grant, 1, never),
            Err(Error::Refused)
        ));
        assert_eq!(remote.remote_calls().len(), 1);
    }

    #[test]
    fn bad_source_or_excessive_work_stops_before_pull() {
        let many = "# A\n# B\n".repeat(MAX_CHUNKS);
        for body in ["x".repeat(4097), many, "mismatch".into()] {
            let (remote, grant, _) = fixture(&body);
            if body == "mismatch" {
                answer(
                    &remote,
                    "context.vector_source",
                    &json!({
                        "excerpt": body, "citation": {
                            "domain":"demo","entry_id":"file","revision":"7","content_id":"sha256:wrong",
                            "byte_start":0,"byte_end":body.len()
                        }
                    }),
                );
            }
            let root = tempfile::tempdir().expect("root");
            let mut index = grant.open_accepted(root.path()).expect("open");
            assert!(reconcile(&remote, &mut index, &grant, 1, never).is_err());
            assert_eq!(remote.remote_calls().len(), 1);
        }
    }

    #[test]
    fn invalid_scope_stops_before_network_and_bad_bindings_stop_before_encoding() {
        let (remote, grant, mut pull) = fixture("# A\nx\n# B\ny");
        let root = tempfile::tempdir().expect("root");
        let mut index = grant.open_accepted(root.path()).expect("open");
        let mut wrong = grant.clone();
        wrong.partition = "other".into();
        assert!(reconcile(&remote, &mut index, &wrong, 1, never).is_err());
        assert!(remote.remote_calls().is_empty());
        pull["can_publish"] = json!(true);
        for (path, bad) in [
            ("/partition", json!("other")),
            ("/profile", json!(V2)),
            ("/revision", json!("8")),
            ("/bindings/1/byte_end", json!(0)),
            ("/bindings/1/input_digest", json!("invalid")),
            ("/bindings/1/ordinal", json!(0)),
            ("/bindings/1/vector", json!("invalid")),
        ] {
            let mut row = pull.clone();
            *row.pointer_mut(path).expect("field") = bad;
            answer(&remote, "context.vector_pull", &row);
            assert!(reconcile(&remote, &mut index, &grant, 1, never).is_err());
        }
        assert!(index.search("Title", None, 3).expect("search").is_empty());
    }

    #[test]
    fn invalid_vectors_never_install_even_with_matching_digest() {
        let (remote, grant, mut pull) = fixture("section");
        let root = tempfile::tempdir().expect("root");
        let mut index = grant.open_accepted(root.path()).expect("open");
        for bytes in [vec![0; BYTES], vec![0xff; BYTES], vec![0; BYTES - 1]] {
            ready(&mut pull["bindings"][0], &bytes);
            answer(&remote, "context.vector_pull", &pull);
            assert!(reconcile(&remote, &mut index, &grant, 0, never).is_err());
        }
        ready(&mut pull["bindings"][0], &raw(V1, &unit()).expect("unit"));
        pull["bindings"][0]["vector_digest"] = json!("0".repeat(64));
        answer(&remote, "context.vector_pull", &pull);
        assert!(reconcile(&remote, &mut index, &grant, 0, never).is_err());
        assert!(index.vectors("file", "7", V1).expect("vectors").is_empty());
    }
}
