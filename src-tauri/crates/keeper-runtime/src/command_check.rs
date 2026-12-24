//! Validation and projection of module bar commands (epic-commands, C3-REQ-01, CV/AD-6).
//!
//! A command is declared in the compiled manifest (`CommandContribution`) and never
//! in a drive. At start, every command must:
//! - have well-formed lowercase identifiers for `module`, `action`, and each alias
//!   (plain `<ident>` or conversation `/<ident>`, never `/<ident>` with `Drive`);
//! - target a known module owned by the declarer (`declarer` itself, or for `app`
//!   `"app"` or a feature module declared in `app`'s `node/*/v1` fills that is not
//!   another present runtime module);
//! - never duplicate another command (`module::action`), another alias, or a
//!   declared command module's name.

use std::collections::{BTreeMap, BTreeSet};

use keeper_runtime_api::{CommandArgument, Manifest, RegistryCommandVm};

use crate::contributions::HOST;
use crate::error::StartError;

/// Lowercase ASCII identifier: starts with `[a-z]`, continues with `[a-z0-9-]`,
/// never ends with `-`, and has no `--`.
fn valid_ident(value: &str) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    let mut prev_dash = false;
    for byte in bytes {
        match byte {
            b'a'..=b'z' | b'0'..=b'9' => prev_dash = false,
            b'-' if !prev_dash => prev_dash = true,
            _ => return false,
        }
    }
    !prev_dash
}

/// Either a plain identifier (`recording`, `cypher`) or a slash conversation name (`/nixi`).
fn valid_alias(alias: &str, argument: CommandArgument) -> Result<(), &'static str> {
    if let Some(name) = alias.strip_prefix('/') {
        if argument == CommandArgument::Drive {
            return Err("slash alias cannot take a drive argument");
        }
        if valid_ident(name) {
            Ok(())
        } else {
            Err("slash alias must be '/<lowercase-identifier>'")
        }
    } else if valid_ident(alias) {
        Ok(())
    } else {
        Err("alias must be a lowercase identifier or '/<lowercase-identifier>'")
    }
}

/// Node feature modules declared by `app`'s `node/*/v1` fills (`<module>.<place>`).
fn app_node_modules(present: &BTreeMap<&'static str, Manifest>) -> BTreeSet<&'static str> {
    let Some(app) = present.get(HOST) else {
        return BTreeSet::new();
    };
    app.contributions
        .fills
        .iter()
        .filter(|fill| fill.slot.starts_with("node/"))
        .filter_map(|fill| fill.id.split_once('.').map(|(module, _)| module))
        .collect()
}

/// C3-REQ-01: refuse duplicate, ill-formed, and unknown-module commands at start.
pub(crate) fn check(present: &BTreeMap<&'static str, Manifest>) -> Result<(), StartError> {
    let node_modules = app_node_modules(present);
    let mut seen_commands: BTreeSet<(&'static str, &'static str)> = BTreeSet::new();
    let mut seen_aliases: BTreeSet<&'static str> = BTreeSet::new();
    let mut command_modules: BTreeSet<&'static str> = BTreeSet::new();
    let mut plain_aliases: Vec<(&'static str, &'static str)> = Vec::new();

    for (&declarer, manifest) in present {
        for cmd in manifest.contributions.commands {
            let label = format!("{}::{}", cmd.module, cmd.action);
            if !valid_ident(cmd.module) {
                return Err(StartError::BadCommand {
                    module: declarer.to_owned(),
                    command: label,
                    reason: "module must be a lowercase identifier".to_owned(),
                });
            }
            if !valid_ident(cmd.action) {
                return Err(StartError::BadCommand {
                    module: declarer.to_owned(),
                    command: label,
                    reason: "action must be a lowercase identifier".to_owned(),
                });
            }
            for &alias in cmd.aliases {
                if let Err(reason) = valid_alias(alias, cmd.argument) {
                    return Err(StartError::BadCommand {
                        module: declarer.to_owned(),
                        command: label,
                        reason: format!("invalid alias '{alias}': {reason}"),
                    });
                }
            }

            let known = if declarer == HOST {
                cmd.module == HOST
                    || (node_modules.contains(cmd.module) && !present.contains_key(cmd.module))
            } else {
                cmd.module == declarer
            };
            if !known {
                return Err(StartError::UnknownCommandModule {
                    module: declarer.to_owned(),
                    target: cmd.module.to_owned(),
                    action: cmd.action.to_owned(),
                });
            }

            if !seen_commands.insert((cmd.module, cmd.action)) {
                return Err(StartError::DuplicateContribution {
                    module: declarer.to_owned(),
                    kind: "command",
                    id: label,
                });
            }
            command_modules.insert(cmd.module);

            for &alias in cmd.aliases {
                if !seen_aliases.insert(alias) {
                    return Err(StartError::DuplicateContribution {
                        module: declarer.to_owned(),
                        kind: "command alias",
                        id: alias.to_owned(),
                    });
                }
                if !alias.starts_with('/') {
                    plain_aliases.push((declarer, alias));
                }
            }
        }
    }

    for (declarer, alias) in plain_aliases {
        if command_modules.contains(alias) {
            return Err(StartError::DuplicateContribution {
                module: declarer.to_owned(),
                kind: "command alias",
                id: alias.to_owned(),
            });
        }
    }

    Ok(())
}

/// Every present module's declared commands, sorted deterministically by `(module, action)`.
pub(crate) fn project(present: &BTreeMap<&'static str, Manifest>) -> Vec<RegistryCommandVm> {
    let mut commands = Vec::new();
    for (&declarer, manifest) in present {
        for cmd in manifest.contributions.commands {
            commands.push(RegistryCommandVm {
                declared_by: declarer.to_owned(),
                module: cmd.module.to_owned(),
                action: cmd.action.to_owned(),
                aliases: cmd.aliases.iter().map(|&alias| alias.to_owned()).collect(),
                argument: cmd.argument,
            });
        }
    }
    commands.sort_by(|a, b| {
        a.module
            .cmp(&b.module)
            .then_with(|| a.action.cmp(&b.action))
    });
    commands
}
