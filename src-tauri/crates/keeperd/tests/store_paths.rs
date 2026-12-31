//! Match production path expressions to *whole* app-relative patterns.
//! The process tests cover paths as written. This also covers other platforms
//! and writers that only run on upgrade, offline, or with particular accounts.
#![cfg(any(target_os = "macos", target_os = "linux"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use keeper_daemon::manifest::{Close, Kind, Owner, Recovery, Write, STORES};
use syn::visit::{self, Visit};
use syn::{punctuated::Punctuated, Expr, Lit, Token};

#[rustfmt::skip]
const EXTENSIONS: &[&str] = &[
    "db", "sqlite", "sqlite3", "json", "jsonl", "search", "graph-queue", "toml", "lock",
    "copy", "words",
    "bin", "log", "sock", "tmp", "part", "handoff", "staging", "export", "prev-context", "new",
];

fn candidate(name: &str) -> bool {
    !name.contains(char::is_whitespace)
        && name
            .rsplit_once('.')
            .is_some_and(|(stem, ext)| !stem.is_empty() && EXTENSIONS.contains(&ext))
}

fn formatted(mac: &syn::Macro) -> Option<String> {
    if mac.path.segments.last()?.ident != "format" {
        return None;
    }
    let args = mac
        .parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)
        .ok()?;
    let Expr::Lit(syn::ExprLit {
        lit: Lit::Str(text),
        ..
    }) = args.first()?
    else {
        return None;
    };
    let text = text.value();
    let mut rest = text.as_str();
    let mut name = String::new();
    while let Some((before, tail)) = rest.split_once('{') {
        name.push_str(before);
        name.push('*');
        rest = tail.split_once('}')?.1;
    }
    name.push_str(rest);
    Some(name)
}

// Keep chained joins intact. A new directory containing a known filename
// must still get its own declaration.
fn joined(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Lit(syn::ExprLit {
            lit: Lit::Str(text),
            ..
        }) => Some(text.value()),
        Expr::Macro(call) => formatted(&call.mac),
        Expr::MethodCall(call) if call.method == "join" => {
            let name = joined(call.args.first()?).unwrap_or_else(|| "*".into());
            Some(match joined(&call.receiver) {
                Some(parent) => format!("{parent}/{name}"),
                None => name,
            })
        }
        _ => None,
    }
}

fn testing(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path()
            .segments
            .last()
            .is_some_and(|s| s.ident == "test")
            || attr.path().is_ident("cfg")
                && attr.parse_args::<syn::Ident>().is_ok_and(|id| id == "test")
    })
}

#[derive(Default)]
struct Names {
    paths: Patterns,
    constants: BTreeMap<String, String>,
}

impl Names {
    // Collect string constants before looking at uses, in either declaration order.
    fn constants<'a>(items: impl Iterator<Item = &'a syn::Item>) -> BTreeMap<String, String> {
        items
            .filter_map(|item| {
                let syn::Item::Const(item) = item else {
                    return None;
                };
                if testing(&item.attrs) {
                    return None;
                }
                Some((item.ident.to_string(), joined(&item.expr)?))
            })
            .collect()
    }

    fn extension(&self, expr: &Expr) -> Option<String> {
        if let Expr::Path(path) = expr {
            return self
                .constants
                .get(&path.path.get_ident()?.to_string())
                .cloned();
        }
        joined(expr)
    }
}

impl<'ast> Visit<'ast> for Names {
    fn visit_file(&mut self, file: &'ast syn::File) {
        self.constants = Self::constants(file.items.iter());
        visit::visit_file(self, file);
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if !testing(&item.attrs) && !helper(&item.ident.to_string()) {
            if let Some((_, items)) = &item.content {
                let outer = std::mem::replace(&mut self.constants, Self::constants(items.iter()));
                visit::visit_item_mod(self, item);
                self.constants = outer;
            }
        }
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if !testing(&item.attrs) {
            visit::visit_item_fn(self, item);
        }
    }

