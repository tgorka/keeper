//! C3-REQ-01: the manifest refuses duplicate, ill-formed and unknown-module
//! commands at start, and valid commands reach `shell_registry().commands`.

use std::sync::Arc;

use keeper_runtime::{app_module, AppInfo, Runtime, StartError};
use keeper_runtime_api::{
    Bindings, CommandArgument, CommandContribution, Contributions, Manifest, Module,
    RegistryCommandVm,
};

struct CommandContributor {
    id: &'static str,
    contributions: &'static Contributions,
}

impl Module for CommandContributor {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: self.id,
            requires: &[],
            operations: &[],
            contributions: self.contributions,
        }
    }

    fn bind(&self, _bindings: &mut Bindings) {}
}

fn contributor(id: &'static str, contributions: &'static Contributions) -> Arc<dyn Module> {
    Arc::new(CommandContributor { id, contributions })
}

fn info() -> AppInfo {
    AppInfo {
        version: "0.14.4".into(),
        build: "test".into(),
        snapshot_digest: "0000".into(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    }
}

fn refused(modules: Vec<Arc<dyn Module>>) -> StartError {
    match Runtime::build(info(), modules) {
        Err(err) => err,
        Ok(_) => panic!("expected Runtime::build to refuse malformed commands"),
    }
}

#[test]
fn duplicate_commands_and_aliases_refuse_at_start() {
    static DUP_ACTION: Contributions = Contributions {
        commands: &[
            CommandContribution {
                module: "alpha",
                action: "open",
                aliases: &[],
                argument: CommandArgument::None,
            },
            CommandContribution {
                module: "alpha",
                action: "open",
                aliases: &[],
                argument: CommandArgument::None,
            },
        ],
        ..Contributions::NONE
    };
    assert_eq!(
        refused(vec![contributor("alpha", &DUP_ACTION)]),
        StartError::DuplicateContribution {
            module: "alpha".into(),
            kind: "command",
            id: "alpha::open".into(),
        }
    );

    static DUP_ALIAS_WITHIN: Contributions = Contributions {
        commands: &[CommandContribution {
            module: "alpha",
            action: "open",
            aliases: &["go", "go"],
            argument: CommandArgument::None,
        }],
        ..Contributions::NONE
    };
    assert_eq!(
        refused(vec![contributor("alpha", &DUP_ALIAS_WITHIN)]),
        StartError::DuplicateContribution {
            module: "alpha".into(),
            kind: "command alias",
            id: "go".into(),
        }
    );

    static ALPHA_ALIAS: Contributions = Contributions {
        commands: &[CommandContribution {
            module: "alpha",
            action: "open",
            aliases: &["shared"],
            argument: CommandArgument::None,
        }],
        ..Contributions::NONE
    };
    static BETA_ALIAS: Contributions = Contributions {
        commands: &[CommandContribution {
            module: "beta",
            action: "run",
            aliases: &["shared"],
            argument: CommandArgument::None,
        }],
        ..Contributions::NONE
    };
    assert_eq!(
        refused(vec![
            contributor("alpha", &ALPHA_ALIAS),
            contributor("beta", &BETA_ALIAS),
        ]),
        StartError::DuplicateContribution {
            module: "beta".into(),
            kind: "command alias",
            id: "shared".into(),
        }
    );

    static ALPHA_PLAIN: Contributions = Contributions {
        commands: &[CommandContribution {
            module: "alpha",
            action: "open",
            aliases: &[],
            argument: CommandArgument::None,
        }],
        ..Contributions::NONE
    };
    static BETA_CLASH: Contributions = Contributions {
        commands: &[CommandContribution {
            module: "beta",
            action: "run",
            aliases: &["alpha"],
            argument: CommandArgument::None,
        }],
        ..Contributions::NONE
    };
    assert_eq!(
        refused(vec![
            contributor("alpha", &ALPHA_PLAIN),
            contributor("beta", &BETA_CLASH),
        ]),
        StartError::DuplicateContribution {
            module: "beta".into(),
            kind: "command alias",
            id: "alpha".into(),
        }
    );
}

#[test]
fn ill_formed_commands_refuse_at_start() {
    static BAD_CASES: &[(&str, CommandContribution)] = &[
        (
            "empty module",
            CommandContribution {
                module: "",
                action: "new",
                aliases: &[],
                argument: CommandArgument::None,
            },
        ),
        (
            "uppercase module",
            CommandContribution {
                module: "Alpha",
                action: "new",
                aliases: &[],
                argument: CommandArgument::None,
            },
        ),
        (
            "empty action",
            CommandContribution {
                module: "alpha",
                action: "",
                aliases: &[],
                argument: CommandArgument::None,
            },
        ),
        (
            "action with separator",
            CommandContribution {
                module: "alpha",
                action: "a::b",
                aliases: &[],
                argument: CommandArgument::None,
            },
        ),
        (
            "action with uppercase",
            CommandContribution {
                module: "alpha",
                action: "New",
                aliases: &[],
                argument: CommandArgument::None,
            },
        ),
        (
            "empty alias",
            CommandContribution {
                module: "alpha",
                action: "new",
                aliases: &[""],
                argument: CommandArgument::None,
            },
        ),
        (
            "bare slash alias",
            CommandContribution {
                module: "alpha",
                action: "new",
                aliases: &["/"],
                argument: CommandArgument::Text,
            },
        ),
        (
            "double slash alias",
            CommandContribution {
                module: "alpha",
                action: "new",
                aliases: &["//nixi"],
                argument: CommandArgument::Text,
            },
        ),
        (
            "alias with space",
            CommandContribution {
                module: "alpha",
                action: "new",
                aliases: &["bad alias"],
                argument: CommandArgument::None,
            },
        ),
        (
            "slash alias with drive argument",
            CommandContribution {
                module: "alpha",
                action: "new",
                aliases: &["/alpha"],
                argument: CommandArgument::Drive,
            },
        ),
    ];

    for (label, cmd) in BAD_CASES {
        let contrib = Box::leak(Box::new(Contributions {
            commands: std::slice::from_ref(cmd),
            ..Contributions::NONE
        }));
        let err = refused(vec![contributor("alpha", contrib)]);
        assert!(
            matches!(err, StartError::BadCommand { .. }),
            "{label}: expected BadCommand, got {err:?}",
        );
    }
}

#[test]
fn unknown_module_commands_refuse_at_start() {
    static UNKNOWN_IN_GUEST: Contributions = Contributions {
        commands: &[CommandContribution {
            module: "ghost",
            action: "run",
            aliases: &[],
            argument: CommandArgument::None,
        }],
        ..Contributions::NONE
    };
    assert_eq!(
        refused(vec![contributor("alpha", &UNKNOWN_IN_GUEST)]),
        StartError::UnknownCommandModule {
            module: "alpha".into(),
            target: "ghost".into(),
            action: "run".into(),
        }
    );

    static FOREIGN_IN_GUEST: Contributions = Contributions {
        commands: &[CommandContribution {
            module: "beta",
            action: "run",
            aliases: &[],
            argument: CommandArgument::None,
        }],
        ..Contributions::NONE
    };
    assert_eq!(
        refused(vec![
            contributor("alpha", &FOREIGN_IN_GUEST),
            contributor("beta", &Contributions::NONE),
        ]),
        StartError::UnknownCommandModule {
            module: "alpha".into(),
            target: "beta".into(),
            action: "run".into(),
        }
    );

    static UNKNOWN_IN_APP: Contributions = Contributions {
        commands: &[CommandContribution {
            module: "ghost",
            action: "run",
            aliases: &[],
            argument: CommandArgument::None,
        }],
        ..Contributions::NONE
    };
    assert_eq!(
        refused(vec![contributor("app", &UNKNOWN_IN_APP)]),
        StartError::UnknownCommandModule {
            module: "app".into(),
            target: "ghost".into(),
            action: "run".into(),
        }
    );

    static APP_STEALS_PRESENT: Contributions = Contributions {
        commands: &[CommandContribution {
            module: "guest",
            action: "run",
            aliases: &[],
            argument: CommandArgument::None,
        }],
        ..Contributions::NONE
    };
    assert_eq!(
        refused(vec![
            contributor("app", &APP_STEALS_PRESENT),
            contributor("guest", &Contributions::NONE),
        ]),
        StartError::UnknownCommandModule {
            module: "app".into(),
            target: "guest".into(),
            action: "run".into(),
        }
    );
}

#[test]
fn valid_commands_project_into_shell_registry() {
    static GRAPH: Contributions = Contributions {
        commands: &[CommandContribution {
            module: "graph",
            action: "cypher",
            aliases: &["cypher"],
            argument: CommandArgument::None,
        }],
        ..Contributions::NONE
    };

    let (runtime, _dispatcher) =
        Runtime::build(info(), vec![app_module(), contributor("graph", &GRAPH)])
            .expect("app + graph commands start");

    assert_eq!(
        runtime.shell_registry().commands,
        vec![
            RegistryCommandVm {
                declared_by: "app".into(),
                module: "app".into(),
                action: "nixi".into(),
                aliases: vec!["/nixi".into()],
                argument: CommandArgument::Text,
            },
            RegistryCommandVm {
                declared_by: "graph".into(),
                module: "graph".into(),
                action: "cypher".into(),
                aliases: vec!["cypher".into()],
                argument: CommandArgument::None,
            },
            RegistryCommandVm {
                declared_by: "app".into(),
                module: "recordings".into(),
                action: "new".into(),
                aliases: vec!["recording".into()],
                argument: CommandArgument::Drive,
            },
        ]
    );
}
