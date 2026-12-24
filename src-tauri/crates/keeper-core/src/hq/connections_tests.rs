//! What the drives of a started service follow (E11-REQ-24 to 27): every drive's
//! own, a run a person asks for from the press to its end, and what a window is
//! told as it goes. The jobs are judged by the contract's own rules.

use std::collections::BTreeMap;

use keeper_accounts_api::DomainKind::{General, Group, Personal};
use keeper_settings::connections::{
    ConnectionChange as Change, ConnectionDocumentVm, ConnectionEnd, ConnectionOpenState as Open,
    ConnectionRunsVm, ConnectionsVm,
};
use keeper_settings_api::connections::{Direction, Every, Keep, Provider, LEASE_MS};
use keeper_testkit::jobs::{JobsReplica, JobsServer, Role};

use super::*;
use crate::hq::connections::follow;

const TOOL: (&str, &str) = ("connection-own", "connection-own.runner-1");

/// The agents server: one domain's jobs and documents each.
struct Server {
    domains: BTreeMap<&'static str, JobsServer>,
    role: Role,
    open: Mutex<BTreeMap<String, Arc<JobsReplica>>>,
}

impl Server {
    fn of(domains: &[&'static str], role: Role) -> Arc<Server> {
        let domains = domains.iter().map(|name| (*name, JobsServer::new(name)));
        let server = Server {
            domains: domains.collect(),
            role,
            open: Mutex::default(),
        };
        for jobs in server.domains.values() {
            jobs.set_now(now());
        }
        Arc::new(server)
    }

    /// The jobs of `domain` as its server has them.
    fn jobs(&self, domain: &str) -> Vec<keeper_jobs_api::model::Job> {
        let jobs = &self.domains[domain];
        jobs.hub()
            .rows("jobs")
            .iter()
            .filter_map(|row| jobs.job(row["id"].as_str()?))
            .collect()
    }

    fn device(&self, domain: &str) -> Arc<JobsReplica> {
        Arc::clone(&lock(&self.open)[domain])
    }

    /// The runner of `own` sends a command, and this device hears of it.
    fn runner(&self, name: &str, payload: Value) -> Option<String> {
        let attempt = self.domains["own"]
            .command(TOOL.0, TOOL.1, name, payload)
            .expect("taken");
        self.device("own").sync_now();
        attempt.map(|attempt| attempt.as_str().to_owned())
    }
}

impl Opener for Server {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, keeper_ports::ReplicaError> {
        let none = JobsServer::new(&spec.database);
        let jobs = self.domains.get(spec.database.as_str()).unwrap_or(&none);
        let client = spec.client_id.as_deref().unwrap_or("local");
        let (_, replica) = jobs.device("ana", client, self.role);
        replica.subscribe(Unit::of("dir", &spec.database))?;
        replica.sync_now();
        replica.set_online(spec.link.is_some());
        lock(&self.open).insert(spec.database, Arc::clone(&replica));
        Ok(replica)
    }
    fn remove(&self, replica: &std::path::Path) -> std::io::Result<()> {
        std::fs::remove_file(replica)
    }
}

fn now() -> u64 {
    u64::try_from(sessions::now_ms()).expect("a time")
}

async fn device(world: &World, server: &Arc<Server>) -> Arc<Hq> {
    let kinds = [("own", Personal), ("crew", Group), ("makidrive", General)];
    let listed: Vec<_> = kinds.map(|(name, kind)| entry(name, kind)).to_vec();
    world.paired("https://hq.example.org", &["own", "crew", "makidrive"]);
    *lock(&world.routes.discovery) = Some(Ok(described(&listed)));
    let hq = Hq::new(
        Arc::clone(&world.platform) as Arc<dyn Platform>,
        Arc::clone(server) as Arc<dyn Opener>,
        Arc::clone(&world.routes) as Arc<dyn Routes>,
        Arc::new(signin::NoAccount),
        "keeper on test".to_owned(),
        || DeviceHosts::same("test"),
    );
    hq.start().await.expect("starts");
    until("the domains link", || {
        ["own", "crew", "makidrive"]
            .iter()
            .all(|name| linked(&hq, name))
    })
    .await;
    // The first look asks for the domains' runs, and the next round brings them.
    let (vm, _) = hq.connections();
    assert_eq!(vm.drives.len(), 3);
    for domain in ["own", "crew", "makidrive"] {
        server.device(domain).sync_now();
    }
    hq
}

fn code() -> ConnectionDocumentVm {
    ConnectionDocumentVm {
        provider: Provider::Github,
        account: "ada".to_owned(),
        secret: None,
        include: vec!["ada/*".to_owned()],
        branch: None,
        direction: Direction::In,
        every: Every::Day,
        runner: "runner-1".to_owned(),
        target: "files/code".to_owned(),
        keep_days: None,
        trusted: false,
    }
}

fn add(name: &str) -> Change {
    Change::Add {
        name: name.to_owned(),
        document: code(),
    }
}

/// Every connection listed, by its drive.
fn listed(vm: &ConnectionsVm) -> Vec<(&str, &str)> {
    let drives = vm.drives.iter();
    let named = drives.flat_map(|drive| {
        let names = drive.connections.iter();
        names.map(|one| (drive.domain.as_str(), one.name.as_str()))
    });
    named.collect()
}

/// What is said of the runs of `own`'s `code`.
fn runs(hq: &Hq) -> ConnectionRunsVm {
    let (vm, _) = hq.connections();
    let own = &vm.drives[0].connections[0];
    own.runs.clone().expect("the rows are here")
}

fn state(hq: &Hq) -> Option<Open> {
    runs(hq).open.map(|open| open.state)
}

/// INV-1: two drives follow something under one name, and each is its own.
#[tokio::test]
async fn each_drive_has_its_own_connections() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"], Role::Editor);
    let hq = device(&world, &server).await;
    for domain in ["own", "crew"] {
        assert_eq!(hq.change_connection(domain, &add("code")), None);
    }
    let (vm, turn) = hq.connections();
    assert_eq!(listed(&vm), [("own", "code"), ("crew", "code")]);
    assert_eq!(vm.drives.len(), 3);
    assert!(vm.drives[2].fixed.is_some(), "the operator's");
    assert!(!vm.shapes.is_empty());
    // It is due since it was written, and late a day after that.
    let runs = vm.drives[0].connections[0].runs.clone().expect("here");
    assert_eq!((runs.due, runs.late_since_ms), (true, None));
    let late = turn.expect("a time") - now();
    assert!((23 * 3_600_000..=24 * 3_600_000).contains(&late), "{late}");

