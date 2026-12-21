#!/usr/bin/env python3
"""check-pure-client.py on a small crate written here: what it follows and what it stops at."""
import contextlib
import importlib.util
import io
import pathlib
import shutil
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
sys.dont_write_bytecode = True  # no scripts/__pycache__ from loading the gate
spec = importlib.util.spec_from_file_location("gate", HERE / "check-pure-client.py")
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)

LIB = '''
fn run() {
    macro_rules! keeper_with_commands {
        ($builder:expr) => {
            $builder.invoke_handler(tauri::generate_handler![
                cmds::bare,
                cmds::relayed_one,
                cmds::branch_returns,
                cmds::branch_falls_through,
                cmds::negated,
                cmds::nested,
                cmds::through_branched_sink,
                cmds::owed,
                cmds::conjunct,
                cmds::imported,
                cmds::inert,
                cmds::builds_positive,
                cmds::nested_if,
                cmds::nested_else,
            ])
        };
    }
    builder.setup(|app| {
        cmds::task();
        if builds {
            hq_ipc::init();
        }
        Ok(())
    });
    builder.register_asynchronous_uri_scheme_protocol("keeper-x", |c, r, s| {
        x_protocol::handle(r);
    });
}
'''

CMDS = '''
use crate::notes_vault::{vault, other as renamed};

#[tauri::command]
pub async fn bare() { let _ = crate::files_drives::held(); }

#[tauri::command]
pub async fn relayed_one() -> R {
    relayed!("relayed_one", json!({}));
    notes_vault::vault()
}

#[tauri::command]
pub async fn branch_returns() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return crate::relay::call("x", json!({})).await;
    }
    sessions_root::zone_of("r");
}

#[tauri::command]
pub async fn branch_falls_through() {
    if in_daemon_mode() {
        tracing::info!("still runs what follows");
    }
    sessions_root::zone_of("r");
}

#[tauri::command]
pub async fn negated() {
    if !crate::shell_mode::is_shell() {
        crate::hq_ipc::service();
    }
}

#[tauri::command]
pub async fn nested() {
    #[cfg(target_os = "macos")]
    return linked::go();
    #[cfg(not(target_os = "macos"))]
    unsupported()
}

#[cfg(target_os = "macos")]
mod linked {
    pub fn go() { let _ = crate::hq_ipc::service(); }
}

#[tauri::command]
pub async fn through_branched_sink() { crate::files_drives::open("d"); }

#[tauri::command]
pub async fn owed() {
    // Daemon mode: the answer is owed (D-5): none.
    if in_daemon_mode() {
        return Ok(None);
    }
}

#[tauri::command]
pub async fn conjunct() {
    if LOCK.get().is_none() && !crate::shell_mode::is_shell() {
        crate::hq_ipc::service();
    }
}

#[tauri::command]
pub async fn imported() { renamed(); }

#[tauri::command]
pub async fn inert() { crate::hq_ipc::end("s"); }

#[tauri::command]
pub async fn builds_positive() {
    if crate::hq_ipc::builds_here(crate::hq_ipc::in_daemon_mode()) {
        return;
    }
    crate::files_drives::held();
}

#[tauri::command]
pub async fn nested_if() {
    tauri::async_runtime::spawn(async move {
        if in_daemon_mode() {
            return;
        }
    });
    notes_vault::vault();
}

#[tauri::command]
pub async fn nested_else() {
    if let Ok(dir) = data_dir() {
        if crate::shell_mode::is_shell() {
            crate::relay::call();
        } else {
            crate::hq_ipc::service();
        }
    }
}

pub fn task() { let _ = "notes_vault::vault()"; account_ipc::tick(); }

#[cfg(test)]
mod tests {
    fn t() { crate::hq_ipc::service(); }
}
'''

