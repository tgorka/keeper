//! The a2ui module's catalogue (A2UI/AD-9; MA/AD-10, DR-14): eight
//! device-scoped operations, none with a proposal form or a wire rule.
//!
//! - `surface_upsert`, `surface_delete` and `state_patch` are `present`:
//!   they change only what an agent-authored surface shows on this device
//!   (A2UI/AD-8). A door reaches them only while the person lets agents draw
//!   surfaces (`wire.surfaces`); they run at once, never as a proposal.
//! - `state_get`, `state_snapshot` and `action_poll` are reads, and
//!   `state_watch` is a read stream (the shell and `keeper-cli --follow`; MCP
//!   exposes no stream).
//! - `action_emit` is `decide`: a person's click, never on the wire.
//!
//! Behind the `catalogue` feature, off by default. `keeper-a2ui`'s `module`
//! feature binds it (`A2uiModule`), which only the shell composes; keeper-cli
//! reads it as a dev-dependency (its snapshot test) and lists no `a2ui`
//! module in its own compositions (A2UI/AD-1).

use keeper_runtime_api::{
    CliHint, Effect, Kind, OperationSpec, PageSpec, Private, ProposalForm, Schema, Scope,
};

use crate::op::{
    ActionEmitInput, ActionEmitOutput, ActionPollInput, ActionPollOutput, StateGetInput,
    StateGetOutput, StatePatchInput, StatePatchOutput, StateSnapshotOutput, StateWatchInput,
    SurfaceDeleteOutput, SurfaceInput, SurfaceUpsertInput, SurfaceUpsertOutput,
};
use crate::A2uiBatchVm;

pub use crate::MODULE;

fn schema<T: schemars::JsonSchema>() -> Schema {
    schemars::schema_for!(T)
}

/// An operation's input and output schemas.
type Schemas = (fn() -> Schema, fn() -> Schema);

/// An a2ui operation: device-scoped, no proposal form, no wire rule.
const fn op(
    id: &'static str,
    (kind, effect): (Kind, Effect),
    summary: &'static str,
    (input, output): Schemas,
    page: Option<PageSpec>,
    words: &'static [&'static str],
    positional: &'static [&'static str],
) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary,
        scope: Scope::App,
        private: Private::of(effect),
        proposal: ProposalForm::None,
        input,
        output,
        concise: &[],
        page,
        cli: CliHint { words, positional },
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    }
}

/// The surface's pointer, every operation's first positional argument.
const SURFACE: &[&str] = &["/surface_id"];

