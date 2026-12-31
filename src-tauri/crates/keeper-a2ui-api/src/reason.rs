//! The a2ui module's refusal reasons (`OpError::reason`), each `a2ui_`
//! prefixed, with the code it is refused with. `keeper-a2ui` refuses with
//! these, and `syncular/a2ui.vectors.json` and `a2ui-saved.vectors.json` name
//! only these.

/// `NOT_FOUND`: no such surface, or a caller that is not the person named
/// it with a missing or wrong owner token; the two answer the same bytes
/// (A2UI/AD-9).
pub const UNKNOWN_SURFACE: &str = "a2ui_unknown_surface";
/// `INVALID_ARGUMENT`: a surface id outside `^[a-z][a-z0-9_]{2,55}$`.
pub const SURFACE_ID: &str = "a2ui_surface_id";
/// `INVALID_ARGUMENT`: a component id that is no UAX #31 identifier.
pub const COMPONENT_ID: &str = "a2ui_component_id";
/// `INVALID_ARGUMENT`: a `__proto__`, `constructor` or `prototype` key or
/// path segment.
pub const FORBIDDEN_SEGMENT: &str = "a2ui_forbidden_segment";
/// `INVALID_ARGUMENT`: a data-model write or import outside `/state`.
pub const OUTSIDE_STATE: &str = "a2ui_outside_state";
/// `INVALID_ARGUMENT`: a component, a function or a catalog id outside
/// `keeper:a2ui/v1`, or a definition its closed schema refuses: a property
/// neither the component nor the envelope declares, a legacy bare
/// `accessibility`, `metadata`, `catalogId` or `checks` among them.
pub const NOT_IN_CATALOG: &str = "a2ui_not_in_catalog";
/// `INVALID_ARGUMENT`: an input component bound to a path under `/state`.
pub const INPUT_UNDER_STATE: &str = "a2ui_input_under_state";
/// `INVALID_ARGUMENT`: `send_data_model: true` (A2UI/AD-5, I4).
pub const SEND_DATA_MODEL: &str = "a2ui_send_data_model";
/// `INVALID_ARGUMENT`: an accessibility label override (C2): an
/// `@accessibility.label`, or a legacy bare `accessibility` carrying a
/// `label`, which `@a2ui/web_core` would promote to `@accessibility`. It is
/// checked before the schema, which refuses both too.
pub const ACCESSIBILITY_LABEL: &str = "a2ui_accessibility_label";
/// `RESOURCE_EXHAUSTED`: a batch over `a2uiBatchMaxBytes`.
pub const BATCH_BYTES: &str = "a2ui_batch_bytes";
/// `RESOURCE_EXHAUSTED`: a batch over `a2uiBatchMaxMessages`.
pub const BATCH_MESSAGES: &str = "a2ui_batch_messages";
/// `RESOURCE_EXHAUSTED`: a definition over `a2uiMaxComponents`.
pub const COMPONENTS: &str = "a2ui_components";
/// `RESOURCE_EXHAUSTED`: a string over `a2uiStringMaxBytes`.
pub const STRING_LENGTH: &str = "a2ui_string_length";
/// `RESOURCE_EXHAUSTED`: a template over `a2uiTemplateMaxItems`.
pub const TEMPLATE_ITEMS: &str = "a2ui_template_items";
/// `RESOURCE_EXHAUSTED`: a `/state` over `a2uiStateMaxBytes`.
pub const STATE_BYTES: &str = "a2ui_state_bytes";
/// `RESOURCE_EXHAUSTED`: a create past `a2uiMaxSurfaces` with no idle
/// surface to evict.
pub const SURFACE_LIMIT: &str = "a2ui_surface_limit";

/// `INVALID_ARGUMENT`: a pointer that is not RFC 6901, does not address a
/// settable place under `/state`, or a `/state` value that is not an object.
pub const PATH: &str = "a2ui_path";
/// `INVALID_ARGUMENT`: a definition with a duplicate component id or no
/// `root` component.
pub const DEFINITION: &str = "a2ui_definition";
/// `INVALID_ARGUMENT`: an action whose id is no ULID, whose source component
/// the live definition lacks, or whose event is empty.
pub const ACTION: &str = "a2ui_action";
/// `INVALID_ARGUMENT`: an `a2ui.action_poll` cursor that is no decimal
/// sequence number.
pub const CURSOR: &str = "a2ui_cursor";

/// `RESOURCE_EXHAUSTED`: a snapshot or delta blob over `a2uiBlobMaxBytes`,
/// refused before it is decoded.
pub const BLOB_BYTES: &str = "a2ui_blob_bytes";
/// `INVALID_ARGUMENT`: a snapshot or delta blob the codec cannot read (no
/// codec header, or bytes it cannot decode).
pub const CODEC: &str = "a2ui_codec";
/// `INVALID_ARGUMENT`: a `slot` no module of the composition declares, or
/// one outside the `<host module>/<place>/v<n>` grammar (RJ/AD-7).
pub const SLOT: &str = "a2ui_slot";

