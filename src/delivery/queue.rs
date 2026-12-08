//! The QUEUE — turn one captured fact into one `delivery_job` per subscribed integration target.
//!
//! WHERE THIS RUNS: at the END of the capture door (lead create, MCP `create_lead`, call intake),
//! never inside a loop over targets and never in a spawned task. It is ONE `INSERT … SELECT`, which
//! is the whole reason it is allowed on the request path: the expensive part (the outbound POST,
//! with its retries and its timeouts) happens in `src/delivery/worker.rs`, off the request
//! entirely (contract §4). The statement is also the fan-out: a workspace with zero targets, or a
//! target that does not subscribe to this event, inserts nothing and returns 0.
//!
//! SUBSCRIPTION RULE (matters for silence): a target receives an event when its `events` array
//! contains that event name, contains `*`, **or is empty/NULL**. Empty meaning "all" is deliberate:
//! the console preselects every event on create, so an empty list is only ever a target written by
//! an older client or an API caller — and the failure mode of guessing "all" is a delivered webhook,
//! while the failure mode of guessing "none" is the silent integration this card exists to fix.
//!
//! FAILURE RULE: a queue write that fails is logged and swallowed. The capture itself is already
//! committed; a customer's lead must never be lost because a queue row could not be written.

use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::envelope::{self, Capture};

/// The fan-out. Returns how many jobs were created (0 when nothing subscribes, or when every job
/// already exists — which is the idempotent case).
const ENQUEUE_SQL: &str = "INSERT INTO delivery_job \
        (tenant_id, target_id, kind, event, event_id, payload, destination) \
     SELECT $1, t.id, 'webhook', $4, $2, $3, t.webhook_url \
       FROM integration_targets t \
      WHERE t.tenant_id = $1 \
        AND COALESCE(t.is_active, true) \
        AND COALESCE(t.webhook_url, '') <> '' \
        AND (COALESCE(array_length(t.events, 1), 0) = 0 \
             OR t.events && ARRAY[$4]::text[] \
             OR t.events && ARRAY['*']::text[]) \
     ON CONFLICT (event_id, target_id) DO NOTHING";

/// Queue one capture for every subscribed target of the workspace.
pub async fn dispatch(pool: &PgPool, capture: &Capture) -> u64 {
    let payload = capture.envelope();
    match sqlx::query(ENQUEUE_SQL)
        .bind(capture.workspace_id)
        .bind(capture.event_id)
        .bind(&payload)
        .bind(capture.event)
        .execute(pool)
        .await
    {
        Ok(done) => {
            let queued = done.rows_affected();
            if queued > 0 {
                tracing::info!(
                    event = capture.event,
                    event_id = %capture.event_id,
                    queued,
                    "outbound delivery queued"
                );
            }
            queued
        }
        Err(e) => {
            // Never fatal: the capture is already saved and this is a best-effort side channel.
            tracing::warn!(
                error = %e,
                event = capture.event,
                event_id = %capture.event_id,
                "could not queue outbound delivery (the capture itself is saved)"
            );
            0
        }
    }
}

/// Everything a lead door has to hand over. A struct rather than eleven positional arguments: the
/// three doors (REST, list, MCP) pass the same fields in the same shape.
pub struct LeadEvent<'a> {
    pub tenant_id: Uuid,
    pub lead_id: Uuid,
    pub name: &'a str,
    pub phone: Option<&'a str>,
    pub email: Option<&'a str>,
    pub source: &'a str,
    pub status: &'a str,
    pub tags: &'a [String],
    /// The lead's own custom fields — they become the envelope's `data`, so a receiver maps the
    /// values the customer actually captured instead of a fixed column list.
    pub fields: &'a Map<String, Value>,
    /// The call this lead came from, when it came from one.
    pub call_id: Option<Uuid>,
}

/// Queue `lead.captured` for one lead row.
pub async fn lead_captured(pool: &PgPool, e: LeadEvent<'_>) -> u64 {
    let (first, last) = envelope::split_name(e.name);
    let mut person = Map::new();
    envelope::put(&mut person, "email", e.email);
    envelope::put(&mut person, "phone", e.phone);
    if let Some(f) = first.as_deref() {
        envelope::put(&mut person, "first_name", Some(f));
    }
    if let Some(l) = last.as_deref() {
        envelope::put(&mut person, "last_name", Some(l));
    }

    // `data` is human-readable by contract: the capture's own values, plus the two words that say
    // where the lead came from and where it stands.
    let mut data = e.fields.clone();
    data.insert("lead_source".into(), json!(e.source));
    data.insert("lead_status".into(), json!(e.status));

    let mut metadata = Map::new();
    metadata.insert("lead_id".into(), json!(e.lead_id.to_string()));
    metadata.insert("source".into(), json!(e.source));
    if let Some(cid) = e.call_id {
        metadata.insert("call_id".into(), json!(cid.to_string()));
    }

    let capture = Capture {
        event: "lead.captured",
        event_id: envelope::event_id("lead", e.lead_id),
        workspace_id: e.tenant_id,
        person,
        data,
        tags: e.tags.to_vec(),
        metadata,
    };
    dispatch(pool, &capture).await
}

