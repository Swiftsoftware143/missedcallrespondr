//! ONE writer for a self-serve account (design §3.1 rule 4, kanban t_1d08bd9a).
//!
//! Both doors that create an account — the public `POST /api/v1/auth/register` and the
//! fleet-internal `POST /api/v1/internal/provision-free-account` (FunnelSwift tag → free account) —
//! call [`create_account`]. Sharing ONE implementation is what makes the account a tag mints the
//! SAME shape the marketing signup mints: its own `tenants` row, an `account_owner` `users` row with
//! a password, and a real `tenant_plans` row on the in-app plan carrying the free tier's 50 starter
//! credits. That shape is what makes the minted account log-in-able and **upgradeable in place**:
//! the `tenant_plans` row is what `features::{plan_slug, resolve_limit, resolve_flag}` read, and the
//! `users` row is what `auth::handlers::login` authenticates.
//!
//! Before this module `auth::handlers::register` was the only writer of that shape. The deleted
//! `/api/v1/internal/tag-provision` handler built its own inserts against a hardcoded tenant id
//! (kanban t_c9669881) — the duplication the design forbids, and the reason the old handler could
//! file a lead into a tenant nobody could log into. [`create_account`] mints its OWN tenant and keys
//! everything off the caller's contact address, so no request can name a tenant to write into.
//!
//! The THIRD minting site is folded in too (kanban t_98cb7b36): the paid-checkout path
//! `handlers::checkout_handler::deliver_credentials` no longer writes its own `tenants`/`users`
//! INSERTs. Its account-less arm calls [`create_account`] with the plan the checkout SESSION was
//! opened for, so a buyer is never handed a workspace with no `tenant_plans` row — and, when the
//! session names no plan this app can resolve, it mints NOTHING and says so instead. Its two arms
//! for an address that already has a user (a password → `purchase_confirmed`; no password →
//! generate and mail) are unchanged: they mint nothing.
//!
//! [`unique_account_slug`] lives here, not beside either door: `tenants.slug` is UNIQUE and a slug
//! is the account writer's own business, so every door must derive one the same way.

use chrono::Utc;
use uuid::Uuid;

use crate::error::AppError;
use crate::state::AppState;

/// The first password the server mints when a signup supplies none (David's NAME + EMAIL model).
/// 16 chars of OS-RNG entropy; the glyph set drops look-alikes (`0O1lI`) so the emailed value is
/// easy to retype. Never logged.
pub fn generate_temp_password() -> String {
    use rand::Rng;
    const CHARSET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz23456789!@#";
    let mut rng = rand::thread_rng();
    (0..16)
        .map(|_| {
            let idx = rng.gen_range(0..CHARSET.len());
            CHARSET[idx] as char
        })
        .collect()
}

/// Everything [`create_account`] needs.
///
/// `email` MUST already be normalised (`crate::security::email_addr::normalize`) — this function
/// does not re-normalise, so the caller owns the refusal for a malformed address (design §3.1
/// rule 5), exactly as `register` did when it owned the whole mint.
pub struct NewAccount<'a> {
    /// The login identity. Normalised, validated, and the idempotency key of both doors.
    pub email: &'a str,
    /// The owner user's display name.
    pub name: &'a str,
    /// An Argon2 hash — the caller hashes (so the plaintext never enters this module).
    pub password_hash: &'a str,
    /// The plaintext password, used ONLY for the `welcome_credentials` template's `{password}`
    /// placeholder. `None` keeps the public signup's behaviour: the user chose that password two
    /// seconds earlier, so the `welcome` mail carries no credential line — emailing a user-chosen
    /// secret only spreads it (card t_46d8d40e).
    pub password_plain: Option<&'a str>,
    /// The workspace label (`tenants.name`).
    pub account_name: &'a str,
    /// The workspace slug (`tenants.slug`, UNIQUE). `None` derives a NOT-taken one through
    /// [`unique_account_slug`] (base `account_name.to_lowercase().replace(' ', "_")` plus a short
    /// random suffix) instead of the raw name: two visitors with the same name are ordinary input,
    /// so the derivation must never be allowed to collide (kanban t_1a26f923). A caller that passes
    /// one is honoured first; if it is already taken, [`create_account`] re-derives rather than
    /// answering 500.
    pub account_slug: Option<&'a str>,
    /// The plan to seat, resolved IN-APP by the caller (design §3.1 rule 1). `plans.slug` is this
    /// app's plan identity: `register` passes `"free"`, the tag door passes the entry plan its own
    /// setting names, and the paid-checkout door passes the plan the checkout session was opened
    /// for (kanban t_98cb7b36). The caller owns that resolution — this module never guesses a plan.
    pub plan_slug: &'a str,
    /// The owner user's role. `register` mints `account_owner`.
    pub role: &'a str,
    /// The `X-Swift-Harness` marker, when the door that called this mint is the SERVED,
    /// unauthenticated signup and the caller sent one (kanban t_4a744754). Read from the request
    /// HEADER only (`crate::probe_harness::from_headers`) — never from the body and never from a
    /// query field. `None` mints a row byte-identical to every row minted before the column
    /// existed, which is what every authenticated door passes.
    pub probe_harness: Option<&'a str>,
}

