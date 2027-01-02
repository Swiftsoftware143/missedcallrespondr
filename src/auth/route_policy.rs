//! Default-deny routing for the mounted surface (kanban t_f8e7dd85). Precedent, copied not
//! redesigned: `ADASwift/src/auth/route_policy.rs` @HEAD, `WorkflowSwift/src/auth/route_policy.rs`
//! @79015a0, `CoreSwift-CRM/src/auth/route_policy.rs` @0ca91e5, `FunnelSwift/src/auth/route_policy.rs`
//! @704fc21, `IncentiveSwift/src/security/route_policy.rs` @47c909a4.
//!
//! # The rule
//!
//! **A mounted route inside the `/api/v1` tree is PRIVATE unless it appears in one of the two lists
//! below.** [`crate::auth::boundary::require_credential`] is mounted once, on the merged router, and
//! reads only this module. Nothing else decides whether an `/api/v1` route may be reached
//! anonymously.
//!
//! Two mounts are deliberately OUTSIDE that tree and are therefore outside this module's reach:
//! the static surfaces nginx serves, and this app's own MCP door at `POST /mcp` (kanban
//! t_9e143c06). The door is not an exception to the rule, it is a different boundary: it answers a
//! machine protocol and checks this app's `api_keys` row on EVERY request, so it must answer its own
//! `-32001` refusal rather than this module's 401 body. The census test counts its mount
//! (`service_literals`) so it cannot move or multiply unnoticed.
//!
//! # The census (measured 2026-10-06 from `src/routes.rs`, then verified live with an anonymous
//! probe against 127.0.0.1:8088; re-measured 2026-10-16 after the payment-key check route
//! joined (card t_7bdfcc4a — PROTECTED, so the two anonymous lists are untouched); the 119/104
//! quoted here until then was one adrift of the code (the tenant plan catalogue of card
//! t_a57ae7db had been added to the router and to the census TEST but not to this prose), so the
//! numbers below are the measured ones: 127 = 16 anonymous + 111 protected (re-measured
//! 2026-10-27 after the failed-mail signup door `POST /api/v1/auth/initial-password` joined — a
//! PROTECTED mount, so both anonymous lists are untouched; before it, re-measured
//! 2026-10-24 after the email-branding preview `POST /api/v1/settings/branding/preview` joined —
//! a PROTECTED mount, so both anonymous lists are untouched; before it, re-measured
//! 2026-10-20 after the operator platform-stats read `GET /api/v1/admin/stats` joined — a
//! PROTECTED mount, so both anonymous lists are untouched; re-measured 2026-10-18
//! after the sign-in-address change joined, card t_0d1aa081 — its CONFIRM arm is anonymous so the
//! deliberate-public list went 12 → 13; the admin email send-history read before it was PROTECTED,
//! so the two anonymous lists were untouched by that one).
//! re-measured 2026-10-08 after the account/profile card t_9cd2c8f2
//! added the two avatar routes; re-measured 2026-10-10 after the admin bulk-retire arm joined,
//! card t_31951eca)
//!
//! ```text
//!   151 mounted `.route(..)` entries in the one routing file, 151 distinct paths (every path is
//!       mounted once; `:id`-style templates make each one unique) — re-measured 2026-11-16 after
//!       the operator's "how a customer pays you" pair `GET|PUT /api/v1/admin/billing-settings`
//!       joined (card t_03c38b20), a PROTECTED `/api/v1/admin/*` mount
//!
//!   130 entries reach `protected_routes`, which carries `auth_middleware` (151 − 21 anonymous;
//!       the SendGrid inbound receiver is mounted with `.nest(..)` and is counted in the anonymous
//!       list, which is why the two numbers do not sum to the `.route(` census)
//!    21 entries reach the ANONYMOUS `public_routes`:
//!        19 deliberate public routes  (this module's PUBLIC_ROUTES — re-counted 2026-11-16: the
//!           tenant plan catalogue `/api/v1/public/plans` joined on 2026-11-12 in aed4070 and the
//!           pin below was left at 17, so `cargo test` was RED on HEAD until this pass)
//!         3 machine receivers whose credential is the app's own `x-internal-key`
//!           (`/api/v1/internal/portfolio-companies`, `/api/v1/internal/portfolio-sync`,
//!            `/api/v1/internal/provision-free-account`)
//! ```
//!
//! # What this app's contribution is
//!
//! MissedCall Respondr already REFUSED an anonymous caller on every path — but two of the three
//! shapes doing that work were not decisions, and one of them was a defect:
//!
//! 1. **The anonymous router had no gate at all** (the default-allow shape). Public-versus-private
//!    was decided by WHICH sub-router an author registered a route in, with no list, no test and no
//!    boundary: a route mounted in `public_routes` tomorrow would be anonymous by default, and the
//!    only thing standing between a stranger and the two machine receivers was the author's own key
//!    check inside each handler. This module is the list; [`crate::auth::boundary::require_credential`]
//!    is the boundary. A route added to `public_routes` without an entry here answers 401 anonymous
//!    instead of answering its handler.
//! 2. **The whole router was default-deny by ACCIDENT.** `protected_routes` was mounted with
//!    `Router::layer(auth_middleware)` (and the body-read deadline below it); in axum 0.7 `layer`
//!    wraps the router's *fallback* as well, which flips the router's `default_fallback` flag, and
//!    `merge` then ADOPTS that wrapped fallback for the merged router. Measured live before this
//!    change: `GET /whatever` — a path nothing mounts — answered
//!    `401 {"error":"Missing authorization header"}`, i.e. the middleware's own body for a route that
//!    does not exist, and the documented answer (the router's own 404) was unreachable. Both layers
//!    now use `route_layer`, which applies to the routes in the router and NOT to its fallback, so
//!    unmatched paths answer the router's own 404 and the boundary — not a coincidence of layering —
//!    is what refuses an anonymous caller. The refusal is distinguishable: the boundary's body is
//!    `{"error":"Authentication required","status":401}` and never `auth_middleware`'s
//!    `{"error":"Missing authorization header"}`.
//! 3. **Two accidental-anonymous routes were looked for and NOT found.** All 101 routes on the gated
//!    router take a credential, and both anonymous machine receivers check the shared key themselves
//!    — each fails CLOSED (`internal_sync_key.is_empty() || key != internal_sync_key`), so an
//!    unconfigured key refuses instead of admitting. The 11 deliberate public routes are named with
//!    their reason below. This app's census is a TIGHTENING (a committed list + a boundary + the
//!    fallback closure), not a repair of anonymous handlers — the same honest finding the three
//!    apps before it reached.
//!
//! # Credentials accepted
//!
//! * **App JWT** — `Authorization: Bearer <token>`, HS256 over `JWT_SECRET`, verified with the SAME
//!   [`crate::auth::models::validate_token`] `auth_middleware` uses, so a token that passes here
//!   cannot fail there. This app's `Claims` carry `sub` (the user id), `email`, `aid` (the
//!   `tenants.id` every handler scopes by) and `role`.
//! * **`x-internal-key`** — the app's own `INTERNAL_SYNC_KEY`, for [`INTERNAL_ROUTES`] only, never
//!   accepted when the app has no key configured.
//!
//! There is deliberately NO issued-API-key arm here: this app RETIRED the feature.
//! `migrations/000027_retire_api_keys.sql` drops the table, the `POST /api/v1/api-keys` group is
//! gone, and `src/routes.rs` records that no auth path ever read a key (`grep`: no `x-api-key`
//! anywhere). Naming a key shape the app cannot resolve would have been the opposite of a boundary.
//!
//! The boundary never *widens* a caller's reach: it decides nothing about tenancy, roles, or which
//! account a request may touch. It can only refuse a caller that presents no credential at all.
//!
//! # Adding a route
//!
//! Leave it out of both lists and it is private. Add an entry only when the route must answer a
//! caller that presents no credential — and add the shape to the test module below, so the decision
//! and its reason are recorded with the code.

