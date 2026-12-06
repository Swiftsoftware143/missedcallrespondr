//! Fleet-standard sign-in lockout (kanban t_11498084, parent t_3c249820).
//!
//! THE STANDARD, identical in every SwiftSoftware app — do not invent numbers here:
//!
//!   1. failed attempts are counted per ACCOUNT (lower-cased email) **and** per IP;
//!   2. 5 failures inside 15 minutes lock the key, and the lock ESCALATES
//!      15 min → 30 min → 60 min (capped) as the attacker keeps trying after it expires;
//!   3. the refusal is the plain-language fleet sentence, carrying the minutes left;
//!   4. a correct password during the lock is refused too — the window is the only way out
//!      (besides a completed password reset, which clears the rows);
//!   5. the counter lives in Postgres. An in-process `HashMap` forgets every failure on the
//!      next deploy, which is precisely when a bot retries.
//!
//! WHY BOTH KEYS. Per-IP alone lets one bot spray one password across 10 000 accounts (each
//! account sees one failure). Per-account alone lets a single address keep hammering a
//! thousand different accounts (each address sees one failure). Only the pair covers both.
//!
//! THE LOCK IS DERIVED, NEVER STORED. The answer is computed from the rows
//! (`count >= 5 inside the trailing window`), so expiry needs no sweeper and cannot drift
//! from the data. Rows are pruned opportunistically at 24 h.
//!
//! WHAT THE LOCK MAY SAY. Nothing about the account: the check runs BEFORE the user lookup,
//! so a real and a non-existent address get the same status, the same body and the same
//! timing — this module must never become an account-existence oracle.

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Failures allowed inside the window before the key locks.
pub const LIMIT: i64 = 5;
/// The trailing window the failures are counted over.
pub const WINDOW_MINUTES: i64 = 15;
/// How far back the escalation counter looks (5 more failures in here → the next tier).
pub const ESCALATION_WINDOW_HOURS: i64 = 2;
/// The lock duration per escalation tier — 15, then 30, then 60. Capped at the last entry.
pub const LOCK_MINUTES: [i64; 3] = [15, 30, 60];

/// Failures for the ACCOUNT key, plus when the newest one landed (the instant the clock
/// starts) and how many sit inside the escalation window. `$1` = key, `$2` = route.
const ACCOUNT_SQL: &str = r#"
SELECT
    (SELECT count(*) FROM login_attempts
      WHERE email_lower = $1 AND route = $2 AND success = false
        AND attempted_at > now() - interval '15 minutes')                    AS recent,
    (SELECT count(*) FROM login_attempts
      WHERE email_lower = $1 AND route = $2 AND success = false
        AND attempted_at > now() - interval '2 hours')                       AS older,
    (SELECT max(attempted_at) FROM login_attempts
      WHERE email_lower = $1 AND route = $2 AND success = false
        AND attempted_at > now() - interval '15 minutes')                    AS newest_at
"#;

/// The same three figures for the ADDRESS key.
const ADDRESS_SQL: &str = r#"
SELECT
    (SELECT count(*) FROM login_attempts
      WHERE ip = $1 AND route = $2 AND success = false
        AND attempted_at > now() - interval '15 minutes')                    AS recent,
    (SELECT count(*) FROM login_attempts
      WHERE ip = $1 AND route = $2 AND success = false
        AND attempted_at > now() - interval '2 hours')                       AS older,
    (SELECT max(attempted_at) FROM login_attempts
      WHERE ip = $1 AND route = $2 AND success = false
        AND attempted_at > now() - interval '15 minutes')                    AS newest_at
"#;

/// What one key currently answers.
#[derive(Debug, Clone, Copy)]
pub struct LockState {
    /// Seconds until the key may be retried; `None` when it is not locked.
    pub locked_for: Option<u64>,
    /// Failures inside the trailing window for the ACCOUNT key (0 when free).
    pub recent: i64,
    /// Minutes of the tier in force (0 when not locked) — carried into the audit line.
    pub lock_minutes: i64,
}

impl LockState {
    const FREE: LockState = LockState {
        locked_for: None,
        recent: 0,
        lock_minutes: 0,
    };
}

/// One tier: `recent` failures inside the window → the lock length, measured from the newest
/// failure. Escalation is read off `older` (the trailing 2 h), so the tier survives the
/// window expiring — that is what makes 15 → 30 → 60 possible at all.
fn derive(recent: i64, older: i64, newest_at: Option<DateTime<Utc>>) -> LockState {
    if recent < LIMIT {
        return LockState {
            recent,
            ..LockState::FREE
        };
    }
    let tier = ((older.max(LIMIT) - 1) / LIMIT + 1).clamp(1, LOCK_MINUTES.len() as i64);
    let minutes = LOCK_MINUTES[(tier - 1) as usize];
    // `newest_at` cannot be NULL while `recent >= LIMIT`, but a clock skew must not panic.
    let started = newest_at.unwrap_or_else(Utc::now);
    let left = (started + chrono::Duration::minutes(minutes) - Utc::now())
        .num_seconds()
        .max(0) as u64;
    if left == 0 {
        LockState {
            recent,
            ..LockState::FREE
        }
    } else {
        LockState {
            locked_for: Some(left),
            recent,
            lock_minutes: minutes,
        }
    }
}

