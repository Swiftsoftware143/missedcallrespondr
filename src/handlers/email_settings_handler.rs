//! Admin surface for this app's SYSTEM mail (kanban t_6d575da6).
//!
//!   GET  /api/v1/admin/email-config        — current config, secrets masked; source named
//!   PUT  /api/v1/admin/email-config        — save (a masked secret never clobbers the stored one)
//!   POST /api/v1/admin/email-config/test   — send a real message, return the provider's true answer
//!
//! Mirrors the fleet's panel slot (FunnelSwift's `/api/v1/admin/email-config`, IncentiveSwift's
//! `/api/v1/admin/email-settings`) so the same trade is manageable from the admin panel instead of
//! by editing `/etc/swift/env/missedcall.env`. The `/api/v1/admin/*` prefix is already
//! platform-admin only at the middleware, so these routes inherit that gate.
//!
//! Every response names WHERE the live config came from (`source`: `db` | `env` | `none`): the
//! env file is a stopgap and a panel that cannot tell the two apart would hide it.

use axum::{
    extract::{Extension, Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

use crate::config::Claims;
use crate::email_provider;
use crate::error::AppError;
use crate::state::AppState;

/// What the panel shows in place of a stored secret.
const MASK: &str = "••••••••";

fn is_masked(v: &str) -> bool {
    let t = v.trim();
    !t.is_empty() && t.chars().all(|c| c == '•' || c == '*')
}

/// The `admin_settings.email` row as stored, or `{}` when there is none.
async fn stored_row(state: &AppState) -> Result<Value, AppError> {
    let value: Option<Value> =
        sqlx::query_scalar("SELECT value FROM admin_settings WHERE key = $1")
            .bind(email_provider::ADMIN_KEY)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| {
                AppError::Internal(format!(
                    "could not read admin_settings.{}: {e}",
                    email_provider::ADMIN_KEY
                ))
            })?;
    Ok(value.filter(Value::is_object).unwrap_or_else(|| json!({})))
}

/// The env fallback, reported WITHOUT the credential: which host, which From, and whether a key is
/// present at all. An operator sees what is live without a secret ever leaving the process.
fn env_report() -> Value {
    match email_provider::from_env() {
        None => json!({"present": false}),
        Some(cfg) => json!({
            "present": true,
            "provider": cfg.provider,
            "api_url": cfg.api_url,
            "from_address": cfg.from_address,
            "from_name": cfg.from_name,
            "api_key_set": !cfg.api_key.is_empty(),
        }),
    }
}

/// GET /api/v1/admin/email-config — global (system mail) provider config, secrets masked.
pub async fn get_email_config(State(state): State<AppState>) -> Json<Value> {
    let stored = stored_row(&state).await.unwrap_or_else(|_| json!({}));
    let live = email_provider::resolve(&state.pool).await;
    let last_send: Option<Value> =
        sqlx::query_scalar("SELECT value FROM admin_settings WHERE key = $1")
            .bind(email_provider::LAST_SEND_KEY)
            .fetch_optional(&state.pool)
            .await
            .unwrap_or(None);

    let mut config = stored.clone();
    if let Some(obj) = config.as_object_mut() {
        for secret in email_provider::CONFIG_SECRET_FIELDS {
            if obj.contains_key(secret) {
                let set = obj
                    .get(secret)
                    .and_then(|v| v.as_str())
                    .map(|s| !s.is_empty())
                    .unwrap_or(false);
                obj.insert(secret.into(), json!(if set { MASK } else { "" }));
                obj.insert(format!("{secret}_set"), json!(set));
            }
        }
    }

    Json(json!({
        "config": config,
        "stored": stored.as_object().map(|o| !o.is_empty()).unwrap_or(false),
        // At-rest posture of the stored credential (the rule CoreSwift's panel set, kanban
        // t_d1fcda7e): `config.api_key_set` says there is a credential the SEND path can use, while
        // `sealed` says whether the DATABASE holds it encrypted. The two differ only between a write
        // made outside this panel (a manual SQL write, a restored dump, a rotation tool) and the next
        // restart, whose boot backfill (`seal_legacy_config_secrets`) seals the row. The panel prints
        // this instead of asserting "credentials are stored sealed", so "saved" is never read as
        // "encrypted" — measured 2026-10-16: the live `smtp_password` was plaintext while the panel
        // said sealed, until the boot backfill shipped.
        "sealed": email_provider::stored_credential_sealed(&stored),
        "credential_present": email_provider::stored_credential_present(&stored),
        "configured": live.is_some(),
        "provider": live.as_ref().map(|c| c.provider.clone()).unwrap_or_default(),
        "source": live.as_ref().map(|c| c.source).unwrap_or("none"),
        "env_fallback": env_report(),
        "last_send": last_send.unwrap_or_else(|| json!({"present": false})),
        "providers": email_provider::available(),
    }))
}

/// PUT /api/v1/admin/email-config — save the global system-mail provider.
///
/// A masked secret coming back from the UI never overwrites the stored one; the credential is
/// SEALED before it reaches the database (kanban t_a794cb09 — this row is where the fleet's Mailgun
/// key lives, and a dump must not hand out a working key). The provider must be one this app's
/// transport can actually deliver through, so a save can never select a dead arm.
pub async fn update_email_config(
    State(state): State<AppState>,
    Json(mut body): Json<Value>,
) -> Result<Json<Value>, AppError> {
    let existing = stored_row(&state).await?;

    let obj = body
        .as_object_mut()
        .ok_or_else(|| AppError::BadRequest("Expected a JSON object".to_string()))?;

    for secret in email_provider::CONFIG_SECRET_FIELDS {
        let incoming = obj.get(secret).and_then(|v| v.as_str()).unwrap_or("");
        if is_masked(incoming) {
            let kept = existing.get(secret).cloned().unwrap_or_else(|| json!(""));
            obj.insert(secret.to_string(), kept);
        }
        obj.remove(&format!("{secret}_set"));
    }

    // MERGE over the stored row — never a full replace.
    //
    // The panel's save action omits every field the operator left blank, so a replace-style PUT
    // DROPPED `api_url`/`from_address` and left the row incomplete; measured while building this
    // card's proof: saving only a (bad) `api_key` made the row unconfigured, the sender silently
    // fell back to the `EMAIL_*` environment, and the "bad key" control came back 2xx — i.e. the
    // save looked like it worked while the stored credential was never used. Merging keeps the
    // stored transport; an explicit `""` still CLEARS a field, so nothing becomes unreachable.
    let mut merged = existing.as_object().cloned().unwrap_or_default();
    if let Some(incoming) = body.as_object() {
        for (k, v) in incoming {
            merged.insert(k.clone(), v.clone());
        }
    }
    let mut body = Value::Object(merged);

    // The operator-alert destination lives in this same row (2026-11-09) but is NOT a credential and
    // carries no `<field>_set` marker. The merge above already KEEPS a stored address when the client
    // omits the field, so any other panel or script that saves provider credentials cannot wipe where
    // plan-request alerts go; an explicit empty string still clears it. Kept LOOSER than any mailer:
    // refuse only what could never be a destination, so a valid address is never refused here.
    if let Some(addr) = body.get("operator_alert_email").and_then(|v| v.as_str()) {
        let addr = addr.trim();
        if !addr.is_empty()
            && (addr.contains(char::is_whitespace)
                || !addr.contains('@')
                || addr.starts_with('@')
                || addr.ends_with('@'))
        {
            return Err(AppError::BadRequest(
                "operator_alert_email: that is not an email address".to_string(),
            ));
        }
    }

    if let Some(p) = body.get("provider").and_then(|v| v.as_str()) {
        let p = p.trim().to_ascii_lowercase();
        if !p.is_empty()
            && !email_provider::available()
                .iter()
                .any(|v| v.get("value").and_then(|x| x.as_str()) == Some(p.as_str()))
        {
            return Err(AppError::BadRequest(format!(
                "Unknown email provider '{p}'. Choose one of the values served by GET /api/v1/admin/email-config."
            )));
        }
    }

    email_provider::seal_config_secrets(&state.pool, &mut body)
        .await
        .map_err(|e| AppError::Internal(format!("Failed to seal email credentials: {e}")))?;

    sqlx::query(
        "INSERT INTO admin_settings (key, value, description, updated_at)
         VALUES ($1, $2::jsonb, 'Global system email provider (admin-editable)', NOW())
         ON CONFLICT (key) DO UPDATE SET value = $2::jsonb, updated_at = NOW()",
    )
    .bind(email_provider::ADMIN_KEY)
    .bind(body.to_string())
    .execute(&state.pool)
    .await
    .map_err(|e| AppError::Internal(format!("Failed to save email config: {e}")))?;

    let provider = body
        .get("provider")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    tracing::info!("admin email-config saved (provider={provider:?})");

    Ok(Json(json!({
        "success": true,
        "provider": provider,
        "configured": email_provider::resolve(&state.pool).await.is_some(),
    })))
}

/// POST /api/v1/admin/email-config/test — send a real message and return the provider's true
/// response (used by the "Send test email" button), so "it saved" and "it can send" are two
/// different answers.
/// Optional explicit recipient for the "Send test email" button: `POST …/email-config/test?to=<addr>`.
///
/// Absent, the test goes to the signed-in admin's own address — behaviour unchanged. Added
/// 2026-10-10 (test-mail-hygiene): an automated fleet probe must be able to aim the test at a
/// disposable mailbox, because otherwise every probe run mails whatever inbox the admin owns.
#[derive(Deserialize)]
pub struct TestRecipientQuery {
    pub to: Option<String>,
}

pub async fn test_email_config(
    State(state): State<AppState>,
    Query(q): Query<TestRecipientQuery>,
    Extension(claims): Extension<Claims>,
) -> Json<Value> {
    let Some(cfg) = email_provider::resolve(&state.pool).await else {
        return Json(json!({
            "success": false,
            "source": "none",
            "detail": "No email provider configured — save provider + credentials first, or set EMAIL_API_URL/EMAIL_API_KEY/EMAIL_FROM."
        }));
    };

    // A test press must NEVER guess a recipient (test-mail-hygiene). This arm used to fall back to a
    // hardcoded owner address, so a press from a session carrying no email mailed the owner directly.
    // Refuse and name the two ways to give it one.
    let to = match q.to.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(explicit) => explicit.to_string(),
        None if claims.email.trim().is_empty() => {
            return Json(json!({
                "success": false,
                "source": "none",
                "detail": "No recipient: this session carries no email address. Pass ?to=<address> (a test inbox), or sign in with an account that has one — this route will not guess an address."
            }));
        }
        None => claims.email.clone(),
    };

    // An address no mail system could deliver must never reach the provider from here: the send
    // would leave this domain as a hard bounce, which is the one thing a "does sending work?"
    // button must not do. Refused in the SAME shape every other refusal on this route uses
    // (`success:false` + `detail`), so the panel prints one sentence and sends nothing.
    if let Err(reason) = crate::security::email_addr::check_lead_address(&to) {
        return Json(json!({
            "success": false,
            "source": "invalid",
            "detail": format!(
                "'{}' is not an address that can receive mail — {}.",
                to,
                reason.trim_start_matches("email:").trim()
            )
        }));
    }

    let subject = "MissedCall Respondr system email test";
    let text = "This is a test of the MissedCall Respondr system email provider.\n\nIf you received it, sending works.\n\n- MissedCall Respondr";
    let result = email_provider::deliver(&cfg, &to, subject, text, None).await;
    // `deliver` answers Ok("suppressed: …") for a reserved/harness recipient — it deliberately
    // attempts nothing — so Ok alone is not a delivery. Record BOTH the outcome and the withheld
    // distinction onto the same panel-visible line a real customer mail writes, or the operator
    // reads a stale "accepted" for a press that never left the box.
    let withheld = result
        .as_deref()
        .map(|r| r.starts_with("suppressed"))
        .unwrap_or(false);
    let detail = if withheld {
        format!(
            "withheld: '{to}' is a reserved test address, so nothing was sent (no provider request)"
        )
    } else {
        match &result {
            Ok(receipt) => receipt.clone(),
            Err(e) => e.clone(),
        }
    };
    crate::email::record_last_send(
        &state.pool,
        "test",
        &to,
        &cfg.provider,
        subject,
        &if withheld {
            Err(detail.clone())
        } else {
            result.clone()
        },
    )
    .await;

    match result {
        Ok(receipt) => {
            tracing::info!(
                "email.test: provider={} source={} to={to} receipt={receipt:?}",
                cfg.provider,
                cfg.source
            );
            if withheld {
                return Json(json!({
                    "success": false,
                    "withheld": true,
                    "provider": cfg.provider,
                    "source": cfg.source,
                    "to": to,
                    "status": receipt,
                    "detail": detail,
                }));
            }
            Json(json!({
                "success": true,
                "provider": cfg.provider,
                "source": cfg.source,
                "to": to,
                "status": receipt,
                "detail": format!("{} accepted the message", cfg.provider),
            }))
        }
        Err(e) => {
            tracing::error!(
                "email.test: provider={} source={} to={to} FAILED: {e}",
                cfg.provider,
                cfg.source
            );
            Json(json!({
                "success": false,
                "provider": cfg.provider,
                "source": cfg.source,
                "to": to,
                "detail": e,
            }))
        }
    }
}