/// `RESOURCE_EXHAUSTED`: a definition (with its envelope) or an action's
/// context nested deeper than `a2uiJsonMaxDepth` containers, which no
/// replica could carry.
pub const JSON_DEPTH: &str = "a2ui_json_depth";

/// `RESOURCE_EXHAUSTED`: a saved state's file over `a2uiKeptFileMaxBytes`.
pub const SAVED_BYTES: &str = "a2ui_saved_bytes";
/// `INVALID_ARGUMENT`: a text that is no saved state: not JSON, or a member
/// that is missing or of another shape; or a kept state that could not be read
/// when it was kept and cannot be now.
pub const SAVED_DAMAGED: &str = "a2ui_saved_damaged";
/// `INVALID_ARGUMENT`: a saved state from a newer keeper: a higher format, a
/// member this one does not know, or a catalog later than this one's.
pub const SAVED_NEWER: &str = "a2ui_saved_newer";
/// `INVALID_ARGUMENT`: an action on a surface restored from a saved state,
/// which no agent listens to.
pub const RESTORED: &str = "a2ui_restored";
/// `INVALID_ARGUMENT`: an action on a surface that came from another device: no
/// agent here holds a token of it, and the one there never hears of a click made
/// here.
pub const UNHEARD: &str = "a2ui_unheard";

/// `INVALID_ARGUMENT`: a check, a restore or a removal that names nothing, or more
/// than one: a file's text or a kept state's id; or one of the three a removal
/// takes.
pub const SAVED_SOURCE: &str = "a2ui_saved_source";
/// `NOT_FOUND`: no kept state has this id, or it is kept no more; and no panel
/// that was left where it lies.
pub const UNKNOWN_KEPT: &str = "a2ui_unknown_kept";
/// `INVALID_ARGUMENT`: a saved state of one panel for the place of another.
pub const OTHER_PANEL: &str = "a2ui_other_panel";
/// `CONFLICT`: an agent changes a panel whose earlier state the person restored,
/// and has not read that yet: what it sends was thought for the other state.
pub const RESTORED_SINCE: &str = "a2ui_restored_since";

/// `INVALID_ARGUMENT`: a tag for a saved state's file that is none by the drives'
/// policy or has more levels than theirs, or more than `a2uiKeptFileMaxTags`.
pub const TAGS: &str = "a2ui_tags";
/// `RESOURCE_EXHAUSTED`: the present state is too large to be kept, so nothing
/// takes its place: there would be no undo.
pub const KEPT_BYTES: &str = "a2ui_kept_bytes";
/// `CONFLICT`: under this id lies a panel that could neither be read nor kept
/// elsewhere. It stays until it can be.
pub const RESERVED: &str = "a2ui_reserved";
/// `CONFLICT`: the signed-in account or panel document changed since the
/// panel's typed text was last read (or a kept state holds another account's
/// unsent typed text), so the write or removal is refused and nothing changes.
pub const TYPED_OWNER_CHANGED: &str = "a2ui_typed_owner_changed";
/// `UNAVAILABLE`: this device does not know yet who is signed in, or cannot read
/// it, so typed text is neither kept nor given out. It is asked for again once the
/// person is known.
pub const TYPED_OWNER_UNKNOWN: &str = "a2ui_typed_owner_unknown";
/// `RESOURCE_EXHAUSTED`: the unsent typed text on a panel is over
/// `a2uiTypedMaxBytes`.
pub const TYPED_BYTES: &str = "a2ui_typed_bytes";
/// `INVALID_ARGUMENT`: an unsent typed map has a key outside `/draft/`, a null
/// or non-lossless value, or an agent asked to include typed text in an export.
pub const TYPED: &str = "a2ui_typed";

/// `INVALID_ARGUMENT`: an `origin` whose name is over `a2uiOriginNameMaxBytes`,
/// whose conversation or environment is no id of T3's, that names an environment
/// and no conversation, or whose name holds the conversation's id (A2UI/AD-19); or an
/// agent that chose whether a saved state's text names its conversation.
pub const ORIGIN: &str = "a2ui_origin";

/// `INVALID_ARGUMENT`: a proposed saved-state name in `a2ui.save_ask` that is
/// past the saved-state name bounds (60 characters / 224 UTF-8 bytes) or holds
/// no usable name characters after cleaning (Story 3.1).
pub const SAVE_ASK_NAME: &str = "a2ui_save_ask_name";

