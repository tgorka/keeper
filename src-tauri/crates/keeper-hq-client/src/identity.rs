//! The identity an agent wears in keeper — re-exported from
//! `keeper_core::bots::identity`, the single source of truth that
//! `scripts/check-design.mjs` checks against the web picker.

pub use keeper_core::bots::identity::{is_bot_colour, is_bot_shape, BOT_COLOURS, BOT_SHAPES};
