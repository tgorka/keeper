//! What `app.home` answers here: keeper's home resolved from the domains this
//! process opened, by their kinds in the view kept under its state. Every
//! decision is `keeper_settings::home::read`'s; this gathers what it reads.

use std::path::Path;
use std::sync::Arc;

use keeper_accounts_api::DomainKind;
use keeper_app_api::AppHomeVm;
use keeper_core::org_account::layout::DeviceClass;
use keeper_hq_client::home::{built_in, kind};
use keeper_ports::Source;
use keeper_runtime::HomeProvider;
use keeper_settings::home::{read, DomainSource};
use keeper_settings_api::home::DeviceFacts;

/// What `database` is on `server`, as the view kept under `state` says now:
/// `None` when it does not, as once the person has left it.
pub(crate) fn kind_of(state: &Path, server: &str, database: &str) -> Option<DomainKind> {
    keeper_accounts::read_kept_view(state, server)
        .ok()?
        .kind_of(database)
}

/// `app.home` over `sources`, read at each call. A source whose kind is not
/// known here is left out: with no organisation's domain among them the
/// answer is keeper's built-in defaults.
pub(crate) fn provider(state: &Path, server: Option<&str>, sources: Vec<Source>) -> HomeProvider {
    let (state, server) = (state.to_path_buf(), server.map(str::to_owned));
    Arc::new(move || answer(&state, server.as_deref(), &sources, documents_here))
}

/// The organisation's replica among `sources`, for what a drive says of its
/// settings (D-78), by the view kept under `state` as it is at each call: an
/// organisation this program did not open is said to be missing.
pub(crate) fn organisation(
    state: &Path,
    server: Option<&str>,
    sources: Vec<Source>,
) -> keeper_settings::live::Organisation {
    let (state, server) = (state.to_path_buf(), server.map(str::to_owned));
    Arc::new(move |domain| {
        // With no server there is no organisation.
        let Some(server) = server.as_deref() else {
            return Ok(None);
        };
        let view = keeper_accounts::read_kept_view(&state, server)
            .map_err(|_| "whether there is an organisation is not known here")?;
        let mut known = view.domains.iter();
        let general = known.find(|one| one.kind == DomainKind::General);
        let Some(general) = general.filter(|general| general.name != domain) else {
            return Ok(None);
        };
        let mut sources = sources.iter();
        let source = sources.find(|source| source.database == general.name);
        let away = || "the organisation's list is not open in this program".to_owned();
        let source = source.ok_or_else(away)?;
        Ok(Some(Arc::clone(&source.replica)))
    })
}

/// Whether the server granted `source`'s directory unit, which holds its
/// documents, and it was pulled: with no row before that, nothing says what
/// the documents set.
fn documents_here(source: &Source) -> bool {
    source
        .replica
        .granted("config_values", "dir")
        .is_ok_and(|dirs| dirs.contains(&source.database))
}

/// `None` while the organisation's documents are not `here` or do not read:
/// the defaults would show what it hides.
fn answer(
    state: &Path,
    server: Option<&str>,
    sources: &[Source],
    here: impl Fn(&Source) -> bool,
) -> Option<AppHomeVm> {
    let mut domains = Vec::with_capacity(sources.len());
    for source in sources {
        let known = server.and_then(|server| kind_of(state, server, &source.database));
        let Some(known) = known else { continue };
        if known == DomainKind::General && !here(source) {
            return None;
        }
        domains.push(DomainSource {
            domain: &source.database,
            // Never answered: `app.home` names no domain.
            display_name: &source.database,
            kind: kind(known),
            replica: source.replica.as_ref(),
        });
    }
    if domains.is_empty() {
        return Some(built_in().answer());
    }
    let home = read(&domains, &device_facts(state));
    (!home.organisation_unread()).then(|| home.answer())
}

