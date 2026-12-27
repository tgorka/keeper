//! The list of the other machines against two throwaway T3 Codes linked to each
//! other (AA/AD-11, A2-REQ-05..07), run by `probe/linked.sh` inside its sandbox:
//! keeper's real module over the real provider on `alder`, and `birch` linked to
//! it. Ignored by default. It starts both servers itself, in homes of its own and
//! on loopback, and refuses to run with a home that is a person's.
//!
//! It takes some minutes: nothing is made faster than keeper is.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_companion::{connect, index, machines, organize, send, settings, Companion, Lent};
use keeper_companion_api::{
    CompanionReason, MachineState, OrganizeChange, OrganizeInput, OtherMachinesAccess,
    OtherMachinesInput, SendInput, Shelf, StopInput, ThreadRowVm, ThreadState, ThreadsInput,
    ThreadsPageVm,
};
use keeper_ports::companion::{CompanionServer, Redacted, Redactor, Secrets};
use keeper_testkit::companion::{FakeSwitch, FixedDrives, MemoryHistory};
use serde_json::{json, Value};

use crate::live::{launch, project, Now, Store};
use crate::{Config, Environment, T3Server};

/// The person's own server's port, and what lies near it.
const FIRST_PORT: u16 = 3800;

struct Plain;
impl Redactor for Plain {
    fn redact(&self, text: &str) -> Redacted {
        Redacted {
            text: text.to_owned(),
            count: 0,
        }
    }
}

/// One throwaway T3 Code, ended with the test whatever becomes of it.
struct Machine {
    name: &'static str,
    server: PathBuf,
    home: PathBuf,
    base: PathBuf,
    port: u16,
    child: Option<Child>,
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.signal("CONT");
        self.stop();
    }
}