/// `NOT_FOUND`, as `keeper_runtime_api::ErrorCode::as_str` spells it.
pub const NOT_FOUND: &str = "NOT_FOUND";
/// `INVALID_ARGUMENT`.
pub const INVALID_ARGUMENT: &str = "INVALID_ARGUMENT";
/// `RESOURCE_EXHAUSTED`.
pub const RESOURCE_EXHAUSTED: &str = "RESOURCE_EXHAUSTED";
/// `CONFLICT`.
pub const CONFLICT: &str = "CONFLICT";
/// `UNAVAILABLE`.
pub const UNAVAILABLE: &str = "UNAVAILABLE";

/// Every reason with the code it is refused with.
pub const ALL: &[(&str, &str)] = &[
    (UNKNOWN_SURFACE, NOT_FOUND),
    (SURFACE_ID, INVALID_ARGUMENT),
    (COMPONENT_ID, INVALID_ARGUMENT),
    (FORBIDDEN_SEGMENT, INVALID_ARGUMENT),
    (OUTSIDE_STATE, INVALID_ARGUMENT),
    (NOT_IN_CATALOG, INVALID_ARGUMENT),
    (INPUT_UNDER_STATE, INVALID_ARGUMENT),
    (SEND_DATA_MODEL, INVALID_ARGUMENT),
    (ACCESSIBILITY_LABEL, INVALID_ARGUMENT),
    (BATCH_BYTES, RESOURCE_EXHAUSTED),
    (BATCH_MESSAGES, RESOURCE_EXHAUSTED),
    (COMPONENTS, RESOURCE_EXHAUSTED),
    (STRING_LENGTH, RESOURCE_EXHAUSTED),
    (TEMPLATE_ITEMS, RESOURCE_EXHAUSTED),
    (STATE_BYTES, RESOURCE_EXHAUSTED),
    (SURFACE_LIMIT, RESOURCE_EXHAUSTED),
    (PATH, INVALID_ARGUMENT),
    (DEFINITION, INVALID_ARGUMENT),
    (ACTION, INVALID_ARGUMENT),
    (CURSOR, INVALID_ARGUMENT),
    (BLOB_BYTES, RESOURCE_EXHAUSTED),
    (CODEC, INVALID_ARGUMENT),
    (JSON_DEPTH, RESOURCE_EXHAUSTED),
    (SLOT, INVALID_ARGUMENT),
    (SAVED_BYTES, RESOURCE_EXHAUSTED),
    (SAVED_DAMAGED, INVALID_ARGUMENT),
    (SAVED_NEWER, INVALID_ARGUMENT),
    (RESTORED, INVALID_ARGUMENT),
    (UNHEARD, INVALID_ARGUMENT),
    (SAVED_SOURCE, INVALID_ARGUMENT),
    (UNKNOWN_KEPT, NOT_FOUND),
    (OTHER_PANEL, INVALID_ARGUMENT),
    (RESTORED_SINCE, CONFLICT),
    (TAGS, INVALID_ARGUMENT),
    (KEPT_BYTES, RESOURCE_EXHAUSTED),
    (RESERVED, CONFLICT),
    (TYPED_OWNER_CHANGED, CONFLICT),
    (TYPED_OWNER_UNKNOWN, UNAVAILABLE),
    (TYPED_BYTES, RESOURCE_EXHAUSTED),
    (TYPED, INVALID_ARGUMENT),
    (ORIGIN, INVALID_ARGUMENT),
    (SAVE_ASK_NAME, INVALID_ARGUMENT),
];

/// The code `reason` is refused with, when it is one of the module's.
#[must_use]
pub fn code_of(reason: &str) -> Option<&'static str> {
    ALL.iter()
        .find_map(|(name, code)| (*name == reason).then_some(*code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reason_is_prefixed_snake_case_and_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for (reason, code) in ALL {
            assert!(reason.starts_with("a2ui_"), "{reason}");
            assert!(
                reason
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
                "{reason}"
            );
            assert!(seen.insert(*reason), "{reason} twice");
            assert_eq!(code_of(reason), Some(*code));
        }
        assert_eq!(code_of("a2ui_nope"), None);
    }

    /// The codes are the runtime's spellings.
    #[cfg(feature = "catalogue")]
    #[test]
    fn the_codes_are_the_runtimes() {
        use keeper_runtime_api::ErrorCode;
        assert_eq!(NOT_FOUND, ErrorCode::NotFound.as_str());
        assert_eq!(INVALID_ARGUMENT, ErrorCode::InvalidArgument.as_str());
        assert_eq!(RESOURCE_EXHAUSTED, ErrorCode::ResourceExhausted.as_str());
        assert_eq!(CONFLICT, ErrorCode::Conflict.as_str());
    }
}
