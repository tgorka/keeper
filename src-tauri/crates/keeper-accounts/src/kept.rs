//! The view a device keeps beside its replicas, and the rule that reads a
//! domain's kind from it (story 123.7, rung `accounts`; A-9, A-22 d).
//!
//! keeper-core's `hq::databases::domains_file` keeps [`DomainsVm`] as
//! `hq/servers/<server>/domains.json` under the data directory, the layout of
//! the server's replicas. `keeper-cli accounts domains` and the accounts
//! module read it as it was last written, without contacting any server.
//!
//! **Which domains a person may list on keeper's socket** ([`listable`]): no
//! role reaches a device (F16), so from this rung on a domain may be listed
//! only if it is the person's own personal domain, read from its kind. A
//! `group` domain and the `general` domain are not listable, even by their
//! owner; a domain this device keeps no kind for is not either.

use std::path::{Path, PathBuf};

use keeper_accounts_api::DomainKind;
use keeper_ports::server::ServerUrl;
use keeper_ports::Source;

use crate::view::DomainsVm;

/// Where the view for `server` is kept under `data_dir`.
#[must_use]
pub fn kept_view_path(data_dir: &Path, server: &ServerUrl) -> PathBuf {
    data_dir
        .join("hq")
        .join("servers")
        .join(server.dir_name())
        .join("domains.json")
}

/// Keep `view` for `server` under `data_dir` (staged `domains.json.new`, then renamed), the file
/// [`read_kept_view`] and [`listable_now`] read.
///
/// # Errors
///
/// Returns any I/O or serialisation error encountered while staging or renaming the file.
pub fn keep_view(data_dir: &Path, server: &ServerUrl, view: &DomainsVm) -> std::io::Result<()> {
    let path = kept_view_path(data_dir, server);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec(view).map_err(std::io::Error::other)?;
    let staged = path.with_extension("json.new");
    std::fs::write(&staged, bytes)?;
    std::fs::rename(staged, path)
}

/// Why the kept view could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeptViewError {
    /// The address is not one keeper contacts.
    InvalidServer(String),
    /// The device keeps no view for that server: never paired with it, or it
    /// never answered.
    Absent { server: String, path: PathBuf },
    /// The kept view cannot be read.
    Unreadable { path: PathBuf, detail: String },
}

impl KeptViewError {
    /// A stable reason, for an operation's error.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidServer(_) => "invalid_server",
            Self::Absent { .. } => "no_view",
            Self::Unreadable { .. } => "view_unreadable",
        }
    }
}

impl std::fmt::Display for KeptViewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidServer(url) => {
                write!(f, "{url:?} is not an agents server address keeper contacts")
            }
            Self::Absent { server, path } => write!(
                f,
                "this device keeps no domains for {server} ({})",
                path.display()
            ),
            Self::Unreadable { path, detail } => write!(f, "{}: {detail}", path.display()),
        }
    }
}

impl std::error::Error for KeptViewError {}

/// Read the view kept under `data_dir` for the server at `url`, as it is.
///
/// # Errors
///
/// [`KeptViewError`]: the address, an absent view, or an unreadable one.
pub fn read_kept_view(data_dir: &Path, url: &str) -> Result<DomainsVm, KeptViewError> {
    let server = match ServerUrl::parse(url) {
        Ok(Some(server)) => server,
        Ok(None) | Err(_) => return Err(KeptViewError::InvalidServer(url.to_owned())),
    };
    let path = kept_view_path(data_dir, &server);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(KeptViewError::Absent {
                server: server.as_str().to_owned(),
                path,
            })
        }
        Err(error) => {
            return Err(KeptViewError::Unreadable {
                path,
                detail: error.to_string(),
            })
        }
    };
    serde_json::from_slice(&bytes).map_err(|error| KeptViewError::Unreadable {
        path,
        detail: error.to_string(),
    })
}

/// Why a domain may not be listed on keeper's socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotListable {
    /// This device keeps no kind for it.
    KindUnknown,
    /// A group's domain.
    Group,
    /// The organisation's general domain.
    General,
    /// The person's own domain, asked for as a group's.
    Personal,
}

impl NotListable {
    /// The sentence Settings shows beside the domain.
    #[must_use]
    pub fn sentence(self) -> &'static str {
        match self {
            Self::KindUnknown => "this device does not know this domain's kind yet",
            Self::Group => {
                "a group's domain is not listed as your own; it is listed with your groups', \
                 for reading only"
            }
            Self::General => {
                "the organisation's general domain cannot be listed; only your own personal \
                 domain and your groups' can"
            }
            Self::Personal => "this domain is your own, not a group's",
        }
    }

    /// A stable code.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::KindUnknown => "kind_unknown",
            Self::Group => "group_domain",
            Self::General => "general_domain",
            Self::Personal => "personal_domain",
        }
    }
}