impl Machine {
    fn new(name: &'static str, port: u16, server: &Path, root: &Path) -> Self {
        assert!(port >= FIRST_PORT, "a port of the person's");
        let home = root.join(name);
        let base = home.join("t3");
        std::fs::create_dir_all(base.join("userdata")).expect("a home");
        std::fs::create_dir_all(home.join("work")).expect("a work folder");
        let mut providers = serde_json::Map::new();
        for driver in [
            "codex",
            "claudeAgent",
            "cursor",
            "fx",
            "opencode",
            "antigravity",
            "kiro",
            "pi",
            "muse",
        ] {
            providers.insert(
                driver.to_owned(),
                json!({ "driver": driver, "enabled": false }),
            );
        }
        let agent = std::env::var("KEEPER_T3_AGENT").expect("KEEPER_T3_AGENT");
        let node = std::env::var("KEEPER_T3_NODE").expect("KEEPER_T3_NODE");
        providers.insert(
            "stub".to_owned(),
            json!({ "driver": "acpRegistry", "displayName": "Stub", "enabled": true,
                    "config": { "source": "local", "commandPath": node, "commandArgs": [agent] } }),
        );
        let settings = json!({ "environmentName": name, "providerInstances": providers });
        std::fs::write(base.join("userdata/settings.json"), settings.to_string())
            .expect("settings");
        Self {
            name,
            server: server.to_owned(),
            home,
            base,
            port,
            child: None,
        }
    }

    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// T3's command with nothing of this process's environment but its `PATH`.
    fn command(&self) -> Command {
        let mut command = Command::new(&self.server);
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("USER", "user")
            .env("LANG", "C.UTF-8")
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("T3CODE_LAN", "false")
            .env("T3CODE_TELEMETRY_ENABLED", "false")
            .env("T3CODE_NO_BROWSER", "true")
            .current_dir(&self.home)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    async fn start(&mut self) {
        let child = self
            .command()
            .args(["serve", "--host", "127.0.0.1", "--port"])
            .arg(self.port.to_string())
            .arg("--no-browser")
            .arg("--base-dir")
            .arg(&self.base)
            .arg(self.home.join("work"))
            .stdout(Stdio::null())
            .spawn()
            .expect("a server");
        self.child = Some(child);
        let provider = self.provider(Arc::new(Store::default()));
        let until = Instant::now() + Duration::from_secs(60);
        while provider.probe().await.is_err() {
            assert!(Instant::now() < until, "{} did not start", self.name);
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    fn signal(&self, name: &str) {
        if let Some(child) = &self.child {
            let _ = Command::new("kill")
                .args([format!("-{name}"), child.id().to_string()])
                .status();
        }
    }

    fn stop(&mut self) {
        self.signal("TERM");
        if let Some(mut child) = self.child.take() {
            let until = Instant::now() + Duration::from_secs(10);
            while matches!(child.try_wait(), Ok(None)) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// What T3's command line prints for `args`, as JSON where it is.
    fn cli(&self, args: &[&str]) -> Value {
        let output = self
            .command()
            .args(args)
            .arg("--base-dir")
            .arg(&self.base)
            .output()
            .expect("the command line ran");
        assert!(output.status.success(), "{} {args:?}", self.name);
        serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
    }

    /// Sessions of T3 here whose label holds `label`.
    fn sessions(&self, label: &str) -> Vec<Value> {
        let listed = self.cli(&["auth", "session", "list", "--json"]);
        let sessions = listed.as_array().expect("the sessions").clone();
        let named = |session: &Value| {
            let of = session["client"]["label"].as_str();
            of.or(session["label"].as_str())
                .is_some_and(|name| name.contains(label))
        };
        sessions.into_iter().filter(named).collect()
    }

    fn provider(&self, secrets: Arc<dyn Secrets>) -> T3Server {
        T3Server::new(Config {
            environment: Environment {
                cli: Some(self.server.clone()),
                home: Some(self.base.clone()),
                t3_home: None,
                user_home: None,
                path: std::env::var_os("PATH"),
            },
            secrets,
            clock: Arc::new(Now),
        })
    }
}

/// A page of the active shelf with the other machines' rows.
async fn page(companion: &Companion) -> ThreadsPageVm {
    let input = ThreadsInput {
        shelf: Shelf::Active,
        cursor: None,
        limit: Some(200),
        machines: Some(true),
    };
    index::threads(companion, input).await.expect("a page")
}

/// The page once `what` holds of it, waited for as a window waits.
async fn until(
    companion: &Companion,
    within: Duration,
    says: &str,
    what: impl Fn(&ThreadsPageVm) -> bool,
) -> ThreadsPageVm {
    let started = Instant::now();
    let mut shown = page(companion).await;
    while !what(&shown) {
        assert!(started.elapsed() < within, "{says}: {shown:#?}");
        let input = keeper_companion_api::NextInput {
            revision: shown.revision,
            shelf: Shelf::Active,
            limit: Some(200),
            machines: Some(true),
        };
        let next = tokio::time::timeout(Duration::from_secs(5), index::next(companion, input));
        shown = match next.await {
            Ok(next) => next.expect("a page"),
            Err(_) => page(companion).await,
        };
    }
    println!("{says}: {:.1} s", started.elapsed().as_secs_f32());
    shown
}

fn row<'a>(page: &'a ThreadsPageVm, title: &str) -> Option<&'a ThreadRowVm> {
    page.rows.iter().find(|row| row.title == title)
}

fn state(page: &ThreadsPageVm) -> Option<MachineState> {
    page.machines.first().map(|machine| machine.state)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "runs only inside probe/linked.sh, against two throwaway T3s"]
async fn linked_machines_stand_in_the_list() {
    assert_eq!(
        std::env::var("KEEPER_T3_LIVE").as_deref(),
        Ok("1"),
        "refusing to run: KEEPER_T3_LIVE=1 is not set"
    );
    let own = std::env::var_os("HOME")
        .map(PathBuf::from)
        .expect("a HOME of the trial's own");
    assert!(
        !own.join(".t3").exists(),
        "refusing to run: this is a person's home"
    );
    let server = PathBuf::from(std::env::var_os("KEEPER_T3_SERVER").expect("KEEPER_T3_SERVER"));
    let root = own.join("linked");
    let mut alder = Machine::new("alder", 3841, &server, &root);
    let mut birch = Machine::new("birch", 3842, &server, &root);
    alder.start().await;
    birch.start().await;

    // The person links them, each to the other, for reading.
    for (from, to) in [(&alder, &birch), (&birch, &alder)] {
        let code = to.cli(&["auth", "pairing", "create", "--json"]);
        let code = code["credential"].as_str().expect("a code").to_owned();
        let origin = to.origin();
        let link = [
            "environment",
            "link",
            &origin,
            "--pairing-code",
            &code,
            "--access",
            "read-only",
        ];
        from.cli(&link);
    }

    // On birch one asks, one waits for approval, one works, one is quiet.
    let there = birch.provider(Arc::new(Store::default()));
    there.issue().await.expect("a session of birch's");
    let garden = project(&there, &birch.home.join("garden")).await;
    for (title, text) in [
        ("Asks a question", "INPUT"),
        ("Asks for approval", "ASK"),
        ("Works on", "HANG"),
        ("Is quiet", "Say hello"),
    ] {
        launch(&there, &garden, title, text).await;
    }
    let birch_id = there.probe().await.expect("birch").environment_id;

    // keeper on alder: connected, and the list of the others is off.
    let store = Arc::new(Store::default());
    let here = alder.provider(Arc::clone(&store) as Arc<_>);
    let companion = Companion::new(Lent {
        server: Some(Arc::new(here.clone())),
        switch: Arc::new(FakeSwitch::new(true)),
        redactor: Arc::new(Plain),
        clock: Arc::new(Now),
        history: Arc::new(MemoryHistory::default()),
        drives: Arc::new(FixedDrives::default()),
    });
    let running = companion.start();
    connect::connect(&companion).await.expect("connected");
    let mine = project(&here, &alder.home.join("orchard")).await;
    launch(&here, &mine, "On this device", "Say hello").await;
    let within = Duration::from_secs(20);
    tokio::time::timeout(within, async {
        while companion.listing(|listing| !listing.live() || listing.threads().count() == 0) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("this device's list");
    assert!(
        alder.sessions("keeper list").is_empty(),
        "nothing is taken before the person says so"
    );
    let off = until(&companion, within, "off, and said", |page| {
        page.others.sentence.is_some()
    })
    .await;
    assert_eq!(off.others.access, OtherMachinesAccess::Off);
    assert_eq!(
        off.others.sentence.as_deref(),
        Some("The conversations of 1 other machine are left out.")
    );
    assert!(off.machines.is_empty() && off.rows.iter().all(|row| row.machine.here));

    // The person's press.
    let on = OtherMachinesInput { on: true };
    let said = machines::other_machines(&companion, on).await.expect("on");
    assert_eq!(said.access, OtherMachinesAccess::On);
    let session = alder.sessions("keeper list");
    assert_eq!(session.len(), 1, "{session:#?}");
    assert_eq!(session[0]["scopes"], json!(["orchestration:read"]));
    let shown = until(
        &companion,
        Duration::from_secs(30),
        "birch's rows",
        |page| {
            let waits =
                |title| row(page, title).is_some_and(|row| row.state == ThreadState::NeedsYou);
            waits("Asks a question")
                && waits("Asks for approval")
                && row(page, "Is quiet").is_some()
        },
    )
    .await;
    assert_eq!(state(&shown), Some(MachineState::Answers));
    for title in [
        "Asks a question",
        "Asks for approval",
        "Works on",
        "Is quiet",
    ] {
        let row = row(&shown, title).expect(title);
        assert!(!row.machine.here);
        assert_eq!(row.machine.environment_id, birch_id);
        assert_eq!(row.machine.label, "birch");
        assert_eq!(row.machine.old_ms, None);
        assert_eq!(row.project.key, format!("{birch_id}/{garden}"));
        let folder = row.project.folder.as_deref().expect("a folder");
        assert!(!folder.contains('/'), "its last name alone: {folder}");
    }
    assert_eq!(
        row(&shown, "Works on").map(|row| row.state),
        Some(ThreadState::Working)
    );
    let quiet = row(&shown, "On this device").expect("this device's row");
    assert!(quiet.machine.here);
    // Who does not ask for them gets this device's alone.
    let plain = ThreadsInput {
        shelf: Shelf::Active,
        cursor: None,
        limit: None,
        machines: None,
    };
    let plain = index::threads(&companion, plain).await.expect("a page");
    assert!(plain.rows.iter().all(|row| row.machine.here));
    assert_eq!(plain.counts.active as usize, plain.rows.len());

    // It opens at the T3 of this device, and nothing else is done with it.
    let asks = row(&shown, "Asks a question").expect("the row").id.clone();
    let place = keeper_companion::window::window(
        &companion,
        keeper_companion_api::WindowInput {
            thread_id: Some(asks.clone()),
            environment_id: Some(birch_id.clone()),
            ..Default::default()
        },
    )
    .await
    .expect("a place");
    let linked = format!("{}/linked/", alder.origin());
    assert!(place.url.starts_with(&linked), "opens over alder");
    assert!(place
        .url
        .ends_with(&format!("/{birch_id}/{asks}?connect=true")));
    let change = OrganizeInput {
        thread_id: asks.clone(),
        environment_id: Some(birch_id.clone()),
        change: OrganizeChange::Archive,
        snoozed_until_ms: None,
    };
    let refused = organize::organize(&companion, change).await;
    assert_eq!(refused, Err(keeper_companion::Fault::OtherMachine));
    let text = SendInput {
        thread_id: asks.clone(),
        environment_id: Some(birch_id.clone()),
        text: "no".to_owned(),
        command_id: "c1".to_owned(),
        message_id: None,
    };
    let refused = send::send(&companion, text).await;
    assert_eq!(refused, Err(keeper_companion::Fault::OtherMachine));
    let stop = StopInput {
        thread_id: asks,
        environment_id: Some(birch_id.clone()),
        command_id: None,
    };
    let refused = send::stop(&companion, stop).await;
    assert_eq!(refused, Err(keeper_companion::Fault::OtherMachine));

    // birch stands still: its rows stay with their age, and this device goes on.
    birch.signal("STOP");
    let old = until(
        &companion,
        Duration::from_secs(90),
        "birch is silent",
        |page| state(page) == Some(MachineState::Silent),
    )
    .await;
    assert_eq!(
        old.machines[0].sentence.as_deref(),
        Some("birch does not answer.")
    );
    let asked = row(&old, "Asks a question").expect("its rows stay");
    assert_eq!(asked.machine.old_ms, old.machines[0].heard_at_ms);
    assert!(asked.machine.old_ms.is_some());
    let started = Instant::now();
    launch(&here, &mine, "Meanwhile here", "Say hello").await;
    until(
        &companion,
        Duration::from_secs(5),
        "this device goes on",
        |page| row(page, "Meanwhile here").is_some_and(|row| row.machine.here),
    )
    .await;
    assert!(started.elapsed() < Duration::from_secs(5));

    // And again.
    birch.signal("CONT");
    launch(&there, &garden, "After the pause", "HANG").await;
    let back = until(
        &companion,
        Duration::from_secs(90),
        "birch is back",
        |page| row(page, "After the pause").is_some(),
    )
    .await;
    assert_eq!(state(&back), Some(MachineState::Answers));
    assert!(back.rows.iter().all(|row| row.machine.old_ms.is_none()));

    // The link is taken back on birch, which alder's list of links cannot tell.
    let link = birch.sessions("alder");
    assert_eq!(link.len(), 1, "{link:#?}");
    let id = link[0]["sessionId"].as_str().expect("an id").to_owned();
    birch.cli(&["auth", "session", "revoke", &id]);
    let refused = until(
        &companion,
        Duration::from_secs(90),
        "birch refuses",
        |page| state(page) == Some(MachineState::Refused),
    )
    .await;
    assert!(row(&refused, "Asks a question").is_some_and(|row| row.machine.old_ms.is_some()));

    // The link runs out: alder's own word for it, once its clock says so.
    alder.stop();
    let node = std::env::var("KEEPER_T3_NODE").expect("KEEPER_T3_NODE");
    let past = "const { DatabaseSync } = require('node:sqlite'); const fs = require('node:fs'); \
        let n = 0; for (const f of fs.readdirSync(process.argv[1])) { \
        if (!/\\.(sqlite|db)$/.test(f)) continue; const db = new DatabaseSync(process.argv[1] + '/' + f); \
        if (db.prepare(\"SELECT 1 FROM sqlite_master WHERE name='peer_environment_links'\").get()) \
        n += db.prepare(\"UPDATE peer_environment_links SET expires_at='2020-01-01T00:00:00.000Z'\").run().changes; \
        db.close(); } process.exit(n === 1 ? 0 : 1);";
    let done = Command::new(node)
        .args(["-e", past])
        .arg(alder.base.join("userdata"))
        .stderr(Stdio::null())
        .status()
        .expect("node ran");
    assert!(done.success(), "the link's end was set back");
    alder.start().await;
    let expired = until(
        &companion,
        Duration::from_secs(150),
        "the link expired",
        |page| state(page) == Some(MachineState::Expired),
    )
    .await;
    assert_eq!(
        expired.machines[0].sentence.as_deref(),
        Some("The link to birch has expired. Link it again in T3 Code.")
    );
    let settings = settings::settings(&companion).await.expect("settings");
    assert_eq!(settings.other_machines.access, OtherMachinesAccess::On);

    // Off by the switch: T3 has no such session any more, and no row is left.
    let off = OtherMachinesInput { on: false };
    let said = machines::other_machines(&companion, off)
        .await
        .expect("off");
    assert_eq!(said.access, OtherMachinesAccess::Off);
    assert!(alder.sessions("keeper list").is_empty());
    assert!(page(&companion)
        .await
        .rows
        .iter()
        .all(|row| row.machine.here));

    // And by disconnecting, both.
    machines::other_machines(&companion, on).await.expect("on");
    assert_eq!(alder.sessions("keeper list").len(), 1);
    let status = connect::disconnect(&companion).await.expect("disconnected");
    assert_eq!(status.reason, Some(CompanionReason::NotConnected));
    assert!(alder.sessions("keeper").is_empty(), "neither is left in T3");
    let environment = here.probe().await.expect("alder").environment_id;
    for key in [
        format!("companion/{environment}"),
        format!("companion/{environment}/list"),
    ] {
        assert_eq!(store.get(&key), Ok(None), "{key}");
    }
    companion.stop(running).await;
}
