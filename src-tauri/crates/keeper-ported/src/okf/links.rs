//! Where a Markdown link in a drive points, as the drive's tools resolve it
//! (the OKF digest: bundle-relative `/x.md` recommended, relative paths
//! allowed, a URL is a URL, a broken link is no error). The rule for each
//! shape is the drive's answer over `tests/fixtures/okf/links.jsonl`.
//!
//! [`lead`] reads the same value by the version its drive declares: OKF 0.3
//! (section 6) has one rule for links and for the path fields of the
//! frontmatter, and a value is a URI reference, percent-encoded.

/// What a link names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// Only a fragment of the document it is in.
    Fragment,
    /// A URL, or anything else with a scheme.
    External(String),
    /// A drive-relative path, normalised; it may climb out with `..`, which
    /// the caller refuses.
    Path(String),
}

/// Whether `target` starts with a URI scheme: a letter, then letters,
/// digits, `+`, `.` or `-`, then `:`.
fn has_scheme(target: &str) -> bool {
    let Some((scheme, _)) = target.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

/// Resolve `target`, written in the folder `base` (drive-relative).
pub fn resolve(base: &str, target: &str) -> Link {
    if target.starts_with('#') {
        return Link::Fragment;
    }
    if has_scheme(target) {
        return Link::External(target.to_owned());
    }
    let target = target.split('#').next().unwrap_or("");
    let target = target.split('?').next().unwrap_or("");
    if target.is_empty() {
        return Link::Path(String::new());
    }
    let target = target.replace("%20", " ");
    let joined = if target.starts_with('/') || base.is_empty() {
        target
    } else {
        format!("{base}/{target}")
    };
    Link::Path(normpath(&joined).trim_start_matches('/').to_owned())
}

/// Where a path in a page leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lead {
    /// The drive's file; whatever lies outside the drive is
    /// [`Link::External`], as written, and is never read from a disk.
    pub link: Link,
    /// In a drive before 0.3, the file the same value names from the drive's
    /// root: a path field that names none beside its own file is tried there
    /// (section 12.1). A link in a page's body never was.
    pub from_root: Option<String>,
}

impl Lead {
    /// The file it leads to among those that `exist`.
    pub fn file(&self, exist: impl Fn(&str) -> bool) -> Option<&str> {
        let own = match &self.link {
            Link::Path(path) => Some(path.as_str()),
            _ => None,
        };
        [own, self.from_root.as_deref()]
            .into_iter()
            .flatten()
            .find(|path| exist(path))
    }
}

/// Where `value`, written in the file at drive-relative `file`, leads; with
/// `older` by the rules before 0.3, which are [`resolve`]'s.
#[must_use]
pub fn lead(file: &str, value: &str, older: bool) -> Lead {
    let value = value.trim();
    let base = file.rsplit_once('/').map_or("", |(folder, _)| folder);
    let outside = |path: &str| path == ".." || path.starts_with("../");
    if !older {
        return Lead {
            link: reference(base, value),
            from_root: None,
        };
    }
    let link = match resolve(base, value) {
        Link::Path(path) if outside(&path) => Link::External(value.to_owned()),
        link => link,
    };
    let from_root = match (&link, resolve("", value)) {
        (Link::Path(own), Link::Path(path))
            if !value.starts_with('/') && !outside(&path) && path != *own =>
        {
            Some(path)
        }
        _ => None,
    };
    Lead { link, from_root }
}

/// `value` as OKF 0.3 resolves it from the folder `base`.
fn reference(base: &str, value: &str) -> Link {
    if has_scheme(value) {
        return Link::External(value.to_owned());
    }
    let path = value.split(['#', '?']).next().unwrap_or("");
    if path.is_empty() {
        return Link::Fragment;
    }
    // No file's name holds a slash or a null, so an encoded one leads nowhere
    // in the drive.
    let parts: Option<Vec<String>> = path
        .split('/')
        .map(|part| decoded(part).filter(|part| !part.contains(['/', '\0'])))
        .collect();
    parts
        .and_then(|parts| walked(base, parts.iter().map(String::as_str)))
        .map_or_else(|| Link::External(value.to_owned()), Link::Path)
}

/// Where the plain `path`, decoded and without its anchor, leads from the file
/// at drive-relative `file` by OKF 0.3: what [`lead`] is for a link whose
/// target a parser has taken apart already.
#[must_use]
pub fn place(file: &str, path: &str) -> Link {
    let base = file.rsplit_once('/').map_or("", |(folder, _)| folder);
    walked(base, path.split('/')).map_or_else(|| Link::External(path.to_owned()), Link::Path)
}

/// The drive's path that `parts` walk to from the folder `base`, or from the
/// root when the first of them is empty; `None` when they climb out.
fn walked<'p>(base: &'p str, parts: impl Iterator<Item = &'p str>) -> Option<String> {
    let mut parts = parts.peekable();
    let mut at: Vec<&str> = if parts.peek() == Some(&"") {
        Vec::new()
    } else {
        base.split('/').collect()
    };
    at.retain(|part| !matches!(*part, "" | "."));
    for part in parts {
        match part {
            "" | "." => {}
            ".." => {
                at.pop()?;
            }
            part => at.push(part),
        }
    }
    Some(at.join("/"))
}

/// `part` with its `%HH` decoded; a `%` that starts none stays. `None` when
/// the bytes are no UTF-8.
fn decoded(part: &str) -> Option<String> {
    let bytes = part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        let pair = bytes.get(at + 1..at + 3).filter(|_| byte == b'%');
        let code = pair
            .filter(|pair| pair.iter().all(u8::is_ascii_hexdigit))
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        out.push(code.unwrap_or(byte));
        at += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).ok()
}

/// POSIX `normpath`: `.` and empty segments dropped, `..` taking the one
/// before it, and the leading slashes kept as POSIX keeps them.
fn normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let leading = path.len() - path.trim_start_matches('/').len();
    let root = match leading {
        0 => "",
        2 => "//",
        _ => "/",
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if root.is_empty() {
                    parts.push("..");
                }
            }
            _ => parts.push(part),
        }
    }
    let joined = format!("{root}{}", parts.join("/"));
    if joined.is_empty() {
        ".".to_owned()
    } else {
        joined
    }
}
