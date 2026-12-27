//! Strict first-line `About "<title>" (<keeper://d/<domain>/node/<id>>):`
//! subject parsing and canonical URI validation (Story 3.4).
//!
//! Uses [`keeper_ports::companion::parse_about_subject_line`] for the byte-0
//! lexical grammar and validates the URI with [`keeper_link_api::parse`],
//! exact [`keeper_link_api::node_link`] canonical re-encoding, operand bounds,
//! forbidden percent escapes, dot-segment rejection, and optional redaction.

use keeper_link_api::{Link, Resource};
use keeper_ports::companion::{
    about_subject_is_unredacted, is_forbidden_subject_escape, is_valid_subject_node_id,
    parse_about_subject_line, AboutSubjectLink, Redactor, ABOUT_SUBJECT_MAX_BYTES,
};

use crate::limits;

/// Parse an explicit canonical graph-node subject from byte 0 of `text`.
///
/// Accepts ONLY a single-line quoted `About "<title>" (<uri>):` prefix at byte
/// 0 (non-empty, non-whitespace-only title of 1..=120 Unicode scalars and
/// <= 480 UTF-8 bytes) followed ONLY by exact `\n\n`, exact `\r\n\r\n`, or
/// immediate EOF after `:`, where `<uri>` parses as [`Resource::Node`],
/// matches exact [`keeper_link_api::node_link`] re-encoding, fits within 1,024
/// UTF-8 bytes, and carries no forbidden percent escapes, dot segments, path
/// separators, replacement chars, or control/invisible characters.
#[must_use]
pub fn parse_about_subject(text: &str) -> Option<AboutSubjectLink> {
    let parsed = parse_about_subject_line(text)?;
    let raw_uri = parsed.raw_uri;
    let max_bytes = limits::NEIGHBOUR_VALUE_BYTES.min(ABOUT_SUBJECT_MAX_BYTES);
    if raw_uri.len() > max_bytes || is_forbidden_subject_escape(raw_uri) {
        return None;
    }
    let Link::Resource(Resource::Node { domain, node }) = keeper_link_api::parse(raw_uri).ok()?
    else {
        return None;
    };
    if !is_valid_subject_node_id(&node) {
        return None;
    }
    let canonical = keeper_link_api::node_link(&domain, &node);
    if canonical != raw_uri || canonical.len() > max_bytes {
        return None;
    }
    Some(AboutSubjectLink {
        domain,
        node_id: node,
        uri: canonical,
    })
}

/// [`parse_about_subject`], additionally requiring that the raw URI, domain,
/// and decoded node id all pass `redactor` unchanged with zero redactions.
#[must_use]
pub fn parse_about_subject_redacted(
    text: &str,
    redactor: &dyn Redactor,
) -> Option<AboutSubjectLink> {
    parse_about_subject(text).filter(|subject| about_subject_is_unredacted(subject, redactor))
}
