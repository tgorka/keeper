//! Context follows the selected domain's live Keeper replica. It has no HTTP
//! transport, token file or pairing of its own. The device's existing gate
//! applies to every Syncular operation. Leases bound offline reads.

use anyhow::{ensure, Context as _, Result};
use keeper_kce::{e5::Encoder, engine, sync};
use keeper_ports::{LinkState, ReplicaError, Source};
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

const UNAVAILABLE: &str = "Context unavailable";
type Bind = dyn Fn() -> Option<(String, Source)> + Send + Sync;
pub struct Context {
    home: PathBuf,
    source: Box<Bind>,
    encoder: Mutex<Option<Encoder>>,
    proposals: bool,
}

pub struct Session {
    context: Arc<Context>,
    engine: engine::Engine,
}

struct Binding {
    root: PathBuf,
    source: Source,
    server: String,
}

impl Context {
    /// An explicit private installation path opts this composition in. The
    /// directory contains public model artifacts and an owner-only replica.
    pub fn configured(
        source: impl Fn() -> Option<(String, Source)> + Send + Sync + 'static,
    ) -> Option<Arc<Self>> {
        let home = PathBuf::from(std::env::var_os("KEEPER_CONTEXT_DIR")?);
        let meta = home.symlink_metadata().ok()?;
        if !home.is_absolute() || !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
            return None;
        }
        let context = Arc::new(Self {
            home,
            source: Box::new(source),
            encoder: Mutex::default(),
            proposals: std::env::var_os("KEEPER_CONTEXT_PROPOSALS").is_some_and(|s| s == "review"),
        });
        tokio::spawn(follow(Arc::downgrade(&context)));
        Some(context)
    }

    pub fn session(self: &Arc<Self>) -> Session {
        Session {
            context: self.clone(),
            engine: engine::Engine::default(),
        }
    }

    fn bind(&self) -> Result<Binding> {
        let (server, source) = (self.source)().context(UNAVAILABLE)?;
        // No joins between different servers, actors, domains or device pairings.
        use sha2::Digest;
        let scope =
            serde_json::to_vec(&(&server, &source.database, &source.actor, &source.client))?;
        let root = self.home.join(format!(
            "state-{}",
            hex::encode(sha2::Sha256::digest(scope))
        ));
        if !root.exists() {
            fs::DirBuilder::new().mode(0o700).create(&root)?;
        }
        let binding = Binding {
            root,
            server,
            source,
        };
        match binding.source.replica.watch().borrow().link {
            LinkState::Refused => {
                sync::deny(&binding.root);
                anyhow::bail!(UNAVAILABLE);
            }
            LinkState::Closed | LinkState::Local => anyhow::bail!(UNAVAILABLE),
            _ => {}
        }
        Ok(binding)
    }

    fn check(&self, binding: &Binding) -> Result<()> {
        let current = self.bind()?;
        ensure!(
            binding.server == current.server
                && binding.source.database == current.source.database
                && binding.source.client == current.source.client
                && binding.source.actor == current.source.actor
                && Arc::ptr_eq(&binding.source.replica, &current.source.replica),
            UNAVAILABLE
        );
        Ok(())
    }

    fn encode(&self, text: &str) -> Result<Vec<f32>> {
        let mut encoder = self
            .encoder
            .lock()
            .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
        if encoder.is_none() {
            let lib = if cfg!(target_os = "macos") {
                "libonnxruntime.dylib"
            } else {
                "libonnxruntime.so"
            };
            *encoder = Some(Encoder::load(
                &self.home.join("model"),
                &self.home.join(lib),
            )?);
        }
        encoder.as_mut().context(UNAVAILABLE)?.query(text)
    }

    fn refresh(&self, binding: &Binding) -> Result<()> {
        let source = &binding.source;
        let mut batches = 0_usize;
        let mut query = |params: Value| -> Result<Value> {
            self.check(binding)?;
            let manifest = params["kind"] == "manifest";
            let response = source.replica.remote_query("context.replica", params);
            let mut rows = response.map_err(|e| {
                match &e {
                    ReplicaError::Remote {
                        code, retryable, ..
                    } => {
                        if !retryable
                            || matches!(
                                code.as_str(),
                                "operation.forbidden"
                                    | "sync.credential_refused"
                                    | "sync.forbidden"
                                    | "sync.auth_required"
                            )
                        {
                            sync::deny(&binding.root);
                        }
                        tracing::warn!(retryable, "context operation refused");
                    }
                    ReplicaError::Unheard { .. } => tracing::debug!("context offline"),
                    _ => tracing::warn!("context transport unavailable"),
                }
                anyhow::anyhow!(UNAVAILABLE)
            })?;
            ensure!(rows.len() == 1, UNAVAILABLE);
            let mut row = rows.pop().context(UNAVAILABLE)?;
            if manifest {
                row.insert("domain".into(), json!(source.database));
                if row.get("unchanged") == Some(&Value::Bool(false)) {
                    tracing::info!(
                        files = row
                            .get("files")
                            .and_then(serde_json::Value::as_array)
                            .map(Vec::len),
                        "context projection changing"
                    );
                }
            } else {
                batches += 1;
                if batches.is_multiple_of(100) {
                    tracing::info!(batches, "receiving context");
                }
            }
            self.check(binding)?;
            Ok(Value::Object(row))
        };
        sync::refresh(&binding.root, &source.client, &mut query)?;
        if batches > 0 {
            tracing::info!(batches, "context projection ready");
        }
        Ok(())
    }
}

