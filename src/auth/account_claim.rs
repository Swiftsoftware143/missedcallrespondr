//! ONE way in for a newly-created account (David's rule, 2026-12-14; bus seq 5597).
//!
//! Sign-up NEVER sets a password on the spot and NEVER emails a password. Every door that mints an
//! account (public signup, the FunnelSwift tag door, the paid-checkout webhook, the portfolio-sync
//! push, the affiliate provisioning receiver, the operator's "send login", a teammate invite and a
//! teammate re-issue) creates it with an UNKNOWABLE placeholder password nobody is told, leaves
//! `users.email_verified_at` NULL, and mails a SINGLE-USE "set your password" link through here:
//!
//!   * the token lives in `password_resets` as its SHA-256 digest — the raw value is only in the
//!     mail, so a database read can never replay a link;
//!   * it works ONCE: `POST /api/v1/auth/reset-password` spends it (`used = true, used_at = now()`)
//!     and writes the customer's chosen password hash in the same request;
//!   * it expires (7 days);
//!   * minting a new one retires any older live one, so exactly one claim link is live at a time;
//!   * spending it stamps `users.email_verified_at` — the ONLY thing that lets `login` accept the
//!     account. No link, no password, no account access.
//!
//! This module is the ONE minter of a claim token for this app. `affiliate_provision` already
//! mints-and-mails its own claim token inline (same `password_resets` table, same 7-day TTL, same
//! `account_claim` template) and is left exactly as it is.

use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::email::SendOutcome;

/// How long an account-claim link stays live (7 days — the same window the affiliate door mints).
pub const CLAIM_TTL_HOURS: i64 = 168;

/// The ONE template every claim mail renders (`send_inline` carries the link + expiry as a
/// fallback, and a tenant can override the copy in the Email panel).
pub const CLAIM_TEMPLATE: &str = "account_claim";

/// The public origin every claim link points at.
pub const APP_URL: &str = "https://app.missedcallrespondr.com";

/// A random 256-bit placeholder password.
///
/// `users.password_hash` is NOT NULL and the sign-in path needs a PHC string to verify against, so
/// a new account still carries a hash — of a value that is generated, hashed and then discarded in
/// the same breath. Nobody ever holds it and nothing ever mails it: the customer chooses their own
/// password through the single-use claim link. It is NOT a "temporary password".
pub fn unknown_password() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

/// The public link a claim mail carries (and an operator can hand over when no mail can leave).
pub fn claim_link(token: &str) -> String {
    format!("{APP_URL}/reset-password.html?token={token}")
}

/// Mint the account's single-use set-password token and return the RAW value. The row stores only
/// the digest; any still-unused link for this account is retired first.
pub async fn mint_token(
    pool: &PgPool,
    user_id: Uuid,
    tenant_id: Uuid,
) -> Result<String, sqlx::Error> {
    let token = Uuid::new_v4().to_string();
    let expires_at = chrono::Utc::now() + chrono::Duration::hours(CLAIM_TTL_HOURS);

    sqlx::query("UPDATE password_resets SET used = true, used_at = NOW() WHERE user_id = $1 AND used = false")
        .bind(user_id)
        .execute(pool)
        .await?;

    // `tenant_id` is NOT NULL and RLS-filled from the user on insert; writing it at issue time keeps
    // the row inside the account's own scope.
    sqlx::query(
        "INSERT INTO password_resets (user_id, token, expires_at, tenant_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(user_id)
    .bind(crate::security::reset_token::hash(&token))
    .bind(expires_at)
    .bind(tenant_id)
    .execute(pool)
    .await?;

    Ok(token)
}

/// What issuing a claim produced: the RAW token (for the mail and, when no mail can leave, for the
/// inviter/operator to hand over), whether the mail was ACCEPTED, and the sender's withholding
/// reason when it was withheld on purpose.
pub struct Claim {
    pub token: String,
    pub emailed: bool,
    pub withheld_code: Option<&'static str>,
    pub withheld_reason: Option<String>,
}

/// Mint the token AND mail the link. The token exists even when the mail does not (that is the
/// whole point of returning it): the account is real and its link is live in `password_resets`.
pub async fn issue(
    pool: &PgPool,
    tenant_id: Uuid,
    user_id: Uuid,
    email: &str,
    name: &str,
) -> Result<Claim, sqlx::Error> {
    let token = mint_token(pool, user_id, tenant_id).await?;
    let vars = json!({
        "name": name,
        "email": email,
        "token": token,
        "app_url": APP_URL,
    });
    match crate::email::send_template_email_outcome(pool, tenant_id, email, CLAIM_TEMPLATE, &vars)
        .await
    {
        Ok(SendOutcome::Queued) => Ok(Claim {
            token,
            emailed: true,
            withheld_code: None,
            withheld_reason: None,
        }),
        Ok(SendOutcome::Withheld { code, reason }) => {
            tracing::info!(
                event = "account_claim_withheld",
                %tenant_id,
                code,
                reason = %reason,
                "claim mail withheld: the address can never receive mail"
            );
            Ok(Claim {
                token,
                emailed: false,
                withheld_code: Some(code),
                withheld_reason: Some(reason),
            })
        }
        Err(e) => {
            tracing::error!(
                event = "account_claim_failed",
                %tenant_id,
                error = %e,
                "claim mail failed — the account exists and its claim link is live in password_resets"
            );
            Ok(Claim {
                token,
                emailed: false,
                withheld_code: None,
                withheld_reason: None,
            })
        }
    }
}

/// Mint a claim token AND mail it — the whole way in, in one call. Returns whether the mail left.
pub async fn mint_and_mail(
    pool: &PgPool,
    tenant_id: Uuid,
    user_id: Uuid,
    email: &str,
    name: &str,
) -> bool {
    match issue(pool, tenant_id, user_id, email, name).await {
        Ok(c) => c.emailed,
        Err(e) => {
            tracing::error!(
                event = "account_claim_mint_failed",
                %tenant_id,
                error = ?e,
                "claim token could not be written — the account exists but no claim mail can be sent"
            );
            false
        }
    }
}
