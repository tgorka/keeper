//! Which files have a text that belongs in the index (JS/AD-2).

/// The largest file whose text is read, and the largest source file.
pub const MOST_BYTES: u64 = 2 * 1024 * 1024;
pub const MOST_CODE: u64 = 1024 * 1024;

/// How a file's text is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Markdown,
    Org,
    Rst,
    Html,
    Plain,
    /// Tables, logs and other lists: words, never meaning.
    Other,
    /// Source code (D-68): words, those a name is made of too, and never
    /// meaning.
    Code,
}

const PROSE: [(Kind, &[&str]); 5] = [
    (
        Kind::Markdown,
        &["md", "markdown", "mdown", "mkd", "mdx", "qmd"],
    ),
    (Kind::Org, &["org"]),
    (Kind::Rst, &["rst"]),
    (Kind::Html, &["html", "htm", "xhtml"]),
    (Kind::Plain, &["txt", "text"]),
];

const OTHER: &[&str] = &[
    "csv", "tsv", "jsonl", "ndjson", "env", "log", "ics", "vcf", "srt", "vtt", "bib", "tex",
    "adoc", "diff", "patch",
];

/// The files that are source code, by their extensions: programs, and the
/// settings that stand beside them. An `.env` is not: it holds passwords, and
/// what is source code is fetched.
#[rustfmt::skip]
const SOURCE: &[&str] = &[
    // What projects are set up with.
    "json", "json5", "jsonc", "toml", "yaml", "yml", "ini", "cfg", "conf", "properties", "xml",
    "csproj", "gradle", "podspec", "gemspec", "cabal", "cmake", "mk", "bazel", "bzl", "dockerfile",
    // Programs.
    "asm", "astro", "awk", "bash", "bat", "c", "cc", "cjs", "clj", "cljs", "cmd", "comp", "cpp",
    "cs", "css", "cts", "cue", "cxx", "cypher", "dart", "ejs", "el", "elm", "erb", "erl", "ex",
    "exs", "fish", "frag", "fs", "fsx", "glsl", "go", "gql", "graphql", "groovy", "h", "haml",
    "hbs", "hcl", "heex", "hh", "hlsl", "hpp", "hrl", "hs", "hxx", "ipynb", "j2", "java", "jinja",
    "jl", "js", "jsonnet", "jsx", "kdl", "kt", "kts", "less", "liquid", "lisp", "lua", "m",
    "metal", "mjs", "ml", "mli", "mm", "mts", "nim", "nix", "nu", "php", "pl", "pm", "prisma",
    "proto", "ps1", "psm1", "pug", "py", "pyi", "qml", "r", "rake", "rb", "rego", "ron", "rs",
    "s", "sass", "scala", "scm", "scss", "sh", "sol", "sql", "styl", "sv", "svelte", "swift",
    "tcl", "tf", "thrift", "tmpl", "ts", "tsx", "v", "vb", "vert", "vhd", "vim", "vue", "wgsl",
    "zig", "zsh",
];

/// Source files known by their whole name, or by it before a dot, as
/// `Dockerfile.dev`.
#[rustfmt::skip]
const NAMED: &[&str] = &[
    "brewfile", "cmakelists.txt", "containerfile", "dockerfile", "gemfile", "go.mod",
    "jenkinsfile", "justfile", "makefile", "podfile", "procfile", "rakefile", "vagrantfile",
];

/// What tools write of the versions they chose, beside every `*.lock`. Nobody
/// looks for a word of it, and each names thousands of packages.
#[rustfmt::skip]
const LOCKS: &[&str] = &[
    ".terraform.lock.hcl", "bun.lockb", "cartfile.resolved", "go.sum", "go.work.sum",
    "gradle.lockfile", "npm-shrinkwrap.json", "package-lock.json", "package.resolved",
    "packages.lock.json", "pnpm-lock.yaml",
];

/// What is made small by tools, by its extension.
const MINIFIED: &[&str] = &["js", "mjs", "cjs", "css"];

/// The bytes of an average line from which on such a file was made small, or
/// put together, by a tool. People's lines have some thirty.
const LONG_LINES: usize = 250;

/// `name`, in lower case, before its extension and the extension: `.profile` is
/// a name, not an extension.
fn parts(name: &str) -> (&str, &str) {
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, extension),
        _ => (name, ""),
    }
}

/// A file's extension, in lower case.
pub fn extension(name: &str) -> String {
    parts(&name.to_lowercase()).1.to_owned()
}

/// Whether a tool wrote the file so named, in lower case, and nobody reads it.
fn made(name: &str) -> bool {
    let (stem, extension) = parts(name);
    extension == "lock"
        || LOCKS.contains(&name)
        || MINIFIED.contains(&extension) && (stem.ends_with(".min") || stem.ends_with("-min"))
}

/// Whether the source file `name` was made small by a tool, as its `text` says
/// where its name does not. A few long lines alone say nothing.
pub fn minified(name: &str, text: &str) -> bool {
    let lines = text.lines().count().max(8);
    MINIFIED.contains(&extension(name).as_str()) && text.len() > lines * LONG_LINES
}