/// The rows that were written. `account_id` is this app's notion of "the account" (`tenants.id`).
pub struct NewAccountIds {
    pub account_id: Uuid,
    pub user_id: Uuid,
    pub account_name: String,
    pub account_slug: String,
    /// Whether the credentials/welcome mail carrying the first password was ACCEPTED for delivery.
    /// `false` when the send returned an error — the account is real either way, but its owner has
    /// no password, so the door that minted it has to say so instead of telling them to check an
    /// inbox that will stay empty. The spawned (user-chosen-password) arm cannot know and reports
    /// `true`, which is the posture it has always had.
    pub credentials_emailed: bool,
}

/// THE sentence every door answers with when an address already has an account (kanban
/// t_e739b596). One email = one account; a bare 409 or a blank form leaves the person retrying the
/// same signup until they own two of them. The refusal names what happened and both ways forward.
pub const DUPLICATE_ACCOUNT_SENTENCE: &str =
    "You already have an account with this email. Sign in, or reset your password.";

/// The refusal itself, as the 409 every account-creating door returns.
pub fn duplicate_account() -> AppError {
    AppError::Conflict(DUPLICATE_ACCOUNT_SENTENCE.into())
}

/// Was this INSERT refused because the address is already a login?
///
/// Two indexes enforce it: `users_email_key` (the original, case-SENSITIVE constraint) and
/// `users_email_lower_key` (the case-insensitive UNIQUE index added in 000076). A door that maps
/// only the first turns the second into a 500 exactly where the user needs the sentence.
pub fn is_duplicate_email(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db) if matches!(
        db.constraint(),
        Some("users_email_key") | Some("users_email_lower_key")
    ))
}

/// Is this address already a login in this app? The ONE idempotency rule of every account door
/// (design §3.1 rule 3): `LOWER(email)`, case-insensitive so a row written before normalisation
/// existed still collides.
///
/// Exposed separately so a caller that hashes a password first (`register`, whose Argon2 work is
/// reachable without a credential and must not be spent on a duplicate) can refuse BEFORE hashing,
/// while [`create_account`] still checks again before its first write.
pub async fn email_taken(db: &sqlx::PgPool, email: &str) -> Result<bool, AppError> {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE lower(email) = $1")
        .bind(email)
        .fetch_one(db)
        .await?;
    Ok(n > 0)
}

/// A `tenants.slug` that is not already taken.
///
/// `tenants.slug` is UNIQUE and [`create_account`]'s own derivation is
/// `account_name.to_lowercase().replace(' ', "_")` — so two workspaces of the same name (two leads
/// of one business, a name that matches an existing workspace) collide and the caller gets a UNIQUE
/// violation instead of an account. Base from that same derivation plus a short random suffix,
/// retried against the index rather than trusting one draw. Every door that has no better slug
/// derives it with this one function, so the shape cannot drift between them.
pub async fn unique_account_slug(db: &sqlx::PgPool, name: &str) -> Result<String, AppError> {
    let base: String = name
        .to_lowercase()
        .replace(' ', "_")
        .chars()
        .take(24)
        .collect();
    let base = if base.trim_matches('_').is_empty() {
        "account".to_string()
    } else {
        base
    };
    for _ in 0..5 {
        let short = &Uuid::new_v4().to_string()[..8];
        let candidate = format!("{base}_{short}");
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM tenants WHERE slug = $1)")
                .bind(&candidate)
                .fetch_one(db)
                .await?;
        if !exists {
            return Ok(candidate);
        }
    }
    Ok(format!("{base}_{}", Uuid::new_v4()))
}

