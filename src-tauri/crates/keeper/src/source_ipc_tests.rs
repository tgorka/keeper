use std::cell::RefCell;

use keeper_core::platform::open_source::{SourceQuestionVm, SourceWriter};
use tempfile::tempdir;

use super::*;

/// A system that notes what it was asked, and answers `says`.
struct Noting {
    asked: RefCell<Vec<String>>,
    says: Result<(), NotOpened>,
}

impl Noting {
    fn that(says: Result<(), NotOpened>) -> Self {
        Self {
            asked: RefCell::default(),
            says,
        }
    }
}

impl Hands for Noting {
    fn show(&self, path: &Path) -> Result<(), NotOpened> {
        let asked = format!("show {}", path.display());
        self.asked.borrow_mut().push(asked);
        self.says
    }

    fn hand_over(&self, scheme: &str, address: &str) -> Result<(), NotOpened> {
        let asked = format!("{scheme} {address}");
        self.asked.borrow_mut().push(asked);
        self.says
    }
}

fn named(kind: &str, address: &str, written_by: Option<SourceWriter>) -> Named {
    Named {
        kind: kind.to_owned(),
        address: address.to_owned(),
        written_by,
    }
}

fn yes(address: &str, always: bool) -> SourceAgreedVm {
    SourceAgreedVm {
        address: address.to_owned(),
        always,
    }
}

const ME: Option<SourceWriter> = Some(SourceWriter::Me);
const AGENT: Option<SourceWriter> = Some(SourceWriter::Agent);
const TIDES: &str = "s3://tides/2026/";

fn opened(scheme: &str, always: bool) -> SourceOpenedVm {
    SourceOpenedVm::Opened {
        scheme: scheme.to_owned(),
        always,
    }
}

/// `script` may run.
#[cfg(unix)]
fn runs(script: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(script, mode).expect("it may run");
}

/// E07-REQ-08: a folder and a script are shown where they are, and the script
/// does not run.
#[test]
fn a_path_is_shown_in_the_file_manager_and_no_file_runs() {
    let home = tempdir().expect("a data directory");
    let place = tempdir().expect("a folder");
    let ran = place.path().join("ran");
    let script = place.path().join("tide.sh");
    std::fs::write(&script, format!("#!/bin/sh\ntouch {}\n", ran.display())).expect("a script");
    #[cfg(unix)]
    runs(&script);
    let hands = Noting::that(Ok(()));
    for path in [place.path(), script.as_path()] {
        let address = path.to_str().expect("text");
        let node = named("local_fs", address, ME);
        let agreed = yes(address, false);
        let done = open(home.path(), &node, Some(&agreed), &hands);
        assert_eq!(done, Ok(opened("file", false)));
        let last = hands.asked.borrow().last().cloned();
        assert_eq!(last, Some(format!("show {address}")));
    }
    assert_eq!(hands.asked.borrow().len(), 2, "each once, and nothing else");
    assert!(!ran.exists(), "the script did not run");
}

/// E07-REQ-09: a path that is not here, and one of another computer.
#[test]
fn a_path_that_is_not_here_is_said_to_be_none_of_this_computer() {
    let home = tempdir().expect("a data directory");
    let hands = Noting::that(Ok(()));
    let file = home.path().join("file");
    std::fs::write(&file, "").expect("a file");
    let below = file.join("x");
    for address in [
        "/nowhere/x",
        "harbor.example:/srv/x",
        below.to_str().expect("text"),
    ] {
        let node = named("local_fs", address, ME);
        let done = open(home.path(), &node, Some(&yes(address, false)), &hands);
        assert_eq!(done, Ok(SourceOpenedVm::NotHere), "{address}");
    }
    assert_eq!(hands.asked.borrow().len(), 0);
}