    fn visit_expr(&mut self, expr: &'ast Expr) {
        if let Some(name) = joined(expr).filter(|name| candidate(name)) {
            self.paths.insert(name);
            return;
        }
        if let Expr::MethodCall(call) = expr {
            if call.method == "with_extension" {
                if let Some(ext) = call.args.first().and_then(|arg| self.extension(arg)) {
                    if EXTENSIONS.contains(&ext.as_str()) || candidate(&ext) {
                        self.paths.insert(format!("*.{ext}"));
                        self.visit_expr(&call.receiver);
                        return;
                    }
                }
            }
        }
        visit::visit_expr(self, expr);
    }
}

fn helper(name: &str) -> bool {
    matches!(
        name,
        "tests" | "tests.rs" | "testing.rs" | "fixtures" | "fixtures.rs" | "live_linked.rs"
    ) || name.starts_with("test_")
        || name.starts_with("tests_")
        || name.ends_with("_tests")
        || name.ends_with("_tests.rs")
        || name.ends_with("_test.rs")
}

// Exact literals for other roots (drives, vaults, exports, models, system
// logs) and wire method names, scoped to their crate. None of these
// patterns can admit a new name in a different writer.
#[rustfmt::skip]
fn outside(package: &str, name: &str) -> bool {
    match package {
        "keeper" => matches!(name, "files.copy" | "Library/Logs/keeper/keeper.log" | "events.log" | "index.json" |
            "left-out.json" | "manifest.json" | "models.toml" | "nodes-due.json" | "nodes-made.json" |
            "nodes.json"),
        "keeper-accounts-api" => matches!(name, "drive/card.toml" | "keeper/channels.toml" |
            "keeper/features.toml"),
        "keeper-agent" => matches!(name, ".keeper/promote-out.*.unreadable.json" |
            ".keeper/promote-out.json" | ".keeper/sessions-journal.json" | ".keeper/sessions.lock" |
            "agent.toml"),
        "keeper-agents" => matches!(name, "*/*/*.json" | "*.*.*.jsonl" | "*.json" | ".*.*.tmp" |
            ".cargo/credentials.toml" | "_drive.toml" | "agent.toml" | "agentd.toml"),
        "keeper-calendar-api" => matches!(name, "*.json"),
        "keeper-companion-host" => matches!(name, ".*.part"),
        "keeper-core" => matches!(name, "*/bots.toml" | "*/drives.toml" | "*/matrix.toml" |
            "*.*.toml" | "*.toml" | "*/*.log" | "*/agent.toml" |
            "*/device.*.toml" | "*/devices/*.toml" | "*/keeper.*.toml" | "*/keeper.toml" |
            "*/logs/*.log" | "*/settings.*.toml" | "*/settings.toml" | "*/user.toml" |
            "_template/class/*.toml" | "_template/keeper.toml" | "_template/settings.toml" |
            "_template/settings/*.toml" | "_workflows/dispatch/workflow.toml" |
            "_workflows/triage/workflow.toml" | "bots.toml" | "drives.toml" | "export.json" |
            "https://github.com/tgorka/keeper/releases/latest/download/latest.json" | "matrix.toml" |
            "settings.toml"),
        "keeper-core-adapter" => matches!(name, "notes.search" | "sessions.new"),
        "keeper-daemon" => matches!(name, ".*.*.tmp" | "Library/Logs/keeper/keeperd.log"),
        "keeper-files" => matches!(name, "*.*.tmp" | "*.json" | "*.log" | "*.part" |
            ".keeper-*.part" | ".keeper.rm.*.tmp" | ".keeper/keeper.toml" |
            "40-media/recordings/**/manifest.json" | "Thumbs.db" | "_drive.toml" |
            "deleted.*.json" | "deleted.*.tmp" | "files.copy" | "folder.*.json" | "journal.*.tmp"),
        "keeper-files-api" => matches!(name, "files.copy" | ".keeper/keeper.toml" | "_drive.toml" | "manifest.json" |
            "recording.json" | "transcript.json"),
        "keeper-folder" => matches!(name, "*.part" | ".syncthing.*.tmp" | "volume.json" |
            "~WRD*.tmp" | "~syncthing~*.tmp"),
        "keeper-graph" => matches!(name, "search.words" | "_drive.toml" | "graph.export" | "graph.search"),
        "keeper-graph-api" => matches!(name, "graph.export" | "graph.search"),
        "keeper-graph-protocol" => matches!(name, "transcript.json" | ".transcript.json"),
        "keeper-hq-client" => matches!(name, "*-*.toml" | "keeper.toml" | "marked.new" |
            "settings/keeper.toml" | "tokenizer.json"),
        "keeper-migrate" => matches!(name, ".keeper/search.db" | "/.keeper/search.db" |
            ".keeper/agents.db" | "/.keeper/agents.db" | ".kseal.new"),
        "keeper-notes" => matches!(name, "*-*.db" | ".keeper-spaces.json" | ".keeper-templates.json" |
            "search.db"),
        "keeper-notes-api" => matches!(name, "notes.search"),
        "keeper-ported" => matches!(name, "_bmad/config.toml" | "_bmad/config.user.toml" |
            "_bmad/custom/*.toml" | "_bmad/custom/*.user.toml" | "_bmad/custom/config.toml" |
            "_bmad/custom/config.user.toml" | "customize.toml" | "manifest.json"),
        // The endings of an unfinished small file. Whose it is says the caller of
        // the port, and there is none yet.
        "keeper-ports" => matches!(name, "*.json.new" | "*.json.tmp" | "*.part" | "*.tmp"),
        "keeper-private" => matches!(name, "manifest.json" | "recording.json" | "transcript.json"),
        "keeper-recorder" => matches!(name, "manifest.json"),
        "keeper-recordings" => matches!(name, ".transcript.json" | "*.json" | "*/*.json" | "*/*/*.json" | "*/*/*/*.json" |
            ".*.tmp" | "coremldata.bin" | "manifest.json" | "models.toml" | "parakeet_vocab.json" |
            "people/*.json" | "plda-parameters.json" | "weights/weight.bin"),
        "keeper-search" => matches!(name, "npm-shrinkwrap.json" | "package-lock.json" |
            "packages.lock.json"),
        "keeper-sessions" => matches!(name, "agents.db"),
        "keeper-sessions-api" => matches!(name, "sessions.new"),
        "keeper-settings" => matches!(name, ".keeper-hydrate.*.json" |
            ".keeper-models-complete.*.json" | "bots.toml" | "device.*.toml" | "drives.toml" |
            "keeper.*.toml" | "keeper.toml" | "matrix.toml" | "settings.*.toml" | "settings.toml" |
            "template/class/*.toml" | "template/keeper.toml" | "template/settings.toml" |
            "template/settings/*.toml"),
        "keeper-settings-api" => matches!(name, "drive/card.toml" | "drive/search.toml" |
            "drive/versions.toml" | "keeper/channels.toml" | "keeper/features.toml" | "models.toml"),
        "keeper-t3" => matches!(name, "userdata/server-runtime.json"),
        "keeper-transcribe" => matches!(name, "transcribe-models.toml"),
        "keeper-wire-api" => matches!(name, "*.json" | ".*.*.tmp"),
        _ => false,
    }
}

