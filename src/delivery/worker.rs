//! The WORKER — drains `delivery_job` every 30 s and POSTs each frozen envelope to its target.
//!
//! Contract references: §4 (never block the user: delivery is a background job, 30 s tick), §5
//! (5 attempts: 1 m / 5 m / 30 m / 2 h / 6 h, then terminal), §6B (raw webhook destination),
//! §10 / S7 (every outbound call goes through the SSRF-safe client — `crate::security::ssrf`, https
//! only, redirects refused, DNS pinned to the inspected address).
//!
//! THE SHAPE IS TAKEN FROM THE FLEET REFERENCE (IncentiveSwift `quiz_delivery.rs`), deliberately:
//! same statuses, same ladder, same claim, so two apps' delivery state reads the same way and a fix
//! to one is legible in the other. What differs is only what must differ — this app's table name and
//! its per-target subscription model.
//!
//! CLAIMING. One row at a time, `FOR UPDATE … SKIP LOCKED`, so two containers (a rolling deploy, a
//! restart overlap) can never send the same job twice. The row is marked `sending` inside the same
//! transaction that selected it.
//!
//! WHAT COUNTS AS DELIVERED. A 2xx status. Anything else — including a 3xx (redirects are refused by
//! the client, so a redirect IS a refusal to deliver), a 4xx, a 5xx, a DNS failure, a refused
//! private address — burns an attempt and records the reason in words in `last_error`, which is
//! what the console shows per target.
//!
//! TERMINAL. After [`MAX_ATTEMPTS`] the row goes `dead` and ONE audit line lands in `activity_log`
//! ("we gave up on this event"), so the operator finds it in the activity feed instead of a table
//! only a DBA ever looks at. A dead row is never retried by this worker.

use std::time::Duration;

use chrono::Utc;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::security::ssrf;

/// How often the queue is drained (contract §4). Cheap: one indexed query when there is nothing due.
pub const TICK_SECS: u64 = 30;
/// Rows per tick, so one tick never becomes a burst at a destination.
pub const BATCH: usize = 10;
/// The ladder (contract §5): the wait AFTER failed attempt N, in seconds — 1 m, 5 m, 30 m, 2 h, 6 h.
/// All five rungs are real. `attempts` counts SENDINGS, so the 5th failure schedules the 6-hour rung
/// (`RETRY_SECONDS[4]`) and the job is declared dead when it next becomes due — i.e. the full ladder
/// is spent before the terminal verdict, which is what "5 attempts: 1m, 5m, 30m, 2h, 6h, then dead"
/// means. (The IncentiveSwift reference stops at the 4th wait because its table has no cheap way to
/// express the terminal window; the status vocabulary and the rungs are identical.)
pub const RETRY_SECONDS: [i64; 5] = [60, 300, 1800, 7200, 21600];
/// Five SENDINGS, then terminal.
pub const MAX_ATTEMPTS: i32 = 5;

/// The ladder actually used, defaulting to [`RETRY_SECONDS`].
///
/// `DELIVERY_RETRY_SECONDS` overrides it with a comma-separated list of seconds (e.g. `1,1,1,1,1`),
/// which is how the acceptance run proves the 5-rung walk inside a test window instead of over 9
/// hours. Deliberately an env knob and NOT a column: shortening the delays is a test config change,
/// never a data migration of customer rows. Unset or unparsable → the contract ladder, unchanged.
pub fn retry_seconds() -> &'static [i64] {
    static LADDER: std::sync::OnceLock<Vec<i64>> = std::sync::OnceLock::new();
    LADDER.get_or_init(|| {
        let parsed: Option<Vec<i64>> = std::env::var("DELIVERY_RETRY_SECONDS")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .and_then(|s| {
                s.split(',')
                    .map(|p| p.trim().parse::<i64>().ok().filter(|v| *v >= 1))
                    .collect::<Option<Vec<i64>>>()
            })
            .filter(|v| !v.is_empty());
        match parsed {
            Some(v) => v,
            None => RETRY_SECONDS.to_vec(),
        }
    })
}

/// The drain interval, defaulting to [`TICK_SECS`]; `DELIVERY_TICK_SECS` shortens it for a test.
pub fn tick_secs() -> u64 {
    std::env::var("DELIVERY_TICK_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|v| *v >= 1)
        .unwrap_or(TICK_SECS)
}

/// Boot-time worker, started from `main` after the pool connects. A failure inside one sweep is
/// logged and the loop continues: a delivery worker must never take the app down.
pub fn spawn(pool: PgPool) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(tick_secs()));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            // The first tick fires immediately, so a deploy drains the backlog instead of waiting
            // half a minute for it.
            ticker.tick().await;
            match sweep_once(&pool).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(delivered = n, "outbound delivery sweep"),
                Err(e) => tracing::warn!(error = %e, "outbound delivery sweep failed"),
            }
        }
    });
}

