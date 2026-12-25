use axum::{
    extract::{Extension, Path, Request, State},
    http::HeaderMap,
    response::Response,
    Json,
};

use argon2::{
    password_hash::{rand_core::OsRng, SaltString},
    Argon2, PasswordHasher,
};
use serde_json::Value;
use sqlx::Row;

use super::models::{create_token, hash_password, verify_password};

/// The workspace a session OPENS IN, and the one it KEEPS until it is switched (cron `default`,
/// 2026-11-19). Every mint used to leave `wsid` empty, so `/auth/me` had no idea which workspace the
/// caller was in and the console could not mark a row. A fresh sign-in opens the account's DEFAULT
/// workspace (`is_default`, else the oldest row); a re-mint inside an existing session KEEPS the
/// workspace it is already in. `None` only when the account holds no workspace at all.
async fn default_workspace_id(pool: &sqlx::PgPool, tenant: uuid::Uuid) -> Option<String> {
    sqlx::query_scalar::<_, uuid::Uuid>(
        "SELECT id FROM workspaces WHERE tenant_id = $1 ORDER BY is_default DESC, created_at LIMIT 1",
    )
    .bind(tenant)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .map(|w| w.to_string())
}

/// The wsid a RE-MINT should carry: the session's own workspace when it has one, otherwise the
/// account's default. Used by every non-sign-in mint so a token refresh never moves the customer.
async fn keep_or_default_wsid(
    pool: &sqlx::PgPool,
    tenant: uuid::Uuid,
    cur: Option<&str>,
) -> Option<String> {
    match cur {
        Some(w) => Some(w.to_string()),
        None => default_workspace_id(pool, tenant).await,
    }
}
use crate::{
    config::{
        AuthResponse, ChangePasswordRequest, Claims, ForgotPasswordRequest, InitialPasswordRequest,
        LoginRequest, MeResponse, RegisterRequest, ResetPasswordRequest, TeamMember,
        TeamMemberResponse,
    },
    error::AppError,
    security::email_addr,
    state::AppState,
};

/// Lazily-generated dummy Argon2 hash used to equalize sign-in timing for an address that has
/// no account (cron 2026-10-25: measured live at ~1.8 ms for an unknown address against
/// ~21.8 ms for a known one — a 12x gap that named which addresses are customers).
fn dummy_password_hash() -> &'static str {
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DUMMY.get_or_init(|| {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(b"missedcall-timing-equalizer", &salt)
            .map(|h| h.to_string())
            .unwrap_or_default()
    })
}

pub async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RegisterRequest>,
) -> Result<Json<AuthResponse>, AppError> {
    // ── Address boundary (kanban t_54b1ffab) ────────────────────────────────────────────────
    // FIRST, before any SELECT and long before any INSERT. `users.email` is both the login identity
    // and the only address the welcome/credentials mail can ever reach; the handler used to bind
    // `req.email` verbatim, so the literal string `bad` became a real account that no mail could
    // ever be delivered to. Normalises (trim + lowercase) as well as validates, and the normalised
    // value is what is checked, stored, put in the token and mailed.
    let email = email_addr::normalize(&req.email).map_err(AppError::Unprocessable)?;
    // Attribution for the workspace this route is about to mint (kanban t_4a744754, extended
    // 2026-10-17). The `X-Swift-Harness` HEADER names the harness when the caller sends one; the
    // ADDRESS is the fallback, because every domain in `crate::security::probe_addr` is fleet-
    // owned / non-routable — the same predicate that suppresses their mail — so a workspace minted
    // on one is fleet machinery by construction. Neither arm reads the request body (client data
    // the flow writes into customer-visible columns), and `None` leaves an ordinary customer's row
    // byte-identical to what it was before the column existed.
    //
    // Measured 2026-10-17: a sweep of all six app databases found 35 probe workspaces minted in
    // the previous hour with this column NULL on every one, so the only detector left was the
    // workspace NAME — which is why innocuously-named ones survived sweep after sweep.
    let probe_harness = crate::probe_harness::for_signup(&headers, &email);
    // ── Display-name boundary (measured 2026-10-17) ──────────────────────────────────────
    // This door had NO length rule while the profile screen capped at 200, and every name
    // column here is `text` — so a 4000-character pasted paragraph was stored with a 200
    // and became the customer's name, the derived workspace label and the welcome-mail
    // greeting. ONE rule now, shared with `update_profile` below.
    let name =
        crate::security::display_name::normalize(&req.name).map_err(AppError::Unprocessable)?;

    // The duplicate check runs FIRST, before the Argon2 work: `register` is reachable without a
    // credential, and a hash nobody will store must not be computed for a duplicate (the shared
    // core re-checks before its first write, so this is the cheap first gate, not the only one).
    if super::signup::email_taken(&state.pool, &email).await? {
        return Err(super::signup::duplicate_account());
    }

    // ── ONE SIGN-UP PATTERN (David, 2026-12-14; bus seq 5597) ────────────────────────────────
    // /api/v1/auth/register takes name + email + workspace ONLY. A password is never required and
    // never accepted: the server creates the account without a usable password and emails a
    // SINGLE-USE "set your password" link. The refusal is explicit so a caller still posting a
    // password learns that it was NOT used, instead of believing it chose one.
    if !req.password.trim().is_empty() {
        return Err(AppError::BadRequest(
            "Sign-up does not take a password. Enter your name, email and workspace — we email you a \
             single-use link to set your own password."
                .into(),
        ));
    }
    // An UNKNOWABLE placeholder hash: `users.password_hash` is NOT NULL and `login` needs a PHC
    // string to verify against, but nobody holds this value and nothing mails it. The customer
    // chooses their own password through the single-use link the account writer sends.
    let password_hash = hash_password(&super::account_claim::unknown_password())
        .map_err(|e| AppError::Internal(e.to_string()))?;

    // ── The mint, through the ONE shared writer (kanban t_1d08bd9a, design §3.1 rule 4) ─────────
    // `auth::signup::create_account` is the same function the fleet-internal tag door
    // (`POST /api/v1/internal/provision-free-account`) calls, so the account this public signup
    // mints and the account a FunnelSwift tag mints cannot drift: one `tenants` row, one
    // `account_owner` `users` row, one `tenant_plans` row on `free` with 50 starter credits.
    // `account_slug: None` makes `create_account` DERIVE a not-taken slug through
    // `signup::unique_account_slug` (kanban t_1a26f923 — the raw name derivation used to collide on
    // `tenants_slug_key` and 500 the second visitor of the same name); `password_plain` now
    // carries the server-minted first password so the `welcome_credentials` mail can deliver it.
    // No workspace-name field on the page: derive "<name>'s Workspace" when none was supplied.
    let account_name = {
        let a = req.account_name.trim();
        if a.is_empty() {
            format!("{name}'s Workspace")
        } else {
            // The explicit label is customer-visible and was equally unbounded.
            crate::security::display_name::normalize_capped(
                a,
                crate::security::display_name::MAX_NAME_CHARS,
                "account_name",
            )
            .map_err(AppError::Unprocessable)?
        }
    };
    let ids = super::signup::create_account(
        &state,
        super::signup::NewAccount {
            email: &email,
            name: &name,
            password_hash: &password_hash,
            account_name: &account_name,
            account_slug: None,
            plan_slug: "free",
            role: "account_owner",
            probe_harness: probe_harness.as_deref(),
        },
    )
    .await?;

    // The tier the visitor picked on the marketing pricing page travels WITH the signup (cron
    // 2026-10-23). Before this the page said "You picked Pro Monthly" and then posted name+email, so
    // the pick died at the door: the account landed on Free and nothing in the operator's Plan
    // Requests queue knew a paid tier had been asked for. Files the same `plan_request` ticket the
    // dashboard's upgrade button files. BEST-EFFORT: a bad slug or a DB hiccup must never refuse an
    // account that has already been minted.
    // The filed tier's catalogue NAME is published back to the page below (cron 2026-10-28). The
    // ticket was always filed; the visitor was never told, so a customer who picked "Pro Monthly $49"
    // read "Account created!" and then found themselves on Free with no explanation. The three sibling
    // signup doors publish `plan_request` for exactly this and their pages render it.
    let plan_request_name = match crate::handlers::tickets_handler::record_signup_plan_request(
        &state.pool,
        ids.account_id,
        &req.plan,
    )
    .await
    {
        Ok(name) => name,
        Err(e) => {
            tracing::warn!(
                "register: signup plan request '{}' could not be filed for tenant {}: {e:?}",
                req.plan,
                ids.account_id
            );
            None
        }
    };
    // The slug is normalised the same way `record_signup_plan_request` normalises it, so the name and
    // the slug always describe the SAME tier.
    let plan_request = plan_request_name.map(|plan_name| crate::config::PlanRequestNotice {
        plan_name,
        plan_slug: req
            .plan
            .trim()
            .to_ascii_lowercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect(),
    });

    // A reserved/harness address is WITHHELD at the sender (it answers Ok without queueing
    // anything), so it counts as not delivered — otherwise a probe signup would report a mail that
    // never existed. Same predicate ADASwift's register applies to this field.
    let credentials_emailed =
        ids.credentials_emailed && crate::security::probe_addr::harness_domain(&email).is_none();

    // ── TELL THE OPERATOR A CUSTOMER ARRIVED (2026-11-09, parity with the sibling apps) ────────
    // The tenant, the account_owner user, the free plan row and the credentials mail are all done
    // by now; until this, nothing told the person who runs the install. The plan-request and
    // support-request arms next door already mail the operator, and a new workspace is the one
    // arrival the operator most wants to see. Best effort — the account is real either way, so a
    // mail failure is logged and the signup stands. A harness-attributed or reserved-address signup
    // is SILENT, exactly like its credentials mail: machinery must never mail the operator.
    if probe_harness.is_none() && crate::security::probe_addr::harness_domain(&email).is_none() {
        if let Err(e) = crate::email::send_signup_operator_alert(
            &state.pool,
            &account_name,
            &name,
            &email,
            "free",
            "the signup page",
        )
        .await
        {
            tracing::warn!(%email, error = %e, "signup: operator alert was not sent");
        }
    }

    // NO SESSION ON SIGN-UP (David, 2026-12-14): the address is unproven until the single-use link
    // is used, and an unverified address can never be a usable login — so `register` returns no
    // token. The page asks the visitor to open the mail and choose a password there.
    //
    // NOTE: the legacy signup -> CoreSwift "cross-app/tag-sync" push was removed here.
    // It was provably dead: CoreSwift's handler requires `lead.id` (TagSyncLead.id is a
    // non-optional String) while this payload only ever sent name+email, so every signup
    // got HTTP 422 and no hub row was ever written. It also authenticated with the
    // fleet-wide INTERNAL_SYNC_KEY env secret, which the platform standard forbids.
    // The live inbound hub path is handlers::coreswift_external::push_lead_to_coreswift
    // (tenant BYOK csk_ key), fired on real captures - not on signup.

    Ok(Json(AuthResponse {
        token: String::new(),
        credentials_emailed: Some(credentials_emailed),
        plan_request,
        team_member: TeamMemberResponse {
            id: ids.user_id,
            email,
            name: name.clone(),
            tenant_id: ids.account_id,
            role: "account_owner".into(),
        },
    }))
}