/// Everything an inbound-call door has to hand over.
pub struct CallEvent<'a> {
    pub tenant_id: Uuid,
    pub call_id: Uuid,
    pub caller_number: &'a str,
    pub caller_name: Option<&'a str>,
    pub called_number: Option<&'a str>,
    pub disposition: &'a str,
    pub duration_seconds: Option<i32>,
}

/// Queue `call.missed` / `call.answered` for one inbound call row.
pub async fn call_logged(pool: &PgPool, e: CallEvent<'_>) -> u64 {
    let mut person = Map::new();
    envelope::put(&mut person, "phone", Some(e.caller_number));
    if let Some(name) = e.caller_name {
        let (first, last) = envelope::split_name(name);
        if let Some(f) = first.as_deref() {
            envelope::put(&mut person, "first_name", Some(f));
        }
        if let Some(l) = last.as_deref() {
            envelope::put(&mut person, "last_name", Some(l));
        }
    }

    let mut data = Map::new();
    data.insert("disposition".into(), json!(e.disposition));
    if let Some(d) = e.duration_seconds {
        data.insert("duration_seconds".into(), json!(d));
    }
    envelope::put(&mut data, "called_number", e.called_number);

    let mut metadata = Map::new();
    metadata.insert("call_id".into(), json!(e.call_id.to_string()));

    let capture = Capture {
        event: envelope::call_event(e.disposition),
        event_id: envelope::event_id("call", e.call_id),
        workspace_id: e.tenant_id,
        person,
        data,
        tags: Vec::new(),
        metadata,
    };
    dispatch(pool, &capture).await
}

/// Queue a one-off TEST event at ONE target, on behalf of the console's "Send a test event" button.
///
/// A random `event_id` (UUID v4) each time, on purpose: a test the operator presses twice must
/// reach the destination twice, whereas a re-captured business event must not.
pub async fn test_event(
    pool: &PgPool,
    tenant_id: Uuid,
    target_id: Uuid,
) -> Result<(Uuid, Option<String>), String> {
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT COALESCE(webhook_url, ''), name FROM integration_targets \
          WHERE id = $1 AND tenant_id = $2",
    )
    .bind(target_id)
    .bind(tenant_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("could not read the target: {e}"))?;
    let Some((url, name)) = row else {
        return Err("Integration target not found".to_string());
    };
    if url.is_empty() {
        return Err("This target has no webhook URL yet".to_string());
    }
    // Refuse a URL that could never be called BEFORE a queue row exists, so the console shows the
    // reason instead of a job that dies five times over six hours.
    crate::security::ssrf::check_url(&url).map_err(|e| format!("{e}"))?;

    let event_id = Uuid::new_v4();
    let mut person = Map::new();
    envelope::put(&mut person, "email", Some("test@example.com"));
    envelope::put(&mut person, "first_name", Some("SwiftSoftware"));
    envelope::put(&mut person, "last_name", Some("Test"));
    let mut data = Map::new();
    data.insert(
        "message".into(),
        json!("test event from the integration console"),
    );
    let mut metadata = Map::new();
    metadata.insert("test".into(), json!(true));
    metadata.insert("target_id".into(), json!(target_id.to_string()));
    let capture = Capture {
        event: "webhook.test",
        event_id,
        workspace_id: tenant_id,
        person,
        data,
        tags: vec!["test".into()],
        metadata,
    };
    sqlx::query(
        "INSERT INTO delivery_job (tenant_id, target_id, kind, event, event_id, payload, destination) \
         VALUES ($1, $2, 'webhook', $3, $4, $5, $6) \
         ON CONFLICT (event_id, target_id) DO NOTHING",
    )
    .bind(tenant_id)
    .bind(target_id)
    .bind(capture.event)
    .bind(capture.event_id)
    .bind(capture.envelope())
    .bind(&url)
    .execute(pool)
    .await
    .map_err(|e| format!("could not queue the test event: {e}"))?;
    Ok((event_id, name))
}
