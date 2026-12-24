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
mod cmds;
mod more;
mod hq_ipc;
mod files_drives;
mod notes_vault;
mod sessions_root;
mod shell_mode;
mod relay;
mod account_ipc;
mod x_protocol;
mod window;
mod deep;
#[cfg(target_os = "android")]
mod droid;

fn run_with() {
    cmds::boot();
    builder.on_window_event(move |window, event| {
        cmds::on_event();
    });
    app.run(app_event);
}

fn app_event() { crate::hq_ipc::service(); }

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
                more::assoc,
                more::trait_by_mention,
                more::own_method,
                more::lazy,
                more::card_only,
                more::inner_return,
                more::closure_return,
                more::paren_negated,
                more::negated_group,
                more::equals_false,
                more::else_returns,
                more::nested_in_then,
                more::release_only,
                more::external_window,
                deep::cmd,
                more::daemon_and_x,
                more::x_or_daemon,
                more::x_and_not_daemon,
                more::group_eq_false,
                more::nested_else_if,
                more::via_return,
                more::via_param,
                more::via_field,
                more::hidden_cmd,
                more::as_value,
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

pub fn boot() { crate::sessions_root::zone_of("r"); }
pub fn on_event() { crate::notes_vault::vault(); }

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


MORE = '''
use std::sync::LazyLock;
use tauri::Window;

pub struct Lookup;
impl Lookup {
    pub fn new() -> Self { crate::files_drives::held(); Lookup }
}

pub trait Resolve { fn join(&self); }
pub struct Writer;
impl Resolve for Writer {
    fn join(&self) { crate::notes_vault::vault(); }
}
fn resolve(r: &dyn Resolve) { r.join(); }

pub struct Card;
impl Card {
    pub fn open(&self) {}
    fn helper(&self) { crate::sessions_root::zone_of("r"); }
    pub fn run(&self) { self.helper(); }
}
pub fn open() { crate::hq_ipc::service(); }

static JOBS: LazyLock<u8> = LazyLock::new(|| { worker(); 0 });
fn worker() { crate::files_drives::held(); }

#[tauri::command] pub async fn assoc() { let _ = Lookup::new(); }
#[tauri::command] pub async fn trait_by_mention() { resolve(&Writer); }
#[tauri::command] pub async fn own_method() { Card.run(); }
#[tauri::command] pub async fn lazy() { let _ = *JOBS; }
#[tauri::command] pub async fn card_only() { Card.open(); }

#[tauri::command]
pub async fn inner_return() {
    if in_daemon_mode() {
        if let Some(x) = y {
            return x;
        }
    }
    crate::hq_ipc::service();
}

#[tauri::command]
pub async fn closure_return() {
    if crate::hq_ipc::in_daemon_mode() {
        spawn(async move { return; });
    }
    crate::sessions_root::zone_of("r");
}

#[tauri::command]
pub async fn paren_negated() {
    if !(crate::hq_ipc::in_daemon_mode()) {
        crate::hq_ipc::service();
    }
}

#[tauri::command]
pub async fn negated_group() {
    if !(crate::hq_ipc::in_daemon_mode() || x) {
        crate::files_drives::held();
    }
}

#[tauri::command]
pub async fn equals_false() {
    if crate::hq_ipc::in_daemon_mode() == false {
        crate::notes_vault::vault();
    }
}

#[tauri::command]
pub async fn else_returns() {
    if !crate::hq_ipc::in_daemon_mode() {
        x();
    } else {
        return crate::relay::call();
    }
    crate::hq_ipc::service();
}

#[tauri::command]
pub async fn nested_in_then() {
    if crate::hq_ipc::in_daemon_mode() {
        if crate::shell_mode::is_shell() {
            crate::relay::call();
        } else {
            crate::hq_ipc::service();
        }
        return;
    }
}

#[cfg(not(debug_assertions))]
fn release_helper() { crate::files_drives::held(); }
#[cfg(debug_assertions)]
fn release_helper() {}

#[tauri::command] pub async fn release_only() { release_helper(); }

#[tauri::command] pub async fn external_window(w: Window) { w.show(); }

fn orphan() { crate::notes_vault::vault(); }

#[tauri::command]
pub async fn daemon_and_x() {
    if !(crate::hq_ipc::in_daemon_mode() && x) {
        crate::hq_ipc::service();
    }
}

#[tauri::command]
pub async fn x_or_daemon() {
    if !(x || crate::hq_ipc::in_daemon_mode()) {
        return crate::relay::call();
    }
    crate::notes_vault::vault();
}

#[tauri::command]
pub async fn x_and_not_daemon() {
    if !(x && !crate::hq_ipc::in_daemon_mode()) {
        crate::sessions_root::zone_of("r");
    }
}

#[tauri::command]
pub async fn group_eq_false() {
    if (crate::hq_ipc::in_daemon_mode() || x) == false {
        crate::files_drives::held();
    }
}

#[tauri::command]
pub async fn nested_else_if() {
    spawn(async move {
        if crate::hq_ipc::in_daemon_mode() {
            crate::relay::call();
        } else if y {
            crate::hq_ipc::service();
        } else {
            z();
        }
    });
    crate::notes_vault::vault();
}

pub struct Store;
impl Store {
    pub fn write(&self) { crate::files_drives::held(); }
}
fn active_store() -> &'static Store { unimplemented!() }
fn use_store(s: &Store) { s.write(); }
pub struct Holder { store: Store }
impl Holder {
    pub fn make() -> Self { unimplemented!() }
    pub fn go(&self) { self.store.write(); }
}

#[tauri::command] pub async fn via_return() { active_store().write(); }
#[tauri::command] pub async fn via_param() { use_store(get()); }
#[tauri::command] pub async fn via_field() { Holder::make().go(); }

pub struct Hidden;
impl Hidden {
    pub fn act(&self) { crate::hq_ipc::service(); }
}
#[tauri::command]
pub async fn hidden_cmd() {
    relayed!("hidden", json!({}));
    Hidden.act();
}

fn helper(x: u8) { crate::sessions_root::zone_of("r"); }
#[tauri::command] pub async fn as_value() { xs.iter().map(helper); }
'''

