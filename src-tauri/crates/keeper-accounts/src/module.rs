//! The accounts module of keeper's runtime (story 123.7, rung `accounts`):
//! `accounts.domains` bound to the view this device keeps ([`crate::kept`]).
//!
//! The composition root gives it the data directory and the agents server
//! the device is paired with; it opens nothing else and contacts no server.

use std::path::PathBuf;

use keeper_accounts_api::catalogue::{DomainsInput, MODULE, OPERATIONS};
use keeper_runtime_api::{
    Bindings, CallContext, Contributions, ErrorCode, Manifest, Module, OpError, Read,
};

use crate::kept::read_kept_view;
use crate::view::DomainsVm;

/// What the composition root gives the module.
#[derive(Clone, Debug)]
pub struct AccountsConfig {
    /// The data directory whose kept view is read.
    pub data_dir: PathBuf,
    /// The agents server's base URL, when the device has one.
    pub server: Option<String>,
}

/// The accounts module.
pub struct AccountsModule {
    config: AccountsConfig,
}

impl AccountsModule {
    #[must_use]
    pub fn new(config: AccountsConfig) -> Self {
        Self { config }
    }
}

/// `accounts.domains`: the kept view; with a target, that domain alone.
fn domains(config: &AccountsConfig, input: DomainsInput) -> Result<DomainsVm, OpError> {
    let server = match (&input.target, &config.server) {
        (Some(target), _) => target.server.clone(),
        (None, Some(server)) => server.clone(),
        (None, None) => {
            return Err(OpError::new(
                ErrorCode::InvalidArgument,
                "invalid_server",
                "no agents server: name it with --url",
            ))
        }
    };
    let mut view = read_kept_view(&config.data_dir, &server).map_err(|error| {
        let code = match error {
            crate::kept::KeptViewError::InvalidServer(_) => ErrorCode::InvalidArgument,
            crate::kept::KeptViewError::Absent { .. } => ErrorCode::NotFound,
            crate::kept::KeptViewError::Unreadable { .. } => ErrorCode::Unavailable,
        };
        OpError::new(code, error.code(), error.to_string())
    })?;
    if let Some(target) = input.target {
        view.domains.retain(|d| d.name == target.domain);
        view.left.clear();
        if view.domains.is_empty() {
            return Err(OpError::new(
                ErrorCode::NotFound,
                "unknown_domain",
                "no such domain",
            ));
        }
    }
    Ok(view)
}

impl Module for AccountsModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: MODULE,
            requires: &[],
            operations: OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let config = self.config.clone();
        bindings.read(
            "accounts.domains",
            move |_: CallContext<Read>, input: DomainsInput| {
                let answer = domains(&config, input);
                async move { answer }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_accounts_api::catalogue::{DomainTarget, DomainsAnswer};
    use keeper_accounts_api::discovery::Discovery;
    use keeper_ports::server::ServerUrl;

    const CORPUS: &str = include_str!("../../../../syncular/accounts.vectors.json");

    fn kept(dir: &std::path::Path, url: &str, view: &DomainsVm) {
        let server = ServerUrl::parse(url).ok().flatten().expect("an address");
        let path = crate::kept::kept_view_path(dir, &server);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, serde_json::to_vec(view).expect("json")).expect("keep");
    }

    /// The catalogue's answer schema is the view model's: every view built
    /// from the contract's discovery vectors, a left domain and members
    /// included, reads back through `DomainsAnswer` (unknown fields refused)
    /// to the same JSON.
    #[test]
    fn the_answer_schema_is_the_view_model() {
        let corpus: serde_json::Value = serde_json::from_str(CORPUS).expect("corpus");
        for vector in corpus["discovery"].as_array().expect("vectors") {
            let found: Discovery = serde_json::from_value(vector["json"].clone()).expect("parses");
            let mut view = DomainsVm::default();
            view.discovered(&found.databases, 7);
            if let Some(first) = view.domains.first_mut() {
                first.members = Some(vec![crate::DomainMemberVm {
                    actor_id: "a".into(),
                    name: "Ana".into(),
                    me: true,
                }]);
            }
            view.leave("crew", crate::Unsent::default(), 9);
            let json = serde_json::to_value(&view).expect("json");
            let answer: DomainsAnswer =
                serde_json::from_value(json.clone()).unwrap_or_else(|e| panic!("{e}: {json}"));
            assert_eq!(serde_json::to_value(answer).expect("json"), json);

            view.count_unsent_files(|name| (name == "crew").then_some(2));
            let json = serde_json::to_value(&view).expect("json");
            let answer: DomainsAnswer =
                serde_json::from_value(json.clone()).unwrap_or_else(|e| panic!("{e}: {json}"));
            assert_eq!(serde_json::to_value(answer).expect("json"), json);

            view.leave_unopened("sealed", 10);
            let json = serde_json::to_value(&view).expect("json");
            let answer: DomainsAnswer =
                serde_json::from_value(json.clone()).unwrap_or_else(|e| panic!("{e}: {json}"));
            assert_eq!(serde_json::to_value(answer).expect("json"), json);
        }
    }

    /// From inside keeper every domain of the server is answered; with a
    /// target, that domain alone and no left domain; a domain the view does
    /// not hold, and a server it keeps no view for, are `NOT_FOUND`.
    #[test]
    fn domains_answers_the_kept_view() {
        let corpus: serde_json::Value = serde_json::from_str(CORPUS).expect("corpus");
        let found: Discovery =
            serde_json::from_value(corpus["discovery"][0]["json"].clone()).expect("parses");
        let dir = std::env::temp_dir().join(format!("keeper-accounts-mod-{}", std::process::id()));
        let url = "https://hq.example.org";
        let mut view = DomainsVm::default();
        view.discovered(&found.databases, 7);
        view.leave("crew", crate::Unsent::default(), 9);
        kept(&dir, url, &view);
        let config = AccountsConfig {
            data_dir: dir.clone(),
            server: Some(url.to_owned()),
        };
        assert_eq!(
            domains(&config, DomainsInput::default()).expect("whole"),
            view
        );
        let name = view.domains[0].name.clone();
        let one = domains(
            &config,
            DomainsInput {
                target: Some(DomainTarget {
                    server: url.into(),
                    domain: name.clone(),
                }),
            },
        )
        .expect("one");
        assert_eq!(one.domains.len(), 1);
        assert_eq!(one.domains[0].name, name);
        assert!(one.left.is_empty());
        let missing = domains(
            &config,
            DomainsInput {
                target: Some(DomainTarget {
                    server: url.into(),
                    domain: "nope".into(),
                }),
            },
        )
        .expect_err("absent");
        assert_eq!(
            (missing.code, missing.reason.as_str()),
            (ErrorCode::NotFound, "unknown_domain")
        );
        let none = AccountsConfig {
            data_dir: dir.join("elsewhere"),
            server: Some(url.to_owned()),
        };
        let absent = domains(&none, DomainsInput::default()).expect_err("no view");
        assert_eq!(absent.reason, "no_view");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