    let elsewhere = hq.change_connection("elsewhere", &add("code"));
    assert!(elsewhere.is_some_and(|why| why.sentence.contains("no longer")));
    let remove = Change::Remove {
        name: "code".to_owned(),
    };
    assert_eq!(hq.change_connection("own", &remove), None);
    assert_eq!(listed(&hq.connections().0), [("crew", "code")]);
}

/// E11-REQ-27: one press is one job of the connection's runner, and its states
/// are told as the runner takes it and ends it.
#[tokio::test]
async fn a_press_is_one_run_of_the_named_runner() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"], Role::Editor);
    let hq = device(&world, &server).await;
    for domain in ["own", "crew"] {
        assert_eq!(hq.change_connection(domain, &add("code")), None);
    }
    assert_eq!(state(&hq), None);

    assert_eq!(hq.sync_connection("own", "code"), None);
    let jobs = server.jobs("own");
    let [job] = jobs.as_slice() else {
        panic!("one job: {jobs:?}");
    };
    assert_eq!(job.kind, "connection.sync");
    assert_eq!(job.runs_on.to_string(), "node:connection");
    assert_eq!(job.max_attempts, 3);
    assert_eq!(
        job.input.as_ref().expect("an input")["params"],
        serde_json::json!({"connection": "code", "runner": "runner-1", "reason": "asked"})
    );
    assert_eq!(state(&hq), Some(Open::Waiting));
    // Another press while it waits is not another run.
    let again = hq.sync_connection("own", "code");
    assert_eq!(again.as_deref(), Some("A run waits for runner-1 already."));
    assert_eq!(server.jobs("own").len(), 1);
    assert_eq!(server.jobs("crew").len(), 0);

    let declared = serde_json::json!({"capabilities": ["connection"]});
    server.runner("jobs.declare_capability", declared);
    let claim = serde_json::json!({
        "job_id": job.id, "expected_claim_revision": 0, "lease_ms": LEASE_MS,
    });
    let attempt = server.runner("jobs.claim", claim).expect("an attempt");
    assert_eq!(state(&hq), Some(Open::Running));
    let again = hq.sync_connection("own", "code");
    assert_eq!(again.as_deref(), Some("A run is under way."));

    let done = serde_json::json!({
        "job_id": job.id, "attempt_id": attempt, "effects": [],
        "result": {"connection": "code", "outcome": "ok", "counts": {"added": 300}},
    });
    server.runner("jobs.complete", done);
    let ended = runs(&hq);
    assert_eq!(ended.open, None);
    let last = ended.last.expect("a run");
    assert_eq!(last.end, ConnectionEnd::Done);
    assert_eq!(last.counts.expect("counts").added, 300);
    assert_eq!(hq.sync_connection("own", "gone").as_deref(), {
        Some("This connection is not there any more.")
    });
}

