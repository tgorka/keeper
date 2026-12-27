//! `keeper://` as keeper's addressing namespace (KD/AD-8): one grammar, pure
//! and without I/O, and the `link` module's contract, `link.resolve`.
//!
//! # The grammar
//!
//! A link is read byte by byte; its scheme, `keeper:` or `dev.tgorka.keeper:`,
//! is matched ASCII-case-insensitively.
//!
//! - `dev.tgorka.keeper:` anything is an app link (a Matrix sign-in's
//!   redirect).
//! - `keeper://` then the first segment (up to `/`, `?`, `#` or the end),
//!   matched whole and ASCII-case-insensitively, as a URL's host is:
//!   - `voice`, `setup`, `oauth`, `notes`, `menu`, `transcript`, `recording`,
//!     `sessions`: an app link; so is `agents` followed by the segment `pair`.
//!     Each keeps its meaning and its own parser (voice in `keeper-core`,
//!     pairing, setup and OAuth in the shell): this grammar only names them.
//!   - `d`: `/<domain>/node/<node id>` (exactly one id segment) or
//!     `/<domain>/path/<segment>(/<segment>)*`, a drive path.
//!   - `view`: `/<view id>`, with an optional query of exactly one
//!     `focus=<keeper link>`.
//!   - anything else (an event name such as `keeper://voice-wake` included)
//!     is not a link: [`LinkError`].
//! - A new form (`d/`, `view/`) carries no `#` and no query but the view's
//!   `focus`. Each segment is percent-decoded (`%XX`, either hex case); a bad
//!   escape, a decoded value that is not UTF-8, or a raw byte outside RFC
//!   3986's `pchar` is refused, and so is an empty segment.
//! - A path's decoded segments, joined with `/`, must pass
//!   [`keeper_paths::plain_segments`] unchanged — the same number of
//!   segments, so a decoded `/`, a `.` or a `..` never passes (AD-65: no new
//!   path arithmetic here).
//! - No decoded segment carries a control character (U+0000–U+001F, U+007F)
//!   or U+FEFF (a byte-order mark one decoder strips and another keeps).
//! - A domain is a domain name in keeper's one grammar (`^[a-z][a-z0-9]{2,55}$`,
//!   [`keeper_files_api::agent_write::is_domain_name`]); a node id and a view
//!   id are names: any other non-empty UTF-8 value, a decoded `/` included
//!   ([`node_link`] encodes every byte but RFC 3986's unreserved ones, so a
//!   node id round-trips).
//! - `focus` is percent-decoded once and must be a `d/` form, read by the
//!   `d/` reader alone (never the whole grammar again, so a focus cannot nest
//!   another view); a raw or decoded `?` in it is refused.
//! - A link is at most [`MAX_LINK_BYTES`] bytes.
//!
//! The shared vectors are `syncular/link.vectors.json`: this crate's tests and
//! the webview's twin (`src/lib/links/keeper-link.ts`) pass every one.

use keeper_runtime_api::{CliHint, Effect, Kind, OperationSpec, Private, ProposalForm, Scope};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The module's id.
pub const MODULE: &str = "link";

/// The one operation: a link to the target it addresses.
pub const RESOLVE: &str = "link.resolve";

/// The reason of every refused link (`INVALID_ARGUMENT`).
pub const INVALID_LINK: &str = "invalid_link";

/// The most bytes a link may have; a longer string is not a link.
pub const MAX_LINK_BYTES: usize = 8192;

/// The first segments of the app links keeper already routes (KD/AD-8).
pub const APP_FIRST_SEGMENTS: [&str; 8] = [
    "voice",
    "setup",
    "oauth",
    "notes",
    "menu",
    "transcript",
    "recording",
    "sessions",
];

/// A resource of a domain: a graph node or a drive path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resource {
    /// `keeper://d/<domain>/node/<id>`.
    Node { domain: String, node: String },
    /// `keeper://d/<domain>/path/<segment>/…`: `path` is the decoded
    /// segments joined with `/`.
    Path { domain: String, path: String },
}

