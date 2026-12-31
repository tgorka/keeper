//! An agent's ask that the person save a panel (Story 3.1, A2UI/AD-17, AD-20).
//!
//! Lives in Rust's memory alone, beside the live panel, and reaches only the
//! person's window through `a2ui.state_watch`. Nothing of it enters `a2ui.db`,
//! the replica, or the action log; after a restart it is gone.
//!
//! The agent always hears `asked` — also where the sign is suppressed by
//! `Not now`, replaces an earlier ask, or nobody is watching — and an error
//! only for what the agent itself got wrong (unknown surface / bad token,
//! invalid proposed name, or an unread restore).

use keeper_a2ui_api::op::{
    SaveAskClearInput, SaveAskClearOutput, SaveAskInput, SaveAskOutput, SaveAskStatus,
};
use keeper_a2ui_api::{
    reason, A2uiBatchVm, A2uiSaveAsk, SAVE_ASK_NAME_MAX_BYTES, SAVE_ASK_NAME_MAX_CHARS,
};

use super::{batch_bytes, input_bytes, traced, Caller, Inner, Key, Store};
use crate::error::A2uiError;
use crate::{origin, validate};

/// How many surface ids `Not now` keeps in memory for the life of this process.
/// Only the person adds entries, so an agent cannot evict a muted id by calling
/// `a2ui.save_ask` on other surfaces.
pub(crate) const SAVE_ASK_NOT_NOW_CAP: usize = 256;

/// Whether `c` is a character that survives both 1.5's filename cleaner
/// (`saved-names.ts`) and the quotation guard (`panel-origin.tsx`), so a
/// proposed name holds at least one usable character.
fn is_name_char(c: char) -> bool {
    if c.is_whitespace() || c.is_control() || origin::is_hidden(c) || c == '\u{2800}' {
        return false;
    }
    !matches!(
        c,
        '/' | '\\'
            | '('
            | ')'
            | '['
            | ']'
            | '{'
            | '}'
            | '<'
            | '>'
            | ':'
            | '"'
            | '\''
            | '`'
            | '|'
            | '?'
            | '*'
            | '#'
            | '%'
            | '^'
            | '&'
            | '='
            | ','
            | ';'
            | '-'
            | '.'
            | '!'
            | '\u{00ab}'
            | '\u{00b4}'
            | '\u{00bb}'
            | '\u{02b9}'..='\u{02bd}'
            | '\u{02ca}'
            | '\u{02cb}'
            | '\u{02dd}'
            | '\u{02ee}'
            | '\u{02f4}'..='\u{02f6}'
            | '\u{055a}'
            | '\u{05f3}'
            | '\u{05f4}'
            | '\u{2018}'..='\u{201f}'
            | '\u{2024}'..='\u{2026}'
            | '\u{2032}'..='\u{2037}'
            | '\u{2039}'
            | '\u{203a}'
            | '\u{2057}'
            | '\u{275b}'..='\u{2760}'
            | '\u{2e42}'
            | '\u{3001}'..='\u{3003}'
            | '\u{300c}'..='\u{300f}'
            | '\u{301d}'..='\u{301f}'
            | '\u{309b}'
            | '\u{a78b}'
            | '\u{a78c}'
            | '\u{fe41}'..='\u{fe44}'
            | '\u{ff01}'
            | '\u{ff02}'
            | '\u{ff07}'
            | '\u{ff0e}'
            | '\u{ff1a}'
            | '\u{ff1b}'
            | '\u{ff1f}'
            | '\u{ff40}'
            | '\u{ff62}'
            | '\u{ff63}'
            | '\u{ff9e}'
            | '\u{1f676}'..='\u{1f678}'
    )
}

/// Validate and clean an agent's optional proposed saved-state name: checked
/// against the raw bounds first (hidden characters included), then collapsed
/// to one plain line with hidden and direction characters stripped, and
/// required to keep at least one usable name character.
pub(crate) fn validate_save_ask_name(raw: &str) -> Result<String, A2uiError> {
    if raw.chars().count() > SAVE_ASK_NAME_MAX_CHARS || raw.len() > SAVE_ASK_NAME_MAX_BYTES {
        return Err(A2uiError::refuse(
            reason::SAVE_ASK_NAME,
            "a proposed name is at most 60 characters and 224 UTF-8 bytes",
        ));
    }
    let cleaned = origin::plain(raw).ok_or_else(|| {
        A2uiError::refuse(
            reason::SAVE_ASK_NAME,
            "a proposed name holds at least one character",
        )
    })?;
    if !cleaned.chars().any(is_name_char) {
        return Err(A2uiError::refuse(
            reason::SAVE_ASK_NAME,
            "a proposed name holds at least one name character",
        ));
    }
    Ok(cleaned)
}

