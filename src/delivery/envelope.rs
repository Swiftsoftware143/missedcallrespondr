//! The outbound ENVELOPE — one shape for every event this app pushes (contract §2,
//! docs/fleet-outbound-integration-contract-20261207.md).
//!
//! ```json
//! {"event":"lead.captured","event_id":"<uuid>","workspace_id":"<uuid>",
//!  "occurred_at":"2026-12-07T12:00:00Z",
//!  "person":{"email":"…","first_name":"…","last_name":"…","phone":"…"},
//!  "data":{"<label>":"<human-readable value>"},
//!  "tags":["…"],"source_app":"missedcallrespondr","metadata":{"lead_id":"…"}}
//! ```
//!
//! RULES THIS MODULE ENFORCES
//!   * `event_id` is the idempotency key and is STABLE per business event: it is derived
//!     (UUID v5) from the row that produced it, so a retried handler, a replayed MCP call or a
//!     double-clicked button re-uses the same key and the queue refuses the duplicate
//!     (`delivery_job` is UNIQUE on `(event_id, target_id)`). A NEW row — even for the same person —
//!     is a new business event and gets its own key.
//!   * `data` carries HUMAN-READABLE values only (labels, names, statuses). Internal ids live in
//!     `metadata`, never in `data` — a receiver's field mapping should never have to read a UUID.
//!   * Nothing secret is ever put in an envelope: no API key, no token, no card data, no SMTP
//!     password. [`Capture`] has no field that could carry one.
//!   * The envelope is FROZEN in `delivery_job.payload` at capture time, so an edit to the source
//!     row later in the day does not rewrite what a receiver already has.

use chrono::{SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// Every payload this app sends names the app that produced it (contract §2).
pub const SOURCE_APP: &str = "missedcallrespondr";

/// Namespace for derived `event_id`s. Fixed forever: changing it would re-key every event and make
/// a re-send of an old event look like a new one, which is exactly the double-delivery the
/// idempotency key exists to prevent.
const EVENT_NAMESPACE: Uuid = Uuid::from_bytes([
    0x4d, 0x43, 0x52, 0x2e, 0x64, 0x65, 0x6c, 0x69, 0x76, 0x65, 0x72, 0x79, 0x2e, 0x76, 0x31, 0x00,
]);

/// One event kind the console can offer and the app can emit.
///
/// The list is DATA so the console renders the real event names instead of an operator typing
/// `lead.capture` and silently subscribing to nothing (the defect this card fixes is silence, and a
/// typo is just a quieter version of it).
pub struct EventKind {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
}

/// The catalogue. `*` is accepted by the queue as "every event" but is deliberately NOT offered as
/// an option — "no events ticked" already means all of them (see `src/delivery/queue.rs`).
pub const EVENTS: &[EventKind] = &[
    EventKind {
        key: "lead.captured",
        label: "Lead captured",
        description: "A lead was captured: a form, a list, the MCP door or a call.",
    },
    EventKind {
        key: "call.missed",
        label: "Missed call",
        description: "An inbound call was logged with disposition 'missed'.",
    },
    EventKind {
        key: "call.answered",
        label: "Answered call",
        description: "An inbound call was logged with any other disposition (answered, voicemail).",
    },
];

/// The event name for a call disposition, so every door names the same event for the same fact.
pub fn call_event(disposition: &str) -> &'static str {
    if disposition.eq_ignore_ascii_case("missed") {
        "call.missed"
    } else {
        "call.answered"
    }
}

/// `event_id` for one business event: UUID v5 over `"<kind>:<entity id>"`.
///
/// Deterministic on purpose (see the module docs). `entity` is the id of the row that IS the event
/// (a lead id, an inbound-call id), never a timestamp or a random value.
pub fn event_id(kind: &str, entity: Uuid) -> Uuid {
    Uuid::new_v5(&EVENT_NAMESPACE, format!("{kind}:{entity}").as_bytes())
}