type Patterns = BTreeSet<String>;

// Resolve names relative to the writer's directory. Extensions of a replica
// use the actor stem. A projection can instead be built for a whole domain.
fn record(file: &str, name: &str, found: &mut Patterns) {
    let actor = "hq/servers/*/*/*";
    let path = match name {
        ".*.*.tmp" if file == "keeper-core/src/org_account/descriptor.rs" => {
            ".account.toml.*.tmp".into()
        }
        ".*.*.new" if file == "keeper-companion-host/src/companion_window/data.rs" => {
            found.insert("companion/window.current.*.*.new".into());
            "companion/window.json.*.*.new".into()
        }
        ".pull-only.lock" if file == "keeper-replica/src/lib.rs" => {
            format!("{actor}.sqlite.pull-only.lock")
        }
        "*.json" if file == "keeper/src/kept_texts.rs" => "unsaved-files/*.json".into(),
        "*.tmp" if file == "keeper/src/kept_texts.rs" => "unsaved-files/*.tmp".into(),
        "kept.lock" if file == "keeper/src/kept_texts.rs" => "unsaved-files/kept.lock".into(),
        "*/*.json" if file == "keeper/src/unfinished_recordings.rs" => {
            "unfinished-recordings/*.json".into()
        }
        "*.tmp" if file == "keeper/src/unfinished_recordings.rs" => {
            "unfinished-recordings/*.tmp".into()
        }
        "*.lock" if file == "keeper-recordings/src/recording/held.rs" => {
            "unfinished-recordings/*.lock".into()
        }
        "wire.sock" | "key.sock" => format!("wire/{name}"),
        "folder.json" if file == "keeper-paths/src/protection.rs" => {
            "protection/folder.json".into()
        }
        "migration.json" if file == "keeper-paths/src/protection.rs" => {
            "protection/migration.json".into()
        }
        "migration.json.new" if file == "keeper-paths/src/protection.rs" => {
            "protection/migration.json.new".into()
        }
        "migration.lock" if file == "keeper-paths/src/protection.rs" => {
            "protection/migration.lock".into()
        }
        "a2ui.db" => "a2ui/a2ui.db".into(),
        "notes.json" | "notes.part" => format!("device-source/{name}"),
        "account/*.lock" => {
            found.insert("account/session.lock".into());
            "account/forge.lock".into()
        }
        "local/local.sqlite" => "hq/local/local.sqlite".into(),
        "last-server.json"
        | "drive-settings.json"
        | "drive-ticks-seen.json"
        | "decisions.json"
        | "choices.json"
        | "focus-withheld.json" => format!("hq/{name}"),
        "authorization.json" | "domains.json" => format!("hq/servers/*/{name}"),
        "servers/*.waiting-stale.json" if file == "keeper-hq-client/src/databases.rs" => {
            "hq/servers/*.waiting-stale.json".into()
        }
        "*.graph-queue" if file == "keeper-graph/src/ui/mod.rs" => {
            "hq/servers/*/*.graph-queue".into()
        }
        "*/*.sqlite" if file == "keeper-hq-client/src/databases.rs" => {
            format!("hq/servers/*/{name}")
        }
        "*.graph-queue" | "*.search" | "*.recordings.json"
            if matches!(
                file,
                "keeper-hq-client/src/databases.rs"
                    | "keeper-daemon/src/headless.rs"
                    | "keeper-daemon/src/calendar/known.rs"
            ) =>
        {
            format!("{actor}{}", &name[1..])
        }
        "*.blob-access.sqlite" if file == "keeper-replica/src/blob_cache.rs" => {
            found.insert("hq/local/local.blob-access.sqlite".into());
            format!("{actor}.blob-access.sqlite")
        }
        "files.sqlite" | "files-queue.json" => format!("{actor}.files/{name}"),
        "jobs-queue.json" => format!("{actor}.jobs/{name}"),
        "*.handoff" if file == "keeper-files/src/queue.rs" => {
            format!("{actor}.files/files-queue.json.*.handoff")
        }
        "*.lock" if file == "keeper-files/src/queue.rs" => {
            found.insert(format!("{actor}.files/files-queue.json.lock"));
            format!("{actor}.files/files-queue.json.*.lock")
        }
        "*.json.tmp" if file == "keeper-files/src/queue.rs" => {
            format!("{actor}.files/files-queue.json.*.json.tmp")
        }
        "*.copy" if file == "keeper-files/src/queue.rs" => {
            format!("{actor}.files/live-drafts/{name}")
        }
        "*.json" | "*-*.json" if file == "keeper-files/src/live_draft.rs" => {
            format!("{actor}.files/live-drafts/*.json")
        }
        "*.tmp" | "*.lock" | "*.copy" | "*.words" if file == "keeper-files/src/live_draft.rs" => {
            format!("{actor}.files/live-drafts/{name}")
        }
        ".json.lock" if file == "keeper-files/src/live_draft.rs" => {
            format!("{actor}.files/live-drafts/*.lock")
        }
        "*.lock" if file == "keeper-files/src/local/mod.rs" => {
            format!("{actor}.files/files-queue.json.lock")
        }
        ".json.tmp" if file == "keeper-files/src/local/mod.rs" => {
            format!("{actor}.files/files-queue.json.*.json.tmp")
        }
        "*.tmp" | "*.copy" | "*.words" if file == "keeper-files/src/local/mod.rs" => {
            format!("{actor}.files/live-drafts/{name}")
        }
        "after-stop.json" | "*.copy" | "*.words" | "*.tmp" | "*-r*.json" | "*-r*-*.json"
            if file == "keeper-files/src/local/laid_by.rs" =>
        {
            format!("{actor}.files/laid-by/")
        }
        "*.sqlite" if file == "keeper-files/src/local/mod.rs" => {
            format!("{actor}.sqlite")
        }
        ".blob-access.sqlite" if file == "keeper-files/src/local/mod.rs" => {
            format!("{actor}.blob-access.sqlite")
        }
        "current.tmp" | "prefix.export" | "*.staging" | "*.db" | ".projection.lock"
            if file == "keeper-graph/src/projection.rs" =>
        {
            found.insert(format!("hq/servers/*/*.projection/{name}"));
            format!("{actor}.projection/{name}")
        }
        // Staged metadata and trees whose complete names are required
        // below, including the suffixes appended to a variable PathBuf.
        "*.json.new"
            if matches!(
                file,
                "keeper-accounts/src/kept.rs"
                    | "keeper-hq-client/src/databases.rs"
                    | "keeper-hq-client/src/drives.rs"
                    | "keeper-hq-client/src/drive_settings.rs"
            ) =>
        {
            return
        }
        "*.tmp" if file == "keeper-daemon/src/calendar/known.rs" => {
            format!("{actor}.recordings.tmp")
        }
        "*.json" if file == "keeper-settings/src/publish.rs" => format!("{actor}.settings/"),
        "copy.db" if file == "keeper-settings/src/preview.rs" => {
            ".settings-preview-staging/".into()
        }
        "*.part" if file == "keeper-files/src/cache.rs" => return,
        ".*.part"
            if matches!(
                file,
                "keeper-daemon/src/device_source.rs" | "keeper-daemon/src/window/drives.rs"
            ) =>
        {
            return
        }
        "*.json.tmp" if file == "keeper-replica/src/transfer/upload.rs" => {
            format!("{actor}.files/files-queue.json.*.json.tmp")
        }
        "*.plan.json" | "*.*.plan.json" if file == "keeper-replica/src/transfer/upload.rs" => {
            format!("{actor}.files/plans/")
        }
        _ if outside(file.split('/').next().unwrap(), name) => return,
        _ if name.starts_with("catalogue/vectors/") && file.contains("-api/src/") => return,
        _ => name.to_owned(),
    };
    found.insert(path);
}