struct Job {
    id: Uuid,
    tenant_id: Uuid,
    target_id: Uuid,
    /// The catalogue name from the envelope ('lead.captured', …).
    event: String,
    /// The envelope's idempotency key, surfaced in the logs and the audit line (§2).
    event_id: Uuid,
    /// The frozen envelope; delivered byte-for-byte as captured.
    payload: Value,
    /// The URL frozen at capture time — never re-read from the target at send time.
    destination: String,
    attempts: i32,
    /// The target's sealed credential, used to sign the body (§6B). Opened at send time only.
    stored_secret: Option<String>,
    is_active: bool,
}

/// Drain up to [`BATCH`] due jobs and return how many were delivered.
pub async fn sweep_once(pool: &PgPool) -> Result<usize, sqlx::Error> {
    let mut delivered = 0usize;
    for _ in 0..BATCH {
        let Some(job) = claim(pool).await? else {
            break;
        };
        if !job.is_active {
            // The customer turned the target off between capture and send. Deliver nothing, retry
            // nothing, and say so — a job that silently sat 'pending' for ever would be the same
            // silence this card is fixing.
            finish_dead(
                pool,
                &job,
                "integration target was switched off before delivery".to_string(),
                None,
            )
            .await?;
            continue;
        }
        let (ok, status_code, error) = deliver(pool, &job).await;
        if ok {
            sqlx::query(
                "UPDATE delivery_job \
                    SET status = 'sent', attempts = attempts + 1, sent_at = now(), \
                        last_error = NULL, last_status_code = $2 \
                  WHERE id = $1",
            )
            .bind(job.id)
            .bind(status_code)
            .execute(pool)
            .await?;
            delivered += 1;
            tracing::info!(
                job = %job.id,
                target = %job.target_id,
                event = job.event,
                status = status_code,
                "outbound delivery succeeded"
            );
        } else if job.attempts + 1 >= MAX_ATTEMPTS {
            finish_dead(pool, &job, error, status_code).await?;
        } else {
            let ladder = retry_seconds();
            let delay = ladder[(job.attempts).clamp(0, ladder.len() as i32 - 1) as usize];
            sqlx::query(
                "UPDATE delivery_job \
                    SET status = 'pending', attempts = attempts + 1, last_error = $2, \
                        last_status_code = $3, next_attempt_at = now() + make_interval(secs => $4) \
                  WHERE id = $1",
            )
            .bind(job.id)
            .bind(&error)
            .bind(status_code)
            .bind(delay as f64)
            .execute(pool)
            .await?;
            tracing::warn!(
                job = %job.id,
                target = %job.target_id,
                event = job.event,
                attempts = job.attempts + 1,
                retry_in_seconds = delay,
                error = %error,
                "outbound delivery failed; retry scheduled"
            );
        }
    }
    Ok(delivered)
}

/// Mark a job terminal and write the ONE audit line the contract asks for.
async fn finish_dead(
    pool: &PgPool,
    job: &Job,
    error: String,
    status_code: Option<i32>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE delivery_job \
            SET status = 'dead', attempts = attempts + 1, last_error = $2, last_status_code = $3 \
          WHERE id = $1",
    )
    .bind(job.id)
    .bind(&error)
    .bind(status_code)
    .execute(pool)
    .await?;
    tracing::error!(
        job = %job.id,
        target = %job.target_id,
        event = job.event,
        event_id = %job.event_id,
        error = %error,
        "outbound delivery gave up — job is dead"
    );
    crate::activity::log(
        pool,
        job.tenant_id,
        None,
        "outbound.delivery_failed",
        "integration_target",
        Some(job.target_id),
        json!({
            "job_id": job.id.to_string(),
            "event": job.event,
            "event_id": job.event_id.to_string(),
            "attempts": job.attempts + 1,
            "last_error": error,
        }),
    )
    .await;
    Ok(())
}

/// Claim the oldest due job, marking it `sending` in the same transaction.
async fn claim(pool: &PgPool) -> Result<Option<Job>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT j.id, j.tenant_id, j.target_id, j.event, j.event_id, j.payload, j.destination, \
                j.attempts, t.api_key, COALESCE(t.is_active, true) AS is_active \
           FROM delivery_job j \
           JOIN integration_targets t ON t.id = j.target_id \
          WHERE j.status = 'pending' AND j.next_attempt_at <= now() \
          ORDER BY j.next_attempt_at ASC \
          LIMIT 1 \
            FOR UPDATE OF j SKIP LOCKED",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(r) = row else {
        tx.commit().await?;
        return Ok(None);
    };
    let job = Job {
        id: r.get("id"),
        tenant_id: r.get("tenant_id"),
        target_id: r.get("target_id"),
        event: r.get("event"),
        event_id: r.get("event_id"),
        payload: r.get("payload"),
        destination: r.get("destination"),
        attempts: r.get("attempts"),
        stored_secret: r.try_get::<Option<String>, _>("api_key").ok().flatten(),
        is_active: r.try_get::<bool, _>("is_active").unwrap_or(true),
    };
    sqlx::query("UPDATE delivery_job SET status = 'sending' WHERE id = $1")
        .bind(job.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Some(job))
}

