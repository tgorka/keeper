//! The command line, generated from the catalogue (story 123.5, MA/AD-7).
//!
//! `keeper-cli <module> <verb>`: one [`Verb`] per operation — from the list
//! this binary links (in-process), or from a listener's `describe` (a thin
//! client, SR-3), where a linked operation the listener does not list is
//! still a verb (XR-4). Its arguments come from the operation's input schema:
//!
//! - a top-level scalar property is `--<kebab-name> <value>` (required when
//!   the schema requires it), a boolean a switch, an enum a value list;
//! - an array of scalars is a repeated flag (`x-cli-flag` names it, e.g.
//!   `--tag` for `tags`);
//! - anything nested goes through `--input <json | @file | ->`;
//! - the entry's `cli` hint keeps 113.5's positional arguments: an input
//!   pointer is a positional value, and the empty pointer is the whole input
//!   read from a JSON file (`graph apply <payload.json>`);
//! - a nested property whose schema names its flag (`x-cli-flag`) takes its
//!   JSON on that flag; named `--input`, it stands in for the whole-input
//!   flag on that verb (122.4's `jobs submit --input`).
//!
//! Every module takes `--state`, `--deadline <seconds>` and 113.5's in-process
//! arguments (`--url`, `--database`, `--actor`, `--client`, `--worker`,
//! `--macos-evidence`) anywhere after its name, and a module whose verbs were
//! hand-written before keeps their in-process arguments ([`OWN_ARGS`]:
//! `jobs`' `--domain`, `--token-env` and `--wait-ms`; `files`' `--token-env`,
//! `--wait-ms` and its hidden `--threshold` and `--part-bytes`); a stream
//! operation takes `--follow`. No verb is written here by hand.

use std::collections::BTreeMap;
use std::path::PathBuf;

use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgAction, ArgMatches, Command};
use keeper_runtime_api::{Kind, OperationSpec, Scope};
use keeper_wire_api::OperationEntry;
use serde_json::{Map, Value};

/// The arguments every generated module takes, by flag name. A property
/// whose flag would be one of these is reached through `--input` only.
pub const STATE: &str = "state";
pub const DEADLINE: &str = "deadline";
pub const URL: &str = "url";
pub const DATABASE: &str = "database";
pub const ACTOR: &str = "actor";
pub const CLIENT: &str = "client";
pub const WORKER: &str = "worker";
pub const MACOS_EVIDENCE: &str = "macos-evidence";
/// 122.4's and 116.4's in-process arguments of `jobs` and `files` ([`OWN_ARGS`]).
pub const TOKEN_ENV: &str = "token-env";
pub const WAIT_MS: &str = "wait-ms";
/// 119.6's `files` arguments: the token's `0600` file, and the cache's ceiling.
pub const TOKEN_FILE: &str = "token-file";
pub const CACHE_BYTES: &str = "cache-bytes";
/// 116.4's test-only transfer sizes of `files` (hidden, [`OWN_ARGS`]).
pub const THRESHOLD: &str = "threshold";
pub const PART_BYTES: &str = "part-bytes";
/// 122.4's name for `--database` on `jobs`.
const DOMAIN: &str = "domain";
/// A verb's own arguments besides its properties.
pub const INPUT: &str = "input";
pub const FOLLOW: &str = "follow";
/// The positional of a verb whose input is one JSON file.
const PAYLOAD: &str = "payload";

const RESERVED: &[&str] = &[
    STATE,
    DEADLINE,
    URL,
    DATABASE,
    ACTOR,
    CLIENT,
    WORKER,
    MACOS_EVIDENCE,
    TOKEN_ENV,
    WAIT_MS,
    TOKEN_FILE,
    CACHE_BYTES,
    THRESHOLD,
    PART_BYTES,
    DOMAIN,
    INPUT,
    FOLLOW,
    "json",
    "help",
];

/// The flags that name a server, an actor, a client, a worker or how the
/// device opens a domain: in-process only; a thin client refuses them
/// (MA/AD-7).
pub const IN_PROCESS_ONLY: &[&str] = &[
    URL,
    ACTOR,
    CLIENT,
    WORKER,
    MACOS_EVIDENCE,
    TOKEN_ENV,
    WAIT_MS,
    TOKEN_FILE,
    CACHE_BYTES,
    THRESHOLD,
    PART_BYTES,
];

/// A module's in-process arguments beyond every module's: the arguments its
/// hand-written verbs took before them, kept with the same names (story
/// 123.7). Each takes one value, before or after the verb.
pub struct OwnArgs {
    pub module: &'static str,
    /// Another name of `--database`.
    pub database_alias: Option<&'static str>,
    /// `(flag, help)`.
    pub values: &'static [(&'static str, &'static str)],
    /// Flags kept for tests, not shown in help.
    pub hidden: &'static [&'static str],
    /// Every module's flags this module takes before its verb only, because
    /// one of its hand-written verbs has a flag of the same name (`files
    /// history --actor` filters; `files --actor` is the person).
    pub before_verb: &'static [&'static str],
}