fn scan(crates: &Path, dir: &Path, found: &mut Patterns) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if helper(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let file = path.strip_prefix(crates).unwrap().to_str().unwrap();
        if entry.file_type().unwrap().is_dir() {
            scan(crates, &path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && file != "keeper-daemon/src/manifest.rs"
            && file != "keeper-daemon-api/src/manifest.rs"
        {
            let source = std::fs::read_to_string(&path).unwrap();
            if !EXTENSIONS
                .iter()
                .any(|ext| source.contains(&format!(".{ext}")))
                && !source.contains("with_extension")
            {
                continue;
            }
            let mut names = Names::default();
            names.visit_file(&syn::parse_file(&source).unwrap_or_else(|e| panic!("{file}: {e}")));
            for name in names.paths {
                record(file, &name, found);
            }
        }
    }
}

// Recovery files must be recognised across versions, including builds that
// never write them. The writer patterns below check these names independently.
const RECOVERY_FILES: &[&str] = &[
    "hq/servers/*/*/*.files/live-drafts/*.copy",
    "hq/servers/*/*/*.files/live-drafts/*.words",
];

// Managed trees, extensionless files, and names supplied by WebKitGTK,
// Syncular or by appending a suffix to an existing PathBuf. These must be
// required even on a build that never opens those stores.
#[rustfmt::skip]
fn computed(found: &mut Patterns) {
    for path in [
        "account/*/repo/", "accounts/*/sdk/", "agents/*/sdk/", ".agents-matrix-cleaned",
        "outbox-files/", "thread-files/", "sealed-files/", "bots/attachments/", "models/",
        "settings-device-id", "settings-device-id.recovered", ".keeper-moving", ".keeper-moved",
        "unifiedpush-endpoint", "unifiedpush-distributor", "files/*/", "shell/attach/",
        "shell/blobs/", "device-source/program/", "companion/window/", "companion/window.current",
        "companion/told", "unsaved-files/last-here", "unsaved-files/*.unread", "localstorage/", "databases/indexeddb/", "storage/", "WebKitCache/", "CacheStorage/",
        "serviceworkers/", "deviceidhashsalts/", "mediakeyshashsalts/", "itp/", "applications/",
        "resourcemonitorthrottler/", "icondatabase/", "mediakeys/", "cookies",
        "hsts-storage.sqlite", "hq/local/local.sqlite.prev-context",
        "hq/servers/*/*/*.sqlite.prev-context", "hq/servers/*/*/.syncular-image-*.tmp",
        "hq/servers/*/*/*.days/",
        "hq/servers/*/*/*.files/cache/sha256/",
        "hq/servers/*/*/*.files/cache/sha256/.evicting/.lock", "hq/servers/*/*.projection/current",
        "hq/servers/*/*/*.projection/current", "protection/pair.kseal",
        "protection/envelope", "protection/envelope.previous", "protection/envelope.new",
        "protection/migration.reserve", "a2ui/a2ui.db.v*",
    ] {
        found.insert(path.to_owned());
    }
    for path in [
        "hq/last-server.json", "hq/drive-settings.json", "hq/drive-ticks-seen.json",
        "hq/servers/*/authorization.json", "hq/servers/*/domains.json",
        "hq/servers/*.waiting-stale.json", "companion/told",
    ] {
        found.insert(format!("{path}.new"));
    }
    for path in [
        "secrets.bin", "hq/servers/*/*/*.jobs/jobs-queue.json",
        "hq/servers/*/*/*.files/files-queue.json",
    ] {
        found.insert(format!("{path}.tmp"));
    }
}

#[test]
fn store_manifest_matches_production_paths() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut found = Patterns::new();
    computed(&mut found);
    found.extend(RECOVERY_FILES.iter().copied().map(str::to_owned));
    for entry in std::fs::read_dir(crates).unwrap() {
        let entry = entry.unwrap();
        if matches!(
            entry.file_name().to_str(),
            Some("keeper-cli" | "keeper-kce" | "keeper-testkit")
        ) {
            continue;
        }
        let src = entry.path().join("src");
        if src.is_dir() {
            scan(crates, &src, &mut found);
        }
    }
    let listed = STORES
        .iter()
        .map(|s| s.path.to_owned())
        .collect::<Patterns>();
    let missing = found.difference(&listed).collect::<Vec<_>>();
    let unused = listed.difference(&found).collect::<Vec<_>>();
    assert!(missing.is_empty() && unused.is_empty(),
        "Add {missing:#?} to keeper-daemon/src/manifest.rs. Choose Unsent unless the server is known to hold it. No writer or platform requirement for {unused:#?}");
}