WINDOW = '''
pub struct Window;
impl Drop for Window {
    fn drop(&mut self) { crate::hq_ipc::service(); }
}
'''

DEEP = '''
#[tauri::command]
pub async fn cmd() { crate::files_drives::held(); }
'''

DROID = '''
fn only_on_android() { crate::hq_ipc::service(); }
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
        "more.rs": MORE,
        "window.rs": WINDOW,
        "sub/deep.rs": DEEP,
        "droid.rs": DROID,
    }.items():
        (root / name).parent.mkdir(parents=True, exist_ok=True)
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
        "assoc:drives",  # `Type::f`
        "trait_by_mention:notes",  # a type passed as a trait object: its trait methods
        "own_method:zones",  # `self.helper()` on the function's own type
        "lazy:drives",  # a `LazyLock` initializer where the static is named
        "inner_return:hq",  # a `return` inside an inner `if let` does not end the branch
        "closure_return:zones",  # nor one inside a closure
        "equals_false:notes",  # `daemon == false`: likewise
        "release_only:drives",  # the release reading
        "cmd:drives",  # a module in a subdirectory
        "fn:more::orphan:notes",  # reached by no root: a root of its own
        "fn:more::open:hq",  # `Card.open()` is `Card::open`, not the free `open`
        "fn:window::Window::drop:hq",  # `use tauri::Window` is not the crate's `Window`
        "daemon_and_x:hq",  # `!(daemon && x)`: unknown, both sides kept
        "x_or_daemon:notes",  # `!(x || daemon)` is false: the `else` side and what follows run
        "x_and_not_daemon:zones",  # `!(x && !daemon)` is true: the `then` side runs
        "group_eq_false:drives",  # `(daemon || x) == false`: a shape not read, both kept
        "nested_else_if:notes",  # an `else if` chain blanked whole keeps the braces balanced
        "via_return:drives",  # the receiver's type is what the callee returns
        "via_param:drives",  # the parameter's type
        "via_field:drives",  # the owner's field's type
        "fn:more::Hidden::act:hq",  # only an embedded caller: no daemon path reaches it
        "as_value:zones",  # a function passed as a value
        "run:cmds::boot:zones",  # `run_with`'s own start
        "event:window:notes",  # a `move |…|` event closure
        "event:run:hq",  # a handler passed by name
    }
    failures = []
    if got != want:
        failures.append(f"reaches: missing {sorted(want - got)}, extra {sorted(got - want)}")
    if commands != 39:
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

    # Fail closed: a cfg predicate the reading does not know, a handler it cannot find.
    for name, text, what in (
        ("more.rs", MORE + "\n#[cfg(foo)]\nfn x() {}\n", "unknown cfg predicate"),
        ("lib.rs", LIB.replace("deep::cmd,", "deep::cmd,\n                cmds::nowhere,"), "cannot find"),
    ):
        broken = crate_dir()
        try:
            (broken / name).write_text(text)
            try:
                gate.reaches(inert=["hq_ipc::end"], src=broken)
                failures.append(f"{what}: the reading should refuse")
            except ValueError as error:
                if what not in str(error):
                    failures.append(f"{what}: refused for another reason: {error}")
        finally:
            shutil.rmtree(broken, ignore_errors=True)

    # Modular commands/*.rs registration: shared + desktop read, mobile ignored on desktop,
    # and `.invoke_handler(window_gate::gated(commands::dispatch))` adds no spurious reaches.
    modular = pathlib.Path(tempfile.mkdtemp(prefix="pure-client-mod-"))
    try:
        for name, text in {
            "lib.rs": '''