impl Kind {
    /// How the text of a file so named, of `size` bytes, is read; `None`
    /// when it does not belong in the index.
    pub fn of(name: &str, media_type: Option<&str>, size: u64) -> Option<Self> {
        let name = name.to_lowercase();
        if size > MOST_BYTES || made(&name) {
            return None;
        }
        let code = (size <= MOST_CODE).then_some(Self::Code);
        let (_, extension) = parts(&name);
        if NAMED.contains(&name.as_str()) || SOURCE.contains(&extension) {
            return code;
        }
        if let Some((kind, _)) = PROSE.iter().find(|(_, known)| known.contains(&extension)) {
            return Some(*kind);
        }
        if OTHER.contains(&extension) {
            return Some(Self::Other);
        }
        if name
            .split_once('.')
            .is_some_and(|(name, _)| NAMED.contains(&name))
        {
            return code;
        }
        let media_type = media_type.unwrap_or_default();
        let media_type = media_type.split(';').next().unwrap_or_default().trim();
        match media_type {
            "text/markdown" => Some(Self::Markdown),
            "text/html" => Some(Self::Html),
            // `README` and `LICENSE` are prose; `notes.v2` may be anything.
            "text/plain" if extension.is_empty() => Some(Self::Plain),
            _ if media_type.starts_with("text/") => Some(Self::Other),
            "application/json" | "application/toml" | "application/yaml" | "application/xml" => {
                Some(Self::Other)
            }
            _ => None,
        }
    }

    /// Whether a person wrote it to be read.
    pub fn is_note(self) -> bool {
        match self {
            Self::Markdown | Self::Org | Self::Rst | Self::Plain => true,
            Self::Html | Self::Other | Self::Code => false,
        }
    }

    /// Whether its passages are embedded.
    pub fn prose(self) -> bool {
        !matches!(self, Self::Other | Self::Code)
    }
}

/// Whether nothing under a folder so named is indexed, names included:
/// what tools fetch and build, never what a person wrote.
pub fn junk(folder: &str) -> bool {
    matches!(
        folder,
        "node_modules" | ".git" | ".svn" | "target" | "__pycache__"
    )
}

/// Whether the source files under a folder so named are somebody else's, copied
/// into a project: they are found by their names alone. A person may call a
/// folder of notes so too, and those are read as any other.
pub fn vendored(folder: &str) -> bool {
    folder == "vendor"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(name: &str, media: Option<&str>) -> Option<Kind> {
        Kind::of(name, media, 10)
    }

    #[test]
    fn a_name_says_how_a_file_is_read_and_its_type_where_the_name_does_not() {
        assert_eq!(of("Umowa.MD", None), Some(Kind::Markdown));
        assert_eq!(of("list.csv", Some("text/plain")), Some(Kind::Other));
        assert_eq!(
            of("README", Some("text/plain; charset=utf-8")),
            Some(Kind::Plain)
        );
        assert_eq!(of("notes.v2", Some("text/plain")), Some(Kind::Other));
        assert_eq!(of("photo.jpg", Some("image/jpeg")), None);
        assert_eq!(of("scan.pdf", Some("application/pdf")), None);
        assert_eq!(of(".env", None), None);
        assert_eq!(of("prod.env", None), Some(Kind::Other));
        assert_eq!(Kind::of("big.md", None, MOST_BYTES), Some(Kind::Markdown));
        assert_eq!(Kind::of("big.md", None, MOST_BYTES + 1), None);
        assert!(Kind::Html.prose() && !Kind::Other.prose() && !Kind::Code.prose());
        assert!(!Kind::Html.is_note() && !Kind::Other.is_note() && !Kind::Code.is_note());
    }

    #[test]
    fn one_table_says_what_source_code_is() {
        for name in [
            "main.rs",
            "query.sql",
            "Dockerfile",
            "Dockerfile.dev",
            "Makefile",
            "CMakeLists.txt",
            "go.mod",
            "Cargo.toml",
            "package.json",
            "App.TSX",
        ] {
            assert_eq!(of(name, Some("text/plain")), Some(Kind::Code), "{name}");
        }
        assert_eq!(of("makefile.md", None), Some(Kind::Markdown));
        assert_eq!(Kind::of("main.rs", None, MOST_CODE), Some(Kind::Code));
        assert_eq!(Kind::of("main.rs", None, MOST_CODE + 1), None);
    }

    /// Whatever type the drive gives them.
    #[test]
    fn what_tools_write_is_no_source_code() {
        for name in [
            "Cargo.lock",
            "package-lock.json",
            "pnpm-lock.yaml",
            "yarn.lock",
            "go.sum",
            "app.min.js",
            "Site-MIN.css",
        ] {
            assert_eq!(of(name, Some("text/plain")), None, "{name}");
        }
        assert_eq!(of("lock.rs", None), Some(Kind::Code));
        assert_eq!(of("min.js", None), Some(Kind::Code));

        let line = "export const a = require('b');";
        assert!(minified("app.js", &line.repeat(200)));
        assert!(minified(
            "App.CSS",
            &format!("/* */\n{}", "a{b:c}".repeat(900))
        ));
        assert!(!minified("app.js", &format!("{line}\n").repeat(200)));
        assert!(!minified("app.js", &line.repeat(20)), "one long line");
        assert!(!minified("app.rs", &line.repeat(200)));
    }
}