async fn follow(context: Weak<Context>) {
    // Coalesce row notifications and refresh the authority lease even when
    // the owner's embeddings changed without touching the domain's head.
    while let Some(owner) = context.upgrade() {
        let Ok(binding) = owner.bind() else {
            drop(owner);
            tokio::time::sleep(Duration::from_secs(3)).await;
            continue;
        };
        let mut changes = binding.source.replica.watch();
        let before = *changes.borrow_and_update();
        let ok = tokio::task::spawn_blocking(move || owner.refresh(&binding).is_ok())
            .await
            .unwrap_or(false);
        if !ok {
            tracing::warn!("context refresh deferred");
        }
        let wait = if ok { 90 } else { 15 };
        let next = changes.wait_for(|current| {
            current.rows != before.rows
                || current.directory != before.directory
                || current.link != before.link
        });
        if tokio::time::timeout(Duration::from_secs(wait), next)
            .await
            .is_ok()
        {
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }
}

fn identity(db: &rusqlite::Connection, domain: &str) -> Result<String> {
    let (actual,generation):(String,String)=db.query_row(
        "SELECT (SELECT value FROM meta WHERE key='domain'),(SELECT value FROM meta WHERE key='generation')",[],|r| Ok((r.get(0)?,r.get(1)?)))?;
    ensure!(actual == domain, UNAVAILABLE);
    Ok(generation)
}

impl Session {
    /// No transport diagnostics or application data in an error.
    pub fn call(&mut self, operation: &str, input: Value) -> Option<Value> {
        self.execute(operation, input).ok()
    }
    fn execute(&mut self, operation: &str, input: Value) -> Result<Value> {
        let context = &self.context;
        if matches!(operation, "kce.pending" | "kce.inspect" | "kce.decide") {
            return self.review(operation, input);
        }
        if operation == "kce.tools" {
            ensure!(input == json!({}), UNAVAILABLE);
            let mut list = engine::tools();
            if !context.proposals {
                list.as_array_mut()
                    .context(UNAVAILABLE)?
                    .retain(|tool| tool["name"] != "memory_propose");
            }
            return Ok(list);
        }
        ensure!(input.as_object().is_some_and(|v| v.len() == 2), UNAVAILABLE);
        let name = input["name"].as_str().context(UNAVAILABLE)?;
        let propose = name == "memory_propose";
        ensure!(
            (propose && context.proposals && operation == "kce.propose")
                || (!propose && operation == "kce.read"),
            UNAVAILABLE
        );
        let binding = context.bind()?;
        let source = &binding.source;
        let open = || sync::open(&binding.root, &source.client);
        let db = open()?;
        let generation = identity(&db, &source.database)?;
        let answer = self
            .engine
            .call(&db, name, &input["arguments"], &mut |text| {
                context.encode(text)
            })?;
        drop(db);
        context.check(&binding)?;
        ensure!(
            identity(&open()?, &source.database)? == generation,
            UNAVAILABLE
        );
        if !propose {
            return Ok(answer);
        }
        let lease = read_lease(&binding.root)?;
        ensure!(
            lease["generation"] == generation
                && lease["client"] == source.client
                && lease["domain"] == source.database,
            UNAVAILABLE
        );
        let id = answer["id"].as_str().context(UNAVAILABLE)?;
        let params = json!({"version":1,"profile":lease["profile"],"epoch":lease["epoch"],"generation":generation,
            "expires_ms":lease["expires"],"proposal":answer});
        let ack = source
            .replica
            .remote_command("context.replica_propose", id, params)?;
        ensure!(ack.request_id == id, UNAVAILABLE);
        let row = json!({"id":id});
        Ok(
            json!({"content":[{"type":"text","text":row.to_string()}],"structuredContent":row,"isError":false}),
        )
    }
}
fn read_lease(root: &Path) -> Result<Value> {
    let path = root.join("lease");
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() < 4096 && meta.permissions().mode() & 0o077 == 0,
        UNAVAILABLE
    );
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

// A read-only MCP caller cannot reach this path. The person supplies an
// independent five-minute grant through the CLI. HQ binds it to the paired
// reviewer, a different device from the author, and this exact generation.
impl Session {
    fn review(&self, op: &str, mut params: Value) -> Result<Value> {
        ensure!(
            std::env::var_os("KEEPER_CONTEXT_REVIEW").is_some_and(|s| s == "independent"),
            UNAVAILABLE
        );
        let execution = params["execution_id"]
            .as_str()
            .and_then(|s| s.strip_prefix("replica-review."))
            .context(UNAVAILABLE)?;
        ensure!(
            execution.len() == 64 && execution.bytes().all(|b| b.is_ascii_hexdigit()),
            UNAVAILABLE
        );
        let obj = params.as_object_mut().context(UNAVAILABLE)?;
        ensure!(
            obj.len() == if op == "kce.pending" { 1 } else { 2 },
            UNAVAILABLE
        );
        ensure!(
            obj.insert("version".to_owned(), json!(1)).is_none(),
            UNAVAILABLE
        );
        let binding = self.context.bind()?;
        let source = &binding.source;
        let current = || -> Result<String> {
            self.context.check(&binding)?;
            identity(
                &sync::open(&binding.root, &source.client)?,
                &source.database,
            )
        };
        let generation = current()?;
        if op == "kce.decide" {
            let request = params["decision"]["request_id"]
                .as_str()
                .context(UNAVAILABLE)?
                .to_owned();
            let result =
                source
                    .replica
                    .remote_command("context.memory_review", &request, params)?;
            ensure!(result.request_id == request, UNAVAILABLE);
            return Ok(json!({"status":if result.cached{"cached"}else{"applied"}}));
        }
        let name = if op == "kce.pending" {
            "context.replica_pending"
        } else {
            "context.memory_inspect"
        };
        let mut rows = source.replica.remote_query(name, params)?;
        ensure!(rows.len() == 1 && current()? == generation, UNAVAILABLE);
        Ok(Value::Object(rows.pop().context(UNAVAILABLE)?))
    }
}