/// Record ONE failed sign-in against BOTH keys, audit the lock the instant the threshold is
/// crossed, and answer the generic 401.
///
/// This is a function rather than a closure because recording is a database write: a closure
/// cannot await without being `async move`, and one shape for every failure arm is what stops
/// a counter from being forgotten on the arm somebody adds next year.
async fn refuse_failed_sign_in(
    state: &AppState,
    account_key: &str,
    client: &str,
    user: Option<&TeamMember>,
) -> AppError {
    match crate::login_lockout::record_failure(&state.pool, account_key, client, "login").await {
        Ok(lock) => {
            if let Some(wait) = lock.locked_for {
                // The threshold was crossed by THIS attempt (a request refused by the lock never
                // reaches here, so it never adds a row): exactly one audit line per lock cycle.
                if let Some(u) = user {
                    if let Err(e) = crate::login_lockout::audit_lock(
                        &state.pool,
                        &crate::login_lockout::LockSubject {
                            tenant_id: u.tenant_id,
                            user_id: u.id,
                            email_lower: account_key,
                            ip: client,
                            route: "login",
                        },
                        lock.recent,
                        lock.lock_minutes,
                    )
                    .await
                    {
                        tracing::error!("sign-in lock audit row failed: {e}");
                    }
                }
                tracing::warn!(
                    "sign-in LOCKED: {} failures in the window, tier {} min ({}s), audit={}",
                    lock.recent,
                    lock.lock_minutes,
                    wait,
                    user.is_some()
                );
            }
        }
        Err(e) => tracing::error!("could not record a failed sign-in: {e}"),
    }
    state.login_throttle.record_failure(client);
    AppError::Unauthorized("Invalid email or password".to_string())
}

pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> Result<Json<AuthResponse>, AppError> {
    // ── TWO LAYERS, ONE STANDARD ───────────────────────────────────────────────────────────────
    // (kanban t_11498084; the fleet standard is set by t_3c249820)
    //
    // TOP: the ACCOUNT lock. Five failures inside fifteen minutes lock the ACCOUNT **and** the
    // ADDRESS — escalating 15 → 30 → 60 minutes — and the counter lives in Postgres
    // (`crate::login_lockout`), so a deploy cannot hand a bot a fresh allowance, and a second IP
    // cannot unlock the account the first one got locked.
    //
    // Checked BEFORE the user lookup and before the password verify, for two reasons: a CORRECT
    // password during the window must be refused too (otherwise the lock only stops callers who
    // were going to fail anyway), and the check has to cost the same for a real and a
    // non-existent address so it can never become an account-existence oracle.
    let throttle_key = crate::login_throttle::client_identity(&headers);
    let account_key = email_addr::lookup_key(&req.email);
    match crate::login_lockout::state(&state.pool, &account_key, &throttle_key, "login").await {
        Ok(lock) => {
            if let Some(wait) = lock.locked_for {
                tracing::warn!(
                    "sign-in refused: key locked ({}s left, tier {} min, {} failures in window)",
                    wait,
                    lock.lock_minutes,
                    lock.recent
                );
                return Err(AppError::TooManyAttempts {
                    retry_after_secs: wait,
                });
            }
        }
        // A failure to READ the counter must not become a 500 (that would make the lockout a
        // probe target) and must not lock real customers out. Fall through to the in-memory
        // burst limiter below, which needs no database.
        Err(e) => tracing::error!("sign-in lockout state unavailable: {e}"),
    }
    // UNDER IT: the in-memory burst guard (cron 2026-10-25). 30 failures / 15 min from one
    // address is a coarser ceiling than the standard's 5, and it needs no database, so it still
    // holds when Postgres is unreachable. It is never the binding limit while the table answers.
    if let Err(wait) = state.login_throttle.check(&throttle_key) {
        tracing::warn!(
            "sign-in paused for {}: failed-attempt allowance spent ({}s left)",
            throttle_key,
            wait
        );
        return Err(AppError::TooManyAttempts {
            retry_after_secs: wait,
        });
    }
    // The same normalisation `register` stores by, matched case-insensitively so an account stored
    // with capitals (or created before normalisation existed — live has `Zaarhub@gmail.com`) still
    // resolves when the customer retypes their address with different casing. A malformed value is
    // NOT refused here: login answers its own 401 for every wrong credential, and it must not become
    // an account-existence oracle. It simply matches nothing.
    let user = sqlx::query_as::<_, TeamMember>("SELECT * FROM users WHERE lower(email) = $1")
        .bind(email_addr::lookup_key(&req.email))
        .fetch_optional(&state.pool)
        .await?;

    // ── AN UNVERIFIED ADDRESS IS NEVER A USABLE LOGIN (David, 2026-12-14; bus seq 5597) ────────
    // A sign-up / invite / admin-created account carries NO password anyone knows: the only way in
    // is the single-use "set your password" link, and spending it stamps `email_verified_at`.
    // Until then the row can never authenticate, whatever is typed here. Refused BEFORE the hash
    // check, because the placeholder hash is unknowable by construction — a wrong-password answer
    // would leave the customer with no idea that the mail is the door.
    if let Some(u) = user.as_ref() {
        let email_verified_at: Option<chrono::DateTime<chrono::Utc>> =
            sqlx::query_scalar("SELECT email_verified_at FROM users WHERE id = $1")
                .bind(u.id)
                .fetch_optional(&state.pool)
                .await?
                .flatten();
        if email_verified_at.is_none() {
            tracing::info!(
                user_id = %u.id,
                "sign-in refused: the address has not been verified through its single-use link"
            );
            return Err(AppError::Forbidden(
                "This email address is not verified yet. Open the single-use link we emailed you \
                 to set your password, or use \"Forgot password?\" to get a new one."
                    .into(),
            ));
        }
    }

    // ONE shape for every failed-credential answer, so the counter can never be forgotten on one
    // arm and not another. It records against BOTH keys (account and address), writes the single
    // audit line the instant the threshold is crossed, and answers the generic 401.
    // A stored hash that is not a usable PHC string is NOT a credential: no password can match
    // it, so the answer is the same generic 401 a wrong password gets. It must never become a 500
    // — that both echoes the hasher's own parse message ("password hash string missing field") to
    // an unauthenticated caller and makes a broken row a probe target.
    let hash_to_check = match &user {
        Some(u) => u.password_hash.clone(),
        None => dummy_password_hash().to_string(),
    };
    let valid = verify_password(&req.password, &hash_to_check).unwrap_or_default();

    let user = match user {
        Some(user) if valid => user,
        other => {
            return Err(
                refuse_failed_sign_in(&state, &account_key, &throttle_key, other.as_ref()).await,
            )
        }
    };

    // A CLOSED ACCOUNT CANNOT SIGN IN (2026-11-13, migration 000058). The password is already
    // PROVEN here, so this names a real state instead of becoming an account-existence oracle, and
    // it says what to do. `forgot_password` and `reset_password` refuse the same state, so a reset
    // link cannot quietly reopen an account its owner closed.
    let closed_at: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT closed_at FROM users WHERE id = $1")
            .bind(user.id)
            .fetch_optional(&state.pool)
            .await?
            .flatten();
    if closed_at.is_some() {
        tracing::warn!(
            user_id = %user.id,
            "sign-in refused: the account was closed by its owner"
        );
        return Err(AppError::Forbidden(
            "This account was closed, so it can no longer be signed in to. Its data is still held \
             for the operator. Contact support if you want it reopened."
                .into(),
        ));
    }

    // A correct password clears this ACCOUNT's failures, so a customer who mistyped twice inside
    // the window is not left counting down. The ADDRESS rows are deliberately left to age out —
    // a valid account must never be usable as a reset button for a spray counter.
    crate::login_lockout::clear_account(&state.pool, &account_key, "login").await;
    state.login_throttle.clear(&throttle_key);

    // A SUSPENDED WORKSPACE CANNOT SIGN IN (2026-11-01, cron `default`). `tenants.is_active`
    // existed and no code path read it, so a workspace the operator marked inactive kept working —
    // the switch was decorative. The password is already PROVEN here, so this is not an
    // account-existence oracle: it names the state and says what to do, which is the one thing a
    // customer hitting a shut door needs. The same state ends live sessions in `auth_middleware`.
    let workspace_active: Option<bool> =
        sqlx::query_scalar("SELECT is_active FROM tenants WHERE id = $1")
            .bind(user.tenant_id)
            .fetch_optional(&state.pool)
            .await?;
    if workspace_active == Some(false) {
        tracing::warn!(
            user_id = %user.id,
            tenant_id = %user.tenant_id,
            "sign-in refused: the workspace is suspended"
        );
        // The address this used to name publishes NO mail exchanger (measured 2026-11-06 on
        // dns.google and cloudflare-dns.com: MX = 0 for swiftsoftware.net) and nothing on this host
        // listens on :25 — so a suspended customer was told to write into a bounce. The served
        // contact page files the message into the operator's ticket queue and needs no session,
        // which is the one route a suspended workspace can still use.
        return Err(AppError::Forbidden(
            "This workspace is suspended. Write to us at https://app.missedcallrespondr.com/contact.html and we will sort it out."
                .into(),
        ));
    }

    // Stamp the sign-in on the ACCOUNT (migration 000046), which is what the Tenants screen reads
    // to answer "has anyone ever used this workspace?". Best-effort on purpose: the credential is
    // already proven here, so a bookkeeping write must not turn a correct password into a 500 —
    // the fault is logged and the sign-in proceeds.
    if let Err(e) = sqlx::query("UPDATE users SET last_login_at = NOW() WHERE id = $1")
        .bind(user.id)
        .execute(&state.pool)
        .await
    {
        tracing::warn!(user_id = %user.id, error = %e, "could not stamp last_login_at");
    }

    let claims = Claims {
        sub: user.id,
        email: user.email.clone(),
        aid: user.tenant_id,
        role: user.role.clone(),
        // A sign-in proves the caller HAS a working password, so this session may never set one
        // without the current value — `change_password` keeps that rule.
        pwd_minted: false,
        exp: (chrono::Utc::now().timestamp() + 86400 * 7) as usize,
        iat: chrono::Utc::now().timestamp() as usize,
        // A sign-in opens the account's DEFAULT workspace (the switcher can move it afterwards).
        wsid: default_workspace_id(&state.pool, user.tenant_id).await,
        via_api_key: false,
    };

    let token = create_token(&claims, &state.config.jwt_secret)
        .map_err(|e| AppError::Internal(e.to_string()))?;

    Ok(Json(AuthResponse {
        token,
        credentials_emailed: None,
        plan_request: None,
        team_member: user.into(),
    }))
}