#[test]
fn store_manifest_scan_keeps_the_directory_and_ignores_test_helpers() {
    for ext in [
        "db",
        "sqlite",
        "sqlite3",
        "json",
        "jsonl",
        "search",
        "graph-queue",
        "toml",
        "lock",
        "bin",
    ] {
        assert!(candidate(&format!("unlisted.{ext}")));
    }
    let mut names = Names::default();
    names.visit_file(&syn::parse_quote! {
        const FILE: &str = "new.jsonl";
        fn write() {
            data.join("other").join("keeper.db");
            data.join(format!("{actor}.search"));
            replica.with_extension("blob-access.sqlite");
        }
        #[cfg(test)] fn helper() { data.join("fixture.db"); }
        #[cfg(all(test, unix))] mod tests_macos { const DB: &str = "test.sqlite"; }
    });
    assert!(helper("test_support.rs"));
    assert_eq!(
        names.paths,
        Patterns::from_iter(
            [
                "new.jsonl",
                "other/keeper.db",
                "*.search",
                "*.blob-access.sqlite"
            ]
            .map(str::to_owned)
        )
    );
    let mut paths = Patterns::new();
    record(
        "keeper-replica/src/blob_cache.rs",
        "*.blob-access.sqlite",
        &mut paths,
    );
    assert!(paths.contains("hq/servers/*/*/*.blob-access.sqlite"));
    let mut listed: Patterns = STORES.iter().map(|s| s.path.to_owned()).collect();
    let blob = "hq/servers/*/*/*.blob-access.sqlite";
    assert!(listed.remove(blob));
    assert!(listed.contains("hq/servers/*/*/*.sqlite"));
    assert_eq!(
        paths
            .difference(&listed)
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [blob]
    );
}