/// `GET /api/v1/admin/email-log` — the last 50 transactional sends this installation attempted,
/// newest first (migration 000040).
///
/// The panel's `last_send` field answers "what happened to the MOST RECENT message?" and is
/// overwritten by the next mail — so a credentials mail the provider refused at signup disappeared
/// the moment any later send succeeded, and "did this customer ever get their password?" had no
/// answer. This is the history behind that one-line status: `withheld` = nothing was attempted
/// (reserved/harness recipient), `failed` = the transport refused it, `sent` = the provider
/// accepted it. Platform-admin only, inherited from the `/api/v1/admin/*` prefix.
///
/// THE `withheld` ROWS ARE MOSTLY NOT IN THE LIST (2026-10-23). Every fleet probe signup writes one, so
/// the tail was 49/50 harness addresses when measured live on this app — the history could not answer the
/// question it exists for ("did this customer ever get their password?") because real attempts had been
/// pushed out of the window by rows that were never sends. The tail now lists real attempts only, and
/// `withheld_7d` counts the harness rows that are not shown, so nothing is silently dropped.
///
/// A DO-NOT-MAIL REFUSAL IS NOT A PROBE (2026-11-23). The exclusion above was written as
/// `status <> 'withheld'`, which also hid the refusals the compliance gate produces for a REAL
/// recipient: a customer who clicked the unsubscribe link, or one the operator watched hard-bounce
/// (a hard bounce lands on the list by itself). Measured live before this change: those rows existed in
/// `email_send_log` with detail `withheld: do-not-mail list: …`, were counted into `withheld_7d`, and
/// the panel's own sentence told the operator the whole withheld bucket was reserved test addresses and
/// "none of them were attempts" — i.e. the one refusal a person must act on was the one the screen
/// explained away. The tail now INCLUDES them, `opt_out_7d` counts them separately, and `withheld_7d`
/// keeps its old meaning (reserved/harness rows, which really are not attempts).
pub async fn email_log(State(state): State<AppState>) -> Json<Value> {
    let rows = sqlx::query(
        "SELECT to_email, template, provider, status, detail, created_at \
         FROM email_send_log \
         WHERE status <> 'withheld' OR detail LIKE 'withheld: do-not-mail list:%' \
         ORDER BY created_at DESC LIMIT 50",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();
    let withheld: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM email_send_log \
          WHERE status = 'withheld' \
            AND detail NOT LIKE 'withheld: do-not-mail list:%' \
            AND created_at > NOW() - INTERVAL '7 days'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);
    let opt_out: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM email_send_log \
          WHERE status = 'withheld' \
            AND detail LIKE 'withheld: do-not-mail list:%' \
            AND created_at > NOW() - INTERVAL '7 days'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0);
    let sends: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "to": r.get::<String, _>("to_email"),
                "template": r.get::<Option<String>, _>("template"),
                "provider": r.get::<Option<String>, _>("provider"),
                "status": r.get::<String, _>("status"),
                "detail": r.get::<Option<String>, _>("detail"),
                "at": r.get::<chrono::DateTime<chrono::Utc>, _>("created_at").to_rfc3339(),
            })
        })
        .collect();
    Json(json!({ "sends": sends, "withheld_7d": withheld, "opt_out_7d": opt_out }))
}

