use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct AppConfig {
    pub database_url: String,
    /// The MIGRATION role's URL (`MIGRATION_DATABASE_URL`), used for `sqlx::migrate!` and nothing
    /// else (ARCHITECTURE §6 trap #3, kanban t_36ddae49). DDL needs the table OWNER; the request
    /// path must NOT be the owner or `FORCE ROW LEVEL SECURITY` is bypassed silently. Unset falls
    /// back to `DATABASE_URL`, which is only correct on a database where the app role still owns
    /// the tables — the boot log names which role each pool uses so that is never a guess.
    pub migration_database_url: Option<String>,
    pub jwt_secret: String,
    pub server_port: u16,
    pub server_host: String,
    pub internal_sync_key: String,
    pub funnelswift_url: String,
    /// PayPal's public webhook identifier (PayPal dashboard → app → Webhooks) used by the
    /// `POST /api/v1/webhooks/paypal` receiver to verify `paypal-transmission-sig` against
    /// PayPal's `verify-webhook-signature` API.
    ///
    /// NOT a secret and NOT the shared internal sync key: it names WHICH webhook configuration
    /// PayPal must verify against, so it must be independent of INTERNAL_SYNC_KEY and rotating
    /// that credential cannot invalidate webhook verification (the shape ADASwift
    /// t_2be56050/t_9a1da415 shipped).
    ///
    /// Optional on purpose: unset is not an outage, it is an unconfigured receiver — the webhook
    /// then answers `503 paypal_not_configured` and processes nothing (kanban t_5cf44e1b).
    /// Resolution order is this value, then the active `paypal` provider row's `webhook_secret`
    /// (the field the admin console's Payment providers panel writes), so PayPal can be enabled
    /// from the console without a redeploy.
    pub paypal_webhook_id: String,
    /// This deployment's Telnyx ACCOUNT Ed25519 public key (base64, 32 bytes), from Telnyx Mission
    /// Control. The credential `POST /api/v1/telnyx/webhook` verifies every delivery against
    /// (kanban t_0e4ae7b7).
    ///
    /// There is NO universal Telnyx public key — it is per account — so the receiver cannot carry
    /// one and must be configured. Optional on purpose: unset is not an outage, it is an
    /// UNCONFIGURED receiver, and the receiver answers `503 telnyx_verification_not_configured`
    /// and applies NOTHING (fail closed). A delivery that cannot be verified is never acted on.
    /// `TELNYX_PUBLIC_KEY`.
    pub telnyx_public_key: Option<String>,
    /// How far a Telnyx delivery's `telnyx-timestamp` may be from THIS host's clock before the
    /// receiver refuses it even though its Ed25519 signature verified (kanban t_0e4ae7b7, the
    /// freshness arm). An absolute difference, so a stamp in the FUTURE is bounded the same way as
    /// one in the past. Defaults to Telnyx's own 300 s; a host whose clock wanders can be widened
    /// without a rebuild. `TELNYX_SIGNATURE_TOLERANCE_SECS`.
    pub telnyx_signature_tolerance_secs: i64,
    /// How far a Stripe delivery's `t=` stamp may be from THIS host's clock before the receiver
    /// refuses it even though its HMAC verified (kanban t_4754e612, the freshness arm of the
    /// `stripe_webhook` contract, the port of ADASwift t_08628ca6 / WorkflowSwift t_72a4bcdf). An
    /// absolute difference, so a stamp in the FUTURE is bounded the same way as one in the past.
    /// Defaults to Stripe's own 300 s; a host whose clock wanders can be widened without a
    /// rebuild. `STRIPE_WEBHOOK_TOLERANCE_SECS`.
    pub stripe_signature_tolerance_secs: i64,
    /// How long a request BODY may take to arrive before the request is answered `408` and its
    /// task, connection and partially-read body buffer are released (kanban t_7f688018, the
    /// missedcallrespondr arm of the fleet-wide body-read deadline).
    ///
    /// A bound on the body's ARRIVAL, not on the handler: these routes verify a signature or a key
    /// *after* the body is read, so a wall-clock budget over the handler would drop work that was
    /// legitimately in progress (a verified payment, a captured call). Same posture as the two
    /// bounds above: unset or unparseable falls back to the default rather than refusing to boot,
    /// and the value is clamped (5..=300) so a mistyped one cannot become an outage. The clamp and
    /// the default live in `body_deadline.rs`; `BODY_READ_DEADLINE_SECS` overrides.
    pub body_read_deadline_secs: u64,
}