fn kind_of(view: &DomainsVm, domain: &str) -> Result<DomainKind, NotListable> {
    view.domains
        .iter()
        .find(|d| d.name == domain)
        .map(|d| d.kind)
        .ok_or(NotListable::KindUnknown)
}

/// `domain`'s kind in the view kept under `data_dir` for `server`, read now;
/// `None` where this device keeps none.
#[must_use]
pub fn kind_now(data_dir: &Path, server: &str, domain: &str) -> Option<DomainKind> {
    let view = read_kept_view(data_dir, server).ok()?;
    kind_of(&view, domain).ok()
}

/// Whether `domain`'s graph takes the address of a place in a program, by the
/// view kept under `data_dir` for `server`, read now (D-93). Only a server that
/// said so admits one: what is not known here is `false`.
#[must_use]
pub fn takes_programs_now(data_dir: &Path, server: &str, domain: &str) -> bool {
    read_kept_view(data_dir, server).is_ok_and(|view| {
        let mut domains = view.domains.iter();
        domains.any(|d| d.name == domain && d.program_locators)
    })
}

/// Whether the domain of `source` on `server` is its person's own (D-86): by its
/// kind in the view kept under `data_dir` and by its directory in the replica,
/// both read now. While either has not come here, it is not known to be.
#[must_use]
pub fn own_now(data_dir: &Path, server: &str, source: &Source) -> bool {
    let (replica, name) = (source.replica.as_ref(), source.database.as_str());
    let here = replica.granted("actors", "dir");
    if !here.is_ok_and(|dirs| dirs.iter().any(|dir| dir == name)) {
        return false;
    }
    let mut domains = read_kept_view(data_dir, server)
        .unwrap_or_default()
        .domains
        .into_iter();
    domains.find(|one| one.name == name).is_some_and(|mut one| {
        // Whom the kept view names was so when it was kept.
        one.members = crate::members(replica, name, &source.actor);
        one.is_own()
    })
}

/// Whether `domain` may be listed as the person's own: it is in `view` and
/// its kind is `personal`. Whether its directory names this device's person
/// is the replica's half of the rule, checked beside this one.
///
/// # Errors
///
/// [`NotListable`]: the kind is not known here, or not `personal`.
pub fn listable(view: &DomainsVm, domain: &str) -> Result<(), NotListable> {
    match kind_of(view, domain)? {
        DomainKind::Personal => Ok(()),
        DomainKind::Group => Err(NotListable::Group),
        DomainKind::General => Err(NotListable::General),
    }
}

/// Whether `domain` may be listed as one of the person's groups' (D-52): it
/// is in `view` and its kind is `group`.
///
/// # Errors
///
/// [`NotListable`]: the kind is not known here, or not `group`.
pub fn group_listable(view: &DomainsVm, domain: &str) -> Result<(), NotListable> {
    match kind_of(view, domain)? {
        DomainKind::Group => Ok(()),
        DomainKind::Personal => Err(NotListable::Personal),
        DomainKind::General => Err(NotListable::General),
    }
}

/// [`listable`] over the view kept under `data_dir` for `server`, read now.
///
/// # Errors
///
/// The sentence of the [`NotListable`] reason; a view that cannot be read
/// knows no kind.
pub fn listable_now(data_dir: &Path, server: &str, domain: &str) -> Result<(), String> {
    match ServerUrl::parse(server) {
        Ok(Some(server)) => listable_in(&kept_view_path(data_dir, &server), domain),
        Ok(None) | Err(_) => Err(NotListable::KindUnknown.sentence().to_owned()),
    }
}

/// [`group_listable`] over the view kept under `data_dir` for `server`, read
/// now.
///
/// # Errors
///
/// As [`listable_now`].
pub fn group_listable_now(data_dir: &Path, server: &str, domain: &str) -> Result<(), String> {
    match ServerUrl::parse(server) {
        Ok(Some(server)) => group_listable_in(&kept_view_path(data_dir, &server), domain),
        Ok(None) | Err(_) => Err(NotListable::KindUnknown.sentence().to_owned()),
    }
}