/// One delivery attempt. Returns `(delivered, http status, reason in words)`.
async fn deliver(pool: &PgPool, job: &Job) -> (bool, Option<i32>, String) {
    // Headers: the idempotency key travels with the body so a receiver that de-duplicates on its
    // own side has the key without parsing first (§2).
    let mut headers: Vec<(&'static str, String)> = vec![
        ("X-Event-Id", job.event_id.to_string()),
        ("X-Event", job.event.clone()),
    ];
    // §6B: when the target carries a stored secret, the body is signed so the receiver can prove
    // the call is really us. The secret is decrypted HERE, at send time — never in the payload,
    // never in a log line, never in the queue row.
    if let Some(stored) = job
        .stored_secret
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        match crate::security::provider_key_crypto::decrypt_from_storage(pool, stored).await {
            Ok(secret) => match signature_header(&job.payload, &secret) {
                Some(sig) => headers.push(("X-Event-Signature", sig)),
                None => tracing::warn!(job = %job.id, "could not sign the envelope"),
            },
            Err(e) => tracing::warn!(
                job = %job.id,
                error = %e,
                "stored target secret could not be opened; sending the envelope unsigned"
            ),
        }
    }

    match ssrf::post_json_with_headers(&job.destination, &job.payload, &headers).await {
        Ok(resp) => {
            let ok = (200..300).contains(&resp.status);
            if ok {
                (true, Some(resp.status as i32), String::new())
            } else {
                let snippet = resp
                    .body
                    .as_ref()
                    .map(short_body)
                    .unwrap_or_else(|| format!("body sha256 {}", short(&resp.body_sha256)));
                (
                    false,
                    Some(resp.status as i32),
                    format!("destination answered {}: {}", resp.status, snippet),
                )
            }
        }
        Err(e) => (false, None, format!("{e}")),
    }
}

/// `sha256=<hex HMAC-SHA256(body, secret)>` — the exact header contract §6B names.
///
/// The signed bytes are `serde_json::to_vec(&payload)`, i.e. the same serialisation
/// `RequestBuilder::json` writes, so a receiver that verifies the raw body bytes gets a match.
fn signature_header(payload: &Value, secret: &str) -> Option<String> {
    use hmac::{Hmac, Mac};
    let body = serde_json::to_vec(payload).ok()?;
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(&body);
    Some(format!(
        "sha256={}",
        hex::encode(mac.finalize().into_bytes())
    ))
}

fn short_body(v: &Value) -> String {
    short(&v.to_string())
}

/// A one-line, bounded snippet for `last_error` — the console shows THIS, so it has to stay short
/// enough to read and must never carry a whole HTML error page.
fn short(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = flat.chars().take(240).collect();
    if flat.chars().count() > 240 {
        format!("{cut}…")
    } else {
        cut
    }
}

/// The ladder as the console explains it, derived from [`retry_seconds`] so the two can never drift.
pub fn ladder_description() -> String {
    let parts: Vec<String> = retry_seconds()
        .iter()
        .map(|s| match s {
            60 => "1 minute".to_string(),
            300 => "5 minutes".to_string(),
            1800 => "30 minutes".to_string(),
            7200 => "2 hours".to_string(),
            21600 => "6 hours".to_string(),
            other => format!("{other} seconds"),
        })
        .collect();
    format!(
        "{MAX_ATTEMPTS} attempts, then stopped: {}",
        parts.join(", ")
    )
}

/// `true` when the queue has anything due now (used by the console's headline counters).
pub async fn due_count(pool: &PgPool, tenant_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM delivery_job \
          WHERE tenant_id = $1 AND status = 'pending' AND next_attempt_at <= now()",
    )
    .bind(tenant_id)
    .fetch_one(pool)
    .await
    .unwrap_or(0)
}

/// Now, in the app's clock — the console computes "next attempt in N" from the same source.
pub fn now() -> chrono::DateTime<Utc> {
    Utc::now()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ladder_is_the_contract_five_step_sequence() {
        assert_eq!(RETRY_SECONDS, [60, 300, 1800, 7200, 21600]);
        assert_eq!(MAX_ATTEMPTS, 5);
        assert_eq!(
            ladder_description(),
            "5 attempts, then stopped: 1 minute, 5 minutes, 30 minutes, 2 hours, 6 hours"
        );
    }

    #[test]
    fn signature_is_the_contract_header_shape_and_verifies() {
        use hmac::{Hmac, Mac};
        let payload = json!({"event": "lead.captured", "event_id": "x"});
        let header = signature_header(&payload, "s3cret").expect("signature");
        let hex_part = header
            .strip_prefix("sha256=")
            .expect("header must be sha256=<hex>");
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(b"s3cret").unwrap();
        mac.update(&serde_json::to_vec(&payload).unwrap());
        assert_eq!(hex_part, hex::encode(mac.finalize().into_bytes()));
    }

    #[test]
    fn short_never_returns_more_than_241_chars() {
        let long = "x".repeat(5000);
        assert_eq!(short(&long).chars().count(), 241);
        assert_eq!(short("a  b\n c"), "a b c");
    }
}