impl AppConfig {
    pub fn from_env() -> Self {
        Self {
            // Placeholder only: main() awaits PgPool::connect() before binding, so a missing
            // DATABASE_URL fails loudly at startup (see the connection error), never silently.
            database_url: std::env::var("DATABASE_URL").unwrap_or_else(|_| {
                "postgres://swift:swift@localhost:5432/missedcallrespondr".into()
            }),
            migration_database_url: std::env::var("MIGRATION_DATABASE_URL").ok(),
            // Secret: no fallback. A literal here would be a signing key published in this
            // public repo, so a missing JWT_SECRET must stop the process instead.
            jwt_secret: required_secret("JWT_SECRET"),
            // Bind address comes from the deploy env, same keys as the rest of the fleet
            // (ADASwift/IncentiveSwift read HOST/PORT; /etc/swift/env/missedcall.env supplies
            // HOST=127.0.0.1). The old SERVER_HOST/SERVER_PORT names nothing ever set, so the
            // service ignored the operator and bound 0.0.0.0:8088 on every interface.
            server_port: std::env::var("PORT")
                .unwrap_or_else(|_| "8088".into())
                .parse()
                .unwrap_or(8088),
            server_host: std::env::var("HOST").unwrap_or_else(|_| "0.0.0.0".into()),
            // Secret: no fallback and no empty value. The internal endpoints compare this
            // against the X-Internal-Key header, so an empty key would authorise a request
            // that simply omits the header.
            internal_sync_key: required_secret("INTERNAL_SYNC_KEY"),
            funnelswift_url: std::env::var("FUNNELSWIFT_URL")
                .unwrap_or_else(|_| "http://localhost:8080".into()),
            // `TAG_PROVISION_TENANT_SLUG` went with `POST /api/v1/internal/tag-provision` (kanban
            // t_c2353c90): the route had no caller, so nothing reads the slug any more.
            // Optional, empty when unset: see the field's doc comment. Read once here so the
            // webhook receiver never has to touch the environment per request.
            paypal_webhook_id: std::env::var("PAYPAL_WEBHOOK_ID").unwrap_or_default(),
            // Telnyx delivery verification (kanban t_0e4ae7b7). `Option`, and an empty value is
            // normalised to `None`, so a stray `TELNYX_PUBLIC_KEY=` line in the deploy env leaves
            // the receiver unconfigured (503, nothing applied) rather than "configured" with a key
            // that verifies nothing. Read once here so the request path never touches the env.
            telnyx_public_key: std::env::var("TELNYX_PUBLIC_KEY")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty()),
            // Telnyx signature freshness. Same posture as the bounds below: unset or unparseable
            // falls back to Telnyx's own 300 s rather than refusing to boot, and the value is
            // clamped so a mistyped one cannot become an outage — 0 would refuse every delivery
            // whose stamp is not this exact second, and a day-sized value would hand a captured
            // delivery a day-long replay window.
            telnyx_signature_tolerance_secs: std::env::var("TELNYX_SIGNATURE_TOLERANCE_SECS")
                .ok()
                .and_then(|v| v.trim().parse::<i64>().ok())
                .unwrap_or(crate::security::telnyx_signature::DEFAULT_SIGNATURE_TOLERANCE_SECS)
                .clamp(30, 86_400),
            // Stripe signature freshness (kanban t_4754e612). Same posture as the two bounds
            // above: unset or unparseable falls back to the default (Stripe's own 300 s) rather
            // than refusing to boot, and the value is clamped so a mistyped one cannot become an
            // outage — 0 would refuse every delivery whose stamp is not this exact second, and a
            // day-sized value would hand a captured `Stripe-Signature` header a day-long replay
            // window.
            stripe_signature_tolerance_secs: std::env::var("STRIPE_WEBHOOK_TOLERANCE_SECS")
                .ok()
                .and_then(|v| v.trim().parse::<i64>().ok())
                .unwrap_or(
                    crate::handlers::checkout_handler::DEFAULT_STRIPE_SIGNATURE_TOLERANCE_SECS,
                )
                .clamp(30, 86_400),
            // Body-read deadline (kanban t_7f688018). 5 is the floor because below it the bound
            // starts shedding a legitimately slow sender; 300 the ceiling because above it the
            // bound stops being one for a stranger holding a connection open on a public receiver.
            body_read_deadline_secs: std::env::var("BODY_READ_DEADLINE_SECS")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(crate::body_deadline::DEFAULT_BODY_READ_DEADLINE_SECS)
                .clamp(
                    crate::body_deadline::MIN_BODY_READ_DEADLINE_SECS,
                    crate::body_deadline::MAX_BODY_READ_DEADLINE_SECS,
                ),
        }
    }
}

/// Read a secret-shaped env var: it must be present and non-empty, otherwise the process
/// must not start. A silent fallback here would either ship a signing key that is published
/// in this repo, or let an internal-key gate compare "" against a request that omits the
/// header. Same shape as WorkflowSwift/src/config.rs.
fn required_secret(key: &str) -> String {
    match std::env::var(key) {
        Ok(value) if !value.trim().is_empty() => value,
        Ok(_) => panic!("{key} environment variable must not be empty"),
        Err(_) => panic!("{key} environment variable is required"),
    }
}