impl Resource {
    /// The domain it names.
    #[must_use]
    pub fn domain(&self) -> &str {
        match self {
            Self::Node { domain, .. } | Self::Path { domain, .. } => domain,
        }
    }
}

/// A link, as the grammar reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// A `d/` form.
    Resource(Resource),
    /// `keeper://view/<id>[?focus=<d/ link>]`.
    View {
        view: String,
        focus: Option<Resource>,
    },
    /// A link keeper already routes by its own parser.
    AppLink,
}

/// Why a string is not a link this build reads. Every one answers
/// `INVALID_ARGUMENT` [`INVALID_LINK`]; the kind is for tests and a debug
/// line, never the link itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("a scheme the grammar does not read")]
    Scheme,
    #[error("no form keeper reads")]
    Form,
    #[error("a fragment on a new form")]
    Fragment,
    #[error("a query a new form does not take")]
    Query,
    #[error("an empty segment")]
    Empty,
    #[error("a byte a segment may not carry raw")]
    Byte,
    #[error("a malformed percent escape")]
    Escape,
    #[error("a segment that is not UTF-8")]
    Utf8,
    #[error("a path that is not plain")]
    Path,
    #[error("a focus that is not a d/ link")]
    Focus,
    #[error("a control character or a byte-order mark in a segment")]
    Control,
    #[error("a domain that is not a domain name")]
    Domain,
    #[error("longer than a link may be")]
    TooLong,
}

/// Parse `link` (the whole string, nothing trimmed).
pub fn parse(link: &str) -> Result<Link, LinkError> {
    if link.len() > MAX_LINK_BYTES {
        return Err(LinkError::TooLong);
    }
    let (scheme, rest) = link.split_once(':').ok_or(LinkError::Scheme)?;
    if scheme.eq_ignore_ascii_case("dev.tgorka.keeper") {
        return Ok(Link::AppLink);
    }
    if !scheme.eq_ignore_ascii_case("keeper") {
        return Err(LinkError::Scheme);
    }
    let rest = rest.strip_prefix("//").ok_or(LinkError::Form)?;
    let (first, after) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    if APP_FIRST_SEGMENTS
        .iter()
        .any(|segment| first.eq_ignore_ascii_case(segment))
    {
        return Ok(Link::AppLink);
    }
    if first.eq_ignore_ascii_case("agents") {
        let pair = after.strip_prefix("/pair").ok_or(LinkError::Form)?;
        return match pair.bytes().next() {
            None | Some(b'/' | b'?' | b'#') => Ok(Link::AppLink),
            Some(_) => Err(LinkError::Form),
        };
    }
    if first.eq_ignore_ascii_case("d") {
        return resource(after).map(Link::Resource);
    }
    if first.eq_ignore_ascii_case("view") {
        return view(after);
    }
    Err(LinkError::Form)
}

/// Whether `link` names a new form (`keeper://d/…` or `keeper://view/…`),
/// whether or not it then parses: where the shell's deep-link handler sends
/// it to `link.resolve` rather than to an app link's own parser.
#[must_use]
pub fn is_new_form(link: &str) -> bool {
    let Some((scheme, rest)) = link.split_once(':') else {
        return false;
    };
    let Some(rest) = rest.strip_prefix("//") else {
        return false;
    };
    let first = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    scheme.eq_ignore_ascii_case("keeper")
        && (first.eq_ignore_ascii_case("d") || first.eq_ignore_ascii_case("view"))
}

/// `/<domain>/node/<id>` or `/<domain>/path/<segment>/…`.
fn resource(after: &str) -> Result<Resource, LinkError> {
    new_form_tail(after)?;
    if after.contains('?') {
        return Err(LinkError::Query);
    }
    let rest = after.strip_prefix('/').ok_or(LinkError::Form)?;
    let mut segments = rest.split('/');
    let domain = decode(segments.next().ok_or(LinkError::Form)?)?;
    if !keeper_files_api::agent_write::is_domain_name(&domain) {
        return Err(LinkError::Domain);
    }
    match segments.next() {
        Some("node") => {
            let node = decode(segments.next().ok_or(LinkError::Form)?)?;
            if segments.next().is_some() {
                return Err(LinkError::Form);
            }
            Ok(Resource::Node { domain, node })
        }
        Some("path") => {
            let decoded = segments.map(decode).collect::<Result<Vec<_>, _>>()?;
            if decoded.is_empty() {
                return Err(LinkError::Form);
            }
            let path = decoded.join("/");
            match keeper_paths::plain_segments(&path) {
                Ok(plain) if plain.len() == decoded.len() => Ok(Resource::Path { domain, path }),
                _ => Err(LinkError::Path),
            }
        }
        _ => Err(LinkError::Form),
    }
}