/// This device as the documents may name it, by the app's rules: the id its
/// state keeps, and the host name, as nobody names a keeper-cli state in a
/// Settings window. Its class is `desktop`, as `keeperd`'s is with no window:
/// the documents know `desktop`, `tablet` and `mobile`, and a computer with
/// no screen is still the first.
fn device_facts(state: &Path) -> DeviceFacts {
    let id = keeper_settings::identity::device_id(state).unwrap_or_else(|error| {
        tracing::warn!(%error, "this device's id does not read; its home follows its name and class");
        String::new()
    });
    DeviceFacts {
        id,
        name: Some(keeper_core::config::read_host_label())
            .filter(|label| label != "unknown-host")
            .unwrap_or_default(),
        class: DeviceClass::Desktop.as_str().to_owned(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use keeper_accounts::DomainsVm;
    use keeper_accounts_api::discovery::DomainEntry;
    use keeper_ports::server::ServerUrl;
    use keeper_ports::{Replica, ReplicaSpec, RowOp};
    use keeper_replica::SyncularReplica;
    use serde_json::{json, Value};

    use super::*;

    pub(crate) const URL: &str = "http://127.0.0.1:9/";
    const ORG: &str = "zorgdrive";
    const ORG_NAME: &str = "Zorg Industries";

    /// Keep the view of the person's domains for [`URL`] under `state`.
    pub(crate) fn keep(state: &Path, kinds: &[(&str, &str, DomainKind)]) {
        let entries: Vec<DomainEntry> = kinds
            .iter()
            .map(|(name, display_name, kind)| DomainEntry {
                name: (*name).to_owned(),
                mount: format!("/{name}"),
                kind: *kind,
                display_name: (*display_name).to_owned(),
                replaced_repository: None,
                graph_root: None,
                files_writes: None,
                store: None,
                delegated_keys: None,
                program_locators: false,
            })
            .collect();
        let mut view = DomainsVm::default();
        view.discovered(&entries, 1);
        let server = ServerUrl::parse(URL).unwrap().unwrap();
        keeper_accounts::keep_view(state, &server, &view).unwrap();
    }

    /// A replica of `database` holding `documents`.
    fn holding(state: &Path, database: &str, documents: &[(&str, &str)]) -> Source {
        let replica = SyncularReplica::open(ReplicaSpec {
            database: database.to_owned(),
            path: state.join(format!("{database}.sqlite")),
            client_id: Some("c1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .unwrap();
        for (key, text) in documents {
            let Value::Object(values) = json!({
                "key": key, "dir": database, "value": json!(text).to_string(), "value_blob": null,
                "revision": 1, "issuer": "admin", "updated_at_ms": 1,
                "author_actor": "admin", "author_client": "admin",
            }) else {
                unreachable!("an object literal")
            };
            replica
                .mutate(vec![RowOp::Upsert {
                    table: "config_values".to_owned(),
                    values,
                    base_version: None,
                }])
                .unwrap();
        }
        Source {
            database: database.to_owned(),
            replica: Arc::new(replica),
            actor: "a1".to_owned(),
            client: "c1".to_owned(),
        }
    }

    /// The answer over `sources` whose documents are all here.
    fn ask(state: &Path, sources: &[Source]) -> Value {
        json!(answer(state, Some(URL), sources, |_| true).expect("a home"))
    }

    fn feature(id: &str, stage: &str, shown: bool, locked: bool, from: &str) -> Value {
        json!({"id": id, "stage": stage, "shown": shown, "locked": locked, "from": from})
    }

    /// The whole answer, to the byte: the organisation's channel and lock,
    /// the person's class and device tables, and a count for the document
    /// that could not be used. No domain, display name, drive or sentence.
    #[test]
    fn the_answer_holds_keeper_s_own_words_and_no_domain() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        keep(
            state,
            &[
                (ORG, ORG_NAME, DomainKind::General),
                ("mine", "My own drive", DomainKind::Personal),
            ],
        );
        let id = keeper_settings::identity::device_id(state).unwrap();
        let own = format!(
            "version = 1\n[class.desktop]\ngraph = \"off\"\nnotes = \"latest\"\n\
             [class.mobile]\nfiles = \"off\"\n[device.{id}]\nriver = \"off\"\n"
        );
        let sources = vec![
            holding(
                state,
                ORG,
                &[
                    (
                        "keeper/channels.toml",
                        "version = 1\nallowed = [\"nightly\"]\nuse = \"nightly\"\n",
                    ),
                    (
                        "keeper/features.toml",
                        "version = 1\nlocked = [\"notes\"]\n[features]\nnotes = \"off\"\nsync = \"nightly\"\n",
                    ),
                    // Refused whole; its fault names the domain to its reader.
                    ("drive/card.toml", "purpose = zorgdrive\n"),
                ],
            ),
            holding(state, "mine", &[("keeper/features.toml", &own)]),
        ];
        let answer = ask(state, &sources);
        assert_eq!(
            answer,
            json!({
                "organisation": true,
                "channel": "nightly",
                "channel_from": "organisation",
                "features": [
                    feature("chats", "latest", true, false, "default"),
                    feature("agents", "latest", true, false, "default"),
                    feature("bridges", "latest", true, false, "default"),
                    feature("recordings", "latest", true, false, "default"),
                    feature("sync", "nightly", true, false, "organisation"),
                    feature("files", "latest", true, false, "default"),
                    feature("notes", "off", false, true, "organisation"),
                    feature("graph", "off", false, false, "you"),
                    feature("river", "off", false, false, "device"),
                    feature("sessions", "latest", true, false, "default"),
                    feature("settings", "latest", true, false, "default"),
                    feature("admin", "off", false, false, "default"),
                    feature("messages", "off", false, false, "default"),
                ],
                "unused_documents": 1,
            })
        );
        let text = answer.to_string().to_lowercase();
        for name in [ORG, "zorg", "mine", "my own drive", "drive"] {
            assert!(!text.contains(name), "{name} in {text}");
        }
    }

    /// With no organisation's domain the answer is keeper's own defaults,
    /// whatever the person's document says; and so is it once the kept view
    /// no longer lists the organisation's, at the next call.
    /// Beside a drive the organisation's is found where this program opened it,
    /// and is said to be missing where it did not: it is never "none".
    #[test]
    fn the_organisation_beside_a_drive_is_here_missing_or_none() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let own = holding(state, "ana", &[]);
        let org = holding(state, ORG, &[]);
        let beside = |server: Option<&str>, sources: &[&Source], domain: &str| {
            let sources = sources.iter().map(|source| (*source).clone()).collect();
            organisation(state, server, sources)(domain).map(|found| found.is_some())
        };
        // No list of the domains was kept yet.
        assert!(beside(Some(URL), &[&own, &org], "ana").is_err());
        assert_eq!(beside(None, &[&own], "ana"), Ok(false));
        keep(state, &[("ana", "Ana", DomainKind::Personal)]);
        assert_eq!(beside(Some(URL), &[&own], "ana"), Ok(false));
        keep(
            state,
            &[
                ("ana", "Ana", DomainKind::Personal),
                (ORG, ORG_NAME, DomainKind::General),
            ],
        );
        assert_eq!(beside(Some(URL), &[&own, &org], "ana"), Ok(true));
        assert_eq!(beside(Some(URL), &[&own, &org], ORG), Ok(false));
        let missing = beside(Some(URL), &[&own], "ana").expect_err("not opened");
        assert!(!missing.contains(ORG), "{missing}");
    }

    #[test]
    fn without_an_organisation_the_answer_is_the_built_in_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let features = "version = 1\n[features]\nnotes = \"off\"\n";
        let mine = holding(state, "mine", &[("keeper/features.toml", features)]);
        let org = holding(state, ORG, &[("keeper/features.toml", features)]);
        let defaults = json!(built_in().answer());
        assert_eq!(defaults["organisation"], false);
        assert_eq!(defaults["channel"], "latest");
        assert_eq!(defaults["channel_from"], "default");
        assert_eq!(defaults["unused_documents"], 0);

        let own = ("mine", "mine", DomainKind::Personal);
        keep(state, &[own]);
        assert_eq!(ask(state, std::slice::from_ref(&mine)), defaults);
        assert_eq!(ask(state, &[]), defaults);
        let broken = holding(state, "broken", &[("keeper/features.toml", "not TOML")]);
        keep(state, &[own, ("broken", "broken", DomainKind::Group)]);
        assert_eq!(ask(state, &[broken]), defaults, "nor is a fault counted");

        let home = [org, mine];
        keep(state, &[own]);
        assert_eq!(ask(state, &home), defaults, "its kind is not known here");
        keep(state, &[own, (ORG, ORG_NAME, DomainKind::General)]);
        assert_eq!(ask(state, &home)["organisation"], true);
        keep(state, &[own]);
        assert_eq!(ask(state, &home), defaults, "the person left it");
    }

    /// Until the server granted the organisation's directory and it was
    /// pulled there is no answer; that of any other domain is not waited for.
    #[test]
    fn an_organisation_whose_documents_never_came_is_no_answer() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let (org, mine) = (holding(state, ORG, &[]), holding(state, "mine", &[]));
        assert!(!documents_here(&org), "nothing was ever pulled");
        keep(
            state,
            &[
                (ORG, ORG_NAME, DomainKind::General),
                ("mine", "mine", DomainKind::Personal),
            ],
        );
        assert!(provider(state, Some(URL), vec![mine.clone(), org.clone()])().is_none());
        assert!(provider(state, Some(URL), vec![mine.clone()])().is_some());
        let only_org = |source: &Source| source.database == ORG;
        assert!(answer(state, Some(URL), &[org, mine], only_org).is_some());
    }
}