#[derive(Debug, Serialize, Deserialize, FromRow)]
#[allow(dead_code)]
pub struct Account {
    pub id: uuid::Uuid,
    pub name: String,
    pub slug: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, Deserialize, FromRow)]
pub struct TeamMember {
    pub id: uuid::Uuid,
    pub email: String,
    pub password_hash: String,
    pub name: String,
    pub tenant_id: uuid::Uuid,
    pub role: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: uuid::Uuid,
    pub email: String,
    pub aid: uuid::Uuid,
    pub role: String,
    /// TRUE only on the token `register` returns when it had to MINT the first password and the
    /// mail carrying it did not leave the building. `set_initial_password` is the only handler that
    /// accepts it, and setting the password ends the token (`sessions_valid_from`), so the claim can
    /// never be replayed. Every other mint leaves it `false`; `#[serde(default)]` keeps tokens
    /// issued before this field existed decodable (they were all delivered-password sessions).
    #[serde(default)]
    pub pwd_minted: bool,
    pub exp: usize,
    pub iat: usize,
    /// The workspace this session is working in (`workspaces.id`). `None` on a token minted before
    /// the switcher shipped, or on an impersonation/API-key token. Switching re-mints with this set.
    #[serde(default)]
    pub wsid: Option<String>,
    /// TRUE only on the Claims [`crate::handlers::api_key_handler::resolve_api_key`] synthesises for
    /// a live `mcr_` API key — the one marker that tells a DURABLE key apart from a session, because
    /// the key's `sub`/`role`/`aid` otherwise come from its owning user's live row and are
    /// indistinguishable from a session's. `close_account` and `erase_data` refuse it (401): a key
    /// that never expires must not be able to close or erase an account. Every session mint leaves
    /// it `false`; `#[serde(default)]` keeps tokens issued before this field existed decodable.
    #[serde(default)]
    pub via_api_key: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    /// Refused when non-empty (David, 2026-12-14): sign-up takes name + email + workspace only.
    /// The account is created with no usable password and the customer sets their own through
    /// the single-use link the server emails. A missing field deserialises to `""`.
    #[serde(default)]
    pub password: String,
    pub name: String,
    /// OPTIONAL: with no workspace-name field the handler derives `"<name>'s Workspace"`.
    #[serde(default)]
    pub account_name: String,
    /// OPTIONAL: the tier the visitor picked on the public pricing page (`/register/?plan=<slug>`).
    /// Accepts the fleet's `plan_slug` spelling too, so an older link keeps working. Absent, empty or
    /// `free` files no request; an unknown or retired slug is ignored (a preference never refuses
    /// an account) — see `tickets_handler::record_signup_plan_request`.
    #[serde(default, alias = "plan_slug")]
    pub plan: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AuthResponse {
    pub token: String,
    pub team_member: TeamMemberResponse,
    /// `Some(..)` on the REGISTER answer only: whether the login mail carrying the first password
    /// actually left the building. A customer whose mail failed held an account nobody could sign
    /// into while the page told them to check an inbox that would stay empty (the same defect
    /// FunnelSwift, ADASwift and IncentiveSwift answer this field for). Absent on login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials_emailed: Option<bool>,
    /// `Some(..)` on the REGISTER answer only, when the visitor arrived from the pricing page with
    /// a PAID tier picked: the tier the operator's Plan Requests queue now holds for them. The other
    /// three signup doors (FunnelSwift, ADASwift, IncentiveSwift) publish this, and the signup page
    /// reads it to tell the visitor what happened to their pick; this door filed the ticket and said
    /// nothing, so a customer who chose "Pro Monthly $49" was seated on Free with no word about it.
    /// Absent when no request was filed (no pick, a free pick, a retired slug, or a DB hiccup) — the
    /// page must then say nothing rather than invent a promise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_request: Option<PlanRequestNotice>,
}

/// The tier a signup asked for, in the shape the signup page renders (`plan_name` is the catalogue's
/// own name, e.g. "Pro Monthly", never a slug).
#[derive(Debug, Serialize, Deserialize)]
pub struct PlanRequestNotice {
    pub plan_name: String,
    pub plan_slug: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TeamMemberResponse {
    pub id: uuid::Uuid,
    pub email: String,
    pub name: String,
    #[serde(rename = "account_id")]
    pub tenant_id: uuid::Uuid,
    pub role: String,
}

impl From<TeamMember> for TeamMemberResponse {
    fn from(u: TeamMember) -> Self {
        Self {
            id: u.id,
            email: u.email,
            name: u.name,
            tenant_id: u.tenant_id,
            role: u.role,
        }
    }
}

/// The signed-in account as `GET /api/v1/auth/me` answers it (programme card t_2cb77960, this app's
/// card t_9cd2c8f2).
///
/// Deliberately a SEPARATE struct from [`TeamMemberResponse`]: this one carries the fields the
/// account screen renders, including the REAL plan tier (`plan_name`, resolved from
/// `tenant_plans JOIN plans`) and the picture URL, neither of which the login/register responses
/// need or can cheaply know. The console signs in against `/auth/login` and then re-reads this
/// route, so `plan_name` is always the live tier and never a word the UI guessed.
///
/// Every optional field is `skip_serializing_if` so a field the account has not set is simply
/// absent from the JSON, and the console treats absent and null identically.
#[derive(Debug, Serialize, Deserialize)]
pub struct MeResponse {
    pub id: uuid::Uuid,
    pub email: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub company: Option<String>,
    #[serde(rename = "account_id")]
    pub tenant_id: uuid::Uuid,
    pub role: String,
    /// The real plan tier name for this account's tenant ("Free", "Pro", …). Never the literal
    /// word "User" — that stray label is the FunnelSwift defect this programme removes.
    pub plan_name: String,
    /// Whether that tier was actually CHOSEN — i.e. the workspace holds an active
    /// `tenant_plans` row — as opposed to `plan_name` being the enforced fallback.
    ///
    /// `plan_name` alone cannot carry this: it falls back to "Free" for a workspace with no
    /// row at all, so a screen that badges "current plan" from the name tells a customer they
    /// hold a plan they never picked. ADASwift and FunnelSwift settled this on 2026-10-28
    /// (`plan.assigned` / `plan_assigned`); this is the same flag under the same name. Always
    /// serialised (not optional) so the console has one shape to read.
    pub plan_assigned: bool,
    /// The tier's SLUG — the fleet's plan identifier (cron `default`, 2026-11-09). The tag→free-
    /// account provisioning contract names a tier by `source_app` + `plan_slug`, and every sibling
    /// app answers this key on `/auth/me` (ADASwift, MissedCall-as-of-now, FunnelSwift, WorkflowSwift,
    /// IncentiveSwift); this route carried only the display NAME. Resolved from the same
    /// `tenant_plans JOIN plans` row `plan_name` reads, so the two cannot name different tiers, and
    /// it falls back to the install's cheapest active plan's slug for a workspace holding none —
    /// exactly the tier `plan_name` labels "Free". Absent only when no plan row exists at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_slug: Option<String>,
    /// The BILLING TERM the workspace actually holds — `"monthly"` or `"yearly"` (cron 2026-11-10).
    ///
    /// The billing screen lets a customer buy either term and the invoice path already reads
    /// `tenant_plans.billing_cycle`, but nothing told the CUSTOMER which one they were on: the
    /// "current plan" card printed the tier name alone, so a workspace billed yearly looked
    /// identical to one billed monthly. Read from the SAME active `tenant_plans` row `plan_name`
    /// names. Absent for a workspace holding no plan, and for an operator-seated switch
    /// (`billing_cycle = 'manual'`, no recurring charge) — the card then says nothing rather than
    /// claiming a term nobody is billed on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_cycle: Option<String>,
    /// `/api/v1/auth/avatar/<id>` when the account has uploaded a picture, absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    /// WHICH workspace THIS SESSION is in — the `wsid` the switcher re-mints
    /// (`POST /api/v1/workspaces/:id/switch`). Cron `default`, 2026-11-19: the workspaces
    /// API could move a session between workspaces but `/auth/me` never said where the
    /// caller stood, so a console could list workspaces and had no way to mark the one the
    /// session is actually in. Absent for a token minted before the switcher shipped (the
    /// session is then on the account's default workspace), which is why the screen falls
    /// back to the `is_default` row rather than inventing a position.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// The workspace's BUSINESS DOMAIN (`tenants.business_domain`, canonical hostname; "" when not
    /// set yet — David, 2026-12-14). Always serialised: the console's first-sign-in notice reads
    /// it to say the business domain is missing and point at the Profile screen's field.
    #[serde(default)]
    pub business_domain: String,
    /// TRUE when this workspace carries `tenants.is_agency` — the ONE account (SwiftImpact
    /// Solutions) that gets the Agency tab (migration 000122, Muse bus 9563/9566/9567). Always
    /// serialised so the console can decide whether to render the tab at all.
    #[serde(default)]
    pub agency: bool,
}

#[derive(Debug, Deserialize)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Debug, Deserialize)]
pub struct InitialPasswordRequest {
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct ForgotPasswordRequest {
    pub email: String,
}

#[derive(Debug, Deserialize)]
pub struct ResetPasswordRequest {
    pub token: String,
    pub new_password: String,
}