/// [`listable_now`] over the view kept at `path`, for a composition whose
/// server is no address (`keeper-cli debug app-start`'s `local`).
///
/// # Errors
///
/// As [`listable_now`].
pub fn listable_in(path: &Path, domain: &str) -> Result<(), String> {
    kept_at(path, |view| listable(view, domain))
}

/// [`group_listable_now`] over the view kept at `path`.
///
/// # Errors
///
/// As [`listable_now`].
pub fn group_listable_in(path: &Path, domain: &str) -> Result<(), String> {
    kept_at(path, |view| group_listable(view, domain))
}

fn kept_at(
    path: &Path,
    rule: impl FnOnce(&DomainsVm) -> Result<(), NotListable>,
) -> Result<(), String> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<DomainsVm>(&bytes).ok())
        .ok_or(NotListable::KindUnknown)
        .and_then(|view| rule(&view))
        .map_err(|why| why.sentence().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_accounts_api::discovery::DomainEntry;

    fn entry(name: &str, kind: DomainKind) -> DomainEntry {
        DomainEntry {
            name: name.to_owned(),
            mount: format!("/{name}"),
            kind,
            display_name: name.to_owned(),
            replaced_repository: None,
            graph_root: None,
            files_writes: None,
            store: None,
            delegated_keys: None,
            program_locators: false,
            saved_panels_outside: false,
        }
    }

    /// D-86, D-98: the person's own domain is a personal one whose directory, here
    /// whole, names them and nobody else, as both are now.
    #[test]
    fn only_a_personal_domain_of_theirs_alone_is_their_own() {
        use keeper_ports::{Opener as _, ReplicaSpec};
        use keeper_testkit::{scripted::Scripted, FakeOpener};
        use std::sync::Arc;

        let dir = std::env::temp_dir().join(format!("keeper-own-{}", std::process::id()));
        let url = "https://hq.example.org";
        let server = ServerUrl::parse(url).ok().flatten().expect("an address");
        let inner = FakeOpener::default().open(ReplicaSpec {
            database: "mine".to_owned(),
            path: dir.join("mine.sqlite"),
            client_id: None,
            link: None,
            units: Vec::new(),
            watch_presence: None,
        });
        let inner = inner.expect("opens");
        let own = |kind: Option<DomainKind>, here: &[&str], people: &[&str]| {
            let mut view = DomainsVm::default();
            let listed: Vec<_> = kind.map(|kind| entry("mine", kind)).into_iter().collect();
            view.discovered(&listed, 1);
            keep_view(&dir, &server, &view).expect("kept");
            let replica = Scripted::new(Arc::clone(&inner));
            replica.set_granted(here);
            let row = |id: &&str| {
                let person = serde_json::json!({"id": id, "kind": "person", "dir": "mine"});
                person.as_object().cloned().expect("a row")
            };
            replica.set_rows("SELECT id, kind", people.iter().map(row).collect());
            let source = Source {
                database: "mine".to_owned(),
                replica: Arc::new(replica),
                actor: "ana".to_owned(),
                client: "ana.1".to_owned(),
            };
            assert!(!own_now(&dir, "https://elsewhere.example.org", &source));
            own_now(&dir, url, &source)
        };
        let personal = Some(DomainKind::Personal);
        assert!(own(personal, &["mine"], &["ana"]));
        assert!(!own(personal, &["mine"], &["ana", "ben"]), "somebody else");
        assert!(!own(personal, &["mine"], &["ben"]), "somebody else's");
        assert!(!own(personal, &["mine"], &[]), "nobody known");
        assert!(!own(personal, &[], &["ana"]), "not whole yet");
        assert!(!own(Some(DomainKind::Group), &["mine"], &["ana"]));
        assert!(!own(None, &["mine"], &["ana"]), "of no known kind");
        std::fs::remove_dir_all(&dir).expect("cleaned");
    }

    /// 123.7-AC7 (accounts): for tgorka, tgdrive (personal) is listable;
    /// neuradrive (group) and makidrive (general) are not, each with its
    /// reason; a domain the view does not hold has no kind here.
    #[test]
    fn only_the_person_s_own_personal_domain_is_listable() {
        let mut view = DomainsVm::default();
        view.discovered(
            &[
                entry("tgdrive", DomainKind::Personal),
                entry("neuradrive", DomainKind::Group),
                entry("makidrive", DomainKind::General),
            ],
            1,
        );
        assert_eq!(listable(&view, "tgdrive"), Ok(()));
        assert_eq!(listable(&view, "neuradrive"), Err(NotListable::Group));
        assert_eq!(listable(&view, "makidrive"), Err(NotListable::General));
        assert_eq!(listable(&view, "other"), Err(NotListable::KindUnknown));
        let sentences = [
            NotListable::Group.sentence(),
            NotListable::General.sentence(),
            NotListable::KindUnknown.sentence(),
        ];
        assert!(sentences.iter().all(|s| !s.is_empty()));
        assert_ne!(sentences[0], sentences[1]);
    }

    /// D-52: for tgorka, neuradrive (group) is listed with the groups;
    /// tgdrive (personal) and makidrive (general) are not, nor is a domain
    /// with no kind here.
    #[test]
    fn only_a_groups_domain_is_listable_as_one() {
        let mut view = DomainsVm::default();
        view.discovered(
            &[
                entry("tgdrive", DomainKind::Personal),
                entry("neuradrive", DomainKind::Group),
                entry("makidrive", DomainKind::General),
            ],
            1,
        );
        assert_eq!(group_listable(&view, "neuradrive"), Ok(()));
        for (domain, why) in [
            ("tgdrive", NotListable::Personal),
            ("makidrive", NotListable::General),
            ("other", NotListable::KindUnknown),
        ] {
            assert_eq!(group_listable(&view, domain), Err(why));
        }
        assert!(group_listable_now(Path::new("/nowhere"), "https://hq.example.org", "x").is_err());
    }

    /// E07-REQ-16 over the contract's vectors: a drive takes the address of a
    /// place in a program where discovery said `true`, and with nothing, with
    /// another value, for another domain or without a view it takes none.
    #[test]
    fn only_a_domain_discovery_said_so_of_takes_programs() {
        const CORPUS: &str = include_str!("../../../../syncular/accounts.vectors.json");
        let corpus: serde_json::Value = serde_json::from_str(CORPUS).expect("corpus");
        let url = "https://hq.example.org";
        let server = ServerUrl::parse(url).ok().flatten().expect("an address");
        let dir = std::env::temp_dir().join(format!("keeper-programs-{}", std::process::id()));
        assert!(!takes_programs_now(&dir, url, "teamdrive"));
        let (mut yes, mut no) = (0, 0);
        for vector in corpus["discovery"].as_array().expect("vectors") {
            let found: keeper_accounts_api::discovery::Discovery =
                serde_json::from_value(vector["json"].clone()).expect("parses");
            let mut view = DomainsVm::default();
            view.discovered(&found.databases, 1);
            keep_view(&dir, &server, &view).expect("kept");
            for sent in vector["json"]["databases"].as_array().expect("entries") {
                let name = sent["name"].as_str().expect("a name");
                let takes = takes_programs_now(&dir, url, name);
                assert_eq!(takes, sent["program_locators"] == true, "{sent}");
                *(if takes { &mut yes } else { &mut no }) += 1;
            }
            assert!(!takes_programs_now(&dir, url, "nowhere"));
            assert!(!takes_programs_now(&dir, "no address", "teamdrive"));
        }
        std::fs::remove_dir_all(&dir).expect("cleaned");
        assert!(yes > 0 && no > 4, "{yes} {no}");
    }

    /// The kept view is read at every call: a domain whose kind changed in the
    /// kept view stops being listable at the next read, and a server with no
    /// view lists nothing.
    #[test]
    fn the_kept_view_decides_at_every_call() {
        let dir = std::env::temp_dir().join(format!("keeper-accounts-kept-{}", std::process::id()));
        let url = "https://hq.example.org";
        assert!(listable_now(&dir, url, "tgdrive").is_err());
        let server = ServerUrl::parse(url).ok().flatten().expect("an address");
        let path = kept_view_path(&dir, &server);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        let mut view = DomainsVm::default();
        view.discovered(&[entry("tgdrive", DomainKind::Personal)], 1);
        std::fs::write(&path, serde_json::to_vec(&view).expect("json")).expect("keep");
        assert_eq!(listable_now(&dir, url, "tgdrive"), Ok(()));
        view.discovered(&[entry("tgdrive", DomainKind::Group)], 2);
        std::fs::write(&path, serde_json::to_vec(&view).expect("json")).expect("keep");
        assert_eq!(
            listable_now(&dir, url, "tgdrive"),
            Err(NotListable::Group.sentence().to_owned())
        );
        assert_eq!(
            read_kept_view(&dir, "not a url").map(|_| ()),
            Err(KeptViewError::InvalidServer("not a url".to_owned()))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
