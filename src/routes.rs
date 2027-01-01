use std::sync::Arc;

use axum::{
    middleware,
    routing::{delete, get, post, put},
    Router,
};
use tower_http::cors::CorsLayer;

use crate::{
    auth::{handlers as auth_handlers, middleware::auth_middleware},
    handlers::{
        api_key_handler, call_handler, call_log_handler, checkout_handler,
        contact_custom_field_handler, contact_handler, coreswift_integration_handler,
        dashboard_handler, follow_up_handler, integration_handler, integration_target_handler,
        lists_handler, message_handler, message_template_handler, portfolio_handler,
        provider_keys_handler, response_rule_handler, telnyx_handler, twilio_handler,
    },
    state::AppState,
};

pub fn create_router(state: AppState, mcp: Arc<mcp_door::Door>) -> Router {
    // Body-read deadline (kanban t_7f688018): how long a request body may take to ARRIVE before the
    // request is answered 408 and its task, connection and partially-read body buffer are released.
    // The value is the one config.rs clamped and main.rs printed at boot — never re-derived here.
    let body_read_deadline =
        crate::body_deadline::BodyReadDeadline::from_secs(state.config.body_read_deadline_secs);

    // ── Public routes (no auth required) ──
    let public_routes = Router::new()
        .route("/api/v1/health", get(health_check))
        .route("/api/v1/auth/register", post(auth_handlers::register))
        .route("/api/v1/auth/login", post(auth_handlers::login))
        .route(
            "/api/v1/auth/forgot-password",
            post(auth_handlers::forgot_password),
        )
        .route(
            "/api/v1/auth/reset-password",
            post(auth_handlers::reset_password),
        )
        // The CONFIRM half of the sign-in-address change (kanban t_0d1aa081). Anonymous by
        // necessity: it is opened from a mailbox link, which carries no session, so the token in
        // the body IS the credential. Named in `crate::auth::route_policy::PUBLIC_ROUTES`; it reads
        // ONE unexpired `email_changes` row, moves that row's own `users.email` and marks the row
        // used (so a forwarded link cannot be replayed). The REQUEST twin below stays on the gated
        // router and must never be added to that list — asking to move an address acts on the
        // caller's own session.
        .route(
            "/api/v1/auth/email-change/confirm",
            post(auth_handlers::confirm_email_change),
        )
        // The profile picture READ (kanban t_9cd2c8f2). An `<img src>` cannot carry a bearer token,
        // so this ONE route is anonymous and is named in `crate::auth::route_policy::PUBLIC_ROUTES`.
        // It returns only the bytes one uuid-keyed user uploaded, under the content type sniffed at
        // upload time; a user with no picture answers 404. The authenticated POST twin below stays
        // on the gated router — the read is public, the write is not.
        .route(
            "/api/v1/auth/avatar/:user_id",
            get(auth_handlers::get_avatar),
        )
        // The per-account email-branding logo READ (kanban t_feab8aff). An `<img src>` in a mail
        // client cannot carry a bearer token, so this ONE route is anonymous and is named in
        // `crate::auth::route_policy::PUBLIC_ROUTES`. It returns only the bytes one uuid-keyed
        // account uploaded, under the content type sniffed at upload time; an account with no logo
        // answers 404. The authenticated write twins below stay on the gated router.
        .route(
            "/api/v1/branding/logo/:tenant_id",
            get(crate::handlers::branding_handler::get_logo),
        )
        // The PRICE LIST the marketing site sells from (cron 2026-10-30). The other five apps'
        // pricing pages read their own install's active plans; this app's marketing page carried a
        // HAND-WRITTEN card set instead, and it had drifted from the records the app enforces —
        // measured live: the page said "Enterprise — Custom" while the install sells Enterprise at
        // $199/month, so a visitor was told to contact sales about a plan with a published price.
        // The tenant catalogue (`/api/v1/plans`) stays on the gated router; this is a SEPARATE,
        // read-only arm that serves only ACTIVE plans and only the fields a buyer needs (name, slug,
        // description, monthly/yearly price, features). Named in
        // `crate::auth::route_policy::PUBLIC_ROUTES` — a marketing page is read before any session
        // exists, exactly like `/api/v1/available-providers` above.
        .route(
            "/api/v1/public/plans",
            get(crate::handlers::plans_handler::list_active_plans),
        )
        // The per-account Legal Library's anonymous read (fleet standard 2026-12-15, kanban
        // t_229ffb56). A pop-up at the point of use carries no session by definition: it names the
        // account by its slug (and optionally the campaign, for a per-campaign override) and gets
        // back only the text that account saved — never another account's, never a draft. Named in
        // `crate::auth::route_policy::PUBLIC_ROUTES` (which is also what gives it the SERVICE DB
        // scope: the public router's arm in `db_scope_middleware` keys on that same list).
        .route(
            "/api/v1/public/legal/:doc_key",
            get(crate::handlers::legal_handler::public_legal),
        )
        // --- the pre-sales DEMO LINE (Claude design df365616, David approved 2027-01-01) --------
        // ONE shared demo number, the public demo page's own config read, and the two simulated
        // call steps. All three answer only while the admin switch `admin_settings.demo_line_calls`
        // is ON (it ships OFF); none sends an SMS (pre-10DLC) and none can sell anything.
        .route(
            "/api/v1/public/demo/line",
            get(crate::handlers::demo_handler::public_demo_line),
        )
        .route(
            "/api/v1/public/demo/call",
            post(crate::handlers::demo_handler::start_demo_call),
        )
        .route(
            "/api/v1/public/demo/call/:id/miss",
            post(crate::handlers::demo_handler::miss_demo_call),
        )
        // A visitor who cannot sign in writes to the team (2026-11-06). Every "email support@…"
        // sentence this app printed named an address on a domain that publishes NO mail exchanger
        // (measured: MX = 0 for this app's domain and every sibling's, nothing on :25), so a
        // locked-out customer's message bounced and they stayed locked out. This arm takes no
        // credential and writes ONE ticket with a NULL workspace plus the address the visitor typed;
        // the operator answers it from the queue they already work. Named in
        // `crate::auth::route_policy::PUBLIC_ROUTES` — the page that posts here is served to someone
        // who has no session by definition.
        .route(
            "/api/v1/public/support-request",
            post(crate::handlers::tickets_handler::create_public),
        )
        // READING the answer to that message (2026-11-06). The visitor is not signed in, so the
        // answer cannot sit behind a session: the reference plus the address they filed with ARE
        // the credential, and anything else answers one neutral 404.
        .route(
            "/api/v1/public/support-answer",
            post(crate::handlers::tickets_handler::public_answer),
        )
        // The one-click opt-out a notice mail carries (2026-11-21). A mail client fetches this with
        // no session: the signed token in the path IS the credential and it can only ever record a
        // refusal for the address it was minted for. GET renders the page a person clicks; POST is
        // the RFC 8058 one-click form, same effect with no page.
        .route(
            "/api/v1/public/unsubscribe/:token",
            get(crate::compliance::show_unsubscribe).post(crate::compliance::one_click),
        )
        .route(
            "/api/v1/internal/portfolio-companies",
            post(portfolio_handler::internal_create_portfolio_company),
        )
        .route(
            "/api/v1/internal/portfolio-sync",
            post(crate::handlers::portfolio_sync_handler::portfolio_sync_internal),
        )
        // The FunnelSwift tag → free-account receiver (kanban t_1d08bd9a, design §3.1). Mounted on
        // the ANONYMOUS router because a sibling app presents `x-internal-key`, not a session — and
        // named in `crate::auth::route_policy::INTERNAL_ROUTES`, so the one credential boundary
        // demands that key before this handler is reached. Without it the caller gets the boundary's
        // own 401 (proven live); the handler checks the key again and fails closed on an empty
        // configured one. This is the frozen contract every target app answers, so FunnelSwift's one
        // generic client can call them all.
        //
        // This is NOT the retired `/api/v1/internal/tag-provision` coming back: that receiver filed
        // every lead into ONE hardcoded tenant (t_c9669881, the `FunnelSwift Leads` holder shape),
        // which is why it was deleted with its migration (t_c2353c90). Nothing in this request names
        // a tenant to write into — see `handlers::provision_handler`'s module docs — and the residue
        // tenant of the old answer is retired by `migrations/000030_retire_funnelswift_tenant.sql`.
        .route(
            "/api/v1/internal/provision-free-account",
            post(crate::handlers::provision_handler::provision_free_account),
        )
        // Cross-app campaign list for FunnelSwift's mobile app. Anonymous router + x-internal-key
        // at the boundary (named in `crate::auth::route_policy::INTERNAL_ROUTES`), and the handler
        // checks the key again (fail closed on an empty configured one). The workspace is resolved
        // from the owner's email — the store identity the tag→free-account door already uses.
        .route(
            "/api/v1/internal/campaigns",
            get(crate::handlers::internal_campaigns_handler::list_campaigns_internal),
        )
        .route(
            "/api/v1/internal/respondr-campaigns",
            post(crate::handlers::internal_campaigns_handler::respondr_campaigns_internal),
        )
        .route(
            "/api/v1/internal/respondr-campaigns/message",
            post(crate::handlers::internal_campaigns_handler::respondr_campaign_message_internal),
        )
        // AFFILIATE PROVISIONING RECEIVER (kanban t_c5bfbb0a). `POST /api/internal/provision` —
        // deliberately OUTSIDE the `/api/v1` tree, so the one credential boundary never sees it:
        // this door's credential is the HMAC over `timestamp.body` in `X-Signature`, verified in the
        // handler on the RAW bytes before they are parsed, and it fails closed when no
        // `AFFILIATE_HMAC_SECRET` (env or `admin_settings.affiliate_hmac_secret`) is configured.
        // Contract: /opt/swift/docs/affiliate-target-side-contract-20261211.md
        .route(
            "/api/internal/provision",
            post(crate::affiliate_provision::handle_provision),
        )
        .route(
            "/api/v1/available-providers",
            get(provider_keys_handler::list_available_providers),
        )
        // Telnyx webhook (public — Telnyx sends unauthenticated requests). The credential is the
        // delivery's own Ed25519 signature, verified by `telnyx_handler::webhook` before any byte of
        // the event is read (kanban t_0e4ae7b7) — see `crate::security::telnyx_signature`.
        .route("/api/v1/telnyx/webhook", post(telnyx_handler::webhook))
        // Twilio's webhook (kanban t_f6841613): ONE URL for the voice request, the call status
        // callback and the message status callback. The credential is `X-Twilio-Signature`, an
        // HMAC-SHA1 over the exact URL Twilio signed plus the posted parameters, verified against
        // the Auth Token of the account that owns the number before any parameter is applied (see
        // `crate::security::twilio_signature`). Listed in `auth::route_policy::PUBLIC_ROUTES`.
        .route("/api/v1/twilio/webhook", post(twilio_handler::webhook))
        // Payment webhooks (public — providers send unauthenticated requests)
        .route(
            "/api/v1/webhooks/stripe",
            post(checkout_handler::stripe_webhook),
        )
        .route(
            "/api/v1/webhooks/paypal",
            post(checkout_handler::paypal_webhook),
        )
        // ── Mailgun inbound delivery (kanban t_44028656, ported from ADASwift/CoreSwift) ──────
        // ANONYMOUS BY NECESSITY: the provider posts here with no session; the credential is the
        // per-domain signing key the handler verifies over the raw body. A domain with no key
        // configured accepts nothing, so an unconfigured address is refused rather than trusted.
        // The 25 MB limit is set on this ONE route: an attached message arrives as multipart with
        // the file's bytes, and axum's 2 MB default would refuse it before the handler ran. The
        // body-read deadline is already applied to this whole public router below.
        .route("/api/v1/webhooks/mailgun/inbound", {
            let with_limit: axum::routing::MethodRouter<crate::state::AppState> =
                post(crate::private_email::webhook_handler::inbound_webhook);
            with_limit.layer(axum::extract::DefaultBodyLimit::max(25 * 1024 * 1024))
        })
        // The provider's DELIVERY events (2026-11-22): a hard bounce, a spam complaint and a list
        // unsubscribe, posted with no session like every provider webhook. The credential is a
        // secret this app generates and carries IN THE PATH (`mailgun_events_token`), compared in
        // constant time before anything is written; a wrong token is a 403 and records nothing.
        // Listed in `auth::route_policy::PUBLIC_ROUTES`, beside the inbound receiver.
        .route(
            "/api/v1/webhooks/mailgun/events/:token",
            post(crate::compliance_events::events_webhook),
        )
        // SendGrid Inbound Parse — the OTHER receiver a domain can pick. Measured 2026-11-14: the
        // handler and its named router existed, the console handed a SendGrid-hosted customer a
        // `…/api/v1/webhooks/sendgrid/inbound/<token>` URL, and nothing mounted the router, so that
        // URL answered a router 404 and the inbox could receive nothing. SendGrid signs nothing —
        // the unguessable per-domain token IN THE PATH is the credential, hence PUBLIC_ROUTES.
        .nest(
            "/api/v1/webhooks/sendgrid",
            crate::private_email::webhook_handler::sendgrid_router(body_read_deadline),
        )
        // Thank-you page lookup (public, id-scoped, non-sensitive summary)
        .route(
            "/api/v1/checkout/session/:id",
            get(checkout_handler::get_checkout_session_public),
        )
        // REMOVED 2026-10-01 (kanban t_c2353c90): `POST /api/v1/internal/tag-provision` is gone.
        // It existed to receive FunnelSwift's per-app tag push, and that sender was retired
        // 2026-09-25 with the whole `<APP>_WEBHOOK_URL ... /api/v1/internal/tag-provision` family
        // (FunnelSwift cards t_8803c75e / t_ae84b186 / t_65084d8b / t_0a6a93f1); FunnelSwift's tag
        // path posts only to CoreSwift's `/api/v1/webhooks/cross-app/tag-sync` (tag_logic.rs).
        // Measured before deleting: zero readers of `MISSEDCALL_WEBHOOK_URL` in any tree, served
        // root, script or workflow; every nginx hit was a local audit probe; and the owner tenant
        // the handler provisioned into (`funnelswift`, migrations/000018) held 0 contacts. This app
        // PRODUCES into the hub (coreswift_external::push_lead_to_coreswift) — it does not consume
        // another app's leads. Do not re-add a receiver here without a caller: WorkflowSwift's
        // router carries the same note (card t_79d7d1d2).
        // THE PUBLIC RECEIVERS FIRST (kanban t_7f688018). `/api/v1/telnyx/webhook`, the two payment
        // webhooks, the `X-Internal-Key` `/api/v1/internal/*` push routes and the
        // `/api/v1/auth/*` receivers are the routes a stranger with no credential can reach, and
        // every one of them reads a body — so every one of them could be parked for ever by a
        // request head with a `Content-Length` and then silence. Mounted on the whole public
        // router: the layer's own scope expression (a body-carrying method + a DECLARED body) is
        // what keeps the three bodyless GET routes on this surface unchanged — proven live, N1
        // `GET /api/v1/health` with a declared-but-absent body answers 200 at t+0.00 s in BOTH
        // phases, and a `Content-Length: 0` POST is answered at once too (N2).
        // `route_layer` (kanban t_f8e7dd85): the deadline applies to this router's ROUTES, not to its
        // fallback, so `merge` cannot adopt a deadline-wrapped 404 for the whole app.
        .route_layer(middleware::from_fn_with_state(
            body_read_deadline,
            crate::body_deadline::body_read_deadline_middleware,
        ));

    // ── Protected routes (auth required) ──
    let protected_routes = Router::new()
        // ── Workspaces and the private inbox (kanban t_44028656, ported from ADASwift) ──────
        // Two sub-routers, each carrying this app's own auth middleware, nested here so every path
        // stays inside the one credential boundary the merged router applies.
        .nest(
            "/api/v1/workspaces",
            crate::workspaces::router(state.clone()),
        )
        .nest(
            "/api/v1/private-email",
            crate::private_email::router(state.clone()),
        )
        // Customer feedback (kanban B209, t_2b4e36f9): any signed-in user may POST an idea / bug /
        // complaint; the GET arm is platform-operator only (enforced in the handler, same as the
        // sibling apps). Carries the same auth middleware the workspaces router uses.
        .nest("/api/v1/feedback", crate::feedback::router(state.clone()))
        // The fleet's ONE SMS door (card t_6f1e1587): the 10DLC gate, the consent record, the
        // STOP/HELP/START keywords, quiet hours and the held queue every other app in the fleet
        // calls instead of a carrier. Nested (not `.route(`) because the census in
        // `auth::route_policy.rs` pins the exact `.route(` literal count of this file; the module
        // declares its own routes and this line names only the prefix.
        .nest("/api/v1/sms", crate::handlers::sms_handler::router())
        // THE AGENCY TAB (migration 000122, Muse bus 9563/9566/9567/9571, kanban t_6238b191):
        // SwiftImpact Solutions' OWN client roster (`/clients` + `/clients/:id`) and the client's
        // analytics-only dashboard (`/client/analytics`). Nested, not `.route(` — the census in
        // `auth::route_policy.rs` pins this file's `.route(` literals, and the module declares its
        // own routes. Every route is scoped to `claims.aid` and refused unless that workspace
        // carries `tenants.is_agency`; there is deliberately NO `/api/v1/admin/*` arm for these
        // rows (the platform admin console sees portfolio + regular accounts only).
        .nest("/api/v1/agency", crate::handlers::agency_handler::router())
        // The booking settings + conversation audit (card t_1c2d2314): the calendar catalogue the
        // picker renders, the workspace default, the per-campaign calendar, and the conversations
        // CoreSwift actually booked. Nested for the same reason as the SMS door above — the census
        // in `auth::route_policy.rs` pins this file's `.route(` literals.
        .nest(
            "/api/v1/booking",
            crate::handlers::booking_handler::router(),
        )
        // The onboarding questionnaire (card t_62537e2a). Nested for the same reason as the SMS
        // door: the admin edits the QUESTIONS as data and the customer wizard follows, so the
        // routes are their own module and this line names only the prefix (the route_policy census
        // pins this file's `.route(` literals).
        .nest(
            "/api/v1/onboarding",
            crate::handlers::onboarding_handler::router(),
        )
        // Voice + texting drop-in modules (kanban t_79a51143): the tenant-session door to the 15
        // capabilities of `crates/respondr-voice-text` (the crate's own `/respondr/admin/*` routes
        // are the operator door). Nested for the same reason as the SMS door above — the census in
        // `auth::route_policy.rs` pins this file's `.route(` literals; the module declares its own.
        .nest("/api/v1/voice-text", crate::voice_text_api::router())
        .route("/api/v1/auth/me", get(auth_handlers::me))
        .route("/api/v1/me/usage", get(auth_handlers::get_usage))
        // The TENANT-facing plan catalogue (kanban t_a57ae7db). The console could see its own
        // tier name and nothing else: its only "See plans & upgrade" link pointed at
        // https://coreswiftcrm.com/pricing — a DIFFERENT app's pricing page — which answers
        // 404 (measured live 2026-10-15). This app's ladder was reachable only through the
        // platform-admin table at /api/v1/admin/plans, so a tenant had no shipped screen on
        // which to see or buy it. The checkout arm the console drives
        // (`POST /api/v1/checkout/create`) already sits on this router.
        //
        // NOT the operator's handler (measured live 2026-10-18): sharing `list_plans` meant a
        // signed-in customer's catalogue carried RETIRED tiers — a fresh tenant answered four
        // plans including `Pro ($49, inactive)` beside `Pro Monthly ($49)`, the "two $49 tiles"
        // defect. The tenant arm now serves ACTIVE plans only; `/api/v1/admin/plans` keeps every
        // row because its table renders an Active/Inactive badge and can re-activate one.
        .route(
            "/api/v1/plans",
            get(crate::handlers::plans_handler::list_active_plans),
        )
        .route("/api/v1/auth/profile", put(auth_handlers::update_profile))
        .route("/api/v1/auth/password", put(auth_handlers::change_password))
        // END EVERY OTHER DEVICE (2026-11-01). The revocation machinery (`users.sessions_valid_from`,
        // refused at the boundary read) existed and no route reached it, so the only way a customer
        // could end a session was to change the password they knew. This route bumps the same column
        // and answers a fresh token so the device that pressed it stays signed in. NOT in
        // `auth::route_policy::PUBLIC_ROUTES` — an anonymous caller answers 401 at the boundary.
        .route("/api/v1/auth/logout-all", post(auth_handlers::logout_all))
        // A customer's own exit door (2026-11-13). Three of the fleet's apps already had it; here the
        // only way out was asking support to DELETE the user row, and every foreign key from the
        // workspace CASCADEs — so a privacy request took the calls, contacts and history with it. The
        // server records a closure as a STATE (password + the word CLOSE re-checked in the handler).
        // NOT in `auth::route_policy::PUBLIC_ROUTES`: an anonymous caller is refused at the boundary.
        .route(
            "/api/v1/auth/close-account",
            post(auth_handlers::close_account),
        )
        // The customer's own DATA ERASURE (2026-11-24, fleet standard
        // docs/account-closure-erasure-standard-2026-11-24.md). Close records a STATE; this is the
        // IRREVERSIBLE other half: `POST /api/v1/auth/erase-data` destroys the workspace through the
        // SQL function `erase_tenant` (migration 000064). Same boundary as close-account — NOT in
        // `auth::route_policy::PUBLIC_ROUTES`, so an anonymous caller is refused at the boundary, and
        // the handler refuses a durable API key via `claims.via_api_key`.
        .route("/api/v1/auth/erase-data", post(auth_handlers::erase_data))
        // The door for a customer whose first password never arrived: `register` mints it and mails
        // it, and when that send fails the account is otherwise unreachable (a reset code would fail
        // the same way). Authenticated by the token `register` returned, and accepted ONLY while that
        // token's `pwd_minted` claim is set — every other session carries `false`, so this can never
        // become a password-overwrite path. See `auth_handlers::set_initial_password`.
        .route(
            "/api/v1/auth/initial-password",
            post(auth_handlers::set_initial_password),
        )
        // The REQUEST half of the sign-in-address change (kanban t_0d1aa081). Authenticated on
        // purpose: it writes the SESSION's own `users` row (no path id to spoof) and only a pending
        // `email_changes` row — the address itself moves when the link mailed to the NEW address is
        // opened, which is the confirm arm on the public router above. This path is NOT in
        // `auth::route_policy::PUBLIC_ROUTES` and must never be (asserted by
        // `the_deliberate_public_surfaces_stay_public`).
        .route(
            "/api/v1/auth/email-change",
            post(auth_handlers::request_email_change),
        )
        // The profile picture UPLOAD (kanban t_9cd2c8f2): the body IS the raw image. The effective
        // cap is axum's own `DefaultBodyLimit` (2 MiB), enforced upstream by the body-read deadline
        // middleware — which buffers through the same `Bytes` extractor and therefore refuses an
        // over-size body (as a 413) BEFORE any handler runs. `error::rejection_as_json` now rewrites
        // that 413 into this app's JSON error shape, so the console can read the refusal instead of
        // choking on text/plain. A non-image, an empty body and (defensively) an over-size body are
        // 400s from the handler; only the format is sniffed, and only from the bytes. The anonymous
        // GET twin lives on the public router above.
        // The DELETE twin (kanban t_0278f465, the picture-removal gap): the upload upserts, so
        // without it a wrong picture could be swapped for another one but never taken down. It acts
        // on the caller's OWN row, so it stays on this authenticated router — the same split the
        // email-branding logo pair below uses. The path is not in `auth::route_policy::PUBLIC_ROUTES`
        // (asserted by `the_deliberate_public_surfaces_stay_public`), so an anonymous DELETE answers
        // 401 at the boundary rather than reaching the handler.
        .route(
            "/api/v1/auth/avatar",
            post(auth_handlers::upload_avatar).delete(auth_handlers::delete_avatar),
        )
        // Per-account email branding (kanban t_feab8aff). GET/PUT the text half (name + colour,
        // with the stored logo preserved on a PUT that omits it) and POST/DELETE the logo bytes.
        // The logo POST takes the body as the raw image, exactly like the avatar upload above.
        .route(
            "/api/v1/settings/branding",
            get(crate::handlers::branding_handler::get_branding)
                .put(crate::handlers::branding_handler::put_branding),
        )
        .route(
            "/api/v1/settings/branding/logo",
            post(crate::handlers::branding_handler::upload_logo)
                .delete(crate::handlers::branding_handler::delete_logo),
        )
        // The BUSINESS DOMAIN field on the Profile screen (David, 2026-12-14). The same value the
        // FunnelSwift tag door may send (`provision_handler`) and the wizard's `business_domain`
        // question writes — this is the "add it later" door. Tenant comes from the token's `aid`.
        .route(
            "/api/v1/settings/business-domain",
            get(crate::handlers::business_domain_handler::get_business_domain)
                .put(crate::handlers::business_domain_handler::put_business_domain),
        )
        // The operator's do-not-mail list (2026-11-21): who has asked this workspace to stop mailing
        // them, an address added by hand (a request made by phone, or one watched hard-bouncing),
        // one allowed again, and the same list as a file. Every door is scoped to the caller's own
        // workspace from the token's `aid` claim.
        .route(
            "/api/v1/settings/suppressions",
            get(crate::compliance::list_suppressions).post(crate::compliance::add_suppression),
        )
        .route(
            "/api/v1/settings/suppressions.csv",
            get(crate::compliance::suppressions_csv),
        )
        // The provider's delivery-events address, read by the operator's do-not-mail card so it can
        // be pasted into the provider once (2026-11-22). PRIVATE: it hands out a capability URL, so
        // the boundary must refuse an anonymous caller before the handler runs.
        .route(
            "/api/v1/settings/do-not-mail/webhook",
            get(crate::compliance_events::webhook_url),
        )
        .route(
            "/api/v1/settings/suppressions/:id",
            axum::routing::delete(crate::compliance::remove_suppression),
        )
        .route(
            "/api/v1/team/members",
            get(crate::handlers::team_handler::list_members),
        )
        // The customer's OWN door for a second person (2026-10-31). Until this pair the only door
        // that wrote a second `users` row was the cross-app `portfolio_sync` one, which also mints a
        // tenant — so a workspace could never grow, and the `max_users` allowance the usage payload
        // counts against could never be spent. Authority (owner / company admin), the plan's seat
        // gate and the role vocabulary all live in the handler, before any row is written. NOT in
        // `auth::route_policy::PUBLIC_ROUTES`: an anonymous caller answers 401 at the boundary.
        .route(
            "/api/v1/team/invite",
            post(crate::handlers::team_handler::invite_teammate),
        )
        .route(
            "/api/v1/team/members/:id",
            delete(crate::handlers::team_handler::remove_member),
        )
        // THE SAME KIND OF DOOR FOR A LOST PASSWORD (2026-11-17). The invite mints a generated
        // password and mails it once; until this route the workspace had no way to send it again, so
        // a mail that bounced or a person who lost it meant asking the platform operator, or
        // removing the person and adding them back (which discards the calls and contacts that
        // login owns). A PROTECTED mount beside its siblings — authority (owner / company admin),
        // the workspace boundary and the reserved-address rule all live in the handler.
        .route(
            "/api/v1/team/members/:id/reissue",
            post(crate::handlers::team_handler::reissue_teammate),
        )
        // The caller's own in-inbox branding PREVIEW (cron 2026-10-24, parity with FunnelSwift,
        // IncentiveSwift and ADASwift): mails a sample of the branded transactional mail to the
        // caller's OWN address. The request has no body and no recipient field, so it cannot be
        // used as a relay, and a reserved test address is answered with a plain "not sent" rather
        // than a false "sent" (see `branding_handler::preview_email`).
        .route(
            "/api/v1/settings/branding/preview",
            post(crate::handlers::branding_handler::preview_email),
        )
        // The SAME sample, rendered and returned instead of mailed (cron 2026-10-28). The pane
        // draws its "what your callers see" block from this, so what the operator approves is the
        // bytes the mail path emits — not a hand-drawn mirror of it. Nothing is delivered.
        .route(
            "/api/v1/settings/branding/preview-body",
            get(crate::handlers::branding_handler::preview_body),
        )
        // The workspace's OWN copy of what this app holds (cron 2026-11-15, parity with FunnelSwift
        // and WorkflowSwift `/api/v1/account/export`). The tenant comes from the token, so there is
        // no id to spoof, and the document carries no secret that could be replayed to sign in.
        .route(
            "/api/v1/account/export",
            get(crate::handlers::account_export::export_account),
        )
        // Calls
        .route(
            "/api/v1/calls",
            get(call_handler::list_calls).post(call_handler::create_call),
        )
        .route(
            "/api/v1/calls/:id",
            get(call_handler::get_call)
                .put(call_handler::update_call)
                .delete(call_handler::delete_call),
        )
        .route(
            "/api/v1/calls/:id/respond",
            post(call_handler::respond_to_call),
        )
        // Response Rules
        .route(
            "/api/v1/response-rules",
            get(response_rule_handler::list_response_rules)
                .post(response_rule_handler::create_response_rule),
        )
        // "Would my rule answer this caller?" — a READ-ONLY evaluation of the live rules through
        // the same matcher the inbound webhook uses. Registered as its own static segment so it can
        // never be read as a rule id, and it writes no call log, message or provider request.
        .route(
            "/api/v1/response-rules/preview",
            post(response_rule_handler::preview_response_rule),
        )
        .route(
            "/api/v1/response-rules/:id",
            put(response_rule_handler::update_response_rule)
                .delete(response_rule_handler::delete_response_rule),
        )
        // Follow Ups
        .route(
            "/api/v1/follow-ups",
            get(follow_up_handler::list_follow_ups).post(follow_up_handler::create_follow_up),
        )
        .route(
            "/api/v1/follow-ups/:id",
            put(follow_up_handler::update_follow_up).delete(follow_up_handler::delete_follow_up),
        )
        // Messages
        .route(
            "/api/v1/messages",
            get(message_handler::list_messages).post(message_handler::create_message),
        )
        .route("/api/v1/messages/:id", get(message_handler::get_message))
        // Message Templates
        .route(
            "/api/v1/message-templates",
            get(message_template_handler::list_message_templates)
                .post(message_template_handler::create_message_template),
        )
        .route(
            "/api/v1/message-templates/:id",
            put(message_template_handler::update_message_template)
                .delete(message_template_handler::delete_message_template),
        )
        // Contacts
        .route(
            "/api/v1/contacts",
            get(contact_handler::list_contacts).post(contact_handler::create_contact),
        )
        .route(
            "/api/v1/contacts/search",
            get(contact_handler::search_contacts),
        )
        // The CSV twin of the Calls export: the Contacts screen had no way to take the list out
        // of the app (measured 2026-10-31). Static segment, so it wins over `/contacts/:id`.
        .route(
            "/api/v1/contacts/export",
            get(contact_handler::export_contacts),
        )
        .route(
            "/api/v1/contacts/:id",
            get(contact_handler::get_contact)
                .put(contact_handler::update_contact)
                .delete(contact_handler::delete_contact),
        )
        // Contact Custom Fields
        .route(
            "/api/v1/contacts/custom-fields",
            get(contact_custom_field_handler::list_custom_fields)
                .post(contact_custom_field_handler::create_custom_field),
        )
        .route(
            "/api/v1/contacts/custom-fields/:id",
            put(contact_custom_field_handler::update_custom_field)
                .delete(contact_custom_field_handler::delete_custom_field),
        )
        .route(
            "/api/v1/contacts/:id/fields",
            get(contact_custom_field_handler::get_contact_with_fields),
        )
        .route(
            "/api/v1/contacts/with-fields",
            get(contact_custom_field_handler::list_contacts_with_fields),
        )
        .route(
            "/api/v1/contacts/:contact_id/fields/:field_id",
            put(contact_custom_field_handler::update_contact_field_value),
        )
        // Voicemails (kanban t_1d4fc956 RETIRE-VOICEMAILS): `GET /api/v1/voicemails`,
        // `GET|PUT /api/v1/voicemails/:id` and `GET /api/v1/calls/:id/voicemail` are GONE with the
        // `voicemails` table they read. Nothing could ever write a row (the Telnyx webhook has no
        // `call.recording.saved` arm, so its `record_start` was never captured), no console screen
        // existed, and there is no STT integration in this crate — the whole surface was
        // empty-by-construction. See migrations/000026_retire_voicemails.sql.
        // Call Logs
        .route("/api/v1/call-logs", get(call_log_handler::list_call_logs))
        .route(
            "/api/v1/call-logs/export",
            get(call_log_handler::export_call_logs),
        )
        // Integrations
        .route(
            "/api/v1/integrations",
            get(integration_handler::list_integrations)
                .post(integration_handler::create_integration),
        )
        .route(
            "/api/v1/integrations/:id",
            put(integration_handler::update_integration)
                .delete(integration_handler::delete_integration),
        )
        .route(
            "/api/v1/integrations/:id/test",
            post(integration_handler::test_integration),
        )
        // CoreSwift integration surface (Zapier-style deep layer)
        .route(
            "/api/v1/integrations/coreswift/status",
            get(coreswift_integration_handler::status),
        )
        .route(
            "/api/v1/integrations/coreswift/lists",
            get(coreswift_integration_handler::lists),
        )
        // THE INBOUND PATH: proxy hub POST /api/external/contacts (manual "push now" fallback;
        // the automatic path fires from the capture handlers themselves).
        .route(
            "/api/v1/integrations/coreswift/push",
            post(coreswift_integration_handler::push),
        )
        // The WRITE door for the per-workspace lead-sync switch (kanban t_4b20c221).
        .route(
            "/api/v1/integrations/coreswift/sync",
            put(coreswift_integration_handler::coreswift_sync_put),
        )
        // Dashboard
        .route(
            "/api/v1/dashboard/stats",
            get(dashboard_handler::get_dashboard_stats),
        )
        .route(
            "/api/v1/dashboard/activity",
            get(dashboard_handler::get_dashboard_activity),
        )
        // kanban t_f06b1710 — the Settings and API-Key route GROUPS were DELETED here, by measurement:
        // `tenant_settings` has exactly one reader (settings_handler's own GET) and no writer outside
        // the handler, so a Settings panel could only save keys nothing reads — a decorative control;
        // and `api_keys` is read by NO auth path in this crate (grep: no `x-api-key` anywhere, no
        // key-checking middleware — the only reader is `features::count_usage` for the plan quota), so
        // a key minted by POST /api/v1/api-keys authenticated nothing anywhere. Both were API-only
        // capabilities with no honest panel to ship, so the routes went rather than the panels.
        // Portfolio Companies
        .route(
            "/api/v1/portfolio-companies",
            get(portfolio_handler::list_portfolio_companies)
                .post(portfolio_handler::create_portfolio_company),
        )
        .route(
            "/api/v1/portfolio-companies/:id",
            get(portfolio_handler::get_portfolio_company)
                .put(portfolio_handler::update_portfolio_company)
                .delete(portfolio_handler::delete_portfolio_company),
        )
        // Integration Targets
        .route(
            "/api/v1/integration-targets",
            get(integration_target_handler::list_integration_targets)
                .post(integration_target_handler::create_integration_target),
        )
        .route(
            "/api/v1/integration-targets/:id",
            put(integration_target_handler::update_integration_target)
                .delete(integration_target_handler::delete_integration_target),
        )
        // Delivery state per target, the console's test-event button, and the mapper's LIVE field
        // catalog (contract §3.2 + §8, card t_797826c8). These are the surfaces that make a
        // configured webhook verifiable instead of a row nobody can tell is silent.
        .route(
            "/api/v1/integration-targets/field-catalog",
            get(integration_target_handler::field_catalog),
        )
        .route(
            "/api/v1/integration-targets/:id/deliveries",
            get(integration_target_handler::delivery_state),
        )
        .route(
            "/api/v1/integration-targets/:id/test",
            post(integration_target_handler::send_test_event),
        )
        // Affiliates: retired (kanban t_5deebeb1). The affiliate system lives ONLY in FunnelSwift
        // and this app CONNECTS to it — the two outbound wires are what remains, and they never
        // touched a local table: `notify_funnelswift_upgrade` (plans_handler.rs) POSTs
        // `/api/v1/internal/affiliate/upgrade-event`, and the checkout completion handler
        // (checkout_handler.rs) POSTs `/api/v1/webhooks/conversion`. The local `affiliates` CRUD
        // (`list`/`create`/`get`/`update`/`delete` over this app's own empty `affiliates` table)
        // is gone: routes, handler and module declaration.
        // Provider Keys
        .route(
            "/api/v1/provider-keys",
            get(provider_keys_handler::list_provider_keys)
                .post(provider_keys_handler::upsert_provider_key),
        )
        .route(
            "/api/v1/provider-keys/:provider",
            delete(provider_keys_handler::delete_provider_key),
        )
        // Live "Test connection" probe for the Integration Center (CoreSwift = authed hub call).
        .route(
            "/api/v1/provider-keys/:provider/test",
            post(coreswift_integration_handler::test_provider_key),
        )
        // API keys (kanban t_b6d650d6 re-introduction): the durable bearer credential every
        // account auto-mints and the customer manages from their settings screen. Tenant-scoped —
        // no admin gate; `claims.aid` is the workspace. Reveal requires the caller's current
        // password; regenerate is one atomic revoke-then-mint.
        .route(
            "/api/v1/api-keys",
            get(api_key_handler::list_api_keys).post(api_key_handler::create_api_key),
        )
        .route(
            "/api/v1/api-keys/:id/reveal",
            post(api_key_handler::reveal_api_key),
        )
        .route(
            "/api/v1/api-keys/:id/regenerate",
            post(api_key_handler::regenerate_api_key),
        )
        .route(
            "/api/v1/api-keys/:id",
            axum::routing::delete(api_key_handler::revoke_api_key),
        )
        // The fleet-standard mint surface `/api/personal-api-keys` (P1c, spec
        // docs/p1c-personal-api-keys-spec-2026-11-25.md): the SAME api_key_handler family at the
        // canonical path. Nested (not `.route(`) so the route census in auth::route_policy.rs —
        // which pins exact `.route(` literal counts in this file — stays untouched. The path is
        // OUTSIDE `/api/v1`, so the boundary passes it through and THIS router's `auth_middleware`
        // `route_layer` (applied below) is the single credential check, exactly like every sibling
        // route here.
        .nest(
            "/api/personal-api-keys",
            crate::personal_api_keys::router(state.clone()),
        )
        // Lists (each campaign owns its own fresh list)
        .route(
            "/api/v1/lists",
            get(lists_handler::list).post(lists_handler::create),
        )
        .route(
            "/api/v1/lists/:id",
            put(lists_handler::update).delete(lists_handler::delete),
        )
        .route(
            "/api/v1/lists/:id/leads",
            get(lists_handler::list_leads).post(lists_handler::add_lead),
        )
        .route(
            "/api/v1/lists/:id/leads/:lead_id",
            delete(lists_handler::remove_lead),
        )
        // Telnyx numbers (authenticated)
        .route(
            "/api/v1/telnyx/numbers",
            get(telnyx_handler::list_numbers).post(telnyx_handler::purchase_number),
        )
        .route(
            "/api/v1/telnyx/numbers/:id",
            delete(telnyx_handler::delete_number),
        )
        // Twilio numbers (kanban t_f6841613). `GET /api/v1/telnyx/numbers` above is the app's ONE
        // list of held numbers whatever the provider; these two arms are the Twilio buy/release.
        .route(
            "/api/v1/twilio/numbers",
            get(twilio_handler::list_numbers).post(twilio_handler::purchase_number),
        )
        .route(
            "/api/v1/twilio/numbers/:id",
            delete(twilio_handler::delete_number),
        )
        // Campaign Triggers
        .route(
            "/api/v1/triggers/email",
            get(crate::handlers::triggers_handler::list_email_triggers)
                .post(crate::handlers::triggers_handler::create_email_trigger),
        )
        .route(
            "/api/v1/triggers/email/:id",
            get(crate::handlers::triggers_handler::get_email_trigger)
                .put(crate::handlers::triggers_handler::update_email_trigger)
                .delete(crate::handlers::triggers_handler::delete_email_trigger),
        )
        .route(
            "/api/v1/triggers/redirect",
            get(crate::handlers::triggers_handler::list_redirect_triggers)
                .post(crate::handlers::triggers_handler::create_redirect_trigger),
        )
        .route(
            "/api/v1/triggers/redirect/:id",
            get(crate::handlers::triggers_handler::get_redirect_trigger)
                .put(crate::handlers::triggers_handler::update_redirect_trigger)
                .delete(crate::handlers::triggers_handler::delete_redirect_trigger),
        )
        // SMTP Config
        .route(
            "/api/v1/portfolio-companies/:id/smtp",
            get(crate::handlers::triggers_handler::get_smtp_config)
                .put(crate::handlers::triggers_handler::update_smtp_config),
        )
        // Tags (authenticated)
        .route(
            "/api/v1/tags",
            get(crate::handlers::tags_handler::list).post(crate::handlers::tags_handler::create),
        )
        .route(
            "/api/v1/tags/:id",
            get(crate::handlers::tags_handler::get)
                .put(crate::handlers::tags_handler::update)
                .delete(crate::handlers::tags_handler::delete),
        )
        // Tag Groups (authenticated)
        .route(
            "/api/v1/tag-groups",
            get(crate::handlers::tag_groups_handler::list)
                .post(crate::handlers::tag_groups_handler::create),
        )
        .route(
            "/api/v1/tag-groups/:id",
            get(crate::handlers::tag_groups_handler::get)
                .put(crate::handlers::tag_groups_handler::update)
                .delete(crate::handlers::tag_groups_handler::delete),
        )
        // Leads
        .route(
            "/api/v1/leads",
            get(crate::handlers::leads_handler::list).post(crate::handlers::leads_handler::create),
        )
        .route(
            "/api/v1/leads/:id",
            get(crate::handlers::leads_handler::get)
                .put(crate::handlers::leads_handler::update)
                .delete(crate::handlers::leads_handler::delete),
        )
        // Deals
        .route(
            "/api/v1/deals",
            get(crate::handlers::deals_handler::list).post(crate::handlers::deals_handler::create),
        )
        .route(
            "/api/v1/deals/:id",
            get(crate::handlers::deals_handler::get)
                .put(crate::handlers::deals_handler::update)
                .delete(crate::handlers::deals_handler::delete),
        )
        // Deal stage move (pipeline)
        .route(
            "/api/v1/deals/:id/move",
            post(crate::handlers::deals_handler::move_stage),
        )
        // Campaigns
        .route(
            "/api/v1/campaigns",
            get(crate::handlers::campaigns_handler::list)
                .post(crate::handlers::campaigns_handler::create),
        )
        .route(
            "/api/v1/campaigns/:id",
            get(crate::handlers::campaigns_handler::get)
                .put(crate::handlers::campaigns_handler::update)
                .delete(crate::handlers::campaigns_handler::delete),
        )
        .route(
            "/api/v1/campaigns/usage",
            get(crate::handlers::campaign_mapping::usage),
        )
        .route(
            "/api/v1/campaigns/:id/mapping",
            get(crate::handlers::campaign_mapping::get_mapping)
                .put(crate::handlers::campaign_mapping::put_mapping),
        )
        .route(
            "/api/v1/campaigns/:id/activate",
            post(crate::handlers::campaigns_handler::activate),
        )
        .route(
            "/api/v1/campaigns/:id/pause",
            post(crate::handlers::campaigns_handler::pause),
        )
        // Per-campaign legal override (fleet standard 2026-12-15, kanban t_229ffb56). The account
        // default lives once in `legal_documents`; these two arms set or clear the override on ONE
        // campaign. Clearing returns the campaign to the account default (no copy ever written).
        .route(
            "/api/v1/campaigns/:id/legal-override/:doc_key",
            put(crate::handlers::legal_handler::set_override)
                .delete(crate::handlers::legal_handler::clear_override),
        )
        // The account's Legal Library: the three defaults + acknowledgement lines, stored once.
        .route(
            "/api/v1/legal-library",
            get(crate::handlers::legal_handler::list_library),
        )
        .route(
            "/api/v1/legal-library/resolved",
            get(crate::handlers::legal_handler::resolved_library),
        )
        .route(
            "/api/v1/legal-library/:doc_key",
            put(crate::handlers::legal_handler::save_doc),
        )
        // Tickets
        .route(
            "/api/v1/tickets",
            get(crate::handlers::tickets_handler::list)
                .post(crate::handlers::tickets_handler::create),
        )
        .route(
            "/api/v1/tickets/:id",
            get(crate::handlers::tickets_handler::get)
                .put(crate::handlers::tickets_handler::update)
                .delete(crate::handlers::tickets_handler::delete),
        )
        .route(
            "/api/v1/tickets/stats",
            get(crate::handlers::tickets_handler::stats),
        )
        .route(
            "/api/v1/tickets/:id/messages",
            post(crate::handlers::tickets_handler::add_message),
        )
        // Email Templates
        .route(
            "/api/v1/email-templates",
            get(crate::handlers::email_templates_handler::list)
                .post(crate::handlers::email_templates_handler::create),
        )
        .route(
            "/api/v1/email-templates/:id",
            get(crate::handlers::email_templates_handler::get)
                .put(crate::handlers::email_templates_handler::update)
                .delete(crate::handlers::email_templates_handler::delete),
        )
        // Import Logs
        .route(
            "/api/v1/import-logs",
            get(crate::handlers::import_logs_handler::list)
                .post(crate::handlers::import_logs_handler::create),
        )
        .route(
            "/api/v1/import-logs/:id",
            get(crate::handlers::import_logs_handler::get)
                .put(crate::handlers::import_logs_handler::update)
                .delete(crate::handlers::import_logs_handler::delete),
        )
        // Media Library — the account's images stored in Cloudflare R2 (kanban t_b143bd0c,
        // David 2026-12-16): list + upload, a fresh signed link per view, delete the object + row.
        .route(
            "/api/v1/media",
            get(crate::handlers::media_handler::list).post(crate::handlers::media_handler::upload),
        )
        .route(
            "/api/v1/media/:id/url",
            get(crate::handlers::media_handler::asset_url),
        )
        .route(
            "/api/v1/media/:id",
            delete(crate::handlers::media_handler::delete),
        )
        // Export Templates
        .route(
            "/api/v1/export-templates",
            get(crate::handlers::export_templates_handler::list)
                .post(crate::handlers::export_templates_handler::create),
        )
        .route(
            "/api/v1/export-templates/:id",
            get(crate::handlers::export_templates_handler::get)
                .put(crate::handlers::export_templates_handler::update)
                .delete(crate::handlers::export_templates_handler::delete),
        )
        // Calendar Events
        .route(
            "/api/v1/calendar-events",
            get(crate::handlers::calendar_events_handler::list)
                .post(crate::handlers::calendar_events_handler::create),
        )
        .route(
            "/api/v1/calendar-events/:id",
            get(crate::handlers::calendar_events_handler::get)
                .put(crate::handlers::calendar_events_handler::update)
                .delete(crate::handlers::calendar_events_handler::delete),
        )
        // Voice AI answering (kanban t_8f1d000a): the workspace's own switch + qualification
        // questions. Both verbs sit under the /api/v1 credential boundary, so a customer API key
        // reaches them exactly like every sibling route.
        .route(
            "/api/v1/voice-ai/config",
            get(crate::handlers::voice_ai::get_config)
                .put(crate::handlers::voice_ai::upsert_config),
        )
        // Missed-call ROI calculator (kanban t_8f1d000a): read-only, derived from the workspace's
        // own calls and deals. `?period_days=` widens/narrows the window (default 30).
        .route(
            "/api/v1/roi/calculator",
            get(crate::handlers::roi_handler::calculator),
        )
        // Clients
        .route(
            "/api/v1/clients",
            get(crate::handlers::clients_handler::list)
                .post(crate::handlers::clients_handler::create),
        )
        .route(
            "/api/v1/clients/:id",
            get(crate::handlers::clients_handler::get)
                .put(crate::handlers::clients_handler::update)
                .delete(crate::handlers::clients_handler::delete),
        )
        // `GET|POST /api/v1/workflows`, `GET|PUT|DELETE /api/v1/workflows/:id` and
        // `POST /api/v1/workflows/:id/{activate,deactivate}` are RETIRED (kanban t_66cfccff): the
        // `workflows`/`workflow_steps` store was CRUD-only with NO evaluator anywhere (no engine, no
        // cron, no webhook arm, no `response_rule_eval` arm), so every trigger the console offered
        // named an event nothing dispatched — and one of them (`voicemail`) had already been retired
        // by t_1d4fc956. The app's real automation surface is `response_rules` (see
        // `handlers/response_rule_eval.rs`), which IS evaluated on every inbound call. Migration
        // `000028_retire_workflows.sql` deletes the sold `max_workflows` plan row and drops both
        // tables, and `000011_schema_fix.sql` no longer creates them, so a fresh install never
        // builds a store nothing can name.
        // Admin endpoints (cross-app portfolio sync + impersonation)
        .route(
            "/api/v1/admin/stats",
            get(crate::handlers::admin_handler::platform_stats),
        )
        .route(
            "/api/v1/admin/portfolio-sync",
            post(crate::handlers::admin_handler::portfolio_sync),
        )
        .route(
            "/api/v1/admin/impersonate",
            post(crate::handlers::admin_handler::impersonate),
        )
        // Bulk retire, the admin console's "Delete selected" control (kanban t_31951eca, the
        // missedcallrespondr leg of t_ac2fe688). It sits directly beside the `:id` route and is a
        // STATIC segment, so axum's matcher prefers it over `/tenants/:id` for the literal path — the
        // `DELETE` above can never swallow a bulk call (and the two share ONE refusal helper). Same
        // admin gate as everything else under `/api/v1/admin/*`, decided at the middleware.
        .route(
            "/api/v1/admin/tenants/bulk-delete",
            post(crate::handlers::admin_handler::bulk_delete_tenants),
        )
        .route(
            "/api/v1/admin/tenants/:id",
            delete(crate::handlers::admin_handler::delete_tenant),
        )
        // Suspend / re-open a workspace (2026-11-01, cron `default`). `tenants.is_active` was
        // writable in the schema and read NOWHERE, so the operator's only lever on an abusive or
        // non-paying workspace was to delete it — and their data with it. This is the writer for
        // the flag `auth::handlers::login` and `auth::middleware` now enforce. A distinct path
        // (not PUT on `:id`) so it can never be confused with the retire above.
        .route(
            "/api/v1/admin/tenants/:id/suspension",
            post(crate::handlers::admin_handler::set_tenant_suspension),
        )
        .route(
            "/api/v1/admin/stop-impersonation",
            post(crate::handlers::admin_handler::stop_impersonation),
        )
        .route(
            "/api/v1/admin/tenants",
            get(crate::handlers::admin_handler::list_all_tenants),
        )
        // The operator's OWN businesses, apart from the customers (kanban t_bef16030). The Portfolio
        // screen reads this: one row per company, each carrying the COMPANY'S OWN account id so
        // "Open" can enter that account — and NULL when the company has none, which is what the
        // screen renders as "No account". Distinct from `/api/v1/portfolio-companies`, which is the
        // caller-scoped list of a tenant's own sub-entities.
        .route(
            "/api/v1/admin/portfolio-companies",
            get(crate::handlers::admin_handler::list_admin_portfolio),
        )
        // The Tenants screen as a file (cron `default`, 2026-11-20): the SAME rows, the same
        // hidden-probe rule, so the operator can take his customer list out of the product without
        // reading it off the screen. A static segment, so it can never be captured by `/tenants/:id`.
        .route(
            "/api/v1/admin/tenants/export",
            get(crate::handlers::admin_handler::export_tenants_csv),
        )
        // The operator's remedy for "I never got the email and I can't sign in" (2026-11-05).
        // `users.password_undelivered` marks exactly that state; the list publishes it on the row
        // (`owner_credentials_undelivered`) and this is the action behind the badge. POST, not PUT:
        // the call mints a NEW password and mails it, so a retry is a new credential rather than an
        // idempotent write. Under `/api/v1/admin/`, so the platform-admin middleware also covers it.
        .route(
            "/api/v1/admin/tenants/:id/resend-credentials",
            post(crate::handlers::admin_handler::resend_owner_credentials),
        )
        .route(
            "/api/v1/admin/tenants/:id/credits",
            post(crate::handlers::admin_handler::add_credits),
        )
        // The monthly text-credit grant and the operator balance view (migrations/000120 + 000121,
        // Muse bus 9484, kanban t_3a2fd1c5). Nested (not `.route(`) — the census in
        // `auth::route_policy.rs` pins this file's `.route(` literals and the module declares its
        // own: GET /api/v1/admin/sms/credits (balances) + POST /api/v1/admin/sms/credits/run-grants.
        .nest(
            "/api/v1/admin/sms",
            crate::handlers::sms_credits_handler::admin_router(),
        )
        // Re-open every plan's stored payment page on demand (cron 2026-11-13). A link proven once
        // at save time can die later; this asks again, writes nothing, and never calls a page dead
        // on a robot refusal. Two segments deep, so `/plans/:id` cannot capture it.
        .route(
            "/api/v1/admin/plans/payment-pages/check",
            post(crate::handlers::plans_handler::check_plan_payment_pages),
        )
        // Admin plan management
        .route(
            "/api/v1/admin/plans",
            get(crate::handlers::plans_handler::list_plans)
                .post(crate::handlers::plans_handler::create_plan),
        )
        .route(
            "/api/v1/admin/plans/assign",
            post(crate::handlers::plans_handler::admin_assign_plan),
        )
        // The plan × feature registry (kanban t_dd2f7e32): the catalogue the admin console renders
        // and the write path its "Set plan feature" control calls. Static segments, so they win
        // over `/api/v1/admin/plans/:id` below (same as `assign`).
        // The path is deliberately `/plan-registry`, NOT `/plans/registry`.
        // MEASURED 2026-10-03: as `/plans/registry` it was UNREACHABLE — `/api/v1/admin/plans/:id`
        // captured it and the handler died on `Uuid::parse_str("registry")` ("UUID parsing failed:
        // invalid character: found `r` at 0"), so the catalogue the console needs could not be fetched
        // at all. The old comment claimed "static segments win over /plans/:id" -- they do not on this
        // router, which is assembled with `merge()`. No caller depended on the old path (the console
        // only mentioned it in help strings), so the unambiguous path is the safe fix.
        .route(
            "/api/v1/admin/plan-registry",
            get(crate::handlers::plans_handler::plan_registry),
        )
        .route(
            "/api/v1/admin/plans/entitlement",
            put(crate::handlers::plans_handler::set_plan_entitlement),
        )
        .route(
            "/api/v1/admin/plans/grant-top-tier",
            post(crate::handlers::plans_handler::grant_top_tier),
        )
        .route(
            "/api/v1/admin/plans/:id",
            get(crate::handlers::plans_handler::get_plan)
                .put(crate::handlers::plans_handler::update_plan)
                .delete(crate::handlers::plans_handler::delete_plan),
        )
        .route(
            "/api/v1/admin/plans/:id/features",
            put(crate::handlers::plans_handler::admin_update_plan_features),
        )
        // Admin Telnyx config
        .route(
            "/api/v1/admin/telnyx-config",
            get(telnyx_handler::get_admin_config).put(telnyx_handler::put_admin_config),
        )
        // Admin PATH C call routing (kanban t_e57bb1c3): per-number "ring this number FIRST, text
        // back only on a real miss" settings. Platform-admin only through the /api/v1/admin/* gate.
        .route(
            "/api/v1/admin/telnyx/numbers/:id/routing",
            put(telnyx_handler::admin_set_number_routing),
        )
        // Admin Twilio config (kanban t_f6841613) — the platform peer of the Telnyx panel. Saving
        // VALIDATES the Account SID + Auth Token against Twilio's Account API before it is stored.
        .route(
            "/api/v1/admin/twilio-config",
            get(twilio_handler::get_admin_config).put(twilio_handler::put_admin_config),
        )
        // Admin system-mail provider (kanban t_6d575da6) — the panel-managed slot every fleet app
        // has. `/api/v1/admin/*` is platform-admin only at the middleware, so this inherits it.
        .route(
            "/api/v1/admin/email-config",
            get(crate::handlers::email_settings_handler::get_email_config)
                .put(crate::handlers::email_settings_handler::update_email_config),
        )
        .route(
            "/api/v1/admin/email-config/test",
            post(crate::handlers::email_settings_handler::test_email_config),
        )
        // The send HISTORY behind the one-line `last_send` status on the Email Provider panel
        // (migration 000040, 2026-10-18): a refused credentials mail used to be erased by the next
        // successful send. Platform-admin only via the `/api/v1/admin/*` middleware gate.
        .route(
            "/api/v1/admin/email-log",
            get(crate::handlers::email_settings_handler::email_log),
        )
        // The ACTION beside that history (cron 2026-10-31): the log tells the operator a customer's
        // credentials mail was refused, and until this route there was nothing to do about it from
        // the panel. A customer who receives no mail from us cannot complete "forgot password"
        // either, so this issues a fresh reset link for the address and sends the app's own
        // password_reset template through the same sender the public flow uses.
        .route(
            "/api/v1/admin/email-log/send-reset",
            post(crate::handlers::email_settings_handler::send_reset_for_log),
        )
        // Admin: the tag → free-account switch and entry-plan picker (kanban t_1d08bd9a, design
        // §3.3). On the PROTECTED router under `/api/v1/admin/*`, which `auth_middleware` closes to
        // platform admins only (403 for a tenant token — `middleware::admin_surface_denied`), so the
        // switch that writes accounts is not reachable by a customer session. The handler carries no
        // second role check: one place decides the admin surface.
        .route(
            "/api/v1/admin/provisioning-settings",
            get(crate::handlers::provision_handler::get_provisioning_settings)
                .put(crate::handlers::provision_handler::update_provisioning_settings),
        )
        // Site configuration
        .route(
            "/api/v1/admin/site",
            get(crate::handlers::site_handler::get_site)
                .put(crate::handlers::site_handler::update_site),
        )
        // HOW A CUSTOMER PAYS YOU (2026-11-16, fleet parity with FunnelSwift/IncentiveSwift and
        // ADASwift). `payment_providers` holds zero rows on this installation, so a plan REQUEST is
        // the buying path — and until this route nothing in the product told a customer where to
        // send the money. The operator's own words, stored platform-wide (`admin_settings` key
        // `billing`); read back by `GET /api/v1/checkout/status` and by the plan-request receipt
        // mail. Mounted under `/api/v1/admin/` so `auth::middleware`'s platform-admin gate covers it.
        .route(
            "/api/v1/admin/billing-settings",
            get(crate::handlers::billing_settings_handler::get_billing_settings)
                .put(crate::handlers::billing_settings_handler::update_billing_settings),
        )
        // THE DEMO LINE SWITCH (admin only). Ships OFF: a missing admin_settings row is OFF and
        // the public page answers 404 until an operator turns it on here.
        .route(
            "/api/v1/admin/demo-line",
            get(crate::handlers::demo_handler::get_demo_line)
                .put(crate::handlers::demo_handler::put_demo_line),
        )
        // DRAFT credit pricing v2 (kanban t_26081670, Duet 01MAWH2Y8JNDKW0JDGBYDET6C7): per-action
        // credit costs, packs, overage, caps, add-ons and the test-account simulator. Under
        // `/api/v1/admin/`, so the platform-admin gate closes every one of them to a workspace
        // session. Nothing here writes a live price: the draft document lives in
        // `admin_settings.credit_pricing` ("draft": true) and the meter only acts on a workspace
        // flagged `credit_policy_v2` (a test account).
        .route(
            "/api/v1/admin/credit-pricing",
            get(crate::handlers::credit_pricing_handler::get_credit_pricing)
                .put(crate::handlers::credit_pricing_handler::put_credit_pricing),
        )
        .route(
            "/api/v1/admin/credit-pricing/simulate",
            post(crate::handlers::credit_pricing_handler::simulate_usage),
        )
        .route(
            "/api/v1/admin/credit-pricing/tenants/:id",
            put(crate::handlers::credit_pricing_handler::put_tenant_policy),
        )
        .route(
            "/api/v1/admin/add-ons",
            get(crate::handlers::credit_pricing_handler::list_add_ons)
                .post(crate::handlers::credit_pricing_handler::create_add_on),
        )
        .route(
            "/api/v1/admin/add-ons/:id",
            put(crate::handlers::credit_pricing_handler::update_add_on),
        )
        .route(
            "/api/v1/admin/add-ons/:id/assign",
            post(crate::handlers::credit_pricing_handler::assign_add_on),
        )
        // Super-admin override of a workspace's plan limits (kanban t_c311b10d): client cap,
        // domain count, credit caps and plan features — `super_admin` only, every change audited.
        // Nested (not `.route(`) so the route census in `auth::route_policy` keeps its count.
        .nest(
            "/api/v1/admin/agency-overrides",
            crate::handlers::agency_override_handler::router(),
        )
        // Spam Shield operator screen (admin console): list each tenant's Spam Shield state and
        // release / unrelease it. Nested (not `.route(`) so the route census in `auth::route_policy`
        // keeps its count; the `/api/v1/admin/*` prefix is already platform-admin-only at the
        // middleware and the handlers re-check the role.
        .nest(
            "/api/v1/admin/spam-shield",
            crate::handlers::spam_shield_admin::router(),
        )
        // Payment Providers (admin)
        .route(
            "/api/v1/payment-providers",
            get(checkout_handler::list_payment_providers)
                .post(checkout_handler::upsert_payment_provider),
        )
        .route(
            "/api/v1/payment-providers/:provider_type",
            delete(checkout_handler::delete_payment_provider),
        )
        // kanban t_7bdfcc4a — the operator's own key check: ONE read-only provider call that
        // answers whether a key works BEFORE a customer finds out for them. A supplied key is
        // never stored, so a typo cannot overwrite a working credential. It rides the SAME
        // `/api/v1/payment-providers` prefix the platform-admin gate already fronts
        // (`crate::auth::middleware::is_admin_surface`), so an account_owner is refused here by
        // that one gate rather than by a second check inside the handler.
        .route(
            "/api/v1/payment-providers/:provider_type/test",
            post(checkout_handler::test_payment_provider),
        )
        // Checkout Sessions
        .route(
            "/api/v1/checkout/create",
            post(checkout_handler::create_checkout_session),
        )
        // WHAT THE TILL CAN DO ON THIS INSTALL (kanban t_93214280): the buyer's Plan & Billing
        // screen now asks before it offers a purchase, so a tier with a hosted payment page — or a
        // live provider — is offered as a real purchase instead of only as a request, and a tier
        // that cannot be paid for says so instead of inviting a press that must refuse. Same auth
        // class as `create`: it is NOT in `crate::auth::route_policy::PUBLIC_ROUTES`, so an
        // anonymous caller is refused at the boundary.
        .route(
            "/api/v1/checkout/status",
            get(checkout_handler::checkout_status),
        )
        .route(
            "/api/v1/checkout/sessions",
            get(checkout_handler::list_checkout_sessions),
        )
        // The CoreSwift visual field mapper's SOURCE describe endpoint (spec
        // /opt/swift/docs/coreswift-data-mapping-spec-2026-11-13.md §2). Generic module
        // `src/integration_schema.rs` (fleet-canonical); the app-specific config is `pub const
        // SCHEMA` at crate root. ADMIN ONLY — a plain `require_auth` mount (not under
        // /api/v1/admin/), so the handler owns the role check with `auth.is_admin`; a missing
        // credential is refused 401 by the boundary first.
        .route(
            "/api/v1/integration/schema",
            get(crate::integration_schema::integration_schema),
        )
        // Spam Shield owner screens (2026-12-30): its own Router, merged INSIDE protected_routes
        // so it sits behind auth_middleware. Its `.route(` literals live in the crate, so the
        // route-census counts in route_policy.rs do not move.
        .merge(crate::spam_shield::routes::<AppState>())
        // Body-read deadline INNERMOST: `route_layer` applies to the routes in THIS router and never
        // to its fallback, so the first one applied is the layer CLOSEST to the handler, and
        // `auth_middleware` — applied next — stays OUTSIDE it. That ordering is the contract, and it
        // is why mounting this at the merged router instead would be wrong: an unauthenticated
        // request must be answered 401 at t+0.00 s with its declared body never buffered, and only a
        // request that HAS a credential may be made to wait for a body. Proven live in both phases:
        // O1/O2 (no credential, declared-but-absent body) answer 401 at t+0.00 s, while
        // L11/L12/L13 (a real session, the same declared-but-absent body) park before the fix and
        // answer 408 ON the bound after it.
        //
        // BOTH layers are `route_layer` (kanban t_f8e7dd85): `Router::layer` also wraps the router's
        // FALLBACK, which flips its `default_fallback` flag, and `merge` then ADOPTS that wrapped
        // fallback — measured live, an unmounted `GET /whatever` answered this middleware's
        // `401 {"error":"Missing authorization header"}` instead of the router's own 404. With
        // `route_layer` the fallback is untouched and the committed allowlist (see
        // `crate::auth::route_policy`) is what decides, not a layering accident.
        .route_layer(middleware::from_fn_with_state(
            body_read_deadline,
            crate::body_deadline::body_read_deadline_middleware,
        ))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));

    // The one credential boundary (kanban t_f8e7dd85) — mounted with `route_layer`, so it decides
    // every MOUNTED route and an unmatched path still gets the router's own 404. It sits INSIDE the
    // CORS layer (applied last, i.e. outermost) so a refused browser request still carries the CORS
    // headers a preflight needs; the preflight itself is answered by `CorsLayer` before it reaches
    // here. See `crate::auth::route_policy` for the committed allowlist it reads.
    let boundary_state = state.clone();
    Router::new()
        // ── this app's OWN MCP door (kanban t_9e143c06) ──────────────────────────────────────────
        // Its own credential boundary: the bearer is an `mcr_` key, resolved against the live
        // `api_keys` row on EVERY request (hash, unrevoked, live owner, active workspace). It is
        // mounted with `route_service` because the door is a finished Router from the pinned
        // `mcp-door` crate, and it sits at `/mcp` — outside the `/api/v1` tree this app's
        // `require_credential` governs, exactly like the provider receivers, so a machine client
        // gets the door's own protocol 401 (`-32001`) instead of the boundary's body. No app
        // handler is reachable from here: every tool reads one whitelisted table scoped by the
        // token's workspace, and the registry contains no write tool.
        .route_service("/mcp", Arc::clone(&mcp).router())
        // The ONE shared legal page per document kind (fleet standard 2026-12-15, kanban
        // t_229ffb56) — `/legal/privacy_policy?account=<slug>`, `/legal/campaign_rules?...`,
        // `/legal/sms_voice_terms?...`. Outside `/api/v1`, so the credential boundary never sees it
        // (`is_guarded_path` is false) and the handler takes the SERVICE DB scope itself. Admin
        // and portfolio accounts get a plain link to this page; every other account reads the same
        // text in a pop-up at the point of use. One page per DOC KIND — never per campaign.
        .route(
            "/legal/:doc_key",
            get(crate::handlers::legal_handler::shared_legal_page),
        )
        // The pre-sales demo page (Claude design df365616): /demo/plumbers, /demo/handyman,
        // /demo/junk. Outside `/api/v1`, like /legal/:doc_key, so the credential boundary never
        // sees it; the handler takes the SERVICE scope itself and answers 404 while the admin
        // switch is OFF.
        .route(
            "/demo/:vertical",
            get(crate::handlers::demo_handler::demo_page),
        )
        .merge(public_routes)
        .merge(protected_routes)
        .with_state(state)
        .route_layer(middleware::from_fn(db_scope_middleware))
        .route_layer(middleware::from_fn_with_state(
            boundary_state,
            crate::auth::boundary::require_credential,
        ))
        // One place, every handler: extractor rejections (415/400/422) answer this app's own
        // JSON error shape instead of axum's unreadable text/plain — see error.rs. Layered
        // inside CORS so the rewritten response still leaves with the CORS headers.
        .layer(middleware::from_fn(crate::error::rejection_as_json))
        .layer(CorsLayer::permissive())
}