HQ = '''
static HQ: OnceLock<Hq> = OnceLock::new();
pub fn in_daemon_mode() -> bool { crate::shell_mode::is_shell() }
pub fn service() -> Option<Hq> { HQ.get().cloned() }
pub fn init() { if !builds_here(in_daemon_mode()) { return; } service(); }
pub fn end(id: &str) { if let Some(hq) = HQ.get() { hq.close(id); } }
'''

FILES = '''
pub fn held() -> Vec<D> { vec![] }
pub fn open(domain: &str) -> R {
    if crate::hq_ipc::in_daemon_mode() {
        return crate::relay::call("files_open", json!({}));
    }
    crate::hq_ipc::service()
}
'''


def crate_dir():
    root = pathlib.Path(tempfile.mkdtemp(prefix="pure-client-"))
    for name, text in {
        "lib.rs": LIB,
        "cmds.rs": CMDS,
        "hq_ipc.rs": HQ,
        "files_drives.rs": FILES,
        "notes_vault.rs": "pub fn vault() {}\npub fn other() {}\n",
        "sessions_root.rs": "pub fn zone_of(r: &str) {}\n",
        "shell_mode.rs": "pub fn is_shell() -> bool { false }\n",
        "relay.rs": "pub async fn call() {}\n",
        "account_ipc.rs": "static RUNTIME: R = R;\npub fn tick() { RUNTIME.go(); }\n",
        "x_protocol.rs": "pub fn handle(r: R) { crate::files_drives::held(); }\n",
        "cmds_tests.rs": "fn t() { crate::hq_ipc::service(); }\n",
    }.items():
        (root / name).write_text(text)
    return root


def main():
    src = crate_dir()
    try:
        return check(src)
    finally:
        shutil.rmtree(src, ignore_errors=True)


def check(src):
    found, commands = gate.reaches(inert=["hq_ipc::end"], src=src)
    got = set(found)
    want = {
        "bare:drives",
        "branch_falls_through:zones",
        "nested:hq",  # the macOS reading links `linked`
        "owed:owed",
        "imported:notes",
        "setup:cmds::task:account",
        "protocol:x_protocol:drives",
        "builds_positive:drives",  # `builds_here(daemon)` is the embedded branch
        "nested_if:notes",  # an `if` inside a closure decides nothing for the body
    }
    failures = []
    if got != want:
        failures.append(f"reaches: missing {sorted(want - got)}, extra {sorted(got - want)}")
    if commands != 14:
        failures.append(f"commands read: {commands}")
    if found.get("imported:notes") != ["cmds::imported", "notes_vault::other"]:
        failures.append(f"chain through a renamed import: {found.get('imported:notes')}")

    # The verdict: listed reaches pass, an unlisted one and a stale line fail.
    gate.SRC, gate.MIN_COMMANDS = src, 1
    expected = src / "expected.toml"
    listed = sorted(want)

    def run(lines, *argv):
        expected.write_text(lines)
        gate.EXPECTED = expected
        with contextlib.redirect_stderr(io.StringIO()), contextlib.redirect_stdout(io.StringIO()):
            return gate.main(list(argv))

    body = "S1 = [\n" + "".join(f'  "{k}",\n' for k in listed) + ']\n[stays]\n"hq_ipc::end" = "harmless"\n'
    if run(body) != 0:
        failures.append("every reach listed: the gate should pass")
    if run(body, "--strict") != 1:
        failures.append("--strict: the gate should fail while a story lists a reach")
    if run(body.replace('  "bare:drives",\n', "")) != 1:
        failures.append("an unlisted reach: the gate should fail")
    if run(body.replace("S1 = [\n", 'S1 = [\n  "gone:drives",\n')) != 1:
        failures.append("a stale line: the gate should fail")
    if run(body.replace('"hq_ipc::end"', '"hq_ipc::gone"')) != 1:
        failures.append("[stays] naming no function: the gate should fail")

    if failures:
        print("check-pure-client-test:\n  " + "\n  ".join(failures), file=sys.stderr)
        return 1
    print("check-pure-client-test: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