/// The real plan tier name for a tenant, AND whether the workspace actually chose it
/// (programme t_2cb77960, card t_9cd2c8f2; `assigned` added 2026-10-28).
///
/// `tenant_plans` holds at most one row per tenant (000020) and joins `plans` for the display
/// name. A tenant with no row — or a tournament of rows where none is active — falls back to
/// "Free", the same default the console's own Free posture already uses: a label the account can
/// always read, never a blank and never the literal word "User".
///
/// That fallback is the tier the WRITE GATES really apply, but it is not a plan the customer
/// ever picked, and the two are different things a screen must not conflate. So this returns
/// `(name, assigned)`: `assigned` is false when the tenant holds NO active `tenant_plans` row.
/// Measured live 2026-10-28: two missedcall workspaces hold no plan row at all, and the Plan
/// screen badged the Free tile as their *current plan* from the name alone, telling those
/// customers they held a plan they never chose. ADASwift and FunnelSwift fixed exactly this on
/// the same day (`plan.assigned` / `plan_assigned`); this is the same distinction, same name.
///
/// A database hiccup degrades to the old default (the name still renders, `assigned` false)
/// rather than 500-ing the whole account screen: this is a display field, not an authorization
/// decision.
async fn plan_for(pool: &sqlx::PgPool, tenant_id: uuid::Uuid) -> (String, bool) {
    match sqlx::query_scalar::<_, String>(
        "SELECT p.name FROM tenant_plans tp JOIN plans p ON p.id = tp.plan_id \
         WHERE tp.tenant_id = $1 AND tp.status = 'active' \
         ORDER BY tp.created_at DESC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    {
        Some(name) => (name, true),
        None => ("Free".to_string(), false),
    }
}

