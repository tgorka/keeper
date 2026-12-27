//! Story 123.7 (rung `jobs`, AC3): `keeper-cli jobs` is generated from the
//! jobs module's catalogue and keeps 122.4's command line — the module's
//! arguments before the verb (`--state --url --actor --client --token-env
//! --wait-ms`), `--domain`, `submit KIND --input <json>`, `show`/`cancel
//! JOB_ID` — its JSON shapes and its exit codes. keeper-hq's `jobs_cli`
//! scenario drives the same argv against a live server; these run with the
//! server unreachable, the paths 122.4 takes offline.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_keeper-cli");
const DEAD_URL: &str = "http://127.0.0.1:9";

/// `keeper-cli --json jobs --state <state> --url <dead> --actor ana
/// --client c-ana --wait-ms 10 <verb…>`, its token in `env`.
fn jobs(state: &Path, env: &[(&str, &str)], verb: &[&str]) -> (u8, Value, String) {
    let mut cmd = crate::own_home::alone(Command::new(BIN));
    cmd.args(["--json", "jobs", "--state"])
        .arg(state)
        .args([
            "--url",
            DEAD_URL,
            "--actor",
            "ana",
            "--client",
            "c-ana",
            "--wait-ms",
            "10",
        ])
        .args(verb)
        .env_clear()
        .envs(crate::own_home::vars())
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .stdin(Stdio::null());
    for (key, value) in env {
        cmd.env(key, value);
    }
    let Output {
        status,
        stdout,
        stderr,
    } = cmd.output().expect("keeper-cli runs");
    let text = String::from_utf8_lossy(&stdout).into_owned();
    let json = serde_json::from_str(text.trim().lines().last().unwrap_or(""))
        .unwrap_or_else(|e| panic!("{e}: {text} {}", String::from_utf8_lossy(&stderr)));
    let code = u8::try_from(status.code().expect("exited")).expect("a small code");
    (code, json, text + String::from_utf8_lossy(&stderr).as_ref())
}

const TOKEN: (&str, &str) = ("KEEPER_JOBS_TOKEN", "t0ken");

/// No token: a configuration error, before anything is opened.
#[test]
fn without_a_token_the_verb_is_a_configuration_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (code, json, _) = jobs(dir.path(), &[], &["ls"]);
    assert_eq!(code, 2, "{json}");
    assert_eq!(json["ok"], false);
    assert_eq!(json["code"], "config");
    // `--token-env` names another variable.
    let (code, json, _) = jobs(
        dir.path(),
        &[("MY_TOKEN", "t0ken")],
        &["--token-env", "MY_TOKEN", "ls"],
    );
    assert_eq!(json["code"], "offline", "{json}");
    assert_eq!(code, 1);
}

/// Offline with a list of domains held from an earlier discovery: `ls`
/// shows the domain's last state; an unheld domain is `not_held` without
/// its name; `submit` is queued and `pending` (exit 4), and `ls` then lists
/// it pending; `show` and `cancel` of a job no domain holds are
/// `unknown_job`.
#[test]
fn offline_the_generated_verbs_answer_as_122_4_s_did() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = dir.path();
    std::fs::write(state.join("jobs-domains.json"), r#"["neuradrive"]"#).expect("held list");

    let (code, json, _) = jobs(state, &[TOKEN], &["ls", "--domain", "neuradrive"]);
    assert_eq!(code, 0, "{json}");
    assert_eq!(json["ok"], true);
    assert_eq!(json["domains"][0]["domain"], "neuradrive");
    assert_eq!(json["domains"][0]["freshness"], "offline");
    assert_eq!(json["domains"][0]["jobs"], serde_json::json!([]));

    let (code, json, raw) = jobs(state, &[TOKEN], &["ls", "--domain", "tgdrive"]);
    assert_eq!(code, 2, "{json}");
    assert_eq!(json["code"], "not_held");
    assert!(!raw.contains("tgdrive"), "{raw}");

    let input = r#"{"refs": [], "params": {"tag": "x"}}"#;
    let (code, sent, _) = jobs(
        state,
        &[TOKEN],
        &[
            "submit",
            "test.annotate",
            "--domain",
            "neuradrive",
            "--input",
            input,
            "--runs-on",
            "server",
            "--max-attempts",
            "2",
        ],
    );
    assert_eq!(code, 4, "{sent}");
    assert_eq!(sent["ok"], true);
    assert_eq!(sent["outcome"], "pending");
    assert_eq!(sent["domain"], "neuradrive");
    assert_eq!(sent["descriptor"], "jobs.submit");
    let job_id = sent["job_id"].as_str().expect("job id");
    assert_eq!(job_id.len(), 26);

    let (code, json, _) = jobs(state, &[TOKEN], &["ls"]);
    assert_eq!(code, 0, "{json}");
    let pending = &json["domains"][0]["pending"][0];
    assert_eq!(pending["jobId"], job_id, "{json}");
    assert_eq!(pending["state"], "pending");
    assert_eq!(pending["kind"], "test.annotate");

    for verb in [
        &["show", "01J00000000000000000000099"][..],
        &[
            "cancel",
            "01J00000000000000000000099",
            "--domain",
            "neuradrive",
        ][..],
    ] {
        let (code, json, _) = jobs(state, &[TOKEN], verb);
        assert_eq!(code, 2, "{json}");
        assert_eq!(json["code"], "unknown_job");
    }
}