/// The modules that keep arguments of their own.
pub const OWN_ARGS: &[OwnArgs] = &[
    OwnArgs {
        module: "jobs",
        database_alias: Some(DOMAIN),
        values: &[
            (
                TOKEN_ENV,
                "In-process: the environment variable holding the bearer token \
                 (default KEEPER_JOBS_TOKEN)",
            ),
            (
                WAIT_MS,
                "In-process: how long to wait for the server's first answers, in \
                 milliseconds (default 5000)",
            ),
        ],
        hidden: &[],
        before_verb: &[],
    },
    OwnArgs {
        module: "files",
        database_alias: None,
        values: &[
            (
                TOKEN_ENV,
                "In-process: the environment variable holding the bearer token \
                 (default KEEPER_FILES_TOKEN)",
            ),
            (
                WAIT_MS,
                "In-process: how long to wait for the server's first answers, in \
                 milliseconds (default 5000)",
            ),
            (
                TOKEN_FILE,
                "In-process: a file holding the bearer token, readable by its owner \
                 alone (0600), read in place of --token-env",
            ),
            (
                CACHE_BYTES,
                "In-process: the most bytes the cache keeps; past it the files used \
                 least recently go",
            ),
        ],
        // Override the single-PUT threshold and the part size, in bytes (tests).
        hidden: &[THRESHOLD, PART_BYTES],
        before_verb: &[ACTOR],
    },
];

/// One verb of the command line.
#[derive(Clone, Debug)]
pub struct Verb {
    /// `<module>.<verb>`.
    pub id: String,
    pub module: String,
    /// The verb as it is typed (`preview-reversal`).
    pub word: String,
    pub kind: Kind,
    /// `read`, `write`, `decide` or `secret`.
    pub effect: String,
    pub summary: String,
    /// The input's JSON Schema.
    pub input: Value,
    /// Input pointers given as positional values; `""` is the input file.
    pub positional: Vec<String>,
    /// The pointer of the `(server, domain)` pair the operation addresses.
    pub domain: Option<String>,
    /// Linked here, absent from the listener's list (XR-4).
    pub unlisted: bool,
}

/// `(module, verb)` from the `cli` hint, else from the id: the part after
/// the dot, in kebab case.
fn words(id: &str, hint: &[&str]) -> (String, String) {
    if let [module, verb] = hint {
        return ((*module).to_owned(), (*verb).to_owned());
    }
    match id.split_once('.') {
        Some((module, verb)) => (module.to_owned(), verb.replace('_', "-")),
        None => (id.to_owned(), id.to_owned()),
    }
}

fn kind_of(kind: &str) -> Kind {
    match kind {
        "stream" => Kind::Stream,
        "command" => Kind::Command,
        _ => Kind::Query,
    }
}

impl Verb {
    /// A verb of the list this binary links.
    #[must_use]
    pub fn linked(spec: &OperationSpec) -> Self {
        let (module, word) = words(spec.id, spec.cli.words);
        Self {
            id: spec.id.to_owned(),
            module,
            word,
            kind: spec.kind,
            effect: spec.effect.as_str().to_owned(),
            summary: spec.summary.to_owned(),
            input: (spec.input)().as_value().clone(),
            positional: spec
                .cli
                .positional
                .iter()
                .map(|p| (*p).to_owned())
                .collect(),
            domain: match spec.scope {
                Scope::App | Scope::Vault(_) => None,
                Scope::Domain(pointer) => Some(pointer.to_owned()),
            },
            unlisted: false,
        }
    }

    /// A verb of a listener's `describe` (detail `full`): its schema is the
    /// listener's; the `cli` hint and the scope are this binary's when it
    /// links the operation, else derived (the id, and a `target` holding
    /// `server` and `domain`).
    #[must_use]
    pub fn described(entry: &OperationEntry, linked: Option<&OperationSpec>) -> Self {
        let input = entry
            .input_schema
            .clone()
            .unwrap_or_else(|| serde_json::json!({"type": "object"}));
        let mut verb = match linked {
            Some(spec) => Self::linked(spec),
            None => {
                let (module, word) = words(&entry.id, &[]);
                let schema = schemars::Schema::try_from(input.clone()).unwrap_or_default();
                let targeted = keeper_runtime_api::has_pointer(&schema, "/target/server")
                    && keeper_runtime_api::has_pointer(&schema, "/target/domain");
                Self {
                    id: entry.id.clone(),
                    module,
                    word,
                    kind: Kind::Query,
                    effect: String::new(),
                    summary: String::new(),
                    input: Value::Null,
                    positional: Vec::new(),
                    domain: targeted.then(|| "/target".to_owned()),
                    unlisted: false,
                }
            }
        };
        verb.kind = kind_of(&entry.kind);
        verb.effect.clone_from(&entry.effect);
        verb.summary.clone_from(&entry.summary);
        verb.input = input;
        verb
    }

    /// Whether the verb needs its `(server, domain)` pair: always for a
    /// payload verb; otherwise unless its schema leaves the pair optional
    /// (`accounts.domains` answers every domain without one, 123.7).
    #[must_use]
    pub fn domain_required(&self) -> bool {
        let Some(key) = self
            .domain
            .as_deref()
            .and_then(|p| p.strip_prefix('/'))
            .and_then(|p| p.split('/').next())
        else {
            return false;
        };
        if self.positional.iter().any(String::is_empty) {
            return true;
        }
        let body = resolve(&self.input, &self.input);
        let declared = body
            .get("properties")
            .and_then(Value::as_object)
            .is_some_and(|p| p.contains_key(key));
        let required = body
            .get("required")
            .and_then(Value::as_array)
            .is_some_and(|r| r.iter().any(|k| k == key));
        !declared || required
    }
}

/// A scalar's type, as the schema says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scalar {
    Text,
    Integer,
    Number,
    Boolean,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    One(Scalar),
    Many(Scalar),
    Nested,
}

