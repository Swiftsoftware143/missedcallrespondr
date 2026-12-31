//! Spam Shield — call screening add-on for MissedCall Respondr.
//!
//! Layout, from pure to impure:
//! * `phone`, `policy`, `classify`, `machine`, `copy` — no I/O, fully unit tested.
//! * `store` — PostgreSQL, always inside a tenant-scoped transaction (RLS).
//! * `telnyx`, `model` — outbound HTTP, behind traits.
//! * `engine` — turns Telnyx webhooks into state-machine steps and runs the actions.
//! * `api` — owner-facing REST routes.
//!
//! The host app supplies [`ports::Host`]. If anything fails before the call is
//! answered, the engine returns [`engine::Verdict::PassThrough`] and the host
//! carries on with today's behaviour.

pub mod api;
pub mod classify;
pub mod copy;
pub mod engine;
pub mod machine;
pub mod model;
pub mod phone;
pub mod policy;
pub mod ports;
pub mod store;
pub mod telnyx;