#[test]
fn store_manifest_preserves_unsent_recovery_files_across_versions() {
    let mut found = Patterns::new();
    let mut names = Names::default();
    names.visit_file(&syn::parse_quote! {
        const ASIDE: &str = "copy";
        fn save() {
            dir.join(format!("{beside:x}-{n}.json"));
            dir.join(id).with_extension(ASIDE);
            path.with_extension(WORDS);
        }
        const WORDS: &str = "words";
    });
    for name in names.paths {
        record("keeper-files/src/live_draft.rs", &name, &mut found);
    }
    assert!(found.remove("hq/servers/*/*/*.files/live-drafts/*.json"));
    assert_eq!(
        found,
        RECOVERY_FILES.iter().copied().map(str::to_owned).collect()
    );
    for path in found {
        let store = STORES
            .iter()
            .find(|store| store.path == path)
            .expect("recovery store");
        assert_eq!(store.recovery, Recovery::Unsent, "{path}");
        assert_eq!(store.close, Close::Sealed, "{path}");
    }
}

#[test]
fn store_manifest_keeps_window_recovery_data_separate_from_the_session_lock() {
    let store = |path: &str| {
        let entry = STORES
            .iter()
            .find(|s| s.path == path)
            .expect("window store");
        assert_eq!(entry.owner, Owner::Shell, "{path}");
        entry
    };
    for (path, recovery, write) in [
        ("unsaved-files/*.json", Recovery::Unsent, Write::Replace),
        ("unsaved-files/*.tmp", Recovery::Unsent, Write::CreateNew),
        ("unsaved-files/*.unread", Recovery::Unsent, Write::Replace),
        (
            "unsaved-files/last-here",
            Recovery::Rebuildable,
            Write::Overwrite,
        ),
        (
            "unfinished-recordings/*.json",
            Recovery::Local,
            Write::Replace,
        ),
        (
            "unfinished-recordings/*.tmp",
            Recovery::Local,
            Write::Overwrite,
        ),
    ] {
        let entry = store(path);
        assert_eq!(entry.kind, Kind::State, "{path}");
        assert_eq!(entry.recovery, recovery, "{path}");
        assert_eq!(entry.write, write, "{path}");
        assert_eq!(entry.close, Close::Sealed, "{path}");
    }
    for path in ["unfinished-recordings/*.lock", "unsaved-files/kept.lock"] {
        let lock = store(path);
        assert_eq!(lock.kind, Kind::Lock, "{path}");
        assert_eq!(lock.write, Write::FileLock, "{path}");
        assert_eq!(lock.recovery, Recovery::Rebuildable, "{path}");
        assert!(matches!(lock.close, Close::Plain(_)), "{path}");
    }
}

