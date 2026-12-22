//! Which files have a text that belongs in the index (JS/AD-2).

/// The largest file whose text is read.
pub const MOST_BYTES: u64 = 2 * 1024 * 1024;

/// How a file's text is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Markdown,
    Org,
    Rst,
    Html,
    Plain,
    /// Tables, settings, logs and source code: words, never meaning.
    Other,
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
    // Tables, settings and logs.
    "csv",
    "tsv",
    "json",
    "jsonl",
    "ndjson",
    "json5",
    "jsonc",
    "toml",
    "yaml",
    "yml",
    "ini",
    "cfg",
    "conf",
    "properties",
    "env",
    "xml",
    "log",
    "ics",
    "vcf",
    "srt",
    "vtt",
    "bib",
    "tex",
    "adoc",
    "diff",
    "patch",
    // Source code.
    "rs",
    "py",
    "ipynb",
    "js",
    "mjs",
    "cjs",
    "jsx",
    "ts",
    "mts",
    "cts",
    "tsx",
    "vue",
    "svelte",
    "css",
    "scss",
    "sass",
    "less",
    "c",
    "h",
    "cc",
    "cpp",
    "cxx",
    "hpp",
    "hh",
    "m",
    "mm",
    "swift",
    "java",
    "kt",
    "kts",
    "scala",
    "groovy",
    "gradle",
    "go",
    "rb",
    "php",
    "pl",
    "pm",
    "lua",
    "r",
    "jl",
    "hs",
    "ml",
    "mli",
    "ex",
    "exs",
    "erl",
    "clj",
    "cs",
    "fs",
    "vb",
    "dart",
    "zig",
    "nim",
    "sh",
    "bash",
    "zsh",
    "fish",
    "ps1",
    "bat",
    "cmd",
    "sql",
    "graphql",
    "gql",
    "proto",
    "nix",
    "tf",
    "hcl",
    "cmake",
    "mk",
    "qml",
    "glsl",
    "wgsl",
    "el",
    "lisp",
    "scm",
    "vim",
    "cypher",
];

/// Files known by their whole name.
const NAMED: &[&str] = &["makefile", "dockerfile", "justfile", "gemfile", "rakefile"];

impl Kind {
    /// How the text of a file so named, of `size` bytes, is read; `None`
    /// when it does not belong in the index.
    pub fn of(name: &str, media_type: Option<&str>, size: u64) -> Option<Self> {
        if size > MOST_BYTES {
            return None;
        }
        let name = name.to_lowercase();
        if NAMED.contains(&name.as_str()) {
            return Some(Self::Other);
        }
        // `.profile` is a name, not an extension.
        let extension = match name.rsplit_once('.') {
            Some((stem, extension)) if !stem.is_empty() => extension,
            _ => "",
        };
        if let Some((kind, _)) = PROSE.iter().find(|(_, known)| known.contains(&extension)) {
            return Some(*kind);
        }
        if OTHER.contains(&extension) {
            return Some(Self::Other);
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
            Self::Html | Self::Other => false,
        }
    }

    /// Whether its passages are embedded.
    pub fn prose(self) -> bool {
        self != Self::Other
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_says_how_a_file_is_read_and_its_type_where_the_name_does_not() {
        let of = |name, media| Kind::of(name, media, 10);
        assert_eq!(of("Umowa.MD", None), Some(Kind::Markdown));
        assert_eq!(of("list.csv", Some("text/plain")), Some(Kind::Other));
        assert_eq!(
            of("README", Some("text/plain; charset=utf-8")),
            Some(Kind::Plain)
        );
        assert_eq!(of("notes.v2", Some("text/plain")), Some(Kind::Other));
        assert_eq!(of("Makefile", None), Some(Kind::Other));
        assert_eq!(of("photo.jpg", Some("image/jpeg")), None);
        assert_eq!(of("scan.pdf", Some("application/pdf")), None);
        assert_eq!(of(".env", None), None);
        assert_eq!(Kind::of("big.md", None, MOST_BYTES + 1), None);
        assert!(Kind::Html.prose() && !Kind::Other.prose());
        assert!(!Kind::Html.is_note() && !Kind::Other.is_note());
    }
}
