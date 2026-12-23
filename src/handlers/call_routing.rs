//! PATH C — ring the owner FIRST and text back only on a real miss (kanban t_e57bb1c3,
//! David 2026-12-22).
//!
//! # What David chose
//!
//! The fleet Telnyx DID (407) 467-4021 is reassigned to MissedCall Respondr for a real test. He
//! wants the DID to ring his Google Voice line (407) 735-6487 for ~20 seconds BEFORE the app
//! answers: if he picks up there, the call is his and NO text goes out; only when nobody answers
//! does the app answer the caller and run the normal missed-call intake (credit, inbound_calls row,
//! response rules -> text-back).
//!
//! # The Telnyx shape this uses (measured against the Telnyx Call Control docs, 2026-12-22)
//!
//! On `call.initiated` the receiver leaves the caller's leg PARKED (unanswered) and originates a
//! second leg to `forward_number` with `POST /v2/calls`:
//!
//! ```text
//!   { connection_id, to: <forward_number>, from: <the DID>, timeout_secs: <ring window>,
//!     client_state: base64({ kind: "mcr_path_c_ring_first", parent: <caller leg id> }) }
//! ```
//!
//! Telnyx echoes `client_state` on EVERY webhook for that dialled leg, so both legs' events land on
//! the same receiver and can be told apart. The row in `pending_call_routings` (migration 000118)
//! is the one place the in-flight state lives:
//!
//! * dial leg `call.answered`  -> the owner picked up: `POST /v2/calls/{dial}/actions/bridge`
//!   with the caller leg's id. No intake, no credit, no text.
//! * dial leg `call.hangup` while still `ringing` -> nobody answered: the caller leg is answered
//!   via the API and the SAME `intake_inbound_call` the immediate path uses runs, so the
//!   text-back, the credit and the console row are identical to a normal missed call.
//! * caller leg `call.hangup` while `ringing` -> the caller gave up first: the dial leg is hung up
//!   too, so Google Voice stops ringing for a call that is already over.
//!
//! Every lookup accepts the dial leg by its `client_state` marker OR by the `call_control_id`
//! Telnyx returned when the dial was accepted — the second path is the safety net for a delivery
//! that dropped the marker. A sweeper (every 10s) settles any row still `ringing` past its
//! deadline, so a lost webhook can never leave a caller parked on a silent line.
//!
//! Fail CLOSED to today's behaviour: if Telnyx is not configured, the dial is refused, or any
//! step errors, the webhook falls through to the immediate answer + intake — a Path C problem may
//! cost the ring-first window, never the missed-call text.

use base64::Engine;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::AppError;
use crate::state::AppState;

/// Marker carried in the dial leg's `client_state` — names the caller leg it belongs to.
const MARKER_KIND: &str = "mcr_path_c_ring_first";

/// Grace added to the ring window before the sweeper treats a `ringing` row as a miss.
const SWEEPER_GRACE_SECONDS: i64 = 10;

// ---------------------------------------------------------------------------
// client_state marker
// ---------------------------------------------------------------------------

pub(crate) fn encode_marker(parent_call_control_id: &str) -> String {
    let payload = json!({ "kind": MARKER_KIND, "parent": parent_call_control_id }).to_string();
    base64::engine::general_purpose::STANDARD.encode(payload.as_bytes())
}

/// The parent (caller leg) id a dial leg belongs to, when `client_state` is one of ours.
pub(crate) fn parse_marker(client_state: &str) -> Option<String> {
    let trimmed = client_state.trim();
    if trimmed.is_empty() {
        return None;
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(trimmed))
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(trimmed))
        .ok()?;
    let value: Value = serde_json::from_slice(&raw).ok()?;
    if value.get("kind").and_then(Value::as_str) != Some(MARKER_KIND) {
        return None;
    }
    value
        .get("parent")
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
}

// ---------------------------------------------------------------------------
// Per-number routing config
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct RoutingConfig {
    pub tenant_id: Uuid,
    pub forward_number: String,
    pub ring_timeout_seconds: i32,
}