/// An empty-messages batch carrying only the panel's current `save_ask` state
/// (present when set/replaced, absent when cleared), at the panel's unchanged
/// revision. Emitted only to the person's local `state_watch` subscribers.
pub(super) fn save_ask_batch(
    surface_id: &str,
    revision: u64,
    save_ask: Option<A2uiSaveAsk>,
) -> A2uiBatchVm {
    A2uiBatchVm {
        surface_id: surface_id.to_owned(),
        title: None,
        revision,
        messages: Vec::new(),
        newer_catalog: None,
        slot: None,
        restored: None,
        unheard: None,
        turn: None,
        origin: None,
        from_saved: None,
        save_ask,
    }
}

impl Inner {
    pub(super) fn is_save_ask_muted(&self, surface_id: &str) -> bool {
        self.save_ask_not_now.iter().any(|id| id == surface_id)
    }

    pub(super) fn mute_save_ask(&mut self, surface_id: &str) {
        if let Some(index) = self.save_ask_not_now.iter().position(|id| id == surface_id) {
            self.save_ask_not_now.remove(index);
        } else if self.save_ask_not_now.len() >= SAVE_ASK_NOT_NOW_CAP {
            self.save_ask_not_now.pop_front();
        }
        self.save_ask_not_now.push_back(surface_id.to_owned());
    }
}

impl Store {
    /// `a2ui.save_ask`: an agent with its surface's token asks the person to
    /// save the panel, with an optional proposed name. Writes nothing to disk
    /// or the replica, adds nothing to the action log, leaves `revision`
    /// unchanged, and always answers `asked` once validated.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn save_ask(
        &self,
        caller: Caller,
        input: SaveAskInput,
    ) -> Result<SaveAskOutput, A2uiError> {
        self.retry_erasure();
        let bytes = input_bytes(&input)?;
        traced(&input.surface_id, bytes, || {
            let id = input.surface_id.as_str();
            validate::surface_id(id)?;
            batch_bytes(bytes)?;
            let name = input
                .name
                .as_deref()
                .map(validate_save_ask_name)
                .transpose()?;
            let key = Key::of(caller, input.owner_token.as_deref());
            let mut inner = self.write()?;
            let live = Self::reach(&inner, key, id, false)?;
            live.heard(caller)?;
            let revision = live.row.revision;
            if !inner.is_save_ask_muted(id) {
                let same = live.save_ask.as_ref().is_some_and(|a| a.name == name);
                if !same {
                    inner.save_ask_seq = inner.save_ask_seq.saturating_add(1);
                    let ask = A2uiSaveAsk {
                        seq: inner.save_ask_seq,
                        name,
                    };
                    if let Some(live) = inner.surfaces.get_mut(id) {
                        live.save_ask = Some(ask.clone());
                    }
                    self.emit_person(&save_ask_batch(id, revision, Some(ask)));
                }
            }
            Ok((
                SaveAskOutput {
                    surface_id: id.to_owned(),
                    status: SaveAskStatus::Asked,
                },
                revision,
            ))
        })
    }

    /// `a2ui.save_ask_clear`: the person clears an active ask on `surface_id`,
    /// either after saving (`not_now: false`, letting later asks come again) or
    /// with `Not now` (`not_now: true`, silencing further asks for `surface_id`
    /// for as long as keeper runs, even across patches, redraws, and
    /// delete+recreate).
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn save_ask_clear(
        &self,
        input: SaveAskClearInput,
    ) -> Result<SaveAskClearOutput, A2uiError> {
        let id = input.surface_id.as_str();
        validate::surface_id(id)?;
        let mut inner = self.write()?;
        if input.not_now {
            inner.mute_save_ask(id);
        }
        let cleared = inner.surfaces.get_mut(id).and_then(|live| {
            (live.is_live() && live.save_ask.take().is_some()).then_some(live.row.revision)
        });
        if let Some(revision) = cleared {
            self.emit_person(&save_ask_batch(id, revision, None));
        }
        Ok(SaveAskClearOutput {
            surface_id: id.to_owned(),
        })
    }

    /// How many surface ids are currently muted by `Not now`.
    #[cfg(test)]
    pub(crate) fn save_ask_not_now_len(&self) -> usize {
        self.read().map_or(0, |inner| inner.save_ask_not_now.len())
    }
}