/// E12-REQ-13: *Keep the outside one* is one `asked` job of the connection's
/// runner whose `resolve` names the file, also while another run is under way; its
/// end settles the conflict, or has it there again with what the runner said.
#[tokio::test]
async fn a_choice_is_one_run_that_names_the_file() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"], Role::Editor);
    let hq = device(&world, &server).await;
    let hub = server.domains["own"].hub();
    let entry = |id: &str, parent: &str, name: &str, kind: &str, author: &str| {
        let row = serde_json::json!({
            "id": id, "domain": "own", "drive_key": "own/main", "parent_id": parent,
            "name": name, "name_fold": name, "kind": kind, "lifecycle": "live",
            "revision": "7", "author_actor": author,
        });
        hub.put("files_entries", row.as_object().expect("a row").clone());
    };
    entry("root", "root", "main", "dir", "ana");
    entry("papers", "root", "papers", "dir", "ana");
    entry("plan", "papers", "Plan.md", "file", "ana");
    entry("text", "papers", "Plan.outside.md", "file", TOOL.0);
    let ana = serde_json::json!({"id": "ana", "kind": "person"});
    hub.put("actors", ana.as_object().expect("a row").clone());
    let drive = Unit::of("files_drive", "own/main");
    server.device("own").subscribe(drive).expect("asked");
    let papers = Change::Add {
        name: "papers".to_owned(),
        document: ConnectionDocumentVm {
            provider: Provider::Google,
            secret: Some("op://connections/ada".to_owned()),
            include: vec!["file:doc".to_owned()],
            direction: Direction::Both,
            target: "papers".to_owned(),
            ..code()
        },
    };
    assert_eq!(hq.change_connection("own", &papers), None);
    let declared = serde_json::json!({"capabilities": ["connection"]});
    server.runner("jobs.declare_capability", declared);
    let keep = |entry: &str, side: Keep| hq.keep_side("own", "papers", entry, side);
    // A runner takes one run after the other, so no two end at one time.
    let (start, taken) = (now(), std::cell::Cell::new(0));
    let claims = |job: &str| {
        taken.set(taken.get() + 1);
        server.domains["own"].set_now(start + taken.get());
        let claim = serde_json::json!({
            "job_id": job, "expected_claim_revision": 0, "lease_ms": LEASE_MS,
        });
        server.runner("jobs.claim", claim).expect("an attempt")
    };
    let ends = |job: &str, attempt: &str, conflicts: Value| {
        let done = serde_json::json!({
            "job_id": job, "attempt_id": attempt, "effects": [], "result": {
                "connection": "papers", "outcome": "partial", "conflicts": conflicts,
                "items": [{"name": "Plan", "revision": "r", "path": "Plan.md",
                           "url": "https://docs.google.com/document/d/doc/edit"}],
            },
        });
        server.runner("jobs.complete", done);
    };
    let settle = || {
        let found = runs(&hq).found.expect("a run told");
        found
            .conflicts
            .into_iter()
            .next()
            .and_then(|one| one.settle)
    };
    let open = |but: &[String]| {
        let jobs = server.jobs("own").into_iter();
        jobs.map(|job| job.id)
            .find(|id| !but.contains(id))
            .expect("a new job")
    };

    assert_eq!(
        keep("plan", Keep::Outside).as_deref(),
        Some("This conflict is over: no run names it any more.")
    );
    assert_eq!(hq.sync_connection("own", "papers"), None);
    let first = open(&[]);
    let attempt = claims(&first);
    let both = serde_json::json!([
        {"path": "Plan.md", "entry_id": "plan", "kind": "changed_both"},
    ]);
    ends(&first, &attempt, both.clone());
    assert_eq!(
        settle().expect("a conflict").keeps,
        [Keep::Here, Keep::Outside]
    );
    let origin = hq.connection_origin("own", "plan", None).expect("a copy");
    assert!(origin.sends && origin.conflict.is_some());
    let head =
        "---\ngoogle:\n  id: \"x\"\n  url: \"https://docs.google.com/forms/d/x/edit\"\n---\n";
    assert!(hq.connection_origin("own", "text", Some(head)).is_some());
    assert_eq!(hq.connection_origin("own", "text", Some("# No head")), None);

    // Another run is under way: it began without the choice, which waits its turn.
    assert_eq!(hq.sync_connection("own", "papers"), None);
    let second = open(std::slice::from_ref(&first));
    let attempt = claims(&second);
    assert_eq!(keep("plan", Keep::Outside), None);
    let third = open(&[first.clone(), second.clone()]);
    let jobs = server.jobs("own");
    assert_eq!(jobs.len(), 3);
    let choice = jobs.iter().find(|job| job.id == third).expect("the choice");
    assert_eq!(choice.kind, "connection.sync");
    assert_eq!(
        choice.input.as_ref().expect("an input")["params"],
        serde_json::json!({
            "connection": "papers", "runner": "runner-1", "reason": "asked",
            "resolve": [{"entry_id": "plan", "keep": "outside"}],
        })
    );
    let again = keep("plan", Keep::Here);
    assert_eq!(again.as_deref(), Some("One of the two was chosen already."));
    assert_eq!(server.jobs("own").len(), 3);
    ends(&second, &attempt, both.clone());
    let chosen = settle().and_then(|settle| settle.chosen).expect("it waits");
    assert_eq!(
        (chosen.state, chosen.runner.as_str()),
        (Open::Waiting, "runner-1")
    );

    // It fails: the conflict is there again, with the runner's own sentence.
    let attempt = claims(&third);
    let failed = serde_json::json!({
        "job_id": third, "attempt_id": attempt, "error_code": "connection.sync.signed_out",
        "sentence": "Google wants the account to sign in again.", "retryable": false,
    });
    server.runner("jobs.fail", failed);
    let left = settle().expect("a conflict");
    assert_eq!((left.keeps.len(), left.chosen), (2, None));
    assert!(left.again.is_some_and(|why| why.contains("sign in again")));

    // And the next one settles it.
    assert_eq!(keep("plan", Keep::Outside), None);
    let fourth = open(&[first, second, third]);
    let attempt = claims(&fourth);
    ends(&fourth, &attempt, serde_json::json!([]));
    assert_eq!(settle(), None);
    // keeper wrote neither text: the rows are the runner's to change.
    assert_eq!(hub.rows("files_entries").len(), 4);
}

