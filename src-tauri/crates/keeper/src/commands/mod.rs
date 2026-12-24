//! Modular Tauri IPC command dispatchers, grouped by feature domain.
//!
//! Each domain module invokes `command_domain!` with a single source-of-truth
//! list of commands (split into `shared`, `desktop`, and `mobile` where a
//! platform differs). From that one list the macro generates:
//! - `owns(cmd: &str) -> bool` (fast `match`, compiled to a lookup),
//! - `dispatch(invoke: tauri::ipc::Invoke<tauri::Wry>) -> bool` (wrapping
//!   `tauri::generate_handler!`), and
//! - `COMMANDS: &[&str]` under `#[cfg(test)]` for zero-overlap and parity tests.
//!
//! `command_domain!` assumes commands use their Rust function identifier as the
//! IPC command name (no `#[tauri::command(rename = "...")]`).
//!
//! `lib.rs` registers `window_gate::gated(commands::dispatch)` once, keeping
//! `window_gate` in front of every command while letting each feature domain
//! add or remove commands in its own file.

/// Generates `owns`, `dispatch`, and (in tests) `COMMANDS` from a single list
/// of `module::command` paths. Assumes no `#[tauri::command(rename = "...")]`.
macro_rules! command_domain {
    (
        shared: [ $($s_mod:ident :: $s_cmd:ident),* $(,)? ] $(,)?
    ) => {
        command_domain! {
            shared: [ $($s_mod::$s_cmd,)* ],
            desktop: [],
            mobile: [],
        }
    };
    (
        shared: [ $($s_mod:ident :: $s_cmd:ident),* $(,)? ],
        desktop: [ $($d_mod:ident :: $d_cmd:ident),* $(,)? ],
        mobile: [ $($m_mod:ident :: $m_cmd:ident),* $(,)? ] $(,)?
    ) => {
        #[cfg(all(test, desktop))]
        pub(crate) const COMMANDS: &[&str] = &[
            $(stringify!($s_cmd),)*
            $(stringify!($d_cmd),)*
        ];

        #[cfg(all(test, not(desktop)))]
        pub(crate) const COMMANDS: &[&str] = &[
            $(stringify!($s_cmd),)*
            $(stringify!($m_cmd),)*
        ];

        #[cfg(desktop)]
        pub(crate) fn owns(cmd: &str) -> bool {
            match cmd {
                $(stringify!($s_cmd) => true,)*
                $(stringify!($d_cmd) => true,)*
                _ => false,
            }
        }

        #[cfg(not(desktop))]
        pub(crate) fn owns(cmd: &str) -> bool {
            match cmd {
                $(stringify!($s_cmd) => true,)*
                $(stringify!($m_cmd) => true,)*
                _ => false,
            }
        }

        #[cfg(desktop)]
        pub(crate) fn dispatch(invoke: tauri::ipc::Invoke<tauri::Wry>) -> bool {
            super::run_handler(
                tauri::generate_handler![
                    $(crate::$s_mod::$s_cmd,)*
                    $(crate::$d_mod::$d_cmd,)*
                ],
                invoke,
            )
        }

        #[cfg(not(desktop))]
        pub(crate) fn dispatch(invoke: tauri::ipc::Invoke<tauri::Wry>) -> bool {
            super::run_handler(
                tauri::generate_handler![
                    $(crate::$s_mod::$s_cmd,)*
                    $(crate::$m_mod::$m_cmd,)*
                ],
                invoke,
            )
        }
    };
}

/// Declares every domain module, wires `dispatch`, and builds the test-only
/// `DOMAINS` table from a single list so a domain can never be declared in one
/// place and omitted from another.
macro_rules! command_domains {
    ($($domain:ident),+ $(,)?) => {
        $(mod $domain;)+

        /// Top-level Tauri command dispatcher combining every domain dispatcher.
        ///
        /// Each domain checks `owns(cmd)` before taking ownership of `invoke` so an
        /// unknown command is never consumed before its owning domain sees it.
        pub(crate) fn dispatch(invoke: tauri::ipc::Invoke<tauri::Wry>) -> bool {
            $(
                if $domain::owns(invoke.message.command()) {
                    return $domain::dispatch(invoke);
                }
            )+
            false
        }

        #[cfg(test)]
        pub(crate) const DOMAINS: &[DomainEntry] = &[
            $((stringify!($domain), $domain::COMMANDS, $domain::owns),)+
        ];
    };
}

/// Every domain's active command list and ownership predicate on this target.
#[cfg(test)]
type DomainEntry = (&'static str, &'static [&'static str], fn(&str) -> bool);

command_domains!(account, files, hq, matrix, media, notes, sessions, voice, windows,);

/// Supplies the concrete `Invoke<Wry>` signature so `tauri::generate_handler!`'s
/// closure infers `R = tauri::Wry` without needing to pass the `tauri::Builder`.
#[inline]
fn run_handler<F>(handler: F, invoke: tauri::ipc::Invoke<tauri::Wry>) -> bool
where
    F: Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool,
{
    handler(invoke)
}

/// Every command registered on this target, sorted and deduplicated.
#[cfg(test)]
pub(crate) fn all_commands() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = DOMAINS
        .iter()
        .flat_map(|(_, cmds, _)| cmds.iter().copied())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// Whether any domain owns `cmd` on this target.
#[cfg(test)]
pub(crate) fn owns(cmd: &str) -> bool {
    DOMAINS.iter().any(|(_, _, owns)| owns(cmd))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::Path;

    use super::*;

    #[test]
    fn domains_have_zero_overlapping_commands() {
        let mut seen: HashMap<&str, &str> = HashMap::new();
        for &(domain, cmds, domain_owns) in DOMAINS {
            assert!(!cmds.is_empty(), "{domain} registers no commands");
            for &cmd in cmds {
                if let Some(prev) = seen.insert(cmd, domain) {
                    panic!("command `{cmd}` is registered in both `{prev}` and `{domain}`");
                }
                assert!(domain_owns(cmd), "{domain}::owns({cmd}) must be true");
                for &(other, _, other_owns) in DOMAINS {
                    if other != domain {
                        assert!(
                            !other_owns(cmd),
                            "{other}::owns({cmd}) must be false (owned by {domain})"
                        );
                    }
                }
            }
        }
        assert!(!owns(""));
        assert!(!owns("keeper_nonexistent_command"));
        assert!(
            seen.len() > 500,
            "expected > 500 registered commands, saw {}",
            seen.len()
        );
    }

    #[test]
    fn every_command_domain_file_is_wired() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands");
        let mut files: Vec<String> = std::fs::read_dir(&dir)
            .expect("src/commands directory")
            .filter_map(|entry| {
                let path = entry.expect("entry").path();
                if path.extension().is_some_and(|e| e == "rs") {
                    let stem = path.file_stem()?.to_str()?.to_owned();
                    (stem != "mod" && !stem.ends_with("_tests")).then_some(stem)
                } else {
                    None
                }
            })
            .collect();
        files.sort();
        let mut wired: Vec<&str> = DOMAINS.iter().map(|&(name, _, _)| name).collect();
        wired.sort();
        assert_eq!(
            files, wired,
            "every file in src/commands/ must be wired into command_domains!"
        );
    }
}