/// The SLUG of the tier `plan_for` names (cron `default`, 2026-11-09) — the fleet's plan identifier.
///
/// Reads the SAME `tenant_plans JOIN plans` row `plan_for` does, so the slug can never name a
/// different tier than the display name beside it. A workspace holding no plan falls back to the
/// install's cheapest active plan's slug, which is the tier `plan_for` labels "Free"; `None` only
/// when no plan row exists at all (an empty catalogue — the route still answers, without the key).
async fn plan_slug_for(pool: &sqlx::PgPool, tenant_id: uuid::Uuid) -> Option<String> {
    let held = sqlx::query_scalar::<_, String>(
        "SELECT p.slug FROM tenant_plans tp JOIN plans p ON p.id = tp.plan_id \
         WHERE tp.tenant_id = $1 AND tp.status = 'active' \
         ORDER BY tp.created_at DESC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    if held.is_some() {
        return held;
    }
    sqlx::query_scalar::<_, String>(
        "SELECT slug FROM plans WHERE is_active = true \
         ORDER BY COALESCE(price_monthly, price, 0) ASC NULLS LAST, name ASC LIMIT 1",
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

/// The BILLING TERM the workspace actually holds — `"monthly"` or `"yearly"` (cron 2026-11-10).
///
/// The billing screen sells both terms and the invoice path already reads
/// `tenant_plans.billing_cycle`, but the customer was never shown which one they were on: the
/// "current plan" card printed the tier name alone, so a workspace billed yearly looked identical
/// to one billed monthly. Read from the SAME active `tenant_plans` row `plan_name` names, so the
/// term can never belong to a different switch than the tier beside it.
///
/// `manual` (an operator-seated switch with no recurring charge) and any value this fleet does not
/// recognise answer `None`: the card then says nothing rather than claiming a term nobody pays.
async fn plan_cycle_for(pool: &sqlx::PgPool, tenant_id: uuid::Uuid) -> Option<String> {
    let held = sqlx::query_scalar::<_, Option<String>>(
        "SELECT tp.billing_cycle FROM tenant_plans tp \
         WHERE tp.tenant_id = $1 AND tp.status = 'active' \
         ORDER BY tp.created_at DESC LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()?;
    match held.as_str() {
        "monthly" | "month" => Some("monthly".to_string()),
        "yearly" | "year" | "annual" => Some("yearly".to_string()),
        _ => None,
    }
}

/// `GET /api/v1/auth/me` — the signed-in account, INCLUDING the real plan tier (card t_9cd2c8f2).
///
/// Before this card the route answered the raw `TeamMemberResponse`, which names no tier, so the
/// console could only print a guess for the level label (the FunnelSwift defect: it printed the
/// role word "User"). This answer carries `plan_name` from `tenant_plans`, the optional `company`
/// and `username` the profile screen edits, and `avatar_url` when a picture exists.
pub async fn me(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<MeResponse>, AppError> {
    let row = sqlx::query(
        "SELECT id, email, name, username, company, tenant_id, role FROM users WHERE id = $1",
    )
    .bind(claims.sub)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::NotFound("User not found".into()))?;

    let tenant_id: uuid::Uuid = row.try_get("tenant_id")?;
    let (plan_name, plan_assigned) = plan_for(&state.pool, tenant_id).await;
    let plan_slug = plan_slug_for(&state.pool, tenant_id).await;
    let plan_cycle = plan_cycle_for(&state.pool, tenant_id).await;

    // The picture's CACHE STAMP (cron `default`, 2026-11-10). `?v=` is what makes a REPLACED
    // picture reach the browser: the avatar URL is otherwise immutable per user, so an `<img>` a
    // page already holds keeps painting the OLD bytes out of the HTTP cache while the row holds the
    // new ones. IncentiveSwift, ADASwift, FunnelSwift and (from this run) WorkflowSwift all stamp;
    // this app returned a bare path, so a changed picture looked like it had not changed.
    let avatar_stamp: Option<i64> = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM updated_at)::bigint FROM user_avatars WHERE user_id = $1",
    )
    .bind(claims.sub)
    .fetch_optional(&state.pool)
    .await?;

    Ok(Json(MeResponse {
        id: row.try_get("id")?,
        email: row.try_get("email")?,
        name: row.try_get("name")?,
        username: row.try_get("username")?,
        company: row.try_get("company")?,
        tenant_id,
        role: row.try_get("role")?,
        plan_name,
        plan_assigned,
        plan_slug,
        plan_cycle,
        avatar_url: avatar_stamp.map(|v| format!("/api/v1/auth/avatar/{}?v={v}", claims.sub)),
        // WHERE THIS SESSION STANDS (cron `default`, 2026-11-19). The switcher re-mints the token
        // with `wsid`; a token minted before it existed carries none, and that session is on the
        // account's DEFAULT workspace — so the fallback is the `is_default` row, read through the
        // same tenant scope, never a guessed id.
        workspace_id: match claims.wsid.clone() {
            Some(w) => Some(w),
            None => sqlx::query_scalar::<_, uuid::Uuid>(
                "SELECT id FROM workspaces WHERE tenant_id = $1 AND is_default LIMIT 1",
            )
            .bind(tenant_id)
            .fetch_optional(&state.pool)
            .await?
            .map(|w| w.to_string()),
        },
        // The BUSINESS DOMAIN (David, 2026-12-14): "" when the tag / wizard never set one, which is
        // what the console's first-sign-in notice and the Business domain field read.
        business_domain: sqlx::query_scalar::<_, String>(
            "SELECT business_domain FROM tenants WHERE id = $1",
        )
        .bind(tenant_id)
        .fetch_optional(&state.pool)
        .await?
        .unwrap_or_default(),
        // THE AGENCY TAB'S FLAG (migration 000122, Muse bus 9563/9566/9567): true only for the
        // workspace flagged `tenants.is_agency` (SwiftImpact Solutions). The tab is never public
        // and no other account's console renders it.
        agency: sqlx::query_scalar::<_, bool>("SELECT is_agency FROM tenants WHERE id = $1")
            .bind(tenant_id)
            .fetch_optional(&state.pool)
            .await?
            .unwrap_or(false),
    }))
}

pub async fn change_password(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(req): Json<ChangePasswordRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    if req.new_password.len() < 8 {
        return Err(AppError::BadRequest(
            "New password must be at least 8 characters".into(),
        ));
    }

    let user = sqlx::query_as::<_, TeamMember>("SELECT * FROM users WHERE id = $1")
        .bind(claims.sub)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::Unauthorized("User not found".into()))?;

    let valid = verify_password(&req.current_password, &user.password_hash)
        .map_err(|e| AppError::Internal(e.to_string()))?;
    if !valid {
        return Err(AppError::Unauthorized(
            "Current password is incorrect".into(),
        ));
    }

    let new_hash =
        hash_password(&req.new_password).map_err(|e| AppError::Internal(e.to_string()))?;

    // SESSION REVOCATION (kanban t_80787a0f): a password change/reset also ends every JWT
    // minted BEFORE it (`users.sessions_valid_from`), refused at the boundary read.
    //
    // ...AND THE CALLER'S OWN SESSION IS RE-MINTED (cron 2026-11-06). Moving the line kills the
    // token in hand as well, so this used to answer 200 and leave the tab that pressed the button
    // holding a dead JWT: the Profile screen said "Password updated" while the next call behind it
    // answered 401 and the console signed the customer out. Measured live on the origin
    // (reports/mcr-pw-survive): register -> GET /auth/me 200 -> 4 s -> PUT /auth/password 200 ->
    // GET /auth/me with the SAME token 401 "This session is no longer valid". The same-second case
    // hid it (`iat == valid_from` is allowed), which is why the fleet's other apps never saw it in a
    // fast probe. `logout_all` below has always done this properly: mint from the SAME statement's
    // `sessions_valid_from` (whole-second, so clock skew cannot strand the caller) and return the
    // token. Doing it here makes the write path consistent with the revoke path.
    //
    // The re-minted claims are read from the ROW, never echoed from the old claim, so a role that
    // was narrowed since cannot be re-blessed here. `pwd_minted: false`: the caller proved the
    // CURRENT password, so this session is a full one.
    let valid_from: i64 = sqlx::query_scalar(
        "UPDATE users SET password_hash = $1, password_undelivered = false, \
                sessions_valid_from = NOW(), updated_at = NOW() \
           WHERE id = $2 \
       RETURNING floor(EXTRACT(EPOCH FROM sessions_valid_from))::bigint",
    )
    .bind(&new_hash)
    .bind(user.id)
    .fetch_one(&state.pool)
    .await?;

    let fresh = Claims {
        sub: user.id,
        email: user.email.clone(),
        aid: user.tenant_id,
        role: user.role.clone(),
        pwd_minted: false,
        exp: valid_from as usize + 86400 * 7,
        iat: valid_from as usize,
        // A re-mint KEEPS the workspace the session was already in (never jumps to the default).
        wsid: keep_or_default_wsid(&state.pool, user.tenant_id, claims.wsid.as_deref()).await,
        via_api_key: false,
    };
    let token = create_token(&fresh, &state.config.jwt_secret)
        .map_err(|e| AppError::Internal(e.to_string()))?;

    Ok(Json(serde_json::json!({
        "message": "Password updated successfully",
        "token": token,
    })))
}

/// `POST /api/v1/auth/logout-all` — end every OTHER signed-in device on this account.
///
/// The machinery already existed and nothing could reach it: a password change or reset bumps
/// `users.sessions_valid_from`, and the boundary read refuses any JWT minted before it
/// (`session_predates_password_change`, src/auth/middleware.rs). Measured 2026-11-01: no route and
/// no console control would bump that column on its own, so a customer who thought someone else
/// was in their account had exactly one option — change the password they already knew — and a
/// customer whose picture of the intruder was "an old phone I sold" had none at all.
///
/// This is the missing verb (ported from FunnelSwift's `auth::logout_all`, the fleet reference).
/// It bumps the same column and then mints a FRESH token in the same second, because the boundary
/// read deliberately allows a session minted in the same second as the change
/// (`iat < valid_from`) — so the device that pressed the button stays signed in while every other
/// JWT dies at its next request. The new token is in the response because the caller's own old
/// token is now dead too; a 200 that silently signed the caller out of the tab in front of them
/// would be a trap.
///
/// The account row is re-read rather than reusing the claim, so the re-minted token carries the
/// CURRENT role and tenant: a claim that has since been narrowed must not be re-blessed here.
/// Idempotent — pressing it twice only moves the line forward.
pub async fn logout_all(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let user = sqlx::query_as::<_, TeamMember>("SELECT * FROM users WHERE id = $1")
        .bind(claims.sub)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::Unauthorized("User not found".into()))?;

    sqlx::query("UPDATE users SET sessions_valid_from = NOW(), updated_at = NOW() WHERE id = $1")
        .bind(user.id)
        .execute(&state.pool)
        .await?;

    let now = chrono::Utc::now().timestamp() as usize;
    let fresh = Claims {
        sub: user.id,
        email: user.email.clone(),
        aid: user.tenant_id,
        role: user.role.clone(),
        // This session proves nothing about the account's password, so it may never set one
        // without the current value — the same rule every non-signup mint follows.
        pwd_minted: false,
        exp: now + 86400 * 7,
        iat: now,
        // This device stays in the workspace it was working in; the others simply die.
        wsid: keep_or_default_wsid(&state.pool, user.tenant_id, claims.wsid.as_deref()).await,
        via_api_key: false,
    };
    let token = create_token(&fresh, &state.config.jwt_secret)
        .map_err(|e| AppError::Internal(e.to_string()))?;

    Ok(Json(serde_json::json!({
        "status": "ok",
        "message": "Every other device has been signed out. This one stays signed in.",
        "token": token,
    })))
}

/// `POST /api/v1/auth/initial-password` — `{password}`.
///
/// THE DOOR FOR A CUSTOMER WHOSE FIRST PASSWORD NEVER ARRIVED. `register` mints the first password
/// and mails it; when that send fails the account exists but nobody can sign into it, and the signup
/// page used to send the customer to a reset-code email that would fail for the same reason. This
/// endpoint lets that ONE session — the token `register` returned, whose claim `pwd_minted` says
/// "a password was minted and was not delivered" — choose a password directly.
///
/// Refused for every other credential: a `login` token and an impersonation token carry
/// `pwd_minted: false`, so a session that already PROVES knowledge of a password can never replace
/// it without `change_password`'s current-password check.
///
/// On success the hash is written AND `sessions_valid_from` moves to now — which invalidates the very
/// token used here, so the claim cannot be replayed, and ends every session minted before this
/// moment. Answers `{"status":"ok"}`; the page then sends the customer to sign in with it.
pub async fn set_initial_password(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(req): Json<InitialPasswordRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    if !claims.pwd_minted {
        return Err(AppError::Unauthorized(
            "This session may not set a password without the current one".into(),
        ));
    }
    if req.password.len() < 8 {
        return Err(AppError::BadRequest(
            "Password must be at least 8 characters".into(),
        ));
    }

    let new_hash = hash_password(&req.password).map_err(|e| AppError::Internal(e.to_string()))?;
    // `AND password_undelivered` is the whole safety of this door: it can be used exactly ONCE per
    // account, and only while the minted first password was never delivered. Measured live
    // 2026-10-27: with the JWT claim alone, a second call in the same second passed the
    // `sessions_valid_from` comparison and silently REPLACED the password the first call had set.
    let updated = sqlx::query(
        "UPDATE users SET password_hash = $1, password_undelivered = false, \
                sessions_valid_from = NOW(), \
                email_verified_at = COALESCE(email_verified_at, NOW()), updated_at = NOW() \
           WHERE id = $2 AND password_undelivered",
    )
    .bind(&new_hash)
    .bind(claims.sub)
    .execute(&state.pool)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(AppError::Unauthorized(
            "A password has already been set for this account. Sign in with it, or use the reset code."
                .into(),
        ));
    }

    tracing::info!(
        user = %claims.sub,
        "initial password chosen by the signup session — the minted one never reached the customer"
    );
    Ok(Json(serde_json::json!({"status": "ok"})))
}