/// `Some` only for an ACTIVE number that has a `forward_number` set — every other number keeps
/// today's answer-on-first-ring behaviour.
pub(crate) async fn routing_config_for_number(
    pool: &PgPool,
    called_number: &str,
) -> Result<Option<RoutingConfig>, AppError> {
    let row: Option<(Uuid, Option<String>, i32)> = sqlx::query_as(
        "SELECT tenant_id, forward_number, ring_timeout_seconds FROM phone_numbers \
         WHERE number = $1 AND is_active = true AND forward_number IS NOT NULL \
           AND btrim(forward_number) <> '' LIMIT 1",
    )
    .bind(called_number)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(
        |(tenant_id, forward_number, ring_timeout_seconds)| RoutingConfig {
            tenant_id,
            forward_number: forward_number.unwrap_or_default().trim().to_string(),
            ring_timeout_seconds,
        },
    ))
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct PendingRouting {
    pub call_control_id: String,
    pub tenant_id: Uuid,
    pub caller_number: String,
    pub called_number: String,
    pub caller_name: Option<String>,
    pub forward_number: String,
    pub dial_call_control_id: Option<String>,
    pub state: String,
}

// ---------------------------------------------------------------------------
// Telnyx API (Call Control actions)
// ---------------------------------------------------------------------------

async fn telnyx_post(api_key: &str, path: &str, body: &Value) -> Result<Value, String> {
    if api_key.trim().is_empty() {
        return Err("no Telnyx API key is configured".to_string());
    }
    let url = format!(
        "{}{}",
        crate::handlers::message_handler::telnyx_api_base(),
        path
    );
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| format!("http client: {e}"))?;
    let resp = client
        .post(&url)
        .bearer_auth(api_key)
        .json(body)
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let short: String = text.chars().take(300).collect();
        return Err(format!("Telnyx answered {}: {}", status.as_u16(), short));
    }
    Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
}

async fn telnyx_call_action(
    api_key: &str,
    call_control_id: &str,
    action: &str,
    body: &Value,
) -> Result<Value, String> {
    telnyx_post(
        api_key,
        &format!("/v2/calls/{}/actions/{}", call_control_id, action),
        body,
    )
    .await
}

async fn fleet_api_key(pool: &PgPool) -> Result<Option<String>, AppError> {
    let cfg = crate::handlers::telnyx_handler::get_telnyx_config(pool).await?;
    Ok(cfg
        .map(|c| c.api_key.trim().to_string())
        .filter(|k| !k.is_empty()))
}

// ---------------------------------------------------------------------------
// Flow: call.initiated -> ring the forward number first
// ---------------------------------------------------------------------------

/// Start the ring-first flow for an inbound event, when the called number is configured for it.
///
/// `true`  -> this call is now Path C's (the receiver answers the webhook with empty commands and
///            leaves the caller parked; the dial leg's events drive everything after).
/// `false` -> not configured, or the dial could not be placed: the caller falls through to today's
///            immediate answer + intake.
pub(crate) async fn maybe_ring_first(
    state: &AppState,
    from_number: Option<&str>,
    to_number: Option<&str>,
    caller_name: Option<&str>,
    call_control_id: Option<&str>,
    connection_id: Option<&str>,
) -> Result<bool, AppError> {
    let (Some(call_control_id), Some(to_number)) = (call_control_id, to_number) else {
        return Ok(false);
    };
    let called = with_plus(to_number);
    let Some(cfg) = routing_config_for_number(&state.pool, &called).await? else {
        return Ok(false);
    };
    if cfg.forward_number.is_empty() {
        return Ok(false);
    }

    let Some(api_key) = fleet_api_key(&state.pool).await? else {
        tracing::warn!(
            called = %called,
            "Path C: Telnyx is not configured — answering immediately as before"
        );
        return Ok(false);
    };
    // The inbound event names the Call Control connection the DID belongs to; originating the dial
    // leg on it keeps both legs on the same Telnyx application (and the same webhook receiver).
    let Some(connection) = connection_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        tracing::warn!(
            called = %called,
            "Path C: the inbound event carried no connection_id — answering immediately as before"
        );
        return Ok(false);
    };

    let caller = with_plus(from_number.unwrap_or(""));
    let timeout = cfg.ring_timeout_seconds.clamp(5, 60);
    let marker = encode_marker(call_control_id);

    // One row per caller leg. A second delivery of the same event (Telnyx sends call.initiated AND
    // call.received for one inbound call) finds the row and does NOT dial a second time.
    let inserted: Option<String> = sqlx::query_scalar(
        "INSERT INTO pending_call_routings \
             (call_control_id, tenant_id, caller_number, called_number, caller_name, forward_number, \
              deadline) \
         VALUES ($1, $2, $3, $4, $5, $6, NOW() + make_interval(secs => $7)) \
         ON CONFLICT (call_control_id) DO NOTHING \
         RETURNING call_control_id",
    )
    .bind(call_control_id)
    .bind(cfg.tenant_id)
    .bind(&caller)
    .bind(&called)
    .bind(caller_name)
    .bind(&cfg.forward_number)
    .bind(timeout + SWEEPER_GRACE_SECONDS as i32)
    .fetch_optional(&state.pool)
    .await?;

    if inserted.is_none() {
        tracing::info!(
            call_control_id,
            "Path C: duplicate inbound event for a call already ringing its forward number"
        );
        return Ok(true);
    }

    let dial = telnyx_post(
        &api_key,
        "/v2/calls",
        &json!({
            "connection_id": connection,
            "to": cfg.forward_number,
            "from": called,
            "timeout_secs": timeout,
            "client_state": marker,
        }),
    )
    .await;

    match dial {
        Ok(answer) => {
            if let Some(dial_ccid) = answer
                .pointer("/data/call_control_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                sqlx::query(
                    "UPDATE pending_call_routings \
                     SET dial_call_control_id = $2, updated_at = NOW() \
                     WHERE call_control_id = $1",
                )
                .bind(call_control_id)
                .bind(dial_ccid)
                .execute(&state.pool)
                .await?;
            }
            tracing::info!(
                call_control_id,
                forward_number = %cfg.forward_number,
                timeout_secs = timeout,
                "Path C: ringing the forward number first; caller leg parked unanswered"
            );
            Ok(true)
        }
        Err(e) => {
            // Never leave the caller parked because a dial could not be placed: drop the row and
            // let the receiver answer + intake the way it always has.
            sqlx::query("DELETE FROM pending_call_routings WHERE call_control_id = $1")
                .bind(call_control_id)
                .execute(&state.pool)
                .await?;
            tracing::warn!(
                call_control_id,
                forward_number = %cfg.forward_number,
                error = %e,
                "Path C: dial to the forward number failed — falling back to answer-now + text-back"
            );
            Ok(false)
        }
    }
}