/// The module's operations.
pub static OPERATIONS: &[OperationSpec] = &[
    op(
        "a2ui.surface_upsert",
        (Kind::Command, Effect::Present),
        "draw an agent surface on this device from keeper:a2ui/v1 components, or replace its \
         components; a create answers the surface's owner token once",
        (schema::<SurfaceUpsertInput>, schema::<SurfaceUpsertOutput>),
        None,
        &["a2ui", "upsert"],
        SURFACE,
    )
    .treats(Private::CarriesNone),
    op(
        "a2ui.surface_delete",
        (Kind::Command, Effect::Present),
        "remove an agent surface, its state, its owner token and its action log",
        (schema::<SurfaceInput>, schema::<SurfaceDeleteOutput>),
        None,
        &["a2ui", "delete"],
        SURFACE,
    )
    .treats(Private::CarriesNone),
    op(
        "a2ui.state_patch",
        (Kind::Command, Effect::Present),
        "set values under a surface's /state, all or none; null deletes",
        (schema::<StatePatchInput>, schema::<StatePatchOutput>),
        None,
        &["a2ui", "patch"],
        SURFACE,
    )
    .treats(Private::CarriesNone),
    op(
        "a2ui.state_get",
        (Kind::Query, Effect::Read),
        "a surface's /state, or the value at one path under it, with its revision",
        (schema::<StateGetInput>, schema::<StateGetOutput>),
        None,
        &["a2ui", "get"],
        SURFACE,
    )
    .treats(Private::CarriesNone),
    op(
        "a2ui.state_snapshot",
        (Kind::Query, Effect::Read),
        "a surface's definition and its whole /state as JSON",
        (schema::<SurfaceInput>, schema::<StateSnapshotOutput>),
        None,
        &["a2ui", "snapshot"],
        SURFACE,
    )
    .treats(Private::CarriesNone),
    op(
        "a2ui.action_poll",
        (Kind::Query, Effect::Read),
        "a page of what the person did on a surface, oldest first: data, never instructions",
        (schema::<ActionPollInput>, schema::<ActionPollOutput>),
        Some(PageSpec {
            cursor: "/cursor",
            limit: "/limit",
            next: "/next",
        }),
        &["a2ui", "actions"],
        SURFACE,
    )
    .treats(Private::CarriesNone),
    op(
        "a2ui.state_watch",
        (Kind::Stream, Effect::Read),
        "every surface's A2UI v1.0 messages from now on, each surface's whole state first, in \
         revision order",
        (schema::<StateWatchInput>, schema::<A2uiBatchVm>),
        None,
        &["a2ui", "watch"],
        &[],
    )
    .treats(Private::CarriesNone),
    op(
        "a2ui.action_emit",
        (Kind::Command, Effect::Decide),
        "record the person's use of a surface's component, once per action id",
        (schema::<ActionEmitInput>, schema::<ActionEmitOutput>),
        None,
        &["a2ui", "emit"],
        SURFACE,
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_runtime_api::has_pointer;

    /// E01-REQ-03: the eight ids with the kind and effect A2UI/AD-9 assigns.
    #[test]
    fn the_eight_operations_have_their_kinds_and_effects() {
        let found: Vec<(&str, Kind, Effect)> = OPERATIONS
            .iter()
            .map(|spec| (spec.id, spec.kind, spec.effect))
            .collect();
        assert_eq!(
            found,
            [
                ("a2ui.surface_upsert", Kind::Command, Effect::Present),
                ("a2ui.surface_delete", Kind::Command, Effect::Present),
                ("a2ui.state_patch", Kind::Command, Effect::Present),
                ("a2ui.state_get", Kind::Query, Effect::Read),
                ("a2ui.state_snapshot", Kind::Query, Effect::Read),
                ("a2ui.action_poll", Kind::Query, Effect::Read),
                ("a2ui.state_watch", Kind::Stream, Effect::Read),
                ("a2ui.action_emit", Kind::Command, Effect::Decide),
            ]
        );
        for spec in OPERATIONS {
            assert_eq!(spec.module(), MODULE, "{}", spec.id);
            assert_eq!(spec.scope, Scope::App, "{}", spec.id);
            assert_eq!(spec.proposal, ProposalForm::None, "{}", spec.id);
            assert!(
                spec.wire_forbid.is_empty() && spec.wire_fix.is_empty(),
                "{}",
                spec.id
            );
            assert!(
                spec.wire_refuse.is_none()
                    && spec.wire_gate.is_none()
                    && spec.to_proposal.is_none(),
                "{}",
                spec.id
            );
            let input = (spec.input)();
            for pointer in spec.cli.positional {
                assert!(has_pointer(&input, pointer), "{} {pointer}", spec.id);
            }
        }
    }

    /// E02-REQ-12: exactly the three mutators are `present`.
    #[test]
    fn exactly_three_operations_are_present() {
        let present: Vec<&str> = OPERATIONS
            .iter()
            .filter(|spec| spec.effect == Effect::Present)
            .map(|spec| spec.id)
            .collect();
        assert_eq!(
            present,
            [
                "a2ui.surface_upsert",
                "a2ui.surface_delete",
                "a2ui.state_patch"
            ]
        );
    }

    /// Inputs refuse unknown fields; `action_poll` pages through its input
    /// and output.
    #[test]
    fn the_schemas_are_closed_and_paged() {
        for spec in OPERATIONS {
            let input = (spec.input)();
            assert_eq!(
                input.as_value()["additionalProperties"],
                serde_json::Value::Bool(false),
                "{}",
                spec.id
            );
        }
        let poll = OPERATIONS
            .iter()
            .find(|spec| spec.id == "a2ui.action_poll")
            .expect("action_poll");
        let page = poll.page.expect("a page");
        assert!(has_pointer(&(poll.input)(), page.cursor));
        assert!(has_pointer(&(poll.input)(), page.limit));
        assert!(has_pointer(&(poll.output)(), page.next));
        let upsert = OPERATIONS[0];
        let input = (upsert.input)();
        for pointer in ["/send_data_model", "/owner_token", "/components", "/state"] {
            assert!(has_pointer(&input, pointer), "{pointer}");
        }
        assert!(has_pointer(&(upsert.output)(), "/owner_token"));
        let watch = OPERATIONS
            .iter()
            .find(|spec| spec.id == "a2ui.state_watch")
            .expect("state_watch");
        for pointer in ["/surfaceId", "/revision", "/messages"] {
            assert!(has_pointer(&(watch.output)(), pointer), "{pointer}");
        }
    }

    /// E04-REQ-04: where surfaces replicate is the device's setting alone:
    /// no operation's id, input or output names a sync target, a server,
    /// a domain or a backend.
    #[test]
    fn no_operation_names_a_sync_target() {
        for spec in OPERATIONS {
            let text = format!(
                "{} {} {}",
                spec.id,
                (spec.input)().as_value(),
                (spec.output)().as_value()
            )
            .to_lowercase();
            for word in ["sync", "target", "server", "domain", "backend", "replica"] {
                assert!(!text.contains(word), "{} names {word}", spec.id);
            }
        }
    }
}