/// `PUT /api/v1/auth/profile` — `{name?, username?, company?}` (programme t_2cb77960, card
/// t_9cd2c8f2).
///
/// The rules, in the words the console depends on. An ABSENT key leaves the stored value untouched,
/// so a save that only sends `name` cannot blank a company the account already set. `name`, when
/// present, goes through the SAME guard the signup door uses (`security::display_name`): trimmed,
/// non-blank, at most 200 characters, no control characters — over-long or blank is a 422 naming the
/// field, never a 500. `username` and `company` may be CLEARED by sending an empty string, because
/// both columns are nullable; over-long values there are a 400. Answers `{"status":"ok"}` — the
/// shape the fleet profile contract names.
pub async fn update_profile(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(req): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, AppError> {
    /// Longest value any of the three columns accepts from the form. Over-long is a 400, never a 500.
    const MAX_FIELD: usize = 200;

    let name = req.get("name").and_then(|v| v.as_str());
    let username = req.get("username").and_then(|v| v.as_str());
    let company = req.get("company").and_then(|v| v.as_str());

    let normalised_name = match name {
        Some(n) => {
            Some(crate::security::display_name::normalize(n).map_err(AppError::Unprocessable)?)
        }
        None => None,
    };
    for (label, v) in [("username", username), ("company", company)] {
        if let Some(v) = v {
            if v.chars().count() > MAX_FIELD {
                return Err(AppError::BadRequest(format!("{label} is too long")));
            }
        }
    }

    if let Some(n) = normalised_name {
        sqlx::query("UPDATE users SET name = $1, updated_at = NOW() WHERE id = $2")
            .bind(n)
            .bind(claims.sub)
            .execute(&state.pool)
            .await?;
    }
    if let Some(u) = username {
        let val: Option<&str> = if u.trim().is_empty() {
            None
        } else {
            Some(u.trim())
        };
        sqlx::query("UPDATE users SET username = $1, updated_at = NOW() WHERE id = $2")
            .bind(val)
            .bind(claims.sub)
            .execute(&state.pool)
            .await?;
    }
    if let Some(c) = company {
        let val: Option<&str> = if c.trim().is_empty() {
            None
        } else {
            Some(c.trim())
        };
        sqlx::query("UPDATE users SET company = $1, updated_at = NOW() WHERE id = $2")
            .bind(val)
            .bind(claims.sub)
            .execute(&state.pool)
            .await?;
    }

    Ok(Json(serde_json::json!({"status": "ok"})))
}

/// Identify an image by its MAGIC BYTES, never by a caller-supplied content type or filename
/// (FunnelSwift t_ff948669's decision, reused here). Re-exported from the ONE shared sniffer so any
/// caller written against the old name keeps working with a single implementation behind it.
#[allow(dead_code)]
pub(crate) fn sniff_image(b: &[u8]) -> Option<&'static str> {
    crate::image_store::sniff(b)
}

/// `POST /api/v1/auth/avatar` — the image bytes, per user (card t_9cd2c8f2).
///
/// TWO body shapes, ONE handler (fleet-normalised 2026-10-10). The other five apps submit a profile
/// picture as `multipart/form-data`; this app historically took it as the RAW body, so the fleet's
/// form idiom got a 400 "Unsupported picture" here. The handler now reads BOTH: `multipart/form-data`
/// takes the first file part, anything else is the body verbatim. Either way the format is decided by
/// the bytes (never a caller-declared content type), a non-image and an empty body are refused 400,
/// and a body over [`MAX_AVATAR_BYTES`] is refused 400 as well. One row per user (upsert), so
/// re-uploading replaces the picture rather than accumulating rows. Private: caller must be signed in.
pub async fn upload_avatar(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<serde_json::Value>, AppError> {
    // The ONE shared image path (crate::image_store): a multipart form OR a raw image body, the
    // 2 MB envelope, the magic-byte sniff, and a part with NO filename skipped rather than mistaken
    // for the picture — so a form that posts the picture beside a caption works.
    let (content_type, body) =
        crate::image_store::read_request_image(&state, &headers, request).await?;

    let stamp: i64 = sqlx::query_scalar(
        "INSERT INTO user_avatars (user_id, bytes, content_type, updated_at) VALUES ($1, $2, $3, NOW()) \
         ON CONFLICT (user_id) DO UPDATE SET bytes = EXCLUDED.bytes, \
         content_type = EXCLUDED.content_type, updated_at = NOW() \
         RETURNING EXTRACT(EPOCH FROM updated_at)::bigint",
    )
    .bind(claims.sub)
    .bind(&body)
    .bind(&content_type)
    .fetch_one(&state.pool)
    .await?;

    Ok(Json(serde_json::json!({
        "status": "ok",
        // Stamped with the row's own `updated_at`, so a REPLACED picture is a DIFFERENT URL and the
        // browser re-fetches instead of painting the cached old bytes (see `me()`).
        "avatar_url": format!("/api/v1/auth/avatar/{}?v={stamp}", claims.sub),
    })))
}

/// `DELETE /api/v1/auth/avatar` — remove the caller's OWN profile picture.
///
/// The upload twin only ever REPLACES the row (`ON CONFLICT (user_id) DO UPDATE`), so before this
/// route existed a picture could be swapped for another one but never taken down: an operator who
/// wanted their initials back had no way to ask, and both consoles could only offer "Change
/// picture". The per-account email-branding logo has had its own DELETE since it shipped
/// (`handlers::branding_handler::delete_logo`), so this closes the same gap on the profile.
/// Precedent copied, not redesigned: `FunnelSwift/src/auth/handlers.rs` @1c3ad32.
///
/// It writes the SESSION's own user — there is no path id to spoof, exactly the rule `upload_avatar`
/// follows — and it is idempotent: `removed` reports whether a row was actually there, so calling it
/// on an account with no picture answers 200 with `removed=0` rather than inventing a 404 for a
/// state that is already the state the caller asked for. `avatar_url` comes back empty so the caller
/// can repaint from the response instead of re-reading `/auth/me`.
///
/// ONE row carries the picture on this app and one statement clears it: the row in `user_avatars`
/// is both the bytes `get_avatar` streams AND the existence `me()` derives `avatar_url` from
/// (`SELECT EXISTS(SELECT 1 FROM user_avatars WHERE user_id = $1)`) — this app has NO pointer column
/// on `users`, so unlike FunnelSwift/ADASwift there is no second statement to write and no stale URL
/// that could survive. The route stays PRIVATE: `/api/v1/auth/avatar` is not in
/// `auth::route_policy::PUBLIC_ROUTES` (asserted by `the_deliberate_public_surfaces_stay_public`),
/// so an anonymous DELETE is refused at the boundary with 401 before it can reach this handler.
pub async fn delete_avatar(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let removed = sqlx::query("DELETE FROM user_avatars WHERE user_id = $1")
        .bind(claims.sub)
        .execute(&state.pool)
        .await?
        .rows_affected();

    Ok(Json(serde_json::json!({
        "status": "ok",
        "removed": removed,
        "avatar_url": "",
    })))
}

/// `GET /api/v1/auth/avatar/:user_id` — serve the stored picture (card t_9cd2c8f2).
///
/// ANONYMOUS BY CONSTRUCTION and narrow by design: an `<img src>` cannot carry a bearer token, so
/// the route is on `route_policy::PUBLIC_ROUTES`. It returns one thing — the bytes one user
/// uploaded, keyed by an unguessable uuid, under the content type sniffed at upload time. No tenant
/// column, no credential, no row of user data; a user with no picture answers 404. The authenticated
/// upload twin stays private.
pub async fn get_avatar(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
) -> Result<Response, AppError> {
    // A public read is fetched by a BROWSER, never by a programmer: a stale, truncated or
    // hand-typed id must answer the SAME clean 404 as an id that simply has no row, not axum's
    // `Path<Uuid>` refusal (400 "Invalid URL: UUID parsing failed…"), which the browser renders
    // as a broken image plus a parser sentence. Fleet contract measured 2026-10-26: FunnelSwift /
    // IncentiveSwift / ADASwift answer 404 here; this app and WorkflowSwift answered 400.
    let user_id = uuid::Uuid::parse_str(raw_id.trim())
        .map_err(|_| AppError::NotFound("No picture for this account".into()))?;
    let row = sqlx::query("SELECT bytes, content_type FROM user_avatars WHERE user_id = $1")
        .bind(user_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound("No picture for this account".into()))?;

    let bytes: Vec<u8> = row.try_get("bytes")?;
    let content_type: String = row.try_get("content_type")?;

    // The ONE serve path. NOT cached (kanban t_9cd2c8f2): the URL is stable per user, so ANY max-age
    // would keep serving the PREVIOUS face after a re-upload — measured live, a plain fetch of this
    // path right after an upload returned the old bytes (browser HTTP cache), which is exactly the
    // "byte-identical" promise the account screen depends on.
    Ok(crate::image_store::image_response(content_type, bytes))
}

/// The body of `POST /api/v1/auth/close-account`.
#[derive(Debug, serde::Deserialize)]
pub struct CloseAccountRequest {
    pub password: String,
    /// The word the console asks the customer to type. Judged HERE as well as in the browser, so a
    /// bare API call cannot close an account with one careless request.
    pub confirm: String,
}

/// `POST /api/v1/auth/close-account` — the signed-in customer closes their own account (2026-11-13).
///
/// Ported from FunnelSwift (migration 132), IncentiveSwift and ADASwift, where a customer could
/// already leave. Until now the only way out of this app was asking support to DELETE the user row,
/// and every foreign key from the workspace to its calls, contacts and recordings CASCADEs — so a
/// privacy request destroyed the business's history as a side effect. A closure is therefore a
/// STATE, never a delete:
///
///   * `closed_at` (migration 000058) records the decision, so the operator still sees the
///     workspace and its figures;
///   * `sessions_valid_from` is bumped in the SAME statement, one second past the current second, so
///     a token minted in the closure's own second cannot survive it (the boundary read allows a
///     credential whose `iat` equals that line — generous for a password change, a hole on a close);
///   * every live API key for the workspace is revoked, because those are durable credentials the
///     session line never covers;
///   * `login`, `forgot_password` and `reset_password` refuse a closed account by name, so nothing
///     reopens it by accident.
///
/// The password is re-verified here exactly as `change_password` does: the bearer token proves who
/// is asking, but only the password proves the person holding the session is the owner. Idempotent:
/// closing an already-closed account answers the same `account_closed`.
pub async fn close_account(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(req): Json<CloseAccountRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    if !req.confirm.trim().eq_ignore_ascii_case("CLOSE") {
        return Err(AppError::BadRequest(
            "Type CLOSE to confirm closing the account".into(),
        ));
    }

    // A DURABLE API key may never close an account (fleet standard
    // docs/account-closure-erasure-standard-2026-11-24.md §3). The key's claims are otherwise
    // indistinguishable from a session (sub/role/aid come from the owning user's live row), so
    // `via_api_key` — set ONLY in `handlers::api_key_handler::resolve_api_key` — is the one marker
    // that tells them apart. Refused on BOTH exit doors.
    if claims.via_api_key {
        return Err(AppError::Unauthorized(
            "This action requires your password and cannot be done with an API key.".into(),
        ));
    }

    let row = sqlx::query("SELECT password_hash, role, closed_at FROM users WHERE id = $1")
        .bind(claims.sub)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::Unauthorized("User not found".into()))?;

    let already: Option<chrono::DateTime<chrono::Utc>> = row.try_get("closed_at").unwrap_or(None);
    if let Some(t) = already {
        return Ok(Json(serde_json::json!({
            "status": "account_closed",
            "closed_at": t,
            "message": "Your account is closed. Every session and API key on it has been ended.",
        })));
    }

    // A platform operator account closes workspaces; it is not a customer, and losing it from a
    // dashboard button would take the console away from the person who runs the install.
    let role: String = row.get("role");
    if role == "admin" {
        return Err(AppError::Forbidden(
            "A platform operator account cannot be closed from this screen.".into(),
        ));
    }

    let hash: String = row.get("password_hash");
    if !verify_password(&req.password, &hash).unwrap_or_default() {
        return Err(AppError::Unauthorized("Your password is incorrect".into()));
    }

    // ONE statement records the decision and moves the session line, so an account can never be
    // recorded closed while a token minted a moment earlier still works.
    let closed_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "UPDATE users SET closed_at = NOW(), \
                sessions_valid_from = date_trunc('second', NOW()) + interval '1 second', \
                updated_at = NOW() \
          WHERE id = $1 AND closed_at IS NULL \
      RETURNING closed_at",
    )
    .bind(claims.sub)
    .fetch_optional(&state.pool)
    .await?;
    // A second close racing this one changed no row; answer from the row that won.
    let closed_at = match closed_at {
        Some(t) => t,
        None => {
            sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>(
                "SELECT closed_at FROM users WHERE id = $1 AND closed_at IS NOT NULL",
            )
            .bind(claims.sub)
            .fetch_one(&state.pool)
            .await?
        }
    };

    // Durable credentials are NOT covered by the session line, so they are retired explicitly.
    // Best-effort by design: the closure is already committed, and a customer's right to close
    // outranks an audit detail — a failure is logged, never turned into a failed close.
    match sqlx::query(
        "UPDATE api_keys SET revoked_at = NOW() WHERE tenant_id = $1 AND revoked_at IS NULL",
    )
    .bind(claims.aid)
    .execute(&state.pool)
    .await
    {
        Ok(r) => tracing::info!(
            user = %claims.sub,
            tenant = %claims.aid,
            revoked = r.rows_affected(),
            "account closed: session line moved and live API keys revoked"
        ),
        Err(e) => tracing::error!(
            error = %e,
            user = %claims.sub,
            tenant = %claims.aid,
            "account closed: the sessions are dead, but its API keys could not be revoked"
        ),
    }

    Ok(Json(serde_json::json!({
        "status": "account_closed",
        "closed_at": closed_at,
        "message": "Your account is closed. Every session and API key on it has been ended.",
    })))
}