/// One top-level property of a verb's input.
#[derive(Clone, Debug)]
struct Property {
    name: String,
    /// `None`: reached through `--input` only (or a positional value).
    flag: Option<String>,
    /// Another spelling of the flag (`x-cli-alias`), kept from a verb once
    /// written by hand; one of every module's flags only where the module
    /// takes that flag before its verb alone ([`OwnArgs::before_verb`]).
    alias: Option<String>,
    shape: Shape,
    choices: Vec<String>,
    help: Option<String>,
    required: bool,
    /// Whether the `cli` hint makes it a positional value.
    positional: bool,
}

/// Follow a local `$ref`, and the one non-null branch of an `anyOf`/`oneOf`
/// (an `Option`).
fn resolve<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    let mut node = node;
    for _ in 0..32 {
        if let Some(target) = node.get("$ref").and_then(Value::as_str) {
            match target.strip_prefix('#').and_then(|p| root.pointer(p)) {
                Some(next) => {
                    node = next;
                    continue;
                }
                None => return node,
            }
        }
        let branches = ["anyOf", "oneOf"]
            .iter()
            .find_map(|k| node.get(*k).and_then(Value::as_array));
        if let Some(branches) = branches {
            let real: Vec<&Value> = branches
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) != Some("null"))
                .collect();
            if let [one] = real.as_slice() {
                node = one;
                continue;
            }
        }
        return node;
    }
    node
}

fn scalar(root: &Value, node: &Value) -> Option<Scalar> {
    let node = resolve(root, node);
    let named = match node.get("type") {
        Some(Value::String(t)) => Some(t.as_str()),
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .find(|t| *t != "null"),
        _ => None,
    };
    let named = named.or_else(|| {
        let first = node
            .get("enum")
            .and_then(Value::as_array)
            .and_then(|v| v.first())
            .or_else(|| node.get("const"))
            .or_else(|| {
                ["oneOf", "anyOf"]
                    .iter()
                    .filter_map(|k| node.get(*k).and_then(Value::as_array))
                    .flatten()
                    .find_map(|b| b.get("const"))
            })?;
        Some(match first {
            Value::Bool(_) => "boolean",
            Value::Number(n) if n.is_f64() => "number",
            Value::Number(_) => "integer",
            _ => "string",
        })
    });
    match named? {
        "string" => Some(Scalar::Text),
        "integer" => Some(Scalar::Integer),
        "number" => Some(Scalar::Number),
        "boolean" => Some(Scalar::Boolean),
        _ => None,
    }
}

fn shape(root: &Value, node: &Value) -> Shape {
    let resolved = resolve(root, node);
    if let Some(one) = scalar(root, node) {
        return Shape::One(one);
    }
    let is_array = match resolved.get("type") {
        Some(Value::String(t)) => t == "array",
        Some(Value::Array(types)) => types.iter().any(|t| t == "array"),
        _ => false,
    };
    match resolved.get("items") {
        Some(items) if is_array => scalar(root, items).map_or(Shape::Nested, Shape::Many),
        _ => Shape::Nested,
    }
}

fn choices(root: &Value, node: &Value) -> Vec<String> {
    let node = resolve(root, node);
    if let Some(values) = node.get("enum").and_then(Value::as_array) {
        return values
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
    }
    ["oneOf", "anyOf"]
        .iter()
        .filter_map(|k| node.get(*k).and_then(Value::as_array))
        .flatten()
        .filter_map(|b| b.get("const").and_then(Value::as_str))
        .map(str::to_owned)
        .collect()
}