// The DATABASE SCOPE of an anonymous request (ARCHITECTURE D4 / rule 7, kanban t_36ddae49).
//
// The protected router's `auth_middleware` scopes every authenticated request to the caller's
// tenant. These paths have no tenant AT the door — sign-in looks a user up BY EMAIL, a webhook
// names its tenant in the body, the MCP door names it in the key, an internal call names it in the
// payload — so they run in the SERVICE scope, and each one does its own credential check first
// (`route_policy` carries the committed list; the MCP door verifies its `mcr_` key per request).
//
// Applied with `route_layer` so it wraps mounted routes only; the 404 fallback is untouched.
async fn db_scope_middleware(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let path = req.uri().path();
    // `POST /api/internal/provision` — the affiliate provisioning receiver (kanban t_c5bfbb0a).
    // Named EXPLICITLY because it is deliberately outside `/api/v1` (so the credential boundary
    // never sees it; its HMAC is the credential) and is in neither catalogue: without this arm the
    // request ran with no DB scope at all and RLS refused the tenants row (42501 on the
    // default-workspace trigger — the same failure ADASwift measured on 2026-12-11). A provisioning
    // call is cross-tenant system work by definition, like every other machine door here.
    if path == "/api/internal/provision"
        || path == "/mcp"
        || crate::auth::route_policy::is_public_route(path)
        || crate::auth::route_policy::is_internal_route(path)
    {
        crate::db::service_scope(next.run(req)).await
    } else {
        next.run(req).await
    }
}

// Rewritten 2026-10-21 (cron): this returned a CONSTANT `{"status":"ok"}` — no state, no
// query, so it could not fail. With the database gone or the pool exhausted it still
// reported ok, which makes the green light an assertion nobody measured. It now
// round-trips `SELECT 1` and answers 503 with `database:"unreachable"` when that fails, so
// a watchdog can tell a serving app from a broken one. Public by necessity (a healthcheck
// carries no credential) and it reads no row.
async fn health_check(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> (axum::http::StatusCode, axum::Json<serde_json::Value>) {
    let db_ok = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&state.pool)
        .await
        .is_ok();

    let media_storage = match &state.r2 {
        Some(r2) => format!("r2:{}", r2.bucket()),
        None => "unconfigured".to_string(),
    };
    let body = serde_json::json!({
        "status": if db_ok { "ok" } else { "degraded" },
        "service": "missedcallrespondr",
        "database": if db_ok { "ok" } else { "unreachable" },
        "media_storage": media_storage,
        "version": "0.1.0"
    });

    if db_ok {
        (axum::http::StatusCode::OK, axum::Json(body))
    } else {
        (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(body),
        )
    }
}