// ── ERASE MY DATA (fleet standard docs/account-closure-erasure-standard-2026-11-24.md §3-§6) ────
//
// `close_account` above records a STATE: the rows stay and support can reopen. Erasure is the other
// half and is IRREVERSIBLE. Three proofs of personhood are demanded, in this order: the SESSION
// (the boundary), the PASSWORD (re-verified here), and the typed word `DELETE` (judged here AND in
// the browser, so a bare API call cannot erase an account with one careless request). A DURABLE API
// key is refused outright (`via_api_key`), an impersonation session is refused, and only the account
// owner — or the workspace's ONLY user — may press it. The destruction itself is delegated to the
// SQL function `erase_tenant` (migration 000064), which copies the billing documents into
// `erasure_billing_retention`, writes ONE `account_erasures` audit row, and deletes the workspace
// row — its foreign keys CASCADE, which is what ends this session and every API key on the account.

/// The body of `POST /api/v1/auth/erase-data`.
#[derive(Debug, serde::Deserialize)]
pub struct EraseDataRequest {
    pub password: String,
    /// The word the console asks the customer to type. Judged HERE as well as in the browser, so a
    /// bare API call cannot erase an account with one careless request.
    pub confirm: String,
}

/// `POST /api/v1/auth/erase-data` — the signed-in owner destroys the workspace and its data.
pub async fn erase_data(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(req): Json<EraseDataRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    if !req.confirm.trim().eq_ignore_ascii_case("DELETE") {
        return Err(AppError::BadRequest(
            "Type DELETE to confirm erasing the account and its data".into(),
        ));
    }

    // A DURABLE API key may never erase an account — the same refusal as `close_account` above.
    // `via_api_key` is set ONLY in `handlers::api_key_handler::resolve_api_key`.
    if claims.via_api_key {
        return Err(AppError::Unauthorized(
            "This action requires your password and cannot be done with an API key.".into(),
        ));
    }

    // An impersonation session is the OPERATOR looking through a customer's eyes; it must never
    // destroy the customer's data. The role itself IS the marker (admin_handler::impersonate).
    if claims.role == "impersonated" {
        return Err(AppError::Forbidden(
            "An impersonation session cannot erase an account.".into(),
        ));
    }

    let row = sqlx::query("SELECT password_hash, role, tenant_id, email FROM users WHERE id = $1")
        .bind(claims.sub)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::Unauthorized("User not found".into()))?;

    let hash: String = row.get("password_hash");
    let role: String = row.get("role");
    let tenant_id: uuid::Uuid = row.get("tenant_id");
    let email: String = row.get("email");

    // The session's tenant and the user's own row must agree: a token minted for another workspace
    // (an impersonation-class credential) must never erase this person's data.
    if claims.aid != tenant_id {
        return Err(AppError::Forbidden(
            "This session is not signed in to the workspace this account belongs to.".into(),
        ));
    }

    // A platform operator account closes workspaces; it is not a customer, and erasing the install's
    // own workspace from a dashboard button would take the console away from whoever runs it.
    if role == "admin" {
        return Err(AppError::Forbidden(
            "A platform operator account cannot be erased from this screen.".into(),
        ));
    }

    // Ownership: the account owner may erase the workspace, or its ONLY user may. A teammate — a
    // second user on the same workspace with a non-owner role — must not destroy the whole workspace.
    if role != "account_owner" {
        let user_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE tenant_id = $1")
            .bind(tenant_id)
            .fetch_one(&state.pool)
            .await?;
        if user_count > 1 {
            return Err(AppError::Forbidden(
                "Only the account owner can erase the workspace and its data.".into(),
            ));
        }
    }

    // A stored hash that is not a usable PHC string verifies nothing: the ordinary 401, never a 500
    // (the same rule `verify_password` states).
    if !verify_password(&req.password, &hash).unwrap_or_default() {
        return Err(AppError::Unauthorized("Your password is incorrect".into()));
    }

    // Irreversible from here. The SQL function copies the billing documents, writes the audit row
    // and deletes the workspace row in ONE statement; every FK to `tenants` CASCADEs.
    let report_text: String = sqlx::query_scalar("SELECT erase_tenant($1, $2, $3)::text")
        .bind(tenant_id)
        .bind(claims.sub)
        .bind(&email)
        .fetch_one(&state.pool)
        .await?;

    let report: serde_json::Value = serde_json::from_str(&report_text)
        .map_err(|e| AppError::Internal(format!("erase_tenant returned unparsable JSON: {e}")))?;

    let audit = report
        .get("audit_id")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    tracing::info!(
        user = %claims.sub,
        tenant = %tenant_id,
        audit = %audit,
        "account erased: workspace and its data destroyed, billing documents retained"
    );

    Ok(Json(report))
}