fn properties(verb: &Verb) -> Vec<Property> {
    let root = &verb.input;
    let body = resolve(root, root);
    let required: Vec<&str> = body
        .get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let domain = verb
        .domain
        .as_deref()
        .and_then(|p| p.strip_prefix('/'))
        .and_then(|p| p.split('/').next());
    // A payload verb's input is its file, whole (113.5's `apply <payload.json>`).
    if verb.positional.iter().any(String::is_empty) {
        return Vec::new();
    }
    let Some(props) = body.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, node) in props {
        if Some(name.as_str()) == domain {
            continue;
        }
        let shape = shape(root, node);
        let positional = verb.positional.iter().any(|p| *p == format!("/{name}"));
        let named = node.get("x-cli-flag").and_then(Value::as_str);
        let flag = match shape {
            // A nested property is `--input`'s, unless its schema names its
            // own flag: that flag takes its JSON (122.4's `jobs submit --input`).
            Shape::Nested => named
                .filter(|f| !positional && (*f == INPUT || !RESERVED.contains(f)))
                .map(str::to_owned),
            _ => {
                let flag = named.map_or_else(|| name.replace('_', "-"), str::to_owned);
                (!positional && !RESERVED.contains(&flag.as_str())).then_some(flag)
            }
        };
        let before_verb = |name: &str| {
            OWN_ARGS
                .iter()
                .any(|o| o.module == verb.module && o.before_verb.contains(&name))
        };
        let alias = node
            .get("x-cli-alias")
            .and_then(Value::as_str)
            .filter(|a| flag.is_some() && (!RESERVED.contains(a) || before_verb(a)))
            .map(str::to_owned);
        out.push(Property {
            name: name.clone(),
            flag,
            alias,
            shape,
            choices: choices(root, node),
            help: node
                .get("description")
                .or_else(|| resolve(root, node).get("description"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            required: required.contains(&name.as_str()),
            positional,
        });
    }
    out
}

fn arg_id(name: &str) -> String {
    format!("p:{name}")
}

/// The `clap` command of one verb.
#[must_use]
pub fn verb_command(verb: &Verb) -> Command {
    let mut cmd = Command::new(verb.word.clone()).about(verb.summary.clone());
    if verb.id == keeper_app_api::SAFE_TO_CLOSE {
        cmd = cmd.after_help(
            "Ends with 0 when nothing is in the way, 3 when it cannot be told, 5 or 6 when keeper \
             is locked or needs recovery, and with the code of the first kind of work it finds: 10 \
             a recording, 11 a transfer from a sound device, 12 text that is not safe on this disk, \
             13 a transcription, 14 an upload, 15 changes not sent yet: those are on this disk, and \
             go after the next start. Only a running keeper can tell, over its local socket, which \
             is off by default. Five seconds at most, unless --deadline says otherwise. In JSON a \
             fact that is not known is null.",
        );
    }
    let props = properties(verb);
    let payload = verb.positional.iter().any(String::is_empty);
    let owned = owns_input(&props);
    // A required value may be left to `--input`, unless a property owns it.
    let required = |arg: Arg| {
        if owned {
            arg.required(true)
        } else {
            arg.required_unless_present(INPUT)
        }
    };
    for (i, pointer) in verb.positional.iter().enumerate() {
        if pointer.is_empty() {
            cmd = cmd.arg(
                Arg::new(PAYLOAD)
                    .value_name("PAYLOAD")
                    .help("The input, a JSON file")
                    .required(true)
                    .index(i + 1),
            );
            continue;
        }
        let name = pointer.trim_start_matches('/');
        let Some(p) = props.iter().find(|p| p.name == name) else {
            continue;
        };
        let mut arg = Arg::new(arg_id(&p.name))
            .value_name(p.name.to_uppercase())
            .index(i + 1);
        if p.required {
            arg = required(arg);
        }
        if let Some(help) = &p.help {
            arg = arg.help(help.clone());
        }
        if matches!(p.shape, Shape::Many(_)) {
            arg = arg.action(ArgAction::Append).num_args(1..);
        }
        cmd = cmd.arg(arg);
    }
    for p in &props {
        let Some(flag) = &p.flag else {
            continue;
        };
        let mut arg = Arg::new(arg_id(&p.name)).long(flag.clone());
        arg = match p.shape {
            Shape::One(Scalar::Boolean) => arg.action(ArgAction::SetTrue),
            Shape::One(_) if p.required => {
                required(arg.action(ArgAction::Set).value_name(p.name.to_uppercase()))
            }
            Shape::One(_) => arg.action(ArgAction::Set).value_name(p.name.to_uppercase()),
            Shape::Many(_) => arg
                .action(ArgAction::Append)
                .value_name(p.name.to_uppercase()),
            Shape::Nested => arg.action(ArgAction::Set).value_name("JSON"),
        };
        if !p.choices.is_empty() && !matches!(p.shape, Shape::One(Scalar::Boolean)) {
            arg = arg.value_parser(PossibleValuesParser::new(p.choices.clone()));
        }
        if let Some(help) = &p.help {
            arg = arg.help(help.clone());
        }
        if let Some(alias) = &p.alias {
            arg = arg.alias(alias.clone());
        }
        cmd = cmd.arg(arg);
    }
    if !payload && !owned {
        cmd = cmd.arg(
            Arg::new(INPUT)
                .long(INPUT)
                .value_name("JSON | @FILE | -")
                .help("The input as one JSON object (fields the flags set win)"),
        );
    }
    if verb.kind == Kind::Stream {
        cmd = cmd.arg(
            Arg::new(FOLLOW)
                .long(FOLLOW)
                .action(ArgAction::SetTrue)
                .help("Print each event on its own line as it comes, until Ctrl-C"),
        );
    }
    cmd
}

/// Whether a property's flag is `--input`: the verb then has no whole-input flag.
fn owns_input(props: &[Property]) -> bool {
    props.iter().any(|p| p.flag.as_deref() == Some(INPUT))
}

/// The arguments `module` takes, before or after its verb: every module's,
/// and its own ([`OWN_ARGS`]).
fn module_args(cmd: Command, module: &str) -> Command {
    let own = OWN_ARGS.iter().find(|o| o.module == module);
    let global = |name: &'static str| !own.is_some_and(|o| o.before_verb.contains(&name));
    let value = |name: &'static str, help: &'static str| {
        Arg::new(name).long(name).global(global(name)).help(help)
    };
    let many = |name: &'static str, help: &'static str| {
        Arg::new(name)
            .long(name)
            .global(global(name))
            .action(ArgAction::Append)
            .help(help)
    };
    cmd.arg(
        value(
            STATE,
            if module == keeper_app_api::MODULE {
                "A keeper-cli state directory (safe-to-close only contacts its listener)"
            } else {
                "A keeper-cli state directory: its listener, else in-process on it"
            },
        )
        // 114.5's `accounts domains --data-dir` (story 123.7: same arguments).
        .alias("data-dir"),
    )
    .arg(value(DEADLINE, "Seconds the call may take"))
    .arg(value(URL, "In-process: keeper-hq's base URL"))
    .arg({
        let database = many(
            DATABASE,
            "The domain the verb addresses; repeat it to open more",
        );
        match own.and_then(|o| o.database_alias) {
            Some(alias) => database.visible_alias(alias),
            None => database,
        }
    })
    .arg(many(ACTOR, "In-process: the person's actor id"))
    .arg(many(CLIENT, "In-process: this device's client id"))
    .arg(value(WORKER, "In-process: the graph worker executable"))
    .arg(
        Arg::new(MACOS_EVIDENCE)
            .long(MACOS_EVIDENCE)
            .global(true)
            .action(ArgAction::SetTrue)
            .help("In-process, macOS only: the worker's evidence-only sandbox"),
    )
    .args(
        own.into_iter()
            .flat_map(|o| o.values)
            .map(|(name, help)| value(name, help)),
    )
    .args(
        own.into_iter()
            .flat_map(|o| o.hidden)
            .map(|name| Arg::new(*name).long(*name).global(true).hide(true)),
    )
}

/// One command per module of `verbs`, by module name, skipping a module
/// whose name a hand-written command already takes.
#[must_use]
pub fn modules(verbs: &[Verb], taken: &[String]) -> Vec<Command> {
    let mut grouped: BTreeMap<&str, Vec<&Verb>> = BTreeMap::new();
    for verb in verbs {
        if !taken.contains(&verb.module) {
            grouped.entry(verb.module.as_str()).or_default().push(verb);
        }
    }
    grouped
        .into_iter()
        .map(|(module, verbs)| {
            let mut cmd = module_args(
                Command::new(module.to_owned())
                    .about(format!("keeper's `{module}` operations"))
                    .subcommand_required(true)
                    .arg_required_else_help(true),
                module,
            );
            for verb in verbs {
                cmd = cmd.subcommand(verb_command(verb));
            }
            cmd
        })
        .collect()
}

/// `describe [words…]`: the operations whose id or summary holds every word.
#[must_use]
pub fn describe_command() -> Command {
    Command::new("describe")
        .about("The operations this keeper offers here; words narrow the list")
        .arg(Arg::new("words").num_args(0..).action(ArgAction::Append))
        .arg(
            Arg::new(STATE)
                .long(STATE)
                .help("A keeper-cli state directory"),
        )
}

/// The words `describe` was given.
#[must_use]
pub fn describe_words(matches: &ArgMatches) -> Vec<String> {
    matches
        .get_many::<String>("words")
        .map(|w| w.map(|w| w.to_lowercase()).collect())
        .unwrap_or_default()
}

/// Whether an operation's id or summary holds every one of `words`.
#[must_use]
pub fn matches_words(id: &str, summary: &str, words: &[String]) -> bool {
    let text = format!("{id} {summary}").to_lowercase();
    words.iter().all(|w| text.contains(w.as_str()))
}

/// What a verb's arguments say: its input, without the domain pair.
#[derive(Debug, Default)]
pub struct Parsed {
    pub input: Map<String, Value>,
    /// The input file of a payload verb, read by the caller.
    pub payload: Option<PathBuf>,
    pub follow: bool,
}

fn convert(scalar: Scalar, label: &str, text: &str) -> Result<Value, String> {
    match scalar {
        Scalar::Text => Ok(Value::String(text.to_owned())),
        Scalar::Integer => text
            .parse::<i64>()
            .map(Value::from)
            .or_else(|_| text.parse::<u64>().map(Value::from))
            .map_err(|_| format!("{label}: `{text}` is not a whole number")),
        Scalar::Number => text
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .ok_or_else(|| format!("{label}: `{text}` is not a number")),
        Scalar::Boolean => text
            .parse::<bool>()
            .map(Value::Bool)
            .map_err(|_| format!("{label}: `{text}` is not true or false")),
    }
}

/// `--input`'s text: JSON itself, `@<file>`, or `-` for stdin. An object.
fn read_input(text: &str) -> Result<Map<String, Value>, String> {
    let body = if text == "-" {
        std::io::read_to_string(std::io::stdin()).map_err(|e| format!("--input -: {e}"))?
    } else if let Some(path) = text.strip_prefix('@') {
        std::fs::read_to_string(path).map_err(|e| format!("--input {text}: {e}"))?
    } else {
        text.to_owned()
    };
    match serde_json::from_str(&body) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err("--input: the input is one JSON object".to_owned()),
        Err(e) => Err(format!("--input: {e}")),
    }
}