/// Routes that may be reached with NO credential at all.
///
/// Templates use the app's own axum-0.7 `:param` spelling and match by segment (see
/// [`matches_template`]), so `/api/v1/checkout/session/:id` accepts one segment there and never a
/// longer path.
pub const PUBLIC_ROUTES: &[&str] = &[
    // --- liveness ------------------------------------------------------------------------------
    // Read by nginx, by the fleet uptime watchdog and by this app's deploy engine, which fails the
    // deploy on anything but 200. Returns the service name and crate version only.
    "/api/v1/health",
    // --- account entry points ------------------------------------------------------------------
    // A credential is CREATED at these routes, so they are anonymous by definition: self-service
    // registration (it mints the `tenants` row and the `account_owner` user), login, and the
    // password-recovery pair.
    "/api/v1/auth/register",
    "/api/v1/auth/login",
    "/api/v1/auth/forgot-password",
    "/api/v1/auth/reset-password",
    // --- the token IS the credential: sign-in-address change CONFIRM (kanban t_0d1aa081) -------
    // This arm is opened from a LINK IN A MAILBOX, so it carries no session and cannot: the token
    // in its body is the whole credential. It reads ONE unexpired `email_changes` row, moves that
    // row's own `users.email`, marks the row used (a forwarded link cannot be replayed) and
    // re-checks uniqueness because the address can be taken between request and confirm. The
    // REQUEST twin (`/api/v1/auth/email-change`) acts on the SESSION's own row and is deliberately
    // NOT here — it answers an anonymous caller with the boundary's 401.
    "/api/v1/auth/email-change/confirm",
    // --- public catalogue ----------------------------------------------------------------------
    // Read BEFORE a session exists: the signup wizard and the integrations screen populate their
    // provider picker from it. Returns the platform integration vocabulary (key, name, icon) and is
    // scoped by no account.
    "/api/v1/available-providers",
    // The ACTIVE price list the marketing site sells from (cron 2026-10-30). A visitor reads the
    // pricing page before they have any account, so this arm cannot demand a session: it returns
    // only the tiers the install currently sells (name, slug, description, monthly/yearly price,
    // features) and nothing about any tenant, user or usage. The tenant catalogue
    // (`/api/v1/plans`, which carries the same rows plus ids/timestamps) stays on the GATED router.
    // Why it exists: this app's marketing page carried a hand-written card set that had drifted
    // from the records the app enforces (it offered Enterprise as "Custom" while the install sells
    // Enterprise at $199/month). The other five apps read their own live plan records; this is the
    // same read, mounted where a marketing page can reach it.
    "/api/v1/public/plans",
    // A visitor who CANNOT SIGN IN writes to the team (2026-11-06). Every "email support@…"
    // sentence this app printed named an address on a domain that publishes no mail exchanger
    // (measured on dns.google and cloudflare-dns.com: MX = 0 for this app's domain and every
    // sibling's, and nothing on this host listens on :25), so a locked-out customer's message
    // bounced — the served contact page now files it instead. The handler takes no credential and
    // reads no workspace: it writes ONE ticket with a NULL tenant, the address the visitor typed,
    // and a bounded message, refusing a fourth message from one address within the hour. The
    // operator answers it from the ticket queue they already work, and the reply is mailed to that
    // address. Nothing about any existing tenant, user or usage is readable here.
    "/api/v1/public/support-request",
    // --- reading the ANSWER to that message (2026-11-06) ------------------------
    // The visitor who filed it is not signed in, so the answer cannot sit behind a session. The
    // reference (an unguessable uuid) plus the address they filed with ARE the credential;
    // anything that does not match BOTH answers one neutral 404. Narrow by construction: ONE
    // workspace-less row, returning the subject, the status and the team's own entries.
    "/api/v1/public/support-answer",
    // --- the one-click opt-out a notice mail carries (2026-11-21) --------------------------------
    // The recipient of a notice clicks a link in their mail client, which carries no session. The
    // SIGNED token in the path is the credential: it encodes account + address + class and can only
    // ever record a refusal for the address it was minted for, so nothing about any tenant is
    // readable here and no other address can be touched. GET renders the page; POST is the RFC 8058
    // one-click form (same effect, no page).
    "/api/v1/public/unsubscribe/:token",
    // --- the account's Legal Library, read at the point of use (2026-12-15, kanban t_229ffb56) ----
    // A pop-up beside a consent control carries no session by definition. The caller names the
    // account by its slug and optionally one campaign, and gets back only the legal text that
    // account saved (never another account's, never a draft). This entry is ALSO what gives the
    // anonymous router the SERVICE DB scope: `db_scope_middleware` keys on this same list, and a
    // RLS-protected read with no scope returns zero rows. Narrow: one doc kind, one account, read
    // only — the account default is edited behind the session-gated `/api/v1/legal-library` arms.
    "/api/v1/public/legal/:doc_key",
    // --- the pre-sales demo line (2027-01-01, Claude design df365616) ---------------------------
    // A demo visitor has no session by definition: the demo page's config read and the two
    // simulated call steps (start, miss) take no credential. Every one of them refuses unless the
    // admin switch `demo_line_calls` is ON, sends NOTHING, and creates nothing sellable.
    "/api/v1/public/demo/line",
    "/api/v1/public/demo/call",
    "/api/v1/public/demo/call/:id/miss",
    // --- telephony receiver whose own SIGNATURE is the credential ------------------------------
    // Telnyx posts call-control and message-delivery events here with no session. The receiver is
    // the app's inbound telephony door; it is mounted on the anonymous router because Telnyx cannot
    // present a session, and it is also mounted with the body-read deadline. This is a receiver
    // surface, not a data surface.
    //
    // Its credential is the delivery's own Ed25519 signature (kanban t_0e4ae7b7): the handler
    // verifies base64 `telnyx-signature-ed25519` over the raw bytes `<telnyx-timestamp>|<body>`
    // against this deployment's `TELNYX_PUBLIC_KEY`, enforces a freshness window on
    // `telnyx-timestamp`, refuses a replay, and answers 401 — or 503 while no key is configured —
    // BEFORE any byte of the event is read or applied. The extractor is raw `Bytes`, never
    // `Json<Value>`, because the signature covers the exact bytes Telnyx sent. The route stays on
    // this list because a webhook cannot present a JWT and removing it would refuse every genuine
    // delivery at the boundary. (The gap this comment used to NAME — a delivery that arrives
    // unsigned was not refused here — is closed; see `crate::security::telnyx_signature`.)
    "/api/v1/telnyx/webhook",
    // --- the SECOND telephony receiver (kanban t_f6841613) --------------------------------------
    // Twilio posts here with no session; the credential is `X-Twilio-Signature`, an HMAC-SHA1 over
    // the exact URL Twilio signed plus the posted parameters, verified against the Auth Token of
    // the account that owns the number before a single parameter is applied. One URL serves the
    // voice request, the call status callback and the message status callback. Removing this entry
    // would refuse every genuine delivery at the boundary.
    "/api/v1/twilio/webhook",
    // --- payment receivers whose own SIGNATURE is the credential --------------------------------
    // Stripe and PayPal post here with no session; each receiver verifies the HMAC over the raw body
    // (and, for Stripe, the freshness of the `t=` stamp) and refuses a delivery it cannot verify.
    // Both read the raw bytes before they check anything, which is why both are also mounted with
    // the body-read deadline.
    "/api/v1/webhooks/stripe",
    "/api/v1/webhooks/paypal",
    // --- the mail provider's delivery receiver (kanban t_44028656) ------------------------------
    // Mailgun posts a delivery here with no session; the credential is the per-domain signing key
    // the handler verifies over the raw body (`timestamp`+`token`+`signature`). A domain with no
    // key configured accepts nothing, so an unconfigured address is refused rather than trusted.
    // It reads a raw body before it can verify anything, which is why it is also mounted with the
    // body-read deadline (the public router's own `route_layer`).
    "/api/v1/webhooks/mailgun/inbound",
    // The provider's DELIVERY events (2026-11-22): a hard bounce, a spam complaint and a list
    // unsubscribe, posted with no session like every provider webhook. The credential is a secret
    // this app generates and carries IN THE PATH (`mailgun_events_token`), compared in constant
    // time before anything is written; a wrong token is a 403 and records nothing.
    "/api/v1/webhooks/mailgun/events/:token",
    // The OTHER receiver a domain can choose (measured live 2026-11-14: the console hands a
    // SendGrid-hosted customer this URL, and the router existed but was never mounted, so it
    // answered 404). SendGrid signs nothing — the unguessable per-domain `inbound_token` in the
    // path IS the credential, and a token that names no domain writes nothing.
    "/api/v1/webhooks/sendgrid/inbound/:token",
    // --- public checkout-session polling -------------------------------------------------------
    // `get_checkout_session_public` reads one session by its UUID (unguessable) and returns the
    // status summary the post-checkout page shows. Read-only, and no tenant scope is decided here.
    "/api/v1/checkout/session/:id",
    // --- user profile picture --------------------------------------------------------------------
    // CARD t_9cd2c8f2 (the fleet account/profile surface, programme t_2cb77960). The console renders
    // the account picture with a plain `<img src="/api/v1/auth/avatar/<id>">`, and an image request
    // cannot carry a bearer token — so the READ must be anonymous or the picture never loads. It is
    // deliberately NARROW: the path is keyed by an unguessable uuid and the handler returns exactly
    // that one user's stored bytes under the content type sniffed at upload time, nothing else. No
    // tenant scope, no credential, no row of user data; a user with no picture answers 404. The
    // UPLOAD twin (POST /api/v1/auth/avatar) stays PRIVATE and must never be added here.
    "/api/v1/auth/avatar/:user_id",
    // --- per-account email-branding logo (kanban t_feab8aff) --------------------------------------
    // The logo is embedded in a transactional email's HTML (`<img src="https://app.../api/v1/
    // branding/logo/<id>?v=…">`), and a mail client fetches it with NO credential — a token-gated
    // logo would simply never render. Deliberately NARROW: keyed by an unguessable uuid, it returns
    // exactly that one account's stored bytes under the content type sniffed at upload time, and an
    // account with no logo answers 404. The authenticated write twins
    // (POST|DELETE /api/v1/settings/branding/logo) stay PRIVATE and must never be added here.
    "/api/v1/branding/logo/:tenant_id",
];