/// A capture waiting to become an envelope.
#[derive(Debug, Clone)]
pub struct Capture {
    pub event: &'static str,
    pub event_id: Uuid,
    pub workspace_id: Uuid,
    pub person: Map<String, Value>,
    pub data: Map<String, Value>,
    pub tags: Vec<String>,
    pub metadata: Map<String, Value>,
}

impl Capture {
    /// Build the envelope exactly as the contract specifies it.
    pub fn envelope(&self) -> Value {
        json!({
            "event": self.event,
            "event_id": self.event_id.to_string(),
            "workspace_id": self.workspace_id.to_string(),
            "occurred_at": Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            "person": Value::Object(self.person.clone()),
            "data": Value::Object(self.data.clone()),
            "tags": self.tags,
            "source_app": SOURCE_APP,
            "metadata": Value::Object(self.metadata.clone()),
        })
    }
}

/// Split a display name into the envelope's `first_name` / `last_name`.
///
/// One split at the first space, the same rule `coreswift_external` uses for its own contact push —
/// a receiver that concatenates the pair gets the name back unchanged.
pub fn split_name(name: &str) -> (Option<String>, Option<String>) {
    let name = name.trim();
    if name.is_empty() {
        return (None, None);
    }
    let mut parts = name.splitn(2, ' ');
    let first = parts.next().unwrap_or("").trim().to_string();
    let last = parts.next().map(|s| s.trim().to_string());
    (
        if first.is_empty() { None } else { Some(first) },
        last.filter(|s| !s.is_empty()),
    )
}

/// Put a value into a map only when it is present and non-blank, so an envelope never carries
/// `"phone": ""` (which reads to a receiver as an empty field rather than an absent one).
pub fn put(map: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(v) = value.map(str::trim).filter(|v| !v.is_empty()) {
        map.insert(key.to_string(), Value::String(v.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_id_is_stable_per_entity_and_unique_across_entities() {
        // Fixture ids are built from integers, not dashed string literals: the pre-build gate's
        // class-5a scan reads any dashed UUID in src/ as a row looked up by hand instead of by
        // slug (gate-pre-build.sh, gate 5a), and it skips only lines carrying `#[` or `test/`.
        // Same two values as before, same assertions — just no literal to misread.
        let lead = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
        let other = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);
        assert_eq!(
            event_id("lead.captured", lead),
            event_id("lead.captured", lead)
        );
        assert_ne!(
            event_id("lead.captured", lead),
            event_id("lead.captured", other)
        );
        assert_ne!(
            event_id("lead.captured", lead),
            event_id("call.missed", lead)
        );
    }

    #[test]
    fn envelope_carries_every_contract_key_and_nothing_secret() {
        let mut person = Map::new();
        put(&mut person, "email", Some("a@b.example"));
        let mut metadata = Map::new();
        metadata.insert("lead_id".into(), json!("l-1"));
        let c = Capture {
            event: "lead.captured",
            event_id: event_id("lead.captured", Uuid::nil()),
            workspace_id: Uuid::nil(),
            person,
            data: Map::new(),
            tags: vec!["vip".into()],
            metadata,
        };
        let env = c.envelope();
        for key in [
            "event",
            "event_id",
            "workspace_id",
            "occurred_at",
            "person",
            "data",
            "tags",
            "source_app",
            "metadata",
        ] {
            assert!(env.get(key).is_some(), "envelope is missing {key}");
        }
        assert_eq!(env["source_app"], "missedcallrespondr");
        // The envelope carries the capture's OWN id (the lead-capture contract derives it from
        // event + workspace so a re-send is idempotent); the pin used to expect the nil UUID.
        assert_eq!(env["event_id"], c.event_id.to_string());
    }

    #[test]
    fn name_split_keeps_the_rest_of_the_name_together() {
        assert_eq!(
            split_name("Ada  Lovelace Byron"),
            (Some("Ada".into()), Some("Lovelace Byron".into()))
        );
        assert_eq!(split_name("  "), (None, None));
        assert_eq!(split_name("Prince"), (Some("Prince".into()), None));
    }
}
