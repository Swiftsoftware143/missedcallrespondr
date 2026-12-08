//! Outbound delivery — the SENDER half of the integration contract (ARCHITECTURE.md §2(b), §3.2,
//! §4, §5; docs/fleet-outbound-integration-contract-20261207.md §2-§6).
//!
//! Three parts, one shape across the fleet:
//!   * [`envelope`] — the payload contract and the event catalogue (what a receiver gets).
//!   * [`queue`]    — the capture door's only job: one `INSERT … SELECT` into `delivery_job`.
//!   * [`worker`]   — the 30 s drain, the SSRF-safe POST, the 5-attempt ladder, the audit line.
//!
//! Nothing here is called from a request path EXCEPT [`queue`], and only for its single indexed
//! statement: no outbound socket is ever opened while a visitor is waiting (§4).

pub mod envelope;
pub mod queue;
pub mod worker;

// Callers reach the parts by full path (`crate::delivery::queue::lead_captured`,
// `crate::delivery::worker::spawn`) rather than through a re-export: this is a binary crate, so a
// `pub use` nobody reads is dead weight the compiler rightly flags.
pub use envelope::EVENTS;

/// The event names the queue accepts, for the console and for tests.
pub fn event_keys() -> Vec<&'static str> {
    EVENTS.iter().map(|e| e.key).collect()
}