/// Create an account. Refuses (without writing anything) if the address is already a login — and
/// writes the workspace, its owner and its plan row as ONE transaction, so a signup that FAILS
/// (including one that loses a race to the `users_email_key` index) leaves nothing behind
/// (kanban t_6f88820a).
pub async fn create_account(
    state: &AppState,
    a: NewAccount<'_>,
) -> Result<NewAccountIds, AppError> {
    let db = &state.pool;

    // ── The owner's NAME, bounded at the ONE writer both doors pass through ─────────────────────
    // Nothing bounded it: `users.name` is TEXT, so `POST /api/v1/auth/register {"name":"   "}`
    // answered 200 and stored a whitespace name — the console header, the derived workspace label
    // ("   's Workspace") and the welcome mail's greeting were then empty, and the row was
    // indistinguishable from a real one. Measured LIVE 2026-10-16 (origin 127.0.0.1:8088): `"   "`
    // -> 200 and a 3-space `users.name`; FunnelSwift / WorkflowSwift / ADASwift / IncentiveSwift
    // already refuse it, and `register` answers 422 for the same class (its email arm), so this
    // matches. Rebinding `a` means EVERY downstream use — the `users` INSERT and both mail
    // templates — takes the trimmed value: `"  Bob  "` is stored and greeted as "Bob".
    let name = a.name.trim();
    if name.is_empty() {
        return Err(AppError::Unprocessable("name: is required".into()));
    }
    let a = NewAccount { name, ..a };

    // The duplicate check runs BEFORE the first INSERT (the public signup's order, unchanged): an
    // orphan workspace must never be left behind by a refused retry. It is only a FAST PATH — the
    // `users_email_lower_key` / `users_email_key` UNIQUE indexes below are the real guard, so the
    // loser of a race is mapped to the same 409 (see the users INSERT).
    if email_taken(db, a.email).await? {
        return Err(duplicate_account());
    }

    let account_id = Uuid::new_v4();

    // ONE transaction, begun before the first write and committed only once the account is
    // COMPLETE (measured defect, kanban t_6f88820a). The tenant, the owner user and the plan row
    // were three separate statements on three pooled connections, so a signup that failed after
    // the `tenants` INSERT left the workspace behind while the caller got
    // `500 {"error":"Database error"}` — measured live: eight concurrent
    // `POST /api/v1/auth/register` with ONE address produced five 500s and FIVE orphan tenants with
    // zero users, which sit in the operator's tenant list as "…'s Workspace" rows nobody can sign
    // into. The transaction rolls the loser's workspace back, so a failed signup writes nothing.
    let mut tx = db.begin().await?;

    // The workspace slug (`tenants.slug`) is UNIQUE (`tenants_slug_key`) and the public signup has
    // no workspace field at all — `account_name` is "<name>'s Workspace" — so two visitors of the
    // same name are ordinary input and BOTH must get an account. Derive the slug through
    // [`unique_account_slug`] (base + short random suffix) instead of the raw name, and let
    // `ON CONFLICT (slug) DO NOTHING` turn the residual derive/insert race into a retry: before
    // this, the second signup answered `500 Database error` straight from the UNIQUE index
    // (kanban t_1a26f923).
    let mut account_slug: Option<String> = None;
    for attempt in 0..4 {
        // Honour a caller-supplied slug on the first pass (the tag and paid-checkout doors derive
        // one with the same helper); every pass after a loss re-derives, so a taken candidate is
        // never retried verbatim.
        let candidate = match a.account_slug {
            Some(s) if attempt == 0 => s.to_string(),
            _ => unique_account_slug(db, a.account_name).await?,
        };
        let inserted = sqlx::query(
            "INSERT INTO tenants (id, name, slug, probe_harness) VALUES ($1, $2, $3, $4) ON CONFLICT (slug) DO NOTHING",
        )
        .bind(account_id)
        .bind(a.account_name)
        .bind(&candidate)
        .bind(a.probe_harness)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 1 {
            account_slug = Some(candidate);
            break;
        }
    }
    let account_slug = account_slug.ok_or_else(|| {
        AppError::Internal(format!(
            "create_account: no free tenants.slug for account '{}'",
            a.account_name
        ))
    })?;

    let user_id = Uuid::new_v4();
    let now = Utc::now().naive_utc();

    // `users_email_lower_key` (and the older case-sensitive `users_email_key`) is the real guard
    // against a duplicate address (the `email_taken` above is only a fast path and cannot make the
    // check atomic): two racing signups for one address both pass it, so the loser must be told the
    // TRUTH — the same 409 the pre-check returns — instead of the 500 a bare `?` turned the unique
    // violation into. Rolling the transaction back is what makes that failure write NOTHING: no
    // orphan workspace (kanban t_6f88820a).
    sqlx::query(
        "INSERT INTO users (id, email, password_hash, name, tenant_id, role, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(user_id)
    .bind(a.email)
    .bind(a.password_hash)
    .bind(a.name)
    .bind(account_id)
    .bind(a.role)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        if is_duplicate_email(&e) {
            return duplicate_account();
        }
        AppError::from(e)
    })?;

    // Seat the entry plan with its 50 starter credits. `register`'s statement and values verbatim;
    // only the slug is now a parameter instead of the literal `'free'`.
    let plan = sqlx::query_as::<_, (Uuid,)>(
        "SELECT id FROM plans WHERE slug = $1 AND is_active = true LIMIT 1",
    )
    .bind(a.plan_slug)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some((plan_id,)) = plan {
        sqlx::query(
            r#"INSERT INTO tenant_plans (id, tenant_id, plan_id, credit_balance, lifetime_credits, status, billing_cycle)
               VALUES ($1, $2, $3, 50, 50, 'active', 'free')"#,
        )
        .bind(Uuid::new_v4())
        .bind(account_id)
        .bind(plan_id)
        .execute(&mut *tx)
        .await?;
    }

    // Auto-mint the account's API key on the SAME transaction (re-introduction of kanban
    // t_b6d650d6). Every door — public signup, tag provision, paid checkout — funnels through
    // create_account, so this is the ONE place the "every account gets a retrievable key"
    // invariant holds. Fail closed: if the key cannot be sealed (no PROVIDER_KEY_ENC_SECRET), the
    // whole account rolls back rather than be minted without a key.
    // Labelled `MCP — <account>` (David 2026-11-25, plan §6 rule 5): the account's own name, in
    // the SAME transaction as the account row, so no account is ever keyless.
    let key_label = format!("MCP — {}", a.account_name);
    crate::handlers::api_key_handler::mint_on(&mut tx, account_id, Some(user_id), &key_label)
        .await?;

    // The workspace, its owner, its plan row and its API key now exist as ONE unit of work. Commit
    // BEFORE the mail: the mail paths below read the account back through the pool, and a
    // notification is a published outcome, never part of the account's own transaction
    // (kanban t_6f88820a).
    tx.commit().await?;

    // ── The welcome / credentials mail ───────────────────────────────────────────────────────────
    // Two shapes, one per door, both best-effort (a mail failure never fails the account):
    //   * a GENERATED password (the tag door): the mail is the only delivery of that password, so
    //     it is sent BEFORE this function returns and its failure is logged on the request's own
    //     line — the same posture `checkout_handler::deliver_credentials` already has for the
    //     password it generates, and the reason that path is awaited too.
    //   * a user-CHOSEN password (the public signup): `welcome`, no password placeholder, spawned
    //     exactly as before so the signup response never waits on the mail round-trip.
    let mut credentials_emailed = true;
    if let Some(pw) = a.password_plain {
        let vars = serde_json::json!({
            "name": a.name,
            "email": a.email,
            "password": pw,
        });
        if let Err(e) =
            crate::email::send_template_email(db, account_id, a.email, "welcome_credentials", &vars)
                .await
        {
            credentials_emailed = false;
            tracing::error!(
                "account {} created but the CREDENTIALS EMAIL FAILED for {} — the customer has no password: {}",
                account_id,
                a.email,
                e
            );
        }
    } else {
        let pool = state.pool.clone();
        let email = a.email.to_string();
        let name = a.name.to_string();
        let account = account_id;
        tokio::spawn(async move {
            let vars = serde_json::json!({
                "name": name,
                "email": email,
                "app_name": "MissedCall Respondr",
                "login_url": "https://app.missedcallrespondr.com"
            });
            if let Err(e) =
                crate::email::send_template_email(&pool, account, &email, "welcome", &vars).await
            {
                // `error!`, not `warn!`: the account exists either way, so the ONLY signal that the
                // customer got no mail is this line (kanban t_6d575da6).
                tracing::error!(
                    "account created but the WELCOME EMAIL FAILED for {} — the customer has no welcome/credentials mail: {}",
                    email,
                    e
                );
            }
        });
    }

    Ok(NewAccountIds {
        account_id,
        user_id,
        account_name: a.account_name.to_string(),
        credentials_emailed,
        account_slug,
    })
}