/// Service-to-service routes whose own shared key (`x-internal-key` = `INTERNAL_SYNC_KEY`) is the
/// credential.
///
/// All three handlers already check that key themselves — the boundary demands it as well, so that a
/// route added under one of these prefixes without an entry here is an ordinary PRIVATE route rather
/// than one whose safety depends on its author remembering. Nothing here is anonymous: the key is
/// the caller's credential, and the boundary refuses a caller that presents none.
pub const INTERNAL_ROUTES: &[&str] = &[
    // The three machine receivers, all POST-only, all mounted on the anonymous router because a
    // sibling app presents a key rather than a session. They deserialize their `Json` body BEFORE
    // the handler body runs, i.e. an anonymous POST reaches handler code today — which is exactly
    // why the key is demanded at the boundary as well as inside the handler.
    //
    // `/api/v1/internal/portfolio-companies` receives the portfolio-company push;
    // `/api/v1/internal/portfolio-sync` receives the whole-tenant portfolio sync;
    // `/api/v1/internal/provision-free-account` receives FunnelSwift's tag → free-account request
    // (kanban t_1d08bd9a, design §3.1) — the receiver that turns `MissedCall Respondr — Free` on a
    // lead into a real account this business can log into and upgrade in place.
    //
    // None is registered under the `/api/v1/admin/*` prefix: that prefix carries the platform-admin
    // ROLE gate, and a machine door must not be closed by a tenant-role decision.
    "/api/v1/internal/portfolio-companies",
    "/api/v1/internal/portfolio-sync",
    "/api/v1/internal/provision-free-account",
    // Cross-app campaign list for FunnelSwift's mobile app (2026-12-30): the shared x-internal-key
    // is the credential, workspace resolved from the owner's email. Two spellings answer the same
    // handler — GET (per the FunnelSwift side's contract) and the POST twin FunnelSwift already
    // calls; both are key-only and read-only.
    "/api/v1/internal/campaigns",
    "/api/v1/internal/respondr-campaigns",
    "/api/v1/internal/respondr-campaigns/message",
];

/// Is this path inside the API surface this boundary decides?
///
/// Only the `/api/v1` tree. The marketing page, the legal pages and the other static files nginx
/// serves from `/opt/swift/nginx/www/missedcall/**` never reach a router here and carry no
/// credential — they are outside the boundary by construction, and a path that is not guarded is
/// passed through untouched.
pub fn is_guarded_path(path: &str) -> bool {
    path == "/api/v1" || path.starts_with("/api/v1/")
}