async fn bucket(
    pool: &PgPool,
    sql: &str,
    key: &str,
    route: &str,
) -> Result<LockState, sqlx::Error> {
    let row = sqlx::query(sql)
        .bind(key)
        .bind(route)
        .fetch_one(pool)
        .await?;
    let recent: i64 = row.try_get("recent")?;
    let older: i64 = row.try_get("older")?;
    let newest_at: Option<DateTime<Utc>> = row.try_get("newest_at")?;
    Ok(derive(recent, older, newest_at))
}

/// Is this account, or this address, locked right now? The stricter of the two answers — and
/// the account one wins the detail fields because it is the one the customer can act on.
pub async fn state(
    pool: &PgPool,
    email_lower: &str,
    ip: &str,
    route: &str,
) -> Result<LockState, sqlx::Error> {
    let by_account = bucket(pool, ACCOUNT_SQL, email_lower, route).await?;
    let by_address = bucket(pool, ADDRESS_SQL, ip, route).await?;
    let left = match (by_account.locked_for, by_address.locked_for) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    let minutes = if left == by_account.locked_for {
        by_account.lock_minutes
    } else {
        by_address.lock_minutes
    };
    Ok(LockState {
        locked_for: left,
        recent: by_account.recent.max(by_address.recent),
        lock_minutes: minutes,
    })
}

/// Record one non-authenticating attempt, then answer with the state it produced.
///
/// Callers record ONLY while the key is free: a request refused by the lock must not add a row
/// (otherwise hammering would extend the lock forever and the tiers would rocket).
pub async fn record_failure(
    pool: &PgPool,
    email_lower: &str,
    ip: &str,
    route: &str,
) -> Result<LockState, sqlx::Error> {
    sqlx::query(
        "INSERT INTO login_attempts (email_lower, ip, route, success) VALUES ($1, $2, $3, false)",
    )
    .bind(email_lower)
    .bind(ip)
    .bind(route)
    .execute(pool)
    .await?;
    // Opportunistic prune (> 24 h). Cheap: `idx_login_attempts_age` exists for exactly this,
    // and it is the reason no cron is needed to keep the table bounded.
    sqlx::query("DELETE FROM login_attempts WHERE attempted_at < now() - interval '24 hours'")
        .execute(pool)
        .await
        .ok();
    state(pool, email_lower, ip, route).await
}

/// A successful sign-in clears the ACCOUNT's failures for that route (a customer who mistyped
/// twice inside the window is not left counting down). The ADDRESS rows are deliberately NOT
/// cleared: a valid account must never be usable as a reset button for a spray counter.
pub async fn clear_account(pool: &PgPool, email_lower: &str, route: &str) {
    sqlx::query("DELETE FROM login_attempts WHERE email_lower = $1 AND route = $2")
        .bind(email_lower)
        .bind(route)
        .execute(pool)
        .await
        .ok();
}

/// A COMPLETED password reset is the other way out of the lock (the standard names it): the
/// customer has just proved control of the mailbox and chosen a new password.
pub async fn clear_after_reset(pool: &PgPool, user_id: Uuid) {
    sqlx::query(
        "DELETE FROM login_attempts \
          WHERE email_lower IN (SELECT lower(email) FROM users WHERE id = $1)",
    )
    .bind(user_id)
    .execute(pool)
    .await
    .ok();
}

/// The audit fingerprint of an address: never the raw value, per the standard.
fn fingerprint(email_lower: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(email_lower.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Everything the audit line needs about WHO was locked and on WHICH door. A struct rather than
/// eight positional arguments: the call sites read as one sentence and the compiler catches a
/// swapped id.
pub struct LockSubject<'a> {
    pub tenant_id: Uuid,
    pub user_id: Uuid,
    pub email_lower: &'a str,
    pub ip: &'a str,
    pub route: &'a str,
}

/// ONE line per lock in the app's own audit stream (`activity_log`), written at the moment the
/// threshold is crossed — not on every refused request.
///
/// `tenant_id` is required by the table (and FK-bound), so this is only called when the address
/// belongs to a real account. A lock on an unknown address has no audit stream to write to; it
/// is answered identically and logged on the tracing stream instead — never made observable.
pub async fn audit_lock(
    pool: &PgPool,
    subject: &LockSubject<'_>,
    failures: i64,
    lock_minutes: i64,
) -> Result<(), sqlx::Error> {
    let action = match subject.route {
        "reset" => "password_reset_request_locked",
        _ => "signin_locked",
    };
    let metadata = serde_json::json!({
        "action": action,
        "email_sha256": fingerprint(subject.email_lower),
        "ip": subject.ip,
        "failures": failures,
        "lock_minutes": lock_minutes,
    });
    sqlx::query(
        "INSERT INTO activity_log \
             (id, tenant_id, user_id, action, entity_type, entity_id, metadata) \
         VALUES (gen_random_uuid(), $1, $2, $3, 'user', $2, $4)",
    )
    .bind(subject.tenant_id)
    .bind(subject.user_id)
    .bind(action)
    .bind(metadata)
    .execute(pool)
    .await?;
    Ok(())
}