/// `/<view id>[?focus=<d/ link>]`.
fn view(after: &str) -> Result<Link, LinkError> {
    new_form_tail(after)?;
    let (path, query) = match after.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (after, None),
    };
    let id = path.strip_prefix('/').ok_or(LinkError::Form)?;
    if id.contains('/') {
        return Err(LinkError::Form);
    }
    let view = decode(id)?;
    let focus = match query {
        None => None,
        Some(query) => {
            if query.contains('&') {
                return Err(LinkError::Query);
            }
            let value = query.strip_prefix("focus=").ok_or(LinkError::Query)?;
            if !value
                .bytes()
                .all(|b| is_pchar(b) || matches!(b, b'%' | b'/'))
            {
                return Err(LinkError::Byte);
            }
            let focus = percent_decode(value)?;
            if has_refused_char(&focus) {
                return Err(LinkError::Control);
            }
            Some(parse_resource(&focus).map_err(|_| LinkError::Focus)?)
        }
    };
    Ok(Link::View { view, focus })
}

/// A `keeper://d/…` link alone, by the `d/` reader: a view's focus. It never
/// enters [`parse`], so nothing nests.
fn parse_resource(link: &str) -> Result<Resource, LinkError> {
    let (scheme, rest) = link.split_once(':').ok_or(LinkError::Scheme)?;
    if !scheme.eq_ignore_ascii_case("keeper") {
        return Err(LinkError::Scheme);
    }
    let rest = rest.strip_prefix("//").ok_or(LinkError::Form)?;
    let (first, after) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    if !first.eq_ignore_ascii_case("d") {
        return Err(LinkError::Form);
    }
    resource(after)
}

/// A control character (U+0000–U+001F, U+007F) or a byte-order mark.
fn has_refused_char(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_ascii_control() || c == '\u{FEFF}')
}

/// A new form carries no fragment.
fn new_form_tail(after: &str) -> Result<(), LinkError> {
    if after.contains('#') {
        return Err(LinkError::Fragment);
    }
    Ok(())
}

/// RFC 3986 `pchar` but for `pct-encoded`: unreserved, sub-delims, `:`, `@`.
fn is_pchar(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.'
                | b'_'
                | b'~'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'@'
        )
}

/// One path segment: non-empty, raw bytes `pchar` or `%XX`, decoded UTF-8
/// with no control character and no byte-order mark.
fn decode(segment: &str) -> Result<String, LinkError> {
    if segment.is_empty() {
        return Err(LinkError::Empty);
    }
    if !segment.bytes().all(|b| is_pchar(b) || b == b'%') {
        return Err(LinkError::Byte);
    }
    let decoded = percent_decode(segment)?;
    if has_refused_char(&decoded) {
        return Err(LinkError::Control);
    }
    Ok(decoded)
}