/// E07-REQ-10: each of the four is handed over once, byte by byte; and what has
/// no program, or a system that fails, is said.
#[test]
fn an_address_is_handed_to_the_system_as_it_is() {
    let home = tempdir().expect("a data directory");
    for (kind, scheme, address) in [
        ("s3", "s3", "s3://Tides/2026/%20a&b"),
        ("ssh_fs", "sftp", "SFTP://harbor.example/srv/logs"),
        ("relational", "postgres", "postgres://db.example/berths"),
        (
            "relational",
            "postgresql",
            "postgresql://db.example/berths?application_name=a",
        ),
    ] {
        let node = named(kind, address, AGENT);
        let hands = Noting::that(Ok(()));
        let asked = open(home.path(), &node, None, &hands);
        assert!(
            matches!(asked, Ok(SourceOpenedVm::Asks { .. })),
            "{address}"
        );
        assert_eq!(hands.asked.borrow().len(), 0, "nothing before a yes");
        let agreed = yes(address, false);
        let done = open(home.path(), &node, Some(&agreed), &hands);
        assert_eq!(done, Ok(opened(scheme, false)));
        assert_eq!(*hands.asked.borrow(), [format!("{scheme} {address}")]);

        let nobody = Noting::that(Err(NotOpened::NoHandler));
        let done = open(home.path(), &node, Some(&agreed), &nobody);
        let scheme = scheme.to_owned();
        assert_eq!(done, Ok(SourceOpenedVm::NoProgram { scheme }));
        let broken = Noting::that(Err(NotOpened::Failed));
        let done = open(home.path(), &node, Some(&agreed), &broken);
        assert_eq!(done, Err(NotOpened::Failed));
    }
}

/// Where keeper has no way to open anything, the person is not asked either.
#[test]
fn a_phone_asks_nothing_and_opens_nothing() {
    struct Phone;
    impl Hands for Phone {
        const OPENS: bool = false;
        fn show(&self, _: &Path) -> Result<(), NotOpened> {
            Err(NotOpened::Unavailable)
        }
        fn hand_over(&self, _: &str, _: &str) -> Result<(), NotOpened> {
            Err(NotOpened::Unavailable)
        }
    }
    let home = tempdir().expect("a data directory");
    let node = named("s3", TIDES, ME);
    for agreed in [None, Some(yes(TIDES, true))] {
        let done = open(home.path(), &node, agreed.as_ref(), &Phone);
        assert_eq!(done, Ok(SourceOpenedVm::Nothing));
    }
    assert_eq!(allowed(home.path()).expect("read"), Allowed::default());
}

/// E07-REQ-11: allowed once is asked again; allowed always is not, on this
/// device and for the person's own addresses; and that can be taken back.
#[test]
fn always_is_kept_on_this_device_until_it_is_taken_back() {
    let home = tempdir().expect("a data directory");
    let second = tempdir().expect("another device's");
    let hands = Noting::that(Ok(()));
    let mine = named("s3", TIDES, ME);
    let asks = |dir: &Path, node: &Named| {
        matches!(
            open(dir, node, None, &hands),
            Ok(SourceOpenedVm::Asks { question: SourceQuestionVm { address, .. } })
                if address == node.address
        )
    };
    open(home.path(), &mine, Some(&yes(TIDES, false)), &hands).expect("once");
    assert!(asks(home.path(), &mine), "once is once");
    let ticked = open(home.path(), &mine, Some(&yes(TIDES, true)), &hands);
    assert_eq!(ticked, Ok(opened("s3", true)));
    let before = hands.asked.borrow().len();
    let done = open(home.path(), &mine, None, &hands);
    assert_eq!(done, Ok(opened("s3", true)));
    assert_eq!(hands.asked.borrow().len(), before + 1);

    assert!(asks(home.path(), &named("s3", TIDES, AGENT)), "an agent's");
    assert!(asks(home.path(), &named("s3", TIDES, None)), "nobody's");
    let sql = named("relational", "postgres://db.example/berths", ME);
    assert!(asks(home.path(), &sql), "another scheme");
    assert!(asks(second.path(), &mine), "a second device has its own");

    change_allowed(home.path(), |allowed| allowed.ask_again("s3")).expect("taken back");
    assert!(asks(home.path(), &mine));
    let kept =
        keeper_core::registry::get_setting(home.path(), "sources.allowed_schemes").expect("read");
    assert_eq!(kept.as_deref(), Some("[]"));
}