// ---------------------------------------------------------------------------
// Flow: dial leg answered -> bridge the owner to the caller
// ---------------------------------------------------------------------------

pub(crate) async fn dial_leg_answered(
    state: &AppState,
    dial_call_control_id: &str,
    parent_hint: Option<&str>,
) -> Result<(), AppError> {
    let Some(parent) = resolve_parent(&state.pool, dial_call_control_id, parent_hint).await? else {
        return Ok(());
    };

    let claimed: Option<String> = sqlx::query_scalar(
        "UPDATE pending_call_routings \
         SET state = 'bridged', updated_at = NOW() \
         WHERE call_control_id = $1 AND state = 'ringing' \
         RETURNING call_control_id",
    )
    .bind(&parent)
    .fetch_optional(&state.pool)
    .await?;

    if claimed.is_none() {
        return Ok(());
    }

    let api_key = fleet_api_key(&state.pool).await?.unwrap_or_default();
    match telnyx_call_action(
        &api_key,
        dial_call_control_id,
        "bridge",
        &json!({ "call_control_id": parent }),
    )
    .await
    {
        Ok(_) => tracing::info!(
            %parent,
            dial_call_control_id,
            "Path C: the forward leg answered — bridged to the caller, no text-back"
        ),
        Err(e) => tracing::error!(
            %parent,
            dial_call_control_id,
            error = %e,
            "Path C: the forward leg answered but the bridge command failed"
        ),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Flow: dial leg ended -> missed call (answer + intake) or bookkeeping
// ---------------------------------------------------------------------------

pub(crate) async fn dial_leg_ended(
    state: &AppState,
    dial_call_control_id: &str,
    parent_hint: Option<&str>,
) -> Result<(), AppError> {
    let Some(parent) = resolve_parent(&state.pool, dial_call_control_id, parent_hint).await? else {
        return Ok(());
    };

    let row: Option<PendingRouting> =
        sqlx::query_as("SELECT * FROM pending_call_routings WHERE call_control_id = $1")
            .bind(&parent)
            .fetch_optional(&state.pool)
            .await?;
    let Some(row) = row else {
        return Ok(());
    };

    if row.state == "bridged" {
        sqlx::query(
            "UPDATE pending_call_routings SET state = 'completed', updated_at = NOW() \
             WHERE call_control_id = $1 AND state = 'bridged'",
        )
        .bind(&parent)
        .execute(&state.pool)
        .await?;
        return Ok(());
    }
    if row.state != "ringing" {
        return Ok(());
    }

    // The miss is claimed atomically: only ONE of {dial-leg hangup, sweeper} can win it, so the
    // credit is spent and the text-back is sent exactly once.
    let claimed: Option<String> = sqlx::query_scalar(
        "UPDATE pending_call_routings SET state = 'missed', updated_at = NOW() \
         WHERE call_control_id = $1 AND state = 'ringing' \
         RETURNING call_control_id",
    )
    .bind(&parent)
    .fetch_optional(&state.pool)
    .await?;
    if claimed.is_none() {
        return Ok(());
    }

    settle_missed_call(state, &row).await;
    Ok(())
}

/// Run the ordinary missed-call intake for a caller whose forward leg never answered, then answer
/// (or hang up when the workspace cannot pay) the parked caller leg.
async fn settle_missed_call(state: &AppState, row: &PendingRouting) {
    let api_key = fleet_api_key(&state.pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();

    let intake = crate::handlers::telnyx_handler::intake_inbound_call(
        state,
        crate::handlers::telephony::TelephonyProvider::Telnyx.as_str(),
        Some(&row.call_control_id),
        Some(row.caller_number.clone()),
        Some(row.called_number.clone()),
        row.caller_name.clone(),
        serde_json::Map::new(),
    )
    .await;

    match intake {
        Ok(Some(call_id)) => {
            match telnyx_call_action(&api_key, &row.call_control_id, "answer", &json!({})).await {
                Ok(_) => tracing::info!(
                    call_control_id = %row.call_control_id,
                    %call_id,
                    "Path C: nobody answered the forward leg — caller answered, intake + text-back ran"
                ),
                Err(e) => tracing::error!(
                    call_control_id = %row.call_control_id,
                    error = %e,
                    "Path C: the miss was recorded but the caller leg could not be answered"
                ),
            }
        }
        Ok(None) => {
            tracing::warn!(
                call_control_id = %row.call_control_id,
                "Path C: nobody answered and the workspace has no credits — hanging up the caller leg"
            );
            let _ = telnyx_call_action(&api_key, &row.call_control_id, "hangup", &json!({})).await;
        }
        Err(e) => {
            tracing::error!(
                call_control_id = %row.call_control_id,
                error = %e,
                "Path C: intake failed after the forward leg went unanswered — hanging up the caller leg"
            );
            let _ = telnyx_call_action(&api_key, &row.call_control_id, "hangup", &json!({})).await;
        }
    }
}

// ---------------------------------------------------------------------------
// Flow: caller leg ended while the forward leg was still ringing
// ---------------------------------------------------------------------------

pub(crate) async fn caller_leg_ended(
    state: &AppState,
    call_control_id: &str,
) -> Result<(), AppError> {
    let dial_ccid: Option<Option<String>> = sqlx::query_scalar(
        "UPDATE pending_call_routings SET state = 'cancelled', updated_at = NOW() \
         WHERE call_control_id = $1 AND state = 'ringing' \
         RETURNING dial_call_control_id",
    )
    .bind(call_control_id)
    .fetch_optional(&state.pool)
    .await?;

    if let Some(Some(dial_ccid)) = dial_ccid {
        let api_key = fleet_api_key(&state.pool)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let _ = telnyx_call_action(&api_key, &dial_ccid, "hangup", &json!({})).await;
        tracing::info!(
            call_control_id,
            dial_call_control_id = %dial_ccid,
            "Path C: caller hung up while the forward leg was ringing — forward leg hung up too"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Event dispatchers called by the Telnyx receiver
// ---------------------------------------------------------------------------

/// `call.answered`: the forward leg picked up -> bridge. A caller leg's own answer event carries no
/// marker and no dial-leg id, so it resolves to nothing here and the receiver acks it as before.
pub(crate) async fn on_call_answered(
    state: &AppState,
    call_control_id: &str,
    parent_hint: Option<&str>,
) -> Result<(), AppError> {
    let parent: Option<String> = match parent_hint.filter(|s| !s.is_empty()) {
        Some(hint) => {
            let owned: Option<String> = sqlx::query_scalar(
                "SELECT call_control_id FROM pending_call_routings WHERE call_control_id = $1",
            )
            .bind(hint)
            .fetch_optional(&state.pool)
            .await?;
            owned
        }
        None => {
            sqlx::query_scalar(
                "SELECT call_control_id FROM pending_call_routings \
             WHERE dial_call_control_id = $1 ORDER BY created_at DESC LIMIT 1",
            )
            .bind(call_control_id)
            .fetch_optional(&state.pool)
            .await?
        }
    };
    if let Some(parent) = parent {
        dial_leg_answered(state, call_control_id, Some(&parent)).await?;
    }
    Ok(())
}

/// `call.hangup`: either the caller leg (a row exists for it -> the caller gave up while the
/// forward leg was ringing) or a dial leg (a row points at it -> the forward leg ended).
pub(crate) async fn on_call_hangup(
    state: &AppState,
    call_control_id: Option<&str>,
    parent_hint: Option<&str>,
) -> Result<(), AppError> {
    let Some(ccid) = call_control_id else {
        return Ok(());
    };
    // The forward leg carries our marker: its hang-up is the miss (or the end of a bridged call).
    if let Some(parent) = parent_hint.filter(|s| !s.is_empty()) {
        return dial_leg_ended(state, ccid, Some(parent)).await;
    }
    let as_caller: Option<String> = sqlx::query_scalar(
        "SELECT call_control_id FROM pending_call_routings WHERE call_control_id = $1",
    )
    .bind(ccid)
    .fetch_optional(&state.pool)
    .await?;
    if as_caller.is_some() {
        return caller_leg_ended(state, ccid).await;
    }
    let as_dial: Option<String> = sqlx::query_scalar(
        "SELECT call_control_id FROM pending_call_routings \
         WHERE dial_call_control_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(ccid)
    .fetch_optional(&state.pool)
    .await?;
    if let Some(parent) = as_dial {
        return dial_leg_ended(state, ccid, Some(&parent)).await;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Sweeper: a lost webhook must never leave a caller parked on a silent line
// ---------------------------------------------------------------------------

pub(crate) fn spawn_sweeper(state: AppState) {
    tokio::spawn(crate::db::service_scope(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(10));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if let Err(e) = sweep_once(&state).await {
                tracing::warn!(error = %e, "Path C sweeper tick failed");
            }
        }
    }));
}

async fn sweep_once(state: &AppState) -> Result<(), AppError> {
    let stale: Vec<PendingRouting> = sqlx::query_as(
        "SELECT * FROM pending_call_routings \
         WHERE state = 'ringing' AND deadline < NOW() \
         ORDER BY deadline ASC LIMIT 10",
    )
    .fetch_all(&state.pool)
    .await?;

    for row in stale {
        let claimed: Option<String> = sqlx::query_scalar(
            "UPDATE pending_call_routings SET state = 'missed', updated_at = NOW() \
             WHERE call_control_id = $1 AND state = 'ringing' \
             RETURNING call_control_id",
        )
        .bind(&row.call_control_id)
        .fetch_optional(&state.pool)
        .await?;
        if claimed.is_some() {
            tracing::warn!(
                call_control_id = %row.call_control_id,
                "Path C sweeper: ring window expired with no dial-leg hangup — settling as a miss"
            );
            settle_missed_call(state, &row).await;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// The caller leg a dial leg belongs to: the `client_state` marker when the delivery carried one,
/// else the `dial_call_control_id` column the dial answer gave us.
async fn resolve_parent(
    pool: &PgPool,
    dial_call_control_id: &str,
    parent_hint: Option<&str>,
) -> Result<Option<String>, AppError> {
    if let Some(parent) = parent_hint.filter(|s| !s.is_empty()) {
        let known: Option<String> = sqlx::query_scalar(
            "SELECT call_control_id FROM pending_call_routings WHERE call_control_id = $1",
        )
        .bind(parent)
        .fetch_optional(pool)
        .await?;
        if known.is_some() {
            return Ok(known);
        }
    }
    let by_ccid: Option<String> = sqlx::query_scalar(
        "SELECT call_control_id FROM pending_call_routings \
         WHERE dial_call_control_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(dial_call_control_id)
    .fetch_optional(pool)
    .await?;
    Ok(by_ccid)
}

fn with_plus(number: &str) -> String {
    let trimmed = number.trim();
    if trimmed.starts_with('+') {
        trimmed.to_string()
    } else if trimmed.is_empty() {
        String::new()
    } else {
        format!("+{}", trimmed)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_round_trips_the_parent_id() {
        let marker = encode_marker("v2:abc-def");
        assert_eq!(parse_marker(&marker).as_deref(), Some("v2:abc-def"));
    }

    #[test]
    fn a_foreign_or_broken_client_state_is_not_ours() {
        assert_eq!(parse_marker(""), None);
        assert_eq!(parse_marker("not-base64!!"), None);
        let foreign =
            base64::engine::general_purpose::STANDARD.encode(r#"{"clientState":"stage-dial"}"#);
        assert_eq!(parse_marker(&foreign), None);
        let no_parent = base64::engine::general_purpose::STANDARD
            .encode(json!({ "kind": MARKER_KIND }).to_string());
        assert_eq!(parse_marker(&no_parent), None);
    }

    #[test]
    fn called_numbers_are_normalised_with_a_plus() {
        assert_eq!(with_plus("14074674021"), "+14074674021");
        assert_eq!(with_plus("+14074674021"), "+14074674021");
        assert_eq!(with_plus(""), "");
    }
}