/// Decode every `%XX` of `text` once; the result must be UTF-8.
fn percent_decode(text: &str) -> Result<String, LinkError> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let high = bytes.get(at + 1).copied().and_then(hex);
            let low = bytes.get(at + 2).copied().and_then(hex);
            match (high, low) {
                (Some(high), Some(low)) => out.push(high << 4 | low),
                _ => return Err(LinkError::Escape),
            }
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).map_err(|_| LinkError::Utf8)
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// `text` with every byte but RFC 3986's unreserved ones as `%XX`
/// (uppercase): a segment that never carries a `/`, `?` or `#`.
#[must_use]
pub fn encode(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// A graph node's link: `keeper://d/<domain>/node/<id>`, each segment
/// [`encode`]d, so a domain name and a ULID pass unchanged.
#[must_use]
pub fn node_link(domain: &str, id: &str) -> String {
    format!("keeper://d/{}/node/{}", encode(domain), encode(id))
}

/// A drive path's link: `keeper://d/<domain>/path/<segment>/…`, each of
/// `path`'s `/`-separated segments [`encode`]d. It parses only when `path`
/// is a plain relative path (`keeper_paths::plain_segments`).
#[must_use]
pub fn path_link(domain: &str, path: &str) -> String {
    let segments: Vec<String> = path.split('/').map(encode).collect();
    format!("keeper://d/{}/path/{}", encode(domain), segments.join("/"))
}

/// A view's link: `keeper://view/<id>`, with `?focus=` and `focus` (a `d/`
/// link) [`encode`]d whole when there is one.
#[must_use]
pub fn view_link(view: &str, focus: Option<&str>) -> String {
    match focus {
        Some(focus) => format!("keeper://view/{}?focus={}", encode(view), encode(focus)),
        None => format!("keeper://view/{}", encode(view)),
    }
}

/// What a target is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum LinkKind {
    Path,
    Node,
    View,
    AppLink,
}

/// `link.resolve`'s input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct LinkResolveInput {
    /// A `keeper://` or `dev.tgorka.keeper:` link.
    pub link: String,
}

/// What a link addresses, under the caller's reach: a resource of a domain
/// with the `server` of the bound pair (so it feeds a `{server, domain}`
/// operation input as it is), a view with its optional focus, or an app link
/// keeper routes by its own parser. Absent fields are left out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct LinkTargetVm {
    pub kind: LinkKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub server: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub node: Option<String>,
    /// A drive path, its segments joined with `/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub view: Option<String>,
    /// A view's focus: a `node` or `path` target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub focus: Option<Box<LinkTargetVm>>,
}

impl LinkTargetVm {
    fn empty(kind: LinkKind) -> Self {
        Self {
            kind,
            server: None,
            domain: None,
            node: None,
            path: None,
            view: None,
            focus: None,
        }
    }

    /// A resource's target, with no server yet.
    #[must_use]
    pub fn resource(resource: &Resource) -> Self {
        match resource {
            Resource::Node { domain, node } => Self {
                domain: Some(domain.clone()),
                node: Some(node.clone()),
                ..Self::empty(LinkKind::Node)
            },
            Resource::Path { domain, path } => Self {
                domain: Some(domain.clone()),
                path: Some(path.clone()),
                ..Self::empty(LinkKind::Path)
            },
        }
    }

    /// `link`'s target, with no server yet.
    #[must_use]
    pub fn of(link: &Link) -> Self {
        match link {
            Link::Resource(resource) => Self::resource(resource),
            Link::View { view, focus } => Self {
                view: Some(view.clone()),
                focus: focus.as_ref().map(|r| Box::new(Self::resource(r))),
                ..Self::empty(LinkKind::View)
            },
            Link::AppLink => Self::empty(LinkKind::AppLink),
        }
    }
}

fn schema<T: JsonSchema>() -> schemars::Schema {
    schemars::schema_for!(T)
}

/// The `link` module's catalogue: one read, answered by `keeper-runtime`
/// beside `app` from the runtime's own bound domains.
pub static OPERATIONS: &[OperationSpec] = &[OperationSpec {
    id: RESOLVE,
    kind: Kind::Query,
    effect: Effect::Read,
    summary: "the target a keeper:// link addresses, under the caller's reach",
    // No `{server, domain}` in the input: the wire's reach is applied to the
    // answer (`keeper-runtime`'s dispatcher), as for `app.domains`.
    scope: Scope::App,
    private: Private::CarriesNone,
    proposal: ProposalForm::None,
    input: schema::<LinkResolveInput>,
    output: schema::<LinkTargetVm>,
    concise: &[],
    page: None,
    cli: CliHint {
        words: &["link", "resolve"],
        positional: &["/link"],
    },
    wire_forbid: &[],
    wire_fix: &[],
    to_proposal: None,
    wire_refuse: None,
    wire_gate: None,
    vectors: &[],
}];

#[cfg(test)]
mod tests;