/// A list nobody can read allows nothing, and the next `Always` mends it.
#[test]
fn a_damaged_list_asks() {
    let home = tempdir().expect("a data directory");
    let hands = Noting::that(Ok(()));
    keeper_core::registry::set_setting(home.path(), "sources.allowed_schemes", "[\"s3\"")
        .expect("stored");
    let mine = named("s3", TIDES, ME);
    let asked = open(home.path(), &mine, None, &hands);
    assert!(matches!(asked, Ok(SourceOpenedVm::Asks { .. })));
    open(home.path(), &mine, Some(&yes(TIDES, true)), &hands).expect("always");
    let done = open(home.path(), &mine, None, &hands);
    assert_eq!(done, Ok(opened("s3", true)));
}

/// The Linux half against the system itself, with an application of the test's
/// own: it gets the address as one argument, and a scheme no application takes
/// has none. In a process of its own, whose folders of applications are the
/// test's.
#[cfg(target_os = "linux")]
#[test]
fn an_application_gets_the_address_as_one_argument() {
    const HOME: &str = "KEEPER_SOURCE_HANDS_TEST";
    const ADDRESS: &str = "s3://tides/2026/a%20b&c$(x)'d";
    let Some(home) = std::env::var_os(HOME).map(PathBuf::from) else {
        let home = tempdir().expect("a folder");
        let applications = home.path().join("share/applications");
        std::fs::create_dir_all(&applications).expect("folders");
        let takes = home.path().join("takes.sh");
        let got = home.path().join("got");
        std::fs::write(
            &takes,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$#\" \"$1\" > {0}.new\nmv {0}.new {0}\n",
                got.display()
            ),
        )
        .expect("an application");
        runs(&takes);
        std::fs::write(
            applications.join("tides.desktop"),
            format!(
                "[Desktop Entry]\nType=Application\nName=Tides\nExec={} %u\n\
                 MimeType=x-scheme-handler/s3;\n",
                takes.display()
            ),
        )
        .expect("its entry");
        std::fs::write(
            applications.join("mimeapps.list"),
            "[Default Applications]\nx-scheme-handler/s3=tides.desktop\n",
        )
        .expect("what it takes");
        let test = "source_ipc::tests::an_application_gets_the_address_as_one_argument";
        let status = std::process::Command::new(std::env::current_exe().expect("this test"))
            .args(["--exact", test])
            .env(HOME, home.path())
            .env("XDG_DATA_HOME", home.path().join("share"))
            .env("XDG_DATA_DIRS", home.path().join("none"))
            .env("XDG_CONFIG_HOME", home.path().join("none"))
            .env("XDG_CONFIG_DIRS", home.path().join("none"))
            .status()
            .expect("the test's own process");
        assert!(status.success());
        return;
    };
    assert_eq!(System.hand_over("s3", ADDRESS), Ok(()));
    let got = home.join("got");
    for _ in 0..200 {
        if got.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let got = std::fs::read_to_string(got).expect("the application ran");
    assert_eq!(got, format!("1\n{ADDRESS}\n"));
    assert_eq!(
        System.hand_over("sftp", "sftp://harbor.example/srv"),
        Err(NotOpened::NoHandler)
    );
}

/// The macOS half, over a stand-in for `/usr/bin/open`: the address is its one
/// argument, and only its number says that there is no application.
#[cfg(unix)]
#[test]
fn macos_s_open_gets_the_address_as_one_argument() {
    const ADDRESS: &str = "s3://tides/2026/a%20b&c$(x)";
    let home = tempdir().expect("a folder");
    let stand_in = home.path().join("open");
    let got = home.path().join("got");
    std::fs::write(
        &stand_in,
        format!(
            "#!/bin/sh\ncase \"$1\" in\n\
             sftp:*) echo \"No application knows how to open URL $1 (Code=-10814)\" >&2; exit 1;;\n\
             postgres:*) echo \"no\" >&2; exit 1;;\nesac\n\
             printf '%s\\n' \"$#\" \"$1\" > {}\n",
            got.display()
        ),
    )
    .expect("a stand-in");
    runs(&stand_in);
    assert_eq!(by_open(&stand_in, ADDRESS), Ok(()));
    let got = std::fs::read_to_string(got).expect("it ran");
    assert_eq!(got, format!("1\n{ADDRESS}\n"));
    for (address, kind) in [
        ("sftp://harbor.example/srv", NotOpened::NoHandler),
        ("postgres://db.example/berths", NotOpened::Failed),
    ] {
        assert_eq!(by_open(&stand_in, address), Err(kind));
    }
}