/// `POST /api/v1/admin/email-log/send-reset` — the operator's "this customer never got in" action.
///
/// The history above answers *what left the box*; it gave the operator nothing to DO when a customer
/// says the credentials mail never arrived. Telling that customer to use "forgot password" cannot
/// work — a customer who receives no mail from this app cannot complete that flow either. This issues
/// a fresh reset link for the account behind the address the operator clicked and sends the app's own
/// `password_reset` template through the same sender the public flow uses, so branding, templates and
/// the reserved-address withhold all behave identically.
///
/// Parity with the arms FunnelSwift, ADASwift and IncentiveSwift shipped on 2026-10-31.
/// Body: `{"email": "<address>"}`. Every arm that is not a server fault answers 200 with a plain
/// sentence; `sent` is true only when the provider hand-off actually happened.
#[derive(Debug, Deserialize)]
pub struct SendResetForLogRequest {
    pub email: String,
}

pub async fn send_reset_for_log(
    State(state): State<AppState>,
    Json(req): Json<SendResetForLogRequest>,
) -> Result<Json<Value>, AppError> {
    let wanted = req.email.trim().to_lowercase();
    if wanted.is_empty() {
        return Err(AppError::Unprocessable(
            "An email address is required.".to_string(),
        ));
    }

    // The USER the address belongs to, read by the same key the public forgot-password arm uses.
    let found = sqlx::query(
        "SELECT id, tenant_id, email, coalesce(name, '') AS name FROM users WHERE lower(email) = $1",
    )
    .bind(&wanted)
    .fetch_optional(&state.pool)
    .await?;
    let Some(row) = found else {
        return Ok(Json(json!({
            "sent": false,
            "reason": "no_account",
            "message": "No account uses that address, so there is nobody to send sign-in help to.",
        })));
    };
    let user_id: uuid::Uuid = row.get("id");
    let tenant_id: uuid::Uuid = row.get("tenant_id");
    let to: String = row.get("email");
    let name: String = row.get("name");

    // The SAME lifetime the public flow issues (24 h on this app), so an operator-issued link and a
    // self-service one are interchangeable, and the earlier link is retired so only one is live.
    let token = uuid::Uuid::new_v4().to_string();
    let expires_at = chrono::Utc::now() + chrono::Duration::hours(24);
    sqlx::query("UPDATE password_resets SET used = true WHERE user_id = $1 AND used = false")
        .bind(user_id)
        .execute(&state.pool)
        .await
        .ok();
    // `tenant_id` is NOT NULL (migration 000097); this flow already resolved the account above.
    sqlx::query(
        "INSERT INTO password_resets (user_id, token, expires_at, tenant_id) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(user_id)
    // The DIGEST, for the same reason the public flow stores it (security::reset_token).
    .bind(crate::security::reset_token::hash(&token))
    .bind(expires_at)
    .bind(tenant_id)
    .execute(&state.pool)
    .await?;

    // The OUTCOME, not `Ok`: `send_email_request` reports a deliberately-withheld message as a
    // non-send, and the panel must not tell the operator "on its way" for mail that never left.
    // The sender withholds for a reserved address AND for an address on the do-not-mail list, so
    // the reason is read back from the send itself rather than guessed from the address (2026-11-22).
    let vars = json!({
        "name": if name.trim().is_empty() { "there" } else { name.trim() },
        "token": token,
        "app_url": "https://app.missedcallrespondr.com",
    });
    let attempt = crate::email::send_template_email_outcome(
        &state.pool,
        tenant_id,
        &to,
        "password_reset",
        &vars,
    )
    .await;

    match attempt {
        Ok(crate::email::SendOutcome::Withheld { code, reason }) => Ok(Json(json!({
            "sent": false,
            "withheld": true,
            "reason": code,
            "message": format!(
                "{to} cannot receive this mail ({reason}), so nothing was sent. A fresh reset link was still issued for it."
            ),
        }))),
        Ok(crate::email::SendOutcome::Queued) => Ok(Json(json!({
            "sent": true,
            "message": format!("A fresh reset link is on its way to {to}."),
        }))),
        Err(e) => Ok(Json(json!({
            "sent": false,
            "reason": "send_failed",
            "message": format!(
                "The provider refused the message: {}",
                e.chars().take(200).collect::<String>()
            ),
        }))),
    }
}