mod commands;
mod cmds;
mod hq_ipc;
mod files_drives;
mod shell_mode;

fn run_with() {
    let builder = tauri::Builder::default()
        .invoke_handler(window_gate::gated(commands::dispatch));
}
''',
            "commands/mod.rs": '''
command_domains!(alpha);
''',
            "commands/alpha.rs": '''
command_domain! {
    shared: [
        cmds::shared_cmd,
    ],
    desktop: [
        cmds::desktop_cmd,
    ],
    mobile: [
        cmds::mobile_only_twin,
    ],
}
''',
            "cmds.rs": '''
#[tauri::command]
pub async fn shared_cmd() { let _ = crate::files_drives::held(); }
#[cfg(desktop)]
#[tauri::command]
pub async fn desktop_cmd() { let _ = crate::hq_ipc::service(); }
#[cfg(not(desktop))]
#[tauri::command]
pub async fn mobile_only_twin() {}
''',
            "hq_ipc.rs": HQ,
            "files_drives.rs": FILES,
            "shell_mode.rs": "pub fn is_shell() -> bool { false }\n",
        }.items():
            (modular / name).parent.mkdir(parents=True, exist_ok=True)
            (modular / name).write_text(text)
        m_found, m_commands = gate.reaches(inert=["hq_ipc::end"], src=modular)
        if m_commands != 2:
            failures.append(f"modular commands read: {m_commands} (expected 2)")
        if set(m_found) != {"shared_cmd:drives", "desktop_cmd:hq"}:
            failures.append(f"modular reaches: {sorted(m_found)}")
        # Unknown handler in modular commands/*.rs fails closed.
        (modular / "commands/alpha.rs").write_text(
            "command_domain! { shared: [ cmds::shared_cmd, cmds::missing_cmd, ], desktop: [], mobile: [], }\n"
        )
        try:
            gate.reaches(inert=[], src=modular)
            failures.append("modular missing handler: the reading should refuse")
        except ValueError as error:
            if "cannot find" not in str(error):
                failures.append(f"modular missing handler: wrong error: {error}")
        # A commands/*.rs module without shared:/desktop: sections fails closed per file.
        (modular / "commands/alpha.rs").write_text("// empty\n")
        try:
            gate.reaches(inert=[], src=modular)
            failures.append("modular empty domain: the reading should refuse")
        except ValueError as error:
            if "no shared: or desktop: command list" not in str(error):
                failures.append(f"modular empty domain: wrong error: {error}")
        # Directory module facade (`ipc/mod.rs` with `pub use sub::*;`, `super::` calls,
        # and `ipc/tests/*.rs` skipped): commands registered as `ipc::*` resolve cleanly.
        (modular / "commands/alpha.rs").write_text(
            "command_domain! { shared: [ ipc::reexported_cmd, ], desktop: [], mobile: [], }\n"
        )
        (modular / "lib.rs").write_text(
            "mod commands;\nmod ipc;\nmod hq_ipc;\nmod files_drives;\nmod shell_mode;\n"
            "fn run_with() { let _ = tauri::Builder::default().invoke_handler(window_gate::gated(commands::dispatch)); }\n"
        )
        (modular / "ipc").mkdir(exist_ok=True)
        (modular / "ipc/tests").mkdir(exist_ok=True)
        (modular / "ipc/mod.rs").write_text(
            "mod helper;\nmod sub;\npub use sub::*;\n#[cfg(test)]\nmod tests;\n"
        )
        (modular / "ipc/helper.rs").write_text(
            "pub(crate) fn touch() { let _ = crate::files_drives::held(); }\n"
            "pub(crate) fn via_val(_: ()) { let _ = crate::hq_ipc::service(); }\n"
        )
        (modular / "ipc/sub.rs").write_text(
            "use super::helper::{touch, via_val};\n#[tauri::command]\npub async fn reexported_cmd() { touch(); let _ = Some(()).map(via_val); }\n"
        )
        (modular / "ipc/tests/ignored.rs").write_text(
            "fn t() { crate::hq_ipc::service(); }\n"
        )
        d_found, d_commands = gate.reaches(inert=["hq_ipc::end"], src=modular)
        if d_commands != 1:
            failures.append(f"directory facade commands read: {d_commands} (expected 1)")
        if set(d_found) != {"reexported_cmd:drives", "reexported_cmd:hq"}:
            failures.append(f"directory facade reaches: {sorted(d_found)}")
    finally:
        shutil.rmtree(modular, ignore_errors=True)

    if failures:
        print("check-pure-client-test:\n  " + "\n  ".join(failures), file=sys.stderr)
        return 1
    print("check-pure-client-test: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
