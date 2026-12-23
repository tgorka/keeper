//! The other side of a person's keeper: the real `keeperd` on their data folder, as a
//! service manager starts it, `keeper-cli` as a program calls it, and keeper's window
//! beside it ([`crate::window`], which draws nothing and asks what this run asks).

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Door, WireError};
use serde_json::{json, Value};

use crate::person::Person;
use crate::world::{until, World};

/// `PATH` as a systemd user manager gives it where nobody set another.
const SYSTEMD_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/bin:/bin";
/// keeperd's log at its most talkative about drafts.
const TALKATIVE: &str = "info,keeper_messages=trace,keeper_daemon=debug,keeper_wire=debug";

pub struct Service {
    home: PathBuf,
    data: PathBuf,
    bin: PathBuf,
    logs: PathBuf,
    child: Option<Child>,
    runs: u32,
    runtime: tokio::runtime::Runtime,
}

fn only_the_owners(at: &Path) {
    let mode = std::fs::Permissions::from_mode(0o700);
    std::fs::set_permissions(at, mode).expect("the owner's alone");
}

impl Service {
    pub fn new(world: &World, person: &Person) -> Self {
        Self {
            home: person.home.clone(),
            data: person.data.clone(),
            bin: world.bin.clone(),
            logs: world.logs.clone(),
            child: None,
            runs: 0,
            runtime: tokio::runtime::Runtime::new().expect("a runtime"),
        }
    }

    /// `program` with nothing of this process's environment but whose it is.
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(self.bin.join(program));
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("USER", "user")
            .env("LOGNAME", "user")
            .env("LANG", "C.UTF-8")
            .env("PATH", SYSTEMD_PATH)
            .current_dir(&self.home)
            .stdin(Stdio::null());
        command
    }

    fn window_socket(&self) -> PathBuf {
        self.home.join("window.sock")
    }

    /// Start keeperd, and keeper's window beside it.
    pub fn up(&mut self) {
        self.runs += 1;
        let log = self.logs.join(format!("keeperd-{}.log", self.runs));
        let runtime = self.home.join("runtime");
        std::fs::create_dir_all(&runtime).expect("a folder");
        for folder in [&runtime, &self.data] {
            only_the_owners(folder);
        }
        // keeperd hands its end of the pair at a number of its own; the window's
        // program takes it as its standard input.
        let window = self.home.join("keeper-window");
        let driver = std::env::current_exe().expect("this program");
        let bash = self.bin.join("bash");
        let start = format!(
            "#!/usr/bin/env -S {} -e\nexec {} --window <&\"$KEEPER_SHELL_FD\"\n",
            bash.display(),
            driver.display()
        );
        std::fs::write(&window, start).expect("the window's start");
        only_the_owners(&window);
        let mut command = self.command("keeperd");
        command
            .arg("--service")
            .env("XDG_RUNTIME_DIR", runtime)
            // A debug build's seams: the secret store in a file, and the program it
            // starts as keeper's window.
            .env("KEEPER_TEST_SECRETS", self.home.join("secrets.json"))
            .env("KEEPER_SHELL_BIN", &window)
            .env(crate::window::SOCKET, self.window_socket())
            .env("RUST_LOG", TALKATIVE)
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).expect("keeperd's log"));
        self.child = Some(command.spawn().expect("keeperd starts"));
        let said = || std::fs::read_to_string(&log).unwrap_or_default();
        let ready = || said().contains("daemon.ready").then_some(());
        until("keeperd is ready", ready, said);

        let _ = std::fs::remove_file(self.window_socket());
        self.runtime.block_on(async {
            let client = Client::connect(&self.data, "keeper-e2e");
            let client = client.await.expect("keeperd's socket answers");
            client.open_window(None).await.expect("the window opens");
        });
        let there = || UnixStream::connect(self.window_socket()).ok();
        until("the window is there", there, said);
    }

    /// Stop it as a service manager does.
    pub fn down(&mut self) {
        let mut child = self.child.take().expect("it runs");
        let asked = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status();
        assert!(asked.is_ok_and(|status| status.success()), "kill runs");
        until(
            "keeperd stops",
            || child.try_wait().expect("waited"),
            || "it runs".to_owned(),
        );
    }

    /// `operation` as keeper's window asks it: over the pair, as the person.
    #[track_caller]
    pub fn ask(&self, operation: &str, input: &Value) -> Value {
        let mut stream = UnixStream::connect(self.window_socket()).expect("the window is there");
        let asked = json!({ "operation": operation, "input": input });
        writeln!(stream, "{asked}").expect("asked");
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).expect("told");
        let answer: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        assert!(answer.get("output").is_some(), "{operation}: {line}");
        answer["output"].clone()
    }

    /// The programs' drafts that wait, as the person's window reads them.
    #[track_caller]
    pub fn drafts(&self) -> Vec<Value> {
        let read = self.ask("messages.drafts", &json!({}));
        read["drafts"].as_array().cloned().expect("a list")
    }

    /// Say what the person does with `draft`; the hold that beginning to send gives.
    #[track_caller]
    pub fn settle(&self, draft: &str, step: &str, hold: Option<&str>) -> Option<String> {
        let mut input = json!({ "draft": draft, "step": step });
        if let Some(hold) = hold {
            input["hold"] = json!(hold);
        }
        let settled = self.ask("messages.settle", &input);
        settled["hold"].as_str().map(str::to_owned)
    }

    /// `keeper-cli <args>`: whether it did it, and what it printed.
    pub fn cli(&self, args: &[&str]) -> (bool, String) {
        let mut command = self.command("keeper-cli");
        let output = command.arg("--json").args(args).output();
        let output = output.expect("keeper-cli runs");
        let said = [output.stdout, output.stderr].concat();
        let said = String::from_utf8_lossy(&said).into_owned();
        (output.status.success(), said)
    }

    /// `operation` over keeperd's socket, as a program that comes by `door`.
    pub fn knock(&self, door: Door, operation: &str) -> Result<Value, WireError> {
        self.runtime.block_on(async {
            let client = Client::connect(&self.data, "keeper-e2e");
            let client = client.await.expect("keeperd's socket answers");
            let options = CallOptions {
                door: Some(door),
                ..CallOptions::default()
            };
            client.call(operation, json!({}), options).await
        })
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