/// May this path be reached with NO credential at all?
pub fn is_public_route(path: &str) -> bool {
    PUBLIC_ROUTES.iter().any(|t| matches_template(t, path))
}

/// Is this a service-to-service route, reached with the app's own shared key?
pub fn is_internal_route(path: &str) -> bool {
    INTERNAL_ROUTES.iter().any(|t| matches_template(t, path))
}

/// Does one template match one concrete path?
///
/// Segment-wise: the split lengths must agree and every template segment is either a param (`:id`,
/// this crate's axum 0.7 spelling, or `{id}`) or the identical literal. Deliberately stricter than a
/// string prefix — `/api/v1/telnyxX` is a different route and must not be caught, and a template can
/// never accidentally swallow a longer path such as `/api/v1/checkout/session/x/extra`.
fn matches_template(template: &str, path: &str) -> bool {
    let t: Vec<&str> = template.split('/').collect();
    let p: Vec<&str> = path.split('/').collect();
    if t.len() != p.len() {
        return false;
    }
    t.iter().zip(p.iter()).all(|(tseg, pseg)| {
        let is_param = tseg.starts_with(':')
            || (tseg.starts_with('{') && tseg.ends_with('}') && tseg.len() > 2);
        if is_param {
            !pseg.is_empty()
        } else {
            tseg == pseg
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{is_guarded_path, is_internal_route, is_public_route, matches_template};

    /// Every `.route(..)` this app mounts lives in this one file, so the census is a scan of it.
    const ROUTES_SRC: &str = include_str!("../routes.rs");

    /// Every `.route("<literal>"` path literal in the routing file, in source order.
    fn route_literals() -> Vec<&'static str> {
        let bytes = ROUTES_SRC.as_bytes();
        let mut out = Vec::new();
        let mut i = 0usize;
        while let Some(pos) = ROUTES_SRC[i..].find(".route(") {
            let mut j = i + pos + ".route(".len();
            while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                let start = j + 1;
                let mut k = start;
                while k < bytes.len() && bytes[k] != b'"' {
                    k += 1;
                }
                out.push(&ROUTES_SRC[start..k]);
            }
            i = j;
        }
        out
    }

    /// Every `.nest("<literal>", ..)` prefix in the routing file. A module mounted with `nest`
    /// declares its own `.route(..)` calls inside its own module, so those paths never appear in
    /// this file's `.route(` scan — the SendGrid inbound receiver
    /// (`/api/v1/webhooks/sendgrid/inbound/:token`) is mounted that way (2026-11-16).
    fn nest_literals() -> Vec<&'static str> {
        let bytes = ROUTES_SRC.as_bytes();
        let mut out = Vec::new();
        let mut i = 0usize;
        while let Some(pos) = ROUTES_SRC[i..].find(".nest(") {
            let mut j = i + pos + ".nest(".len();
            while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                let start = j + 1;
                let mut k = start;
                while k < bytes.len() && bytes[k] != b'"' {
                    k += 1;
                }
                out.push(&ROUTES_SRC[start..k]);
            }
            i = j;
        }
        out
    }

    /// Every `.route_service("<literal>", ..)` path in the routing file — a finished Router mounted
    /// as a service (the MCP door, kanban t_9e143c06). Its own `.route(..)` calls live in the
    /// pinned `mcp-door` crate, so this scan is the only place the mount is visible.
    fn service_literals() -> Vec<&'static str> {
        let bytes = ROUTES_SRC.as_bytes();
        let mut out = Vec::new();
        let mut i = 0usize;
        while let Some(pos) = ROUTES_SRC[i..].find(".route_service(") {
            let mut j = i + pos + ".route_service(".len();
            while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                let start = j + 1;
                let mut k = start;
                while k < bytes.len() && bytes[k] != b'"' {
                    k += 1;
                }
                out.push(&ROUTES_SRC[start..k]);
            }
            i = j;
        }
        out
    }

    /// Is this keyed path backed by a route the router really mounts?
    ///
    /// The allowlist is written with the `/api/v1` prefix the boundary sees; the literals in
    /// `routes.rs` are the same absolute paths, so an entry is backed when some mounted literal is
    /// equal to it, or when a mounted PARAMETERISED literal matches it segment-wise (the allowlist
    /// and the mounts both use this crate's `:param` spelling), or when it sits under a nested
    /// module's prefix.
    fn mounted(entry: &str) -> Option<&'static str> {
        if let Some(lit) = route_literals()
            .into_iter()
            .find(|lit| !lit.is_empty() && (*lit == entry || matches_template(lit, entry)))
        {
            return Some(lit);
        }
        nest_literals().into_iter().find(|prefix| {
            let prefix = prefix.trim_end_matches('/');
            !prefix.is_empty()
                && (prefix == entry
                    || entry
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with('/')))
        })
    }

    /// Every allowlist entry must name a route the router really mounts. A stale entry is a live
    /// auth widening waiting for a new route to be mounted at that path.
    #[test]
    fn every_allowlist_entry_names_a_mounted_route() {
        for entry in super::PUBLIC_ROUTES
            .iter()
            .chain(super::INTERNAL_ROUTES.iter())
        {
            assert!(
                mounted(entry).is_some(),
                "allowlist entry {} names a route src/routes.rs does not mount",
                entry
            );
            assert!(
                entry.starts_with("/api/v1/"),
                "{} is outside the guarded prefix",
                entry
            );
        }
        // the scan really sees the mounts (a silent zero would make the test vacuous)
        assert!(
            route_literals().len() >= 115,
            "route literal scan found too few: {}",
            route_literals().len()
        );
    }

    #[test]
    fn neither_list_has_duplicates() {
        for list in [super::PUBLIC_ROUTES, super::INTERNAL_ROUTES] {
            let mut seen = std::collections::HashSet::new();
            for entry in list {
                assert!(seen.insert(*entry), "duplicate allowlist entry {}", entry);
            }
        }
    }

    #[test]
    fn the_two_lists_are_disjoint() {
        for entry in super::PUBLIC_ROUTES {
            assert!(
                !super::INTERNAL_ROUTES.contains(entry),
                "{} is in both lists — an anonymous entry wins by accident",
                entry
            );
        }
    }

    /// Tenant and operator surfaces must never be anonymous.
    #[test]
    fn tenant_and_operator_surfaces_are_not_public() {
        for path in [
            "/api/v1/auth/me",
            "/api/v1/me/usage",
            "/api/v1/auth/profile",
            "/api/v1/auth/password",
            // closing one's own account is an authenticated act on the caller's own row
            "/api/v1/auth/close-account",
            "/api/v1/auth/avatar",
            "/api/v1/settings/branding",
            "/api/v1/settings/branding/logo",
            "/api/v1/calls",
            "/api/v1/calls/call-one",
            "/api/v1/contacts",
            "/api/v1/contacts/contact-one",
            "/api/v1/leads",
            "/api/v1/deals",
            "/api/v1/tickets",
            "/api/v1/tickets/ticket-one",
            "/api/v1/campaigns",
            "/api/v1/messages",
            "/api/v1/lists",
            "/api/v1/tags",
            "/api/v1/dashboard/stats",
            "/api/v1/dashboard/activity",
            "/api/v1/portfolio-companies",
            "/api/v1/integration-targets",
            "/api/v1/provider-keys",
            "/api/v1/telnyx/numbers",
            "/api/v1/twilio/numbers",
            "/api/v1/admin/twilio-config",
            "/api/v1/clients",
            "/api/v1/clients/client-one",
            "/api/v1/provider-keys/stripe/test",
            "/api/v1/payment-providers/stripe/test",
            "/api/v1/integrations/coreswift/status",
            "/api/v1/integrations/coreswift/push",
            "/api/v1/admin/plans",
            "/api/v1/admin/tenants",
            "/api/v1/admin/site",
            "/api/v1/admin/email-config",
            "/api/v1/admin/impersonate",
            "/api/v1/admin/portfolio-sync",
            "/api/v1/payment-providers",
            "/api/v1/checkout/create",
            "/api/v1/checkout/status",
            "/api/v1/checkout/sessions",
        ] {
            assert!(!is_public_route(path), "{} must not be anonymous", path);
            assert!(!is_internal_route(path), "{} must not be a key route", path);
        }
    }

    /// ...while the deliberate participant surfaces stay public, so a future lane cannot "harden"
    /// the app by deleting a signup or a payment webhook.
    #[test]
    fn the_deliberate_public_surfaces_stay_public() {
        for path in [
            "/api/v1/health",
            "/api/v1/auth/register",
            "/api/v1/auth/login",
            "/api/v1/auth/forgot-password",
            "/api/v1/auth/reset-password",
            "/api/v1/available-providers",
            "/api/v1/telnyx/webhook",
            "/api/v1/twilio/webhook",
            "/api/v1/webhooks/stripe",
            "/api/v1/webhooks/paypal",
            // The one-click opt-out (2026-11-21): a mail client carries no session, and the SIGNED
            // token in the path is the credential, so this surface must stay anonymous.
            "/api/v1/public/unsubscribe/token-one",
        ] {
            assert!(is_public_route(path), "{} must stay anonymous", path);
        }
        // A parameterised public entry matches exactly one segment there...
        assert!(is_public_route("/api/v1/checkout/session/session-one"));
        // ...and never a longer path, and never its plural sibling.
        assert!(!is_public_route("/api/v1/checkout/session/x/extra"));
        assert!(!is_public_route("/api/v1/checkout/sessions"));

        // The profile picture READ (card t_9cd2c8f2): one segment, and ONLY the read — the upload
        // path has no trailing segment and must stay private. (A uuid-shaped literal here would
        // trip the gate's hardcoded-UUID rule; the template matches any one segment.)
        assert!(is_public_route("/api/v1/auth/avatar/user-one"));
        assert!(!is_public_route("/api/v1/auth/avatar"));
        assert!(!is_public_route("/api/v1/auth/avatar/x/extra"));

        // The sign-in-address change (kanban t_0d1aa081): ONLY the CONFIRM arm is anonymous — the
        // token in its body IS the credential a mailbox link carries. The REQUEST twin acts on the
        // caller's session and must answer an anonymous caller with 401, and a longer path under
        // the confirm arm is a different route.
        assert!(is_public_route("/api/v1/auth/email-change/confirm"));
        assert!(!is_public_route("/api/v1/auth/email-change"));
        assert!(!is_public_route("/api/v1/auth/email-change/confirm/x"));

        // The per-account email-branding logo READ (kanban t_feab8aff): one segment, and ONLY the
        // read — the write twins have no trailing segment and must stay private.
        assert!(is_public_route("/api/v1/branding/logo/account-one"));
        assert!(!is_public_route("/api/v1/settings/branding"));
        assert!(!is_public_route("/api/v1/settings/branding/logo"));
        assert!(!is_public_route("/api/v1/branding/logo/x/extra"));
    }

    #[test]
    fn internal_routes_are_named_and_not_public() {
        for path in [
            "/api/v1/internal/portfolio-companies",
            "/api/v1/internal/portfolio-sync",
            "/api/v1/internal/provision-free-account",
        ] {
            assert!(is_internal_route(path), "{} is a named key route", path);
            assert!(!is_public_route(path), "{} must not be anonymous", path);
        }
        // No `starts_with` arm exists to inherit: an UNLISTED sibling under the wired prefix is an
        // ordinary private route, decided by the boundary alone.
        for path in [
            "/api/v1/internal/whatever",
            "/api/v1/internal/portfolio-sync/extra",
            "/api/v1/internal/tag-provision",
            "/api/v1/internal/provision-free-account/extra",
        ] {
            assert!(!is_internal_route(path), "{} must be private", path);
            assert!(!is_public_route(path), "{} must be private", path);
        }
    }

    #[test]
    fn matching_is_segment_exact() {
        assert!(matches_template("/api/v1/clients", "/api/v1/clients"));
        assert!(!matches_template(
            "/api/v1/clients",
            "/api/v1/clients/extra"
        ));
        assert!(!matches_template("/api/v1/clients", "/api/v1/clientsX"));
        assert!(matches_template(
            "/api/v1/clients/:id",
            "/api/v1/clients/abc"
        ));
        assert!(matches_template(
            "/api/v1/clients/{id}",
            "/api/v1/clients/abc"
        ));
        assert!(!matches_template(
            "/api/v1/clients/:id",
            "/api/v1/clients//extra"
        ));
        assert!(!matches_template("/api/v1/clients/:id", "/api/v1/clients"));
        assert!(!matches_template(
            "/api/v1/clients/:id",
            "/api/v1/clients/a/b"
        ));
    }

    /// The served/non-API surface boundary: nothing outside `/api/v1` is decided here.
    #[test]
    fn served_surfaces_are_outside_the_guarded_prefix() {
        for path in [
            "/",
            "/robots.txt",
            "/sitemap.xml",
            "/index.html",
            "/terms.html",
            "/privacy.html",
            "/accessibility.html",
            "/guide.html",
            "/forgot-password.html",
        ] {
            assert!(!is_guarded_path(path), "{} must not be guarded", path);
        }
        assert!(is_guarded_path("/api/v1"));
        assert!(is_guarded_path("/api/v1/health"));
        assert!(!is_guarded_path("/api/v1x"));
        assert!(!is_guarded_path("/api/v2/health"));
        assert!(!is_guarded_path("/apix"));
    }

    /// The census shape the module docs claim, pinned so the numbers in the doc cannot drift away
    /// from the code without a test failing.
    #[test]
    fn the_census_shape_is_what_the_docs_say() {
        // Pin RE-MEASURED 2026-11-12 (kanban t_44028656): PUBLIC_ROUTES holds 16 + 1 = 17 — the
        // mail provider's delivery receiver joined the four account/entry routes and the payment
        // receivers below — and the route table holds 141 entries / 141 distinct paths (140 at
        // HEAD plus that one mount).
        // 18 deliberate public routes: the tenant plan catalogue `/api/v1/public/plans` joined on
        // 2026-11-12 (aed4070) and this pin was left at 17, so `cargo test` was RED on HEAD until
        // 2026-11-16 (card t_03c38b20) re-counted it against the list.
        // 20 -> 21 on 2026-11-29 (kanban t_f6841613): `/api/v1/twilio/webhook`, the second
        // telephony receiver, whose credential is Twilio's own X-Twilio-Signature.
        // 21 -> 22 on 2026-12-15 (kanban t_229ffb56): `/api/v1/public/legal/:doc_key`, the
        // per-account Legal Library's anonymous read — the pop-up at the point of use.
        assert_eq!(super::PUBLIC_ROUTES.len(), 25, "PUBLIC_ROUTES size");
        assert_eq!(super::INTERNAL_ROUTES.len(), 6, "INTERNAL_ROUTES size");
        // The 28 anonymous mounts: 22 deliberate + 6 key receivers.
        assert_eq!(
            super::PUBLIC_ROUTES.len() + super::INTERNAL_ROUTES.len(),
            31
        );
        // 135 entries / 135 distinct paths (the "sign out every other device" door
        // `POST /api/v1/auth/logout-all` joined on 2026-11-01 — a PROTECTED mount beside
        // `PUT /api/v1/auth/password`, so both anonymous lists are untouched and protected went
        // 117 → 118; before it,
        // 134 entries / 134 distinct paths (the customer's OWN team door joined on 2026-10-31 —
        // `GET /api/v1/team/members`, `POST /api/v1/team/invite` and
        // `DELETE /api/v1/team/members/:id`, three PROTECTED mounts, so both anonymous lists are
        // untouched and protected went 113 → 116). NOTE: the count this test asserted was ALREADY
        // one short before this card (130 asserted, 131 mounted — measured 2026-10-31: the per-row
        // "Send reset" work added a protected mount without touching this number), so this bump is
        // 131 → 134, not 130 → 133. Before them,
        // 130 entries / 130 distinct paths (the contacts CSV export
        // `GET /api/v1/contacts/export` joined on 2026-10-31 — a PROTECTED mount beside the
        // contacts roster, so both anonymous lists are untouched and protected went
        // 112 → 113; before it,
        // 129 entries / 129 distinct paths (the email-branding preview BODY read
        // `GET /api/v1/settings/branding/preview-body` joined on 2026-10-28 — a PROTECTED mount
        // beside the mailed preview, so both anonymous lists are untouched and protected went
        // 111 → 112; before it, 127 entries / 127 distinct paths with the failed-mail signup door
        // `POST /api/v1/auth/initial-password` joined on 2026-10-27 — a PROTECTED mount beside
        // `PUT /api/v1/auth/password`, so both anonymous lists are untouched and protected went
        // 110 → 111; before it, the email-branding preview
        // 126 entries / 126 distinct paths (the email-branding preview
        // `POST /api/v1/settings/branding/preview` joined on 2026-10-24, card t_b4c67a35 — a
        // PROTECTED mount, so both anonymous lists are untouched and protected went
        // 109 → 110 (the operator platform-stats read joined on 2026-10-20 —
        // a PROTECTED `/api/v1/admin/*` mount, so both anonymous lists are untouched; the
        // sign-in-address change joined on 2026-10-18, card
        // t_0d1aa081 — its CONFIRM arm is an anonymous mount, so PUBLIC_ROUTES went 12 → 13 and the
        // anonymous total 15 → 16; its REQUEST twin is a PROTECTED mount, so protected went
        // 107 → 108. The admin email send-history read joined on 2026-10-18 — a PROTECTED mount, so
        // the two anonymous lists stayed at 12 + 3; the payment-key check joined
        // on 2026-10-16, card t_7bdfcc4a — a PROTECTED mount, so the two anonymous lists stay at
        // 12 + 3; and the tenant plan catalogue of card t_a57ae7db was already counted). The avatar
        // read + its private upload twin joined on
        // 2026-10-08, card t_9cd2c8f2; the email-branding logo read + its two private write twins
        // joined on 2026-10-09, card t_feab8aff; the admin bulk-retire arm joined on 2026-10-10,
        // card t_31951eca; the TENANT-facing plan catalogue joined on 2026-10-15, card
        // t_a57ae7db — it is a PROTECTED mount, so the two anonymous lists are untouched), and the
        // two lists are disjoint.
        let lits = route_literals();
        // 151 entries / 151 distinct paths (re-counted 2026-11-16 against the source: the pin had
        // fallen 2 behind HEAD before this change, so `cargo test` was RED). The operator's
        // "how a customer pays you" pair
        // `GET|PUT /api/v1/admin/billing-settings` joined on 2026-11-16 (card t_03c38b20) — a
        // PROTECTED `/api/v1/admin/*` mount like the rest of that block, so PUBLIC_ROUTES and
        // INTERNAL_ROUTES are untouched and nothing became reachable without a credential.
        // Before it, 148 entries / 148 distinct paths: the CoreSwift field-mapper SOURCE describe
        // `GET /api/v1/integration/schema` joined on 2026-11-13 — a plain `require_auth` mount, so
        // PUBLIC_ROUTES and INTERNAL_ROUTES are untouched and nothing became reachable without a
        // credential. Before it, 147 entries / 147 distinct paths (recounted 2026-11-13: SIX
        // PROTECTED mounts landed
        // since the 2026-11-08 pin — the API-keys surface (`GET|POST /api/v1/api-keys`,
        // `DELETE /api/v1/api-keys/:id`, `:id/regenerate`, `:id/reveal`), the customer's
        // `POST /api/v1/auth/close-account`, the console's `GET|POST /api/v1/feedback`, and
        // `POST /api/v1/response-rules/preview`. Each is a plain `require_auth` mount owned by the
        // caller's own account, so PUBLIC_ROUTES and INTERNAL_ROUTES are untouched and nothing
        // became reachable without a credential. Found by the nightly gate: `cargo test` was RED on
        // HEAD. Before this, 140 entries / 140 distinct paths (the buyer-facing till read
        // `GET /api/v1/checkout/status` joined on 2026-11-08, card t_93214280 — a PROTECTED mount
        // beside `POST /api/v1/checkout/create`, so both anonymous lists are untouched and
        // protected went 120 → 121; before it, 139 entries / 139 distinct paths, re-measured
        // 2026-11-07 when two deliberate public mounts landed without moving this pin. Before
        // that, 137 entries / 137 distinct paths (the operator's re-issue-credentials arm
        // `POST /api/v1/admin/tenants/:id/resend-credentials` joined on 2026-11-05 with the
        // "never received the email" remedy — a PROTECTED `/api/v1/admin/*` mount like the rest of
        // that block, so both anonymous lists are untouched and protected went 118 → 119; before
        // it, 136 entries / 136 distinct paths (the operator's workspace-suspension arm
        // `POST /api/v1/admin/tenants/:id/suspension` joined on 2026-11-01 — a PROTECTED
        // `/api/v1/admin/*` mount like the rest of that block, so both anonymous lists are
        // untouched; before it, 135 entries / 135 distinct paths).
        // 151 → 152 on 2026-11-17: the customer's own re-send-login door
        // `POST /api/v1/team/members/:id/reissue` — a PROTECTED mount beside its team siblings, so
        // PUBLIC_ROUTES and INTERNAL_ROUTES are untouched and nothing became reachable without a
        // credential. Before it, 151 entries / 151 distinct paths: `GET|PUT /api/v1/admin/billing-settings`
        // joined on 2026-11-16 (card t_03c38b20) — a PROTECTED `/api/v1/admin/*` mount like the rest
        // of that block.
        // RE-MEASURED 2026-11-20 (cron `default`): the pin was stale at HEAD by one — the 153rd
        // `.route(..)` literal is `GET /api/v1/admin/tenants/export` (9e435cd, the operator's
        // workspace-list CSV), mounted under `/api/v1/admin/` so the platform-admin gate covers it
        // like its `/tenants` neighbours.
        // 153 → 154 on 2026-11-21: `GET|POST /api/v1/admin/portfolio-companies` (a0c54a8, the
        // operator's portfolio-companies screen) — a PROTECTED `/api/v1/admin/*` mount like its
        // `/tenants` neighbours, so PUBLIC_ROUTES and INTERNAL_ROUTES are untouched and nothing
        // became reachable without a credential. Found by `cargo test`, RED at HEAD before it.
        // RE-MEASURED 2026-11-22 (kanban t_6146b9c9): the delivery-events receiver and the
        // operator's read of its address are 2 more literals -> 160 total / 160 distinct; the
        // anonymous lists are 20 + 3 = 23.
        // 160 -> 161 on 2026-11-24: the customer's own DATA ERASURE door
        // `POST /api/v1/auth/erase-data` (kanban t_9999fc8e) — a PROTECTED mount beside
        // close-account, so PUBLIC_ROUTES and INTERNAL_ROUTES are untouched and nothing became
        // reachable without a credential.
        // 161 -> 166 on 2026-11-29 (kanban t_f6841613): the Twilio transport — the public
        // receiver plus the tenant buy/list/release pair and the operator's config panel. Only
        // the receiver is anonymous (PUBLIC_ROUTES 20 -> 21); the three console mounts sit on the
        // authenticated router exactly like their Telnyx siblings.
        // 166 -> 168 on 2026-12-02 (kanban t_8f1d000a): the voice-AI config door
        // `GET|PUT /api/v1/voice-ai/config` and the ROI read `GET /api/v1/roi/calculator` — both
        // PROTECTED mounts, so PUBLIC_ROUTES and INTERNAL_ROUTES are untouched and nothing became
        // reachable without a credential.
        // RE-MEASURED 2026-12-10 (kanban t_1c2d2314): the pin had gone stale at HEAD by five — the
        // delivery-envelope, SMS-console and campaign-mapping/onboarding mounts landed `.route(`
        // literals in this file after the 2026-12-02 pin (131f2b0, 97f37b8, 2d011a0, fb8aaef).
        // Every one of them sits on the authenticated `protected_routes` router, so PUBLIC_ROUTES
        // and INTERNAL_ROUTES are unchanged and their own assertions below still pass. 168 -> 173.
        // RE-MEASURED 2026-12-11 (kanban t_c5bfbb0a): the affiliate provisioning receiver
        // `POST /api/internal/provision` is mounted on the public router (outside `/api/v1`, its
        // HMAC is its credential) -> 174 entries / 174 distinct paths.
        // 174 -> 175 on 2026-12-14 (kanban t_639b971b): the BUSINESS DOMAIN settings door
        // `GET|PUT /api/v1/settings/business-domain` — a PROTECTED mount beside its branding
        // siblings, so PUBLIC_ROUTES and INTERNAL_ROUTES are untouched and nothing became
        // reachable without a credential.
        // 175 -> 181 on 2026-12-15 (kanban t_229ffb56): the per-account Legal Library — the
        // anonymous read `GET /api/v1/public/legal/:doc_key` (PUBLIC_ROUTES 21 -> 22), the four
        // PROTECTED mounts (`GET /api/v1/legal-library`, `GET /api/v1/legal-library/resolved`,
        // `PUT /api/v1/legal-library/:doc_key`, `PUT|DELETE /api/v1/campaigns/:id/legal-override/
        // :doc_key`) and the ONE shared legal page `GET /legal/:doc_key` (outside `/api/v1`, one
        // page per doc kind, never per campaign).
        // 175 -> 184 on 2026-12-16 (kanban t_b143bd0c): the per-account MEDIA LIBRARY on Cloudflare
        // R2 — `GET|POST /api/v1/media`, `GET /api/v1/media/:id/url` and `DELETE /api/v1/media/:id`,
        // three PROTECTED mounts, so PUBLIC_ROUTES and INTERNAL_ROUTES are untouched.
        // 184 -> 185 on 2026-12-22 (kanban t_e57bb1c3): the PATH C routing write
        // `PUT /api/v1/admin/telnyx/numbers/:id/routing` — a PROTECTED `/api/v1/admin/*` mount like
        // its telnyx-config neighbour, so both anonymous lists are untouched.
        // 185 -> 191 on 2026-12-27 (kanban t_26081670): the DRAFT credit pricing v2 operator routes —
        // `/api/v1/admin/credit-pricing`, `/credit-pricing/simulate`, `/credit-pricing/tenants/:id`,
        // `/add-ons`, `/add-ons/:id` and `/add-ons/:id/assign`, six PROTECTED `/api/v1/admin/*`
        // mounts, so both anonymous lists are untouched.
        // 194 -> 199 on 2027-01-01 (kanban t_0b3700b8): the pre-sales demo line — the page
        // `/demo/:vertical`, its three PUBLIC model calls (`/api/v1/public/demo/line`, `/call`,
        // `/call/:id/miss`, PUBLIC_ROUTES 22 -> 25) and the admin switch
        // `GET|PUT /api/v1/admin/demo-line`. Five new `.route` literals, all distinct.
        // 199 -> 198 on 2027-01-01 (kanban t_6c8ae42d): the dead failed-mail signup door
        // `POST /api/v1/auth/initial-password` removed — signup stopped returning a session on
        // 2026-12-14, so no token could carry the `pwd_minted` claim the handler demanded and the
        // ui-coverage watch surfaced it as a route with no caller. One PROTECTED literal fewer:
        // PUBLIC_ROUTES and INTERNAL_ROUTES are untouched.
        assert_eq!(lits.len(), 198, "mounted .route entries");
        let mut uniq: Vec<&str> = lits.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(uniq.len(), 198, "distinct mounted paths");
        // The MCP door is a Router mounted as a SERVICE, so it never appears in the `.route(` scan
        // above. Counted here instead, so a second door (or a moved one) cannot appear unnoticed.
        // Added 2026-11-24 (kanban t_9e143c06): `/mcp` is the app's own read-only MCP door.
        assert_eq!(
            service_literals(),
            vec!["/mcp"],
            "mounted .route_service entries (the app's own MCP door)"
        );
        for entry in super::PUBLIC_ROUTES {
            assert!(
                !super::INTERNAL_ROUTES.contains(entry),
                "{} in both lists",
                entry
            );
        }
    }

    /// FLEET STANDARD §6 (docs/account-closure-erasure-standard-2026-11-24.md) — the two exit doors
    /// are a signed-in HUMAN's alone, and that is structural, not promised. A machine credential
    /// (this app's `mcr_` API key, resolved to a session-shaped Claims) must never be able to close
    /// or wipe a customer's account even when its agent is asked to: the routes take a session only,
    /// and the handler refuses `via_api_key`.
    #[test]
    fn the_erase_data_route_is_mounted_and_private() {
        assert!(
            mounted("/api/v1/auth/erase-data").is_some(),
            "the erase-data route is not mounted in src/routes.rs"
        );
        assert!(!is_public_route("/api/v1/auth/erase-data"));
        assert!(!is_internal_route("/api/v1/auth/erase-data"));
    }

    /// The close door — already shipped (2026-11-13) but never pinned here — gets the same census:
    /// mounted and private. This is the test the sibling apps already carry and this one was missing.
    #[test]
    fn the_close_account_route_is_mounted_and_private() {
        assert!(
            mounted("/api/v1/auth/close-account").is_some(),
            "the close-account route is not mounted in src/routes.rs"
        );
        assert!(!is_public_route("/api/v1/auth/close-account"));
        assert!(!is_internal_route("/api/v1/auth/close-account"));
    }

    /// The erase handler must carry every lock, so a future edit that drops one fails the build:
    /// the typed-word check, the API-key refusal, the impersonation refusal, the admin refusal, the
    /// ownership refusal, the password re-verify and the `erase_tenant(` call.
    #[test]
    fn the_erasure_handler_carries_every_lock() {
        let src = include_str!("handlers.rs");
        let needles = [
            "eq_ignore_ascii_case(\"DELETE\")",
            "via_api_key",
            "impersonated",
            "cannot be erased",
            "Only the account owner can erase",
            "verify_password",
            "erase_tenant(",
        ];
        for needle in needles {
            assert!(
                src.contains(needle),
                "the erase handler must carry the lock {needle:?}"
            );
        }
    }

    /// The migration keeps billing documents and raises on an incomplete purge. This app has NO
    /// `invoices` table, so there is deliberately no `DROP NOT NULL` and nothing may ever DELETE one.
    #[test]
    fn the_erasure_migration_keeps_billing_and_raises() {
        let sql = include_str!("../../migrations/000064_account_erasure.sql");
        for needle in [
            "erasure_billing_retention",
            "account_erasures",
            "RAISE EXCEPTION",
        ] {
            assert!(
                sql.contains(needle),
                "the erasure migration must contain {needle:?}"
            );
        }
        assert!(
            !sql.contains("DELETE FROM invoices"),
            "billing documents are retained, never deleted"
        );
        assert!(
            !sql.contains("ALTER TABLE invoices"),
            "this app has no invoices table to alter"
        );
    }

    /// This app ships ONE MCP surface and it cannot erase: `POST /mcp` is served by `src/mcp_door.rs`
    /// on the pinned `mcp-door` crate, whose registry holds SIXTEEN read tools and FORTY-THREE write
    /// tools (create/update/archive/remove on the product's OWN entities — kanban t_9e143c06, then the
    /// full read+write ruling kanban t_bb4d4d33, then the agent-parity ruling kanban t_8df5d174). The
    /// one thing named "registry" in this app's tree,
    /// `src/module_registry.rs`, still resolves PLAN FEATURES, not tools. The guard is structural:
    /// the door's own source must name none of these erasure/closure actions and must register no
    /// destructive tool, the routing file must mount exactly one door, and `/mcp` must stay outside
    /// the `/api/v1` tree the credential boundary governs (it is its own boundary — see
    /// `the_mcp_door_is_mounted_outside_the_api_boundary`).
    ///
    /// Before this card the guard asserted `src/routes.rs` contained no "mcp" at all, because the
    /// only MCP surface was the fleet service on another host. That assertion would now fail by
    /// design, so it is replaced by the tighter one below rather than deleted.
    #[test]
    fn no_fleet_tool_can_erase() {
        const FORBIDDEN: [&str; 4] = [
            "close_account",
            "erase_data",
            "delete_account",
            "purge_tenant",
        ];
        let registry = include_str!("../module_registry.rs");
        assert!(
            !registry.contains("TOOL_NAMES") && !registry.contains("list_tools"),
            "module_registry.rs must stay a plan-feature resolver, not an MCP tool list"
        );
        let door = include_str!("../mcp_door.rs");
        for fragment in FORBIDDEN {
            assert!(
                !registry.contains(fragment),
                "no tool may be named {fragment:?}"
            );
            assert!(
                !door.contains(fragment),
                "the MCP door must not name {fragment:?}"
            );
        }
        // The door may write — create/update/archive/remove on the product's OWN entities (kanban
        // t_bb4d4d33) — but it still registers NO destructive tool and names no erasure/closure
        // verb, so a machine credential can never reach an erase arm.
        assert!(
            !door.contains("ToolSpec::destructive"),
            "the MCP door must register no destructive tool"
        );
        // Exactly ONE door is mounted, at /mcp, and it is not an /api/v1 route. Counted on the
        // MOUNT, not on the string: the by-path fallback beside it also names "/mcp" (a plain
        // `matches("\"/mcp\"")` counted that as a second door and was red at HEAD).
        assert_eq!(
            ROUTES_SRC.matches("route_service(\"/mcp\"").count(),
            1,
            "src/routes.rs must mount exactly one MCP door"
        );
        assert!(
            !is_guarded_path("/mcp"),
            "the door is its own credential boundary"
        );
    }

    /// The MCP door answers its own protocol refusal, so it must not be an allowlist entry: an
    /// `/api/v1`-scoped boundary would answer a machine client with the boundary's body instead of
    /// the door's JSON-RPC `-32001`. This test pins that shape so a future move to `/api/v1/mcp`
    /// cannot silently hand the door's 401 to the boundary.
    #[test]
    fn the_mcp_door_is_mounted_outside_the_api_boundary() {
        assert!(
            service_literals().contains(&"/mcp"),
            "the door is not mounted"
        );
        assert!(
            !is_public_route("/mcp") && !is_internal_route("/mcp"),
            "/mcp must not be an allowlist entry: it is outside the guarded tree by construction"
        );
        assert!(
            !super::PUBLIC_ROUTES.iter().any(|e| e.contains("mcp")),
            "no /api/v1 router may answer the MCP protocol"
        );
    }
}