/// Read `matches` (the verb's own) into its input. The error is a usage
/// error's sentence.
pub fn input(verb: &Verb, matches: &ArgMatches) -> Result<Parsed, String> {
    let mut parsed = Parsed {
        follow: verb.kind == Kind::Stream && matches.get_flag(FOLLOW),
        ..Parsed::default()
    };
    let props = properties(verb);
    if verb.positional.iter().any(String::is_empty) {
        parsed.payload = matches.get_one::<String>(PAYLOAD).map(PathBuf::from);
    } else if owns_input(&props) {
        // `--input` is a property's (below), not the whole input.
    } else if let Some(text) = matches.get_one::<String>(INPUT) {
        parsed.input = read_input(text)?;
    }
    for p in props {
        if p.flag.is_none() && !p.positional {
            continue;
        }
        let id = arg_id(&p.name);
        let label = p
            .flag
            .as_ref()
            .map_or_else(|| p.name.to_uppercase(), |f| format!("--{f}"));
        let value = match p.shape {
            Shape::One(Scalar::Boolean) if !p.positional => {
                if !matches.get_flag(&id) {
                    continue;
                }
                Value::Bool(true)
            }
            Shape::One(scalar) => match matches.get_one::<String>(&id) {
                Some(text) => convert(scalar, &label, text)?,
                None => continue,
            },
            Shape::Many(scalar) => match matches.get_many::<String>(&id) {
                Some(texts) => Value::Array(
                    texts
                        .map(|t| convert(scalar, &label, t))
                        .collect::<Result<_, _>>()?,
                ),
                None => continue,
            },
            Shape::Nested => match matches.get_one::<String>(&id) {
                Some(text) => serde_json::from_str(text).map_err(|e| format!("{label}: {e}"))?,
                None => continue,
            },
        };
        parsed.input.insert(p.name, value);
    }
    Ok(parsed)
}

