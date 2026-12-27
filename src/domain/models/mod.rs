//! Domain data models for messages, chats, contacts, groups, telemetry, and v0.5 features.

pub mod core;
pub mod extended;

pub use core::*;
pub use extended::*;

pub(super) fn is_false(v: &bool) -> bool {
    !*v
}

pub(super) fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}