/// Without a link the press is kept, told as on its way, and goes out once.
#[tokio::test]
async fn a_press_without_a_link_goes_out_later() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"], Role::Editor);
    let hq = device(&world, &server).await;
    assert_eq!(hq.change_connection("own", &add("code")), None);
    runs(&hq);
    server.device("own").set_online(false);
    assert_eq!(hq.sync_connection("own", "code"), None);
    assert_eq!(state(&hq), Some(Open::Sending));
    let again = hq.sync_connection("own", "code");
    assert_eq!(again.as_deref(), Some("A run was asked for already."));
    assert_eq!(server.jobs("own").len(), 0);

    // With no window that asks: the drive is heard again, and it goes.
    server.device("own").set_online(true);
    until("it went out", || {
        server.device("own").sync_now();
        server.jobs("own").len() == 1
    })
    .await;
    server.device("own").sync_now();
    assert_eq!(state(&hq), Some(Open::Waiting));
}

/// Who may not start a run is told so, and nothing waits.
#[tokio::test]
async fn a_reader_starts_no_run() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"], Role::Reader);
    let hq = device(&world, &server).await;
    assert_eq!(hq.change_connection("own", &add("code")), None);
    let refused = hq.sync_connection("own", "code");
    let why = "Only an editor of this drive can start a run.";
    assert_eq!(refused.as_deref(), Some(why));
    let said = runs(&hq);
    assert_eq!((said.open, said.ask_refused.as_deref()), (None, Some(why)));
    assert_eq!(server.jobs("own").len(), 0);
}

/// A window hears what is there at once, and each change after it, also one that
/// only waits here for the link.
#[tokio::test]
async fn a_window_follows_the_connections() {
    let world = World::new();
    let server = Server::of(&["own", "crew", "makidrive"], Role::Editor);
    let hq = device(&world, &server).await;
    let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
    let following = tokio::spawn(follow(Arc::clone(&hq), move |vm| {
        tell.send(vm.clone()).is_ok()
    }));
    let first = told.recv().await.expect("the first");
    assert_eq!(listed(&first), []);
    let writing = Arc::clone(&hq);
    let wrote = tokio::task::spawn_blocking(move || writing.change_connection("own", &add("code")));
    assert_eq!(wrote.await.expect("ran"), None);
    let within = Duration::from_secs(10);
    let named = async {
        while let Some(vm) = told.recv().await {
            if listed(&vm) == [("own", "code")] {
                return;
            }
        }
    };
    tokio::time::timeout(within, named).await.expect("told");
    server.device("own").set_online(false);
    let asking = Arc::clone(&hq);
    let asked = tokio::task::spawn_blocking(move || asking.sync_connection("own", "code"));
    assert_eq!(asked.await.expect("ran"), None);
    let sending = async {
        while let Some(vm) = told.recv().await {
            let runs = vm.drives[0].connections[0].runs.as_ref();
            let open = runs.and_then(|runs| runs.open.as_ref());
            if open.is_some_and(|open| open.state == Open::Sending) {
                return;
            }
        }
    };
    tokio::time::timeout(within, sending).await.expect("told");
    drop(told);
    following.abort();
}