pub async fn forgot_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ForgotPasswordRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    // The SAME boundary rule as `register`, from the same function: an address that could never
    // receive the reset mail is refused with the same 422/field shape instead of silently
    // reporting "if the email exists…" for an address that cannot exist as a mailbox. This reply
    // is unconditional for every well-formed address, so it still leaks nothing about accounts.
    let email = email_addr::normalize(&req.email).map_err(AppError::Unprocessable)?;

    // ── RESET IS NOT A BYPASS (standard #5, kanban t_11498084) ─────────────────────────────────
    // The reset REQUEST is throttled by the same numbers as the sign-in door — five inside
    // fifteen minutes per account AND per address, same escalating lock, same sentence. It is a
    // counter of its own (`route = 'reset'`): a customer who is locked out of signing in must
    // still be able to ask for a reset, which is the way the standard says they get back in.
    //
    // Nothing here CLEARS the sign-in lock, on purpose: hammering reset must not become the
    // bypass it looks like. Only a COMPLETED reset (`reset_password`) clears it.
    let client = crate::login_throttle::client_identity(&headers);
    match crate::login_lockout::state(&state.pool, &email, &client, "reset").await {
        Ok(lock) => {
            if let Some(wait) = lock.locked_for {
                tracing::warn!(
                    "password-reset request refused: locked ({}s left, tier {} min)",
                    wait,
                    lock.lock_minutes
                );
                return Err(AppError::TooManyAttempts {
                    retry_after_secs: wait,
                });
            }
        }
        Err(e) => tracing::error!("reset lockout state unavailable: {e}"),
    }
    // Count the request itself. It is not a credential failure, but six of them inside a quarter
    // of an hour is an attack on a mailbox (and a way to farm tokens), and it answers uniformly
    // for a real and a non-existent address.
    let crossed =
        match crate::login_lockout::record_failure(&state.pool, &email, &client, "reset").await {
            Ok(lock) => lock.locked_for.map(|_| (lock.recent, lock.lock_minutes)),
            Err(e) => {
                tracing::error!("could not record a password-reset request: {e}");
                None
            }
        };

    if let Some(user) =
        sqlx::query_as::<_, TeamMember>("SELECT * FROM users WHERE lower(email) = $1")
            .bind(&email)
            .fetch_optional(&state.pool)
            .await?
    {
        // ONE audit line, at the request that crossed the threshold — same rule as sign-in.
        if let Some((failures, minutes)) = crossed {
            if let Err(e) = crate::login_lockout::audit_lock(
                &state.pool,
                &crate::login_lockout::LockSubject {
                    tenant_id: user.tenant_id,
                    user_id: user.id,
                    email_lower: &email,
                    ip: &client,
                    route: "reset",
                },
                failures,
                minutes,
            )
            .await
            {
                tracing::error!("password-reset lock audit row failed: {e}");
            }
        }
        // A CLOSED account must not receive a reset link (2026-11-13, migration 000058): a reset
        // would mint a fresh credential on an account its owner closed. The reply is byte-identical
        // to the one at the end of this function, so this adds no account-existence signal.
        let closed: Option<chrono::DateTime<chrono::Utc>> =
            sqlx::query_scalar("SELECT closed_at FROM users WHERE id = $1")
                .bind(user.id)
                .fetch_optional(&state.pool)
                .await?
                .flatten();
        if closed.is_some() {
            return Ok(Json(serde_json::json!({
                "message": "If the email exists, a password reset link has been sent"
            })));
        }

        let token = uuid::Uuid::new_v4().to_string();
        let expires_at = chrono::Utc::now() + chrono::Duration::hours(24);

        sqlx::query("UPDATE password_resets SET used = true WHERE user_id = $1 AND used = false")
            .bind(user.id)
            .execute(&state.pool)
            .await
            .ok();

        // `tenant_id` is NOT NULL (migration 000097): a reset token belongs to the account whose
        // user it was issued for, so the owner is written at issue time instead of left NULL.
        sqlx::query(
            "INSERT INTO password_resets (user_id, token, expires_at, tenant_id) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(user.id)
        // The column holds the DIGEST, never the mailed value (security::reset_token): a
        // database read must not be replayable as a login.
        .bind(crate::security::reset_token::hash(&token))
        .bind(expires_at)
        .bind(user.tenant_id)
        .execute(&state.pool)
        .await?;

        // Send password reset email via template system
        let vars = serde_json::json!({
            "name": user.name,
            "token": token,
            "app_url": "https://app.missedcallrespondr.com",
        });
        // kanban t_feab8aff: the mail is the ACCOUNT's (the user belongs to `user.tenant_id`), so
        // the tenant id is passed through — the per-tenant email branding (and any tenant template
        // override) is resolved from it. It used to be `Uuid::nil()`, which made every reset mail
        // fall back to the system default and silently ignored the account's own identity.
        match crate::email::send_template_email(
            &state.pool,
            user.tenant_id,
            &user.email,
            "password_reset",
            &vars,
        )
        .await
        {
            Ok(_) => tracing::info!("Password reset email sent to {}", user.email),
            Err(e) => tracing::error!(
                "Failed to send password reset email to {}: {}",
                user.email,
                e
            ),
        }
    }

    Ok(Json(
        serde_json::json!({"message": "If the email exists, a password reset link has been sent"}),
    ))
}

pub async fn reset_password(
    State(state): State<AppState>,
    Json(req): Json<ResetPasswordRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    if req.new_password.len() < 8 {
        return Err(AppError::BadRequest(
            "New password must be at least 8 characters".into(),
        ));
    }

    use sqlx::Row;
    let reset = sqlx::query(
        "SELECT id, user_id FROM password_resets WHERE token = $1 AND used = false AND expires_at > NOW()",
    )
    // Hash what the caller presented: the row stores the digest (security::reset_token), so the
    // mailed link is the ONLY value that can match it.
    .bind(crate::security::reset_token::hash(&req.token))
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::BadRequest("Invalid or expired reset token".into()))?;

    let reset_id: uuid::Uuid = reset.get("id");
    let user_id: uuid::Uuid = reset.get("user_id");

    // A CLOSED account (2026-11-13, migration 000058): a reset token minted BEFORE the closure must
    // not write a fresh password into a closed account. Refused BEFORE the UPDATE below, so the
    // one-shot token is not consumed by a refusal.
    let closed: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT closed_at FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_optional(&state.pool)
            .await?
            .flatten();
    if closed.is_some() {
        return Err(AppError::Forbidden(
            "This account was closed, so its password cannot be reset. Contact support if you want \
             it reopened."
                .into(),
        ));
    }

    let new_hash =
        hash_password(&req.new_password).map_err(|e| AppError::Internal(e.to_string()))?;

    // ONE TRANSACTION (kanban t_c5bfbb0a, contract §6): the password hash and the token's
    // consumption commit together, and the consume is GUARDED (`WHERE used = false`), so the link
    // is genuinely single-use. Before this, two clicks racing on the same link could both pass the
    // `used = false` SELECT above and both write a password; and a failure after the first UPDATE
    // left the account with a new password and the token still live.
    let mut tx = state.pool.begin().await?;

    // SESSION REVOCATION (kanban t_80787a0f): a password change/reset also ends every JWT
    // minted BEFORE it (`users.sessions_valid_from`), refused at the boundary read.
    sqlx::query(
        "UPDATE users SET password_hash = $1, password_undelivered = false, \
                sessions_valid_from = NOW(), \
                email_verified_at = COALESCE(email_verified_at, NOW()), updated_at = NOW() \
           WHERE id = $2",
    )
    .bind(&new_hash)
    .bind(user_id)
    .execute(&mut *tx)
    .await?;

    let consumed = sqlx::query(
        "UPDATE password_resets SET used = true, used_at = NOW() \
          WHERE id = $1 AND used = false",
    )
    .bind(reset_id)
    .execute(&mut *tx)
    .await?;
    if consumed.rows_affected() != 1 {
        // Another request consumed this token between our SELECT and this UPDATE. Nothing is
        // written: the whole transaction rolls back, so a second click cannot set a password.
        tx.rollback().await?;
        return Err(AppError::BadRequest(
            "This reset link has already been used. Request a new one.".into(),
        ));
    }

    tx.commit().await?;

    // A COMPLETED RESET IS THE OTHER WAY OUT OF THE LOCK (standard #5, kanban t_11498084): the
    // customer has just proved control of the mailbox and chosen a new password, so the sign-in
    // and reset counters for this account are cleared. Nothing else clears them early — not a
    // restart, not hammering the reset REQUEST door, only the window expiring or this.
    crate::login_lockout::clear_after_reset(&state.pool, user_id).await;

    Ok(Json(
        serde_json::json!({"message": "Password has been reset successfully"}),
    ))
}