/// The seconds of `--deadline`, as milliseconds.
pub fn deadline_ms(matches: &ArgMatches) -> Result<Option<u64>, String> {
    let Some(text) = matches.get_one::<String>(DEADLINE) else {
        return Ok(None);
    };
    match text.parse::<f64>() {
        Ok(seconds) if seconds.is_finite() && seconds > 0.0 && seconds < 1e9 => {
            // Bounded above: the product fits a u64.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            Ok(Some((seconds * 1000.0).ceil() as u64))
        }
        _ => Err(format!(
            "--deadline: `{text}` is not a number of seconds above 0"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_runtime_api::{CliHint, Effect, ProposalForm};
    use schemars::JsonSchema;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Deserialize, JsonSchema)]
    #[allow(dead_code)]
    struct Note {
        /// The note's id.
        id: String,
        /// How many to show.
        #[serde(default)]
        limit: Option<u32>,
        /// Include archived notes.
        #[serde(default)]
        archived: bool,
        /// One `--tag` per tag.
        #[serde(default)]
        #[schemars(extend("x-cli-flag" = "tag"))]
        tags: Vec<String>,
        #[serde(default)]
        order: Order,
        /// Anything nested is `--input`'s.
        #[serde(default)]
        nested: Option<Inner>,
    }

    #[derive(Deserialize, JsonSchema, Default)]
    #[serde(rename_all = "snake_case")]
    enum Order {
        #[default]
        Newest,
        Oldest,
    }

    #[derive(Deserialize, JsonSchema)]
    #[allow(dead_code)]
    struct Inner {
        a: u32,
    }

    fn note() -> schemars::Schema {
        schemars::schema_for!(Note)
    }

    const fn op(id: &'static str, kind: Kind) -> OperationSpec {
        OperationSpec {
            id,
            kind,
            effect: Effect::Read,
            summary: "a fixture operation",
            scope: Scope::App,
            private: keeper_runtime_api::Private::CarriesNone,
            proposal: ProposalForm::None,
            input: note,
            output: note,
            concise: &[],
            page: None,
            cli: CliHint {
                words: &[],
                positional: &["/id"],
            },
            wire_forbid: &[],
            wire_fix: &[],
            to_proposal: None,
            wire_refuse: None,
            wire_gate: None,
            vectors: &[],
        }
    }

    /// A fixture module of twelve operations (one a stream).
    static TWELVE: &[OperationSpec] = &[
        op("notes.list_all", Kind::Query),
        op("notes.show", Kind::Query),
        op("notes.find", Kind::Query),
        op("notes.count", Kind::Query),
        op("notes.create", Kind::Command),
        op("notes.rename", Kind::Command),
        op("notes.archive", Kind::Command),
        op("notes.restore", Kind::Command),
        op("notes.tag", Kind::Command),
        op("notes.untag", Kind::Command),
        op("notes.export", Kind::Query),
        op("notes.watch", Kind::Stream),
    ];

    fn root(specs: &[&OperationSpec]) -> (Vec<Verb>, Command) {
        let verbs: Vec<Verb> = specs.iter().map(|s| Verb::linked(s)).collect();
        let mut cmd = Command::new("keeper-cli");
        for module in modules(&verbs, &[]) {
            cmd = cmd.subcommand(module);
        }
        (verbs, cmd)
    }

    fn names(cmd: &Command, module: &str) -> Vec<String> {
        cmd.find_subcommand(module)
            .map(|m| {
                m.get_subcommands()
                    .map(|v| v.get_name().to_owned())
                    .filter(|v| v != "help")
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 123.5-AC1: twelve operations, twelve verbs with their flags,
    /// positionals and help; removing one removes its verb. No verb is
    /// written here: the commands are read from the specs.
    #[test]
    fn twelve_operations_are_twelve_verbs() {
        let all: Vec<&OperationSpec> = TWELVE.iter().collect();
        let (_, mut cmd) = root(&all);
        cmd.build();
        let verbs = names(&cmd, "notes");
        assert_eq!(verbs.len(), 12, "{verbs:?}");
        assert!(verbs.contains(&"list-all".to_owned()), "{verbs:?}");
        let module = cmd.find_subcommand("notes").expect("module");
        for verb in module.get_subcommands().filter(|v| v.get_name() != "help") {
            let longs: Vec<&str> = verb.get_arguments().filter_map(Arg::get_long).collect();
            for flag in ["limit", "archived", "tag", "order", "input"] {
                assert!(longs.contains(&flag), "{}: {longs:?}", verb.get_name());
            }
            assert!(
                !longs.contains(&"tags"),
                "x-cli-flag renames the repeated flag"
            );
            assert!(!longs.contains(&"nested"), "nested is --input's");
            let id = verb
                .get_arguments()
                .find(|a| a.get_id() == "p:id")
                .expect("id");
            assert_eq!(id.get_index(), Some(1));
            assert!(!id.is_required_set(), "required unless --input is given");
            let follow = longs.contains(&"follow");
            assert_eq!(follow, verb.get_name() == "watch", "{}", verb.get_name());
            let mut verb = verb.clone();
            let help = verb.render_help().to_string();
            assert!(help.contains("a fixture operation"), "{help}");
            assert!(help.contains("Include archived notes"), "{help}");
        }
        let order = module
            .find_subcommand("show")
            .and_then(|v| v.get_arguments().find(|a| a.get_long() == Some("order")))
            .expect("order");
        let values: Vec<String> = order
            .get_possible_values()
            .iter()
            .map(|v| v.get_name().to_owned())
            .collect();
        assert_eq!(values, ["newest", "oldest"]);

        let fewer: Vec<&OperationSpec> = TWELVE.iter().filter(|s| s.id != "notes.rename").collect();
        let (_, cmd) = root(&fewer);
        let verbs = names(&cmd, "notes");
        assert_eq!(verbs.len(), 11);
        assert!(!verbs.contains(&"rename".to_owned()));
    }

    fn parse(specs: &[&OperationSpec], argv: &[&str]) -> Result<Parsed, String> {
        let (verbs, cmd) = root(specs);
        let m = cmd.try_get_matches_from(argv).expect("parses");
        let (module, mm) = m.subcommand().expect("module");
        let (word, vm) = mm.subcommand().expect("verb");
        let verb = verbs
            .iter()
            .find(|v| v.module == module && v.word == word)
            .expect("verb");
        input(verb, vm)
    }

    #[test]
    fn flags_become_the_input() {
        let specs: Vec<&OperationSpec> = TWELVE.iter().collect();
        let parsed = parse(
            &specs,
            &[
                "keeper-cli",
                "notes",
                "show",
                "n1",
                "--limit",
                "5",
                "--archived",
                "--tag",
                "a",
                "--tag",
                "b",
                "--order",
                "oldest",
                "--input",
                r#"{"nested":{"a":1},"limit":9}"#,
            ],
        )
        .expect("input");
        assert_eq!(
            Value::Object(parsed.input),
            json!({"id": "n1", "limit": 5, "archived": true, "tags": ["a", "b"],
                   "order": "oldest", "nested": {"a": 1}})
        );
        let bad = parse(
            &specs,
            &["keeper-cli", "notes", "show", "n1", "--limit", "x"],
        );
        assert!(bad.expect_err("not a number").contains("--limit"));
        // A required property is required unless `--input` gives it.
        let (_, cmd) = root(&specs);
        let missing = cmd
            .clone()
            .try_get_matches_from(["keeper-cli", "notes", "show"]);
        assert_eq!(missing.expect_err("id is required").exit_code(), 2);
        let given = parse(
            &specs,
            &["keeper-cli", "notes", "show", "--input", r#"{"id":"n2"}"#],
        )
        .expect("input");
        assert_eq!(Value::Object(given.input), json!({"id": "n2"}));
        // Only what is given: nothing absent is written as a default.
        let bare = parse(&specs, &["keeper-cli", "notes", "show", "n1"]).expect("input");
        assert_eq!(Value::Object(bare.input), json!({"id": "n1"}));
    }

    /// 113.5's graph verbs keep their names and arguments (the `cli` hint),
    /// and their input is the one 113.5's parser built.
    #[test]
    fn the_graph_verbs_keep_113_5_s_words() {
        let specs: Vec<&OperationSpec> = keeper_graph_api::OPERATIONS.iter().collect();
        let (_, mut cmd) = root(&specs);
        cmd.build();
        let mut verbs = names(&cmd, "graph");
        verbs.sort();
        assert_eq!(
            verbs,
            [
                "acknowledge",
                "annotate",
                "apply",
                "context-check",
                "context-map",
                "context-query",
                "cypher",
                "decide",
                "discard",
                "edit",
                "edit-version",
                "enqueue",
                "export",
                "find",
                "history",
                "inspect",
                "level",
                "neighbours",
                "notes",
                "outline",
                "pending",
                "preview-reversal",
                "proposal",
                "proposals",
                "propose",
                "query",
                "resume",
                "reverse",
                "river",
                "rules",
                "search",
                "set-rules",
                "status",
                "sync",
                "unreviewed",
                "view-node",
                "vocabulary",
                "watch"
            ]
        );
        let cases: Vec<(Vec<&str>, Value)> = vec![
            (
                vec!["annotate", "e1", "--note", "n", "--tag", "x", "--tag", "y"],
                json!({"entry_id": "e1", "note": "n", "tags": ["x", "y"]}),
            ),
            (
                vec![
                    "context-map",
                    "--execution-id",
                    "run",
                    "--depth",
                    "0",
                    "--limit",
                    "2",
                ],
                json!({"execution_id":"run","depth":0,"limit":2}),
            ),
            (
                vec![
                    "context-query",
                    "--execution-id",
                    "run",
                    "--root",
                    "node",
                    "--revision",
                    "r",
                    "--relation",
                    "contains",
                    "--direction",
                    "out",
                    "--template",
                    "related",
                ],
                json!({"execution_id":"run","root":"node","revision":"r","relation":"contains","direction":"out","template":"related"}),
            ),
            (
                vec!["context-check", "--execution-id", "run", "--revision", "r"],
                json!({"execution_id":"run","revision":"r"}),
            ),
            (
                vec!["query", "MATCH", "--params", "{}", "--allow-stale"],
                json!({"source": "MATCH", "params": "{}", "allow_stale": true}),
            ),
            (
                vec!["inspect", "bogus", "x", "--include-archived"],
                json!({"entity": "bogus", "id": "x", "include_archived": true}),
            ),
            (
                vec!["history", "--after", "3", "--limit", "2"],
                json!({"after": "3", "limit": 2}),
            ),
            (vec!["sync", "--wait-secs", "5"], json!({"wait_secs": 5})),
            (
                vec![
                    "neighbours",
                    "--tag",
                    "t",
                    "--direction",
                    "in",
                    "--type",
                    "HAS_TAG",
                ],
                json!({"tag": "t", "direction": "in", "types": ["HAS_TAG"]}),
            ),
            (
                vec!["outline", "c1", "--depth", "3"],
                json!({"collection": "c1", "depth": 3}),
            ),
            (
                vec!["acknowledge", "ev", "dg"],
                json!({"event_id": "ev", "delta_digest": "dg"}),
            ),
            (vec!["preview-reversal", "ev"], json!({"event_id": "ev"})),
            (
                vec!["reverse", "ev", "--approval-id", "a"],
                json!({"event_id": "ev", "approval_id": "a"}),
            ),
            // The river journey's reads (RJ/AD-3): flags from the schema,
            // `--unfold` repeated, the node of `view-node` positional.
            (
                vec![
                    "river",
                    "--focus",
                    "f",
                    "--layout",
                    "chart",
                    "--budget",
                    "16",
                    "--unfold",
                    "a",
                    "--unfold",
                    "b",
                    "--min-priority",
                    "low",
                    "--rows-per-stone",
                    "3",
                ],
                json!({"focus": "f", "layout": "chart", "budget": 16, "unfold": ["a", "b"],
                       "min_priority": "low", "rows_per_stone": 3}),
            ),
            (vec!["view-node", "n1"], json!({"node": "n1"})),
            // Journey story 1.2: `find`'s repeated filters, `edit`'s JSON.
            (
                vec![
                    "find",
                    "--text",
                    "harbor",
                    "--tag",
                    "harbor",
                    "--priority",
                    "high",
                    "--priority",
                    "low",
                    "--incoming",
                    "okf:links_to",
                    "--outgoing",
                    "okf:links_to",
                    "--property",
                    "okf:status=draft",
                    "--collection",
                    "c1",
                    "--sort",
                    "date",
                    "--limit",
                    "40",
                    "--after",
                    "40",
                ],
                json!({"text": "harbor", "tags": ["harbor"], "priorities": ["high", "low"],
                       "incoming": ["okf:links_to"], "outgoing": ["okf:links_to"],
                       "properties": ["okf:status=draft"], "collection": "c1", "sort": "date",
                       "limit": 40, "after": "40"}),
            ),
            (
                vec![
                    "edit",
                    "--edit",
                    r#"{"kind": "set_priority", "node_id": "n1", "priority": "high"}"#,
                ],
                json!({"edit": {"kind": "set_priority", "node_id": "n1", "priority": "high"}}),
            ),
        ];
        for (args, expected) in cases {
            let mut argv = vec!["keeper-cli", "graph"];
            argv.extend(&args);
            let parsed = parse(&specs, &argv).expect("input");
            assert_eq!(Value::Object(parsed.input), expected, "{args:?}");
        }
        for verb in ["apply", "enqueue", "propose", "decide"] {
            let parsed = parse(&specs, &["keeper-cli", "graph", verb, "/tmp/c.json"]);
            assert_eq!(
                parsed.expect("input").payload,
                Some(PathBuf::from("/tmp/c.json")),
                "{verb}"
            );
        }
        // `--direction` is a value list; a payload verb needs its file.
        for argv in [
            vec!["keeper-cli", "graph", "neighbours", "--direction", "up"],
            vec!["keeper-cli", "graph", "apply"],
        ] {
            let error = cmd.clone().try_get_matches_from(&argv).expect_err("usage");
            assert_eq!(error.exit_code(), 2, "{argv:?}");
        }
    }

    #[test]
    fn a_verb_from_describe_alone_is_derived_from_its_id() {
        let entry = OperationEntry {
            id: "fixture.read_page".into(),
            kind: "stream".into(),
            effect: "read".into(),
            summary: "s".into(),
            input_schema: Some(note().as_value().clone()),
            output_schema: None,
            write_as: None,
            page: None,
            hosted: None,
        };
        let verb = Verb::described(&entry, None);
        assert_eq!(
            (verb.module.as_str(), verb.word.as_str()),
            ("fixture", "read-page")
        );
        assert_eq!(verb.kind, Kind::Stream);
        assert_eq!(verb.domain, None);
    }

    #[test]
    fn deadline_is_seconds() {
        let cmd = module_args(Command::new("m"), "m");
        let m = cmd
            .clone()
            .try_get_matches_from(["m", "--deadline", "1.5"])
            .expect("m");
        assert_eq!(deadline_ms(&m), Ok(Some(1500)));
        for bad in ["0", "x", "inf"] {
            let m = cmd
                .clone()
                .try_get_matches_from(["m", "--deadline", bad])
                .expect("m");
            assert!(deadline_ms(&m).is_err(), "{bad}");
        }
    }
}