#[test]
fn store_manifest_classifies_a2ui_saved_states_and_cookies() {
    let find = |path: &str| {
        STORES
            .iter()
            .find(|s| s.path == path)
            .unwrap_or_else(|| panic!("missing manifest entry for {path}"))
    };

    let db = find("a2ui/a2ui.db");
    assert_eq!(db.owner, Owner::Daemon);
    assert_eq!(db.kind, Kind::Database);
    assert_eq!(db.recovery, Recovery::Unsent);
    assert_eq!(db.write, Write::SqliteWal);
    assert_eq!(db.close, Close::Database);

    let copy = find("a2ui/a2ui.db.v*");
    assert_eq!(copy.owner, Owner::Daemon);
    assert_eq!(copy.kind, Kind::Bodies);
    assert_eq!(copy.recovery, Recovery::Local);
    assert_eq!(copy.write, Write::Replace);
    assert_eq!(copy.close, Close::Folder);

    let cookies = find("cookies");
    assert_eq!(cookies.owner, Owner::Shell);
    assert_eq!(cookies.kind, Kind::Webview);
    assert_eq!(cookies.recovery, Recovery::Local);
    assert_eq!(cookies.write, Write::Browser);
    assert_eq!(cookies.close, Close::Folder);

    let localstorage = find("localstorage/");
    assert_eq!(localstorage.owner, Owner::Shell);
    assert_eq!(localstorage.kind, Kind::Webview);
    assert_eq!(localstorage.recovery, Recovery::Unsent);
    assert_eq!(localstorage.write, Write::Browser);
    assert_eq!(localstorage.close, Close::Folder);
}