pub async fn get_usage(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, AppError> {
    let tid = claims.aid;
    let usage = crate::features::get_usage_json(&state.pool, tid).await;
    Ok(Json(usage))
}

// ── SIGN-IN ADDRESS CHANGE (kanban t_0d1aa081) ──────────────────────────────────────────────────
//
// Ported from the fleet's proven flow (IncentiveSwift t_6b2702e3; FunnelSwift/WorkflowSwift carried
// it first) — same two routes, same table name, the same sentences. The app-specific translation is
// only the identity table: MCR's sign-in row is `users`, so the owner key is `user_id`.
//
// Two arms, and the split is the safety property:
//   * REQUEST is authenticated and writes the SESSION's own row (no path id to spoof, the rule
//     `upload_avatar` already follows), mails a link to the NEW address, and moves nothing;
//   * CONFIRM is anonymous because a link opened from a mailbox carries no session — the token IS
//     the credential. It is listed in `auth::route_policy::PUBLIC_ROUTES`; the request twin is
//     deliberately NOT, and a test asserts both.

/// Body of `POST /api/v1/auth/email-change`.
#[derive(serde::Deserialize)]
pub struct EmailChangeInput {
    pub new_email: String,
}

/// Body of `POST /api/v1/auth/email-change/confirm`. The token IS the credential the customer just
/// received by mail.
#[derive(serde::Deserialize)]
pub struct ConfirmEmailChangeInput {
    pub token: String,
}

/// `POST /api/v1/auth/email-change` — ask to move the caller's OWN sign-in address.
///
/// Writes ONE pending `email_changes` row and mails a confirmation link to the NEW address;
/// `users.email` does not move until that link is opened. That is what stops a typo (or a hostile
/// edit by someone holding a borrowed session) from locking a customer out of their own account.
///
/// Uniqueness is checked here so a clash reads as a sentence rather than a 500 out of the
/// `users_email_key` constraint, and again at confirm time because the address can be taken in
/// between.
pub async fn request_email_change(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Json(body): Json<EmailChangeInput>,
) -> Result<Json<Value>, AppError> {
    // Normalises (trim + lowercase) as well as validates — the stored value must be the address
    // that can actually receive the link, the same rule `register` follows. A malformed value is a
    // 400 with the boundary's own sentence (the fleet contract this flow answers), not a 422.
    let new_email = email_addr::normalize(&body.new_email).map_err(AppError::BadRequest)?;

    let current: Option<(String, String)> =
        sqlx::query_as("SELECT email, COALESCE(name, '') FROM users WHERE id = $1")
            .bind(claims.sub)
            .fetch_optional(&state.pool)
            .await?;
    let (current_email, name) =
        current.ok_or_else(|| AppError::NotFound("User not found".to_string()))?;

    if current_email.eq_ignore_ascii_case(&new_email) {
        return Err(AppError::BadRequest(
            "That is already your sign-in address".to_string(),
        ));
    }

    if super::signup::email_taken(&state.pool, &new_email).await? {
        return Err(AppError::BadRequest(
            "That address is already used by another account".to_string(),
        ));
    }

    // NOTHING IS WRITTEN FOR AN ADDRESS THAT CANNOT BE MAILED (parity with FunnelSwift, 2026-10-26).
    // This handler minted the token, retired the customer's previous pending change and inserted a
    // new row, then only DESCRIBED the reserved/harness class in the reply (`withheld` below). So a
    // mistyped or test address killed the genuine confirmable request (`used = true`), left an
    // unconfirmable 2-hour row behind, and the answer still said "Nothing has been changed".
    // Decide BEFORE the retire/insert: same sentence, no writes, the real request survives.
    if crate::security::probe_addr::harness_domain(&new_email).is_some() {
        tracing::info!(
            email = %new_email,
            "email-change: reserved/harness address refused before any write; nothing sent, nothing stored"
        );
        return Ok(Json(serde_json::json!({
            "status": "pending",
            "delivered": false,
            "new_email": new_email,
            "message": "This address is a reserved test address, so no mail was sent. Nothing has been changed."
        })));
    }

    let token = uuid::Uuid::new_v4().to_string();
    let expires_at = chrono::Utc::now() + chrono::Duration::hours(2);

    // One live request per user: retire the previous row before inserting the new one, so a
    // customer who mistyped once cannot redeem the older link afterwards.
    sqlx::query("UPDATE email_changes SET used = true WHERE user_id = $1 AND used = false")
        .bind(claims.sub)
        .execute(&state.pool)
        .await
        .ok();

    sqlx::query(
        "INSERT INTO email_changes (user_id, new_email, token, expires_at)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(claims.sub)
    .bind(&new_email)
    .bind(&token)
    .bind(expires_at)
    .execute(&state.pool)
    .await?;

    let app_url = crate::branding::APP_URL;
    let link = format!("{app_url}/confirm-email-change?token={token}");
    let greeting = if name.trim().is_empty() {
        "there"
    } else {
        name.trim()
    };
    let vars = serde_json::json!({
        "name": greeting,
        "new_email": new_email,
        "link": link,
        "token": token,
        "app_url": app_url,
    });
    // `claims.aid` is the tenant the account belongs to: it selects the per-account branding and
    // the account's own template row (or the app default), exactly as the welcome/reset mails do.
    if let Err(e) = crate::email::send_template_email(
        &state.pool,
        claims.aid,
        &new_email,
        "email_change",
        &vars,
    )
    .await
    {
        tracing::error!(
            "email-change: the confirmation mail could not be handed to the provider for {}: {}",
            new_email,
            e
        );
        // No link reached the customer, so the pending row must not look redeemable.
        sqlx::query("UPDATE email_changes SET used = true WHERE token = $1")
            .bind(&token)
            .execute(&state.pool)
            .await
            .ok();
        return Err(AppError::BadRequest(
            "We could not send the confirmation link, so nothing was changed. Try again in a moment."
                .to_string(),
        ));
    }

    // A reserved test address (RFC-2606, or a domain the fleet harness owns) is withheld at the
    // sender — `email::send_email_request` never hands it to a relay — so say that plainly instead
    // of telling the caller to check a mailbox that can never receive mail.
    let withheld = crate::security::probe_addr::harness_domain(&new_email).is_some();

    Ok(Json(serde_json::json!({
        "status": "pending",
        "delivered": !withheld,
        "new_email": new_email,
        "message": if withheld {
            "This address is a reserved test address, so no mail was sent. Nothing has been changed."
        } else {
            "Check the new address for a confirmation link. Your sign-in email stays the same until you open it."
        },
    })))
}

/// `POST /api/v1/auth/email-change/confirm` — anonymous by necessity: the token IS the credential
/// the customer just received, and a link opened in a browser carries no session.
///
/// Reads ONE unexpired `email_changes` row, moves that user's OWN `users.email` and nothing else,
/// and marks the row used so a forwarded link cannot be replayed.
pub async fn confirm_email_change(
    State(state): State<AppState>,
    Json(body): Json<ConfirmEmailChangeInput>,
) -> Result<Json<Value>, AppError> {
    let token = body.token.trim().to_string();
    if token.is_empty() {
        return Err(AppError::BadRequest(
            "The confirmation link is missing its code".to_string(),
        ));
    }

    let row: Option<(uuid::Uuid, uuid::Uuid, String)> = sqlx::query_as(
        "SELECT id, user_id, new_email FROM email_changes
         WHERE token = $1 AND used = false AND expires_at > NOW()",
    )
    .bind(&token)
    .fetch_optional(&state.pool)
    .await?;
    let (change_id, user_id, new_email) = row.ok_or_else(|| {
        AppError::BadRequest("That confirmation link is invalid or has expired".to_string())
    })?;

    // The address may have been taken between the request and this confirmation.
    let taken: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM users WHERE lower(email) = $1 AND id <> $2 LIMIT 1")
            .bind(&new_email)
            .bind(user_id)
            .fetch_optional(&state.pool)
            .await?;
    if taken.is_some() {
        return Err(AppError::BadRequest(
            "That address has since been used by another account, so nothing was changed"
                .to_string(),
        ));
    }

    let moved: Option<String> = sqlx::query_scalar(
        "UPDATE users SET email = $1, updated_at = NOW() WHERE id = $2 RETURNING email",
    )
    .bind(&new_email)
    .bind(user_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| {
        // The pre-check above cannot be atomic: another account can take the address between it and
        // this UPDATE. `users_email_lower_key` is the backstop, and the person gets the same honest
        // answer the pre-check gives instead of a 500 from the index (kanban t_e739b596).
        if crate::auth::signup::is_duplicate_email(&e) {
            return AppError::Conflict(
                "That address has since been used by another account, so nothing was changed"
                    .to_string(),
            );
        }
        AppError::from(e)
    })?;
    let moved = moved.ok_or_else(|| AppError::NotFound("User not found".to_string()))?;

    sqlx::query("UPDATE email_changes SET used = true WHERE id = $1")
        .bind(change_id)
        .execute(&state.pool)
        .await?;

    tracing::info!(
        "email-change: user {} moved its sign-in address to {}",
        user_id,
        moved
    );

    Ok(Json(serde_json::json!({
        "status": "ok",
        "email": moved,
        "message": "Your sign-in address has been changed. Use it the next time you sign in.",
    })))
}
