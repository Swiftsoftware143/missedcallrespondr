// The fleet-canonical `integration_schema` module carries a `SCHEMA_MODULE_VERSION` const that is
// the byte-identity marker, not a value this crate reads at runtime (the parity guard hashes the
// file). Same crate-level lint posture as the sibling apps that already carry the module.
#![allow(dead_code)]

mod activity;
mod affiliate_provision;
// Agency plan limits, the client cap and the super-admin override (kanban t_c311b10d).
mod agency_plans;
// The Agency client portal wiring + the credit charging job (kanban t_f35a94f4, Duet 01MAWPQ4).
mod agency_portal;
mod auth;
mod billing_instructions;
mod body_deadline;
mod booking;
mod branding;
mod business_domain;
mod call_minutes;
mod checkout_rails;
mod compliance;
mod compliance_events;
mod config;
mod consent_push;
mod consent_relay;
mod credential_watch;
mod credit_pricing;
mod db;
mod demo_line;
// The outbound sender (card t_797826c8): envelope + `delivery_job` queue + the 30 s worker.
mod delivery;
mod email;
mod email_provider;
mod error;
mod feature_registry;
mod features;
mod feedback;
mod handlers;
mod image_store;
mod integration_schema;
mod lead_capture;
mod login_lockout;
mod login_throttle;
mod mcp_door;
mod mcp_voice_text;
mod message_cap_report;
mod models;
// Attribution for a workspace a test harness mints through the public signup
// (`X-Swift-Harness`, kanban t_4a744754) — see `probe_harness`.
mod plan_seating;
mod probe_harness;
mod probe_sweep;
// The workspace model and the multi-address private inbox, ported from ADASwift/CoreSwift
// (kanban t_44028656).
mod module_registry;
mod personal_api_keys;
mod private_email;
mod r2_storage;
mod routes;
mod secret_box;
mod security;
mod sms;
mod sms_wallet;
mod spam_shield;
mod state;
mod use_gate;
mod validation;
mod voice_text;
mod voice_text_api;
mod voice_text_campaigns;
mod workspaces;

/// The ONE app-specific datum for `src/integration_schema.rs` (fleet-canonical generic module).
/// Entity shape is `{key, label, table}` — the generic code introspects `information_schema.columns`
/// for the real column list, so a new column appears automatically with no code change here.
pub const SCHEMA: &integration_schema::AppSchema = &integration_schema::AppSchema {
    app: "missedcallrespondr",
    version: 1,
    entities: &[integration_schema::EntityConfig {
        key: "leads",
        label: "Leads",
        table: "leads",
    }],
};

use std::net::SocketAddr;
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();

    // ── DEPLOY GATE: prove the ROUTER GRAPH with NO database (kanban t_2659749f) ────────────────
    //   missedcallrespondr check-routes [--self-test-overlap]
    //
    // axum panics WHILE CONSTRUCTING the router on an overlapping mount ("Overlapping method
    // route") — a clean compile that restart-loops the container. Measured 2026-12-09 on a sibling
    // app: the build panicked AFTER sqlx had applied migrations 0068-0070, so the last-good image
    // could no longer start (sqlx refuses a schema newer than the binary: VersionMissing) and the
    // rollback path was gone. This mode therefore runs BEFORE the first pool, BEFORE
    // `db::run_migrations`, BEFORE `assert_tenant_isolation` and before the credential backfills: it
    // parses config, builds the complete graph the server would serve, and exits. No listener, no
    // worker, no query, no migration. bin/deploy-app.sh step 0f runs it a second time with
    // DATABASE_URL pointed at an unreachable endpoint (contract marker `dbfree` in
    // rules/bootproof/missedcallrespondr.sh), which is what structurally keeps the proof ahead of
    // any migration.
    if std::env::args().nth(1).as_deref() == Some("check-routes") {
        check_routes_mode();
        return Ok(());
    }

    // ── Host-side applier mode ────────────────────────────────────────────────────────────────
    // The static marketing page + the three legal pages live on the HOST
    // (/opt/swift/nginx/www/missedcall/) and the server runs in a container with ZERO mounts for
    // them, so the request path never writes them (that attempt is what made PUT /api/v1/admin/site
    // answer 500 after its row had already committed — kanban t_2f99528b). Running the SAME binary
    // on the host with this argument is what materializes them; /opt/swift/bin/mcr-site-apply.sh
    // drives it from cron. Checked BEFORE the config, the migration run and the listener — it needs
    // DATABASE_URL and nothing else, and it must never start a second API against the live port.
    //
    //   missedcallrespondr apply-site-settings            write only the files whose bytes change
    //   missedcallrespondr apply-site-settings --check    render and report, write NOTHING
    //   missedcallrespondr apply-site-settings --emit DIR also write the rendered bytes under DIR
    //                                                     (a comparison artifact for a host probe)
    if std::env::args().nth(1).as_deref() == Some("apply-site-settings") {
        apply_site_settings_mode().await;
        return Ok(());
    }

    let cfg = config::AppConfig::from_env();

    // ── TWO roles, on purpose (ARCHITECTURE D4 / §6 trap #3) ────────────────────────────────────
    // `pool`      = the app role (`app_mcr`): NOT the table owner, NO BYPASSRLS. Every request
    //               query runs here, scoped to the caller's tenant by `db::SCOPE`.
    // `service_pool` = the same role in the service scope: boot backfills, background workers and
    //               the MCP door, which are cross-tenant by nature.
    // `migration_pool` = the OWNING role (MIGRATION_DATABASE_URL): `sqlx::migrate!` and nothing
    //               else. Handing the app role ownership would make RLS inert, and granting it DDL
    //               would let a query path rewrite the schema.
    let pool = db::connect_app(&cfg.database_url, db_max_connections()).await?;
    let service_pool = db::connect_service(&cfg.database_url, 4).await?;
    let migration_url = cfg
        .migration_database_url
        .clone()
        .unwrap_or_else(|| cfg.database_url.clone());
    let migration_pool = sqlx::PgPool::connect(&migration_url).await?;

    tracing::info!(
        "database roles: request/service={}, migrations={} (MIGRATION_DATABASE_URL {})",
        db_url_role(&cfg.database_url),
        db_url_role(&migration_url),
        if cfg.migration_database_url.is_some() {
            "set"
        } else {
            "UNSET — migrations run as the app role"
        }
    );

    tracing::info!("Running migrations...");
    db::run_migrations(&migration_pool).await?;
    tracing::info!("Migrations complete");

    // ── TENANT ISOLATION GATE (kanban t_3d474a65) ────────────────────────────────────────────────
    // The boundary must live in the DATABASE, not only in each handler's `WHERE tenant_id = $1`.
    // This refuses to serve unless the request role is a non-owner without BYPASSRLS, every table
    // carrying tenant_id is ENABLE+FORCE RLS with a policy, every nullable tenant_id documents why,
    // and every remaining table is registered in tenant_isolation_exempt with a reason. A schema
    // change that quietly reintroduces a tenant-less table therefore stops the process instead of
    // silently widening what a customer can read.
    db::assert_tenant_isolation(&migration_pool, &pool)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    // At-rest seal for the payment-provider credentials (the class of kanban t_6104de65).
    // `payment_providers` holds two money-bearing credentials — the provider's secret key and the
    // endpoint's webhook signing secret — in columns migration 000010 named after an encryption
    // promise the write path never kept. The upsert now seals before it binds and the read path
    // opens after it reads; THIS is the half that converges a row arriving plaintext from an older
    // dump, and (because a restored database can drop a constraint) the path that re-arms the guard.
    // Never fatal: a credential row must not stop the app booting.
    // Runs on the MIGRATION pool, not the app role: `ensure_constraints` re-arms two CHECK
    // constraints that a restore can drop, and DDL is the migration role's job (§6 trap #3 — the
    // app role owns nothing and must stay that way). The row seal is a boot backfill, and the
    // owner/superuser pool is the only one that sees every row regardless of policy.
    match security::payment_provider_secrets::seal_legacy_payment_provider_secrets(&migration_pool)
        .await
    {
        Ok(0) => {}
        Ok(n) => tracing::warn!(
            rows = n,
            "payment_providers: sealed legacy plaintext credential(s) at rest"
        ),
        Err(e) => tracing::error!(
            "payment_providers credential backfill failed (plaintext may remain at rest): {}",
            e
        ),
    }

    // At-rest seal for the platform MAIL credential (the class of kanban t_a794cb09). The mail
    // transport's own write path seals before it binds, but the `admin_settings.email` row can also
    // arrive plaintext: from a dump taken before the envelope existed, a manual SQL write, or a
    // rotation tool that updates the row directly (`scripts/mg-rotate-db-keys.py` does exactly
    // that). The four sibling apps each run this backfill at boot; this app was the one missing it
    // (measured 2026-10-16: a plaintext `smtp_password` planted in the live row survived a restart
    // on the previous binary). Idempotent, and never fatal — a mail credential must not stop boot.
    match email_provider::seal_legacy_config_secrets(&service_pool).await {
        Ok(0) => {}
        Ok(n) => tracing::warn!(
            rows = n,
            "admin_settings.email: sealed legacy plaintext credential(s) at rest"
        ),
        Err(e) => tracing::error!(
            "admin_settings.email credential backfill failed (plaintext may remain at rest): {}",
            e
        ),
    }

    // At-rest seal for the FLEET Telnyx API key (kanban t_cae39905). The operator panel's write
    // path now seals before it binds; this half converges a `telnyx_config.api_key` that arrived
    // plaintext (older dump, manual SQL write) and re-arms the CHECK guard a restore may have
    // dropped. Owner/migration pool because re-arming the guard is DDL. Never fatal.
    match handlers::telnyx_handler::seal_legacy_telnyx_api_key(&migration_pool).await {
        Ok(0) => {}
        Ok(n) => tracing::warn!(
            rows = n,
            "telnyx_config: sealed legacy plaintext api_key value(s) at rest"
        ),
        Err(e) => tracing::error!(
            "telnyx_config api_key credential backfill failed (plaintext may remain at rest): {}",
            e
        ),
    }

    // BYOK at-rest encryption posture (PROVIDER_KEY_ENC_SECRET). DISABLED means provider key
    // writes fail closed rather than storing a plaintext credential.
    tracing::info!(
        "Provider key encryption: {} (AES-256 at rest, enc:v1 format, key generation {})",
        if security::provider_key_crypto::is_configured() {
            "enabled"
        } else {
            "DISABLED - provider key writes will fail closed"
        },
        security::provider_key_crypto::current_key_version()
    );

    // BASE URL only. WorkflowSwift's generic capture receiver has always been mounted at
    // `/api/v1/incoming` (routes.rs:999), and the path is appended at the call site — the same
    // contract FunnelSwift's push follows (FunnelSwift/src/handlers/workflowswift_push.rs:107).
    // Until 2026-10-13 the default here was the FULL path `.../api/incoming`, which this fleet has
    // never mounted, so every contact push answered 404 and was swallowed as best-effort: a contact
    // captured in MissedCall never reached WorkflowSwift. Measured live before the fix:
    // `POST /api/incoming` -> 404 (empty body) while `POST /api/v1/incoming` -> 200
    // {"status":"accepted"}. Override with WORKFLOWSWIFT_URL as a base (e.g. http://host:8085).
    let workflowswift_url =
        std::env::var("WORKFLOWSWIFT_URL").unwrap_or_else(|_| "http://localhost:8085".into());

    // Stripe signature freshness (kanban t_4754e612): how far a delivery's `t=` stamp may be from
    // this host's clock before the receiver refuses it even though its HMAC verified. In the boot
    // log for the same reason as the provider-key posture above — an operator diagnosing "every
    // Stripe delivery is being refused" has to be able to read the value in force, and it is also
    // the value that says whether THIS box's clock is the suspect.
    tracing::info!(
        "Stripe webhook signature tolerance: {}s from this host's clock; a correctly-signed \
         delivery further away is answered 503 stripe_signature_timestamp_out_of_tolerance and \
         logged (STRIPE_WEBHOOK_TOLERANCE_SECS, clamped 30..86400, default {})",
        cfg.stripe_signature_tolerance_secs,
        handlers::checkout_handler::DEFAULT_STRIPE_SIGNATURE_TOLERANCE_SECS
    );

    // Telnyx delivery verification (kanban t_0e4ae7b7, extended by t_38b352f8): the receiver verifies
    // Telnyx's Ed25519 signature on every delivery and FAILS CLOSED when this deployment has no
    // account key. The key comes from `TELNYX_PUBLIC_KEY` in the deploy env OR from the operator
    // console's Telnyx panel (`telnyx_config.public_key`); the env wins when both are set. Logged at
    // startup, with its SOURCE, because an operator whose inbound telephony is refusing has to be
    // able to read the posture here rather than wait for a refused delivery to find out.
    let (telnyx_signing_key, telnyx_signing_key_source) =
        match handlers::telnyx_handler::resolve_signing_key(
            cfg.telnyx_public_key.as_deref(),
            &service_pool,
        )
        .await
        {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!(
                "Telnyx webhook signature verification: could not read the stored signing key ({e:?}); \
                 treating the operator panel as having none. TELNYX_PUBLIC_KEY is {}.",
                if cfg.telnyx_public_key.is_some() { "set" } else { "unset" }
            );
                (
                    cfg.telnyx_public_key.clone(),
                    handlers::telnyx_handler::SigningKeySource::Env,
                )
            }
        };
    tracing::info!(
        "Telnyx webhook signature verification: {} (Ed25519 over `<telnyx-timestamp>|<body>`; key \
         source: {}; freshness tolerance {}s from this host's clock, \
         TELNYX_SIGNATURE_TOLERANCE_SECS clamped 30..86400, default {})",
        if telnyx_signing_key.is_some() {
            "ENABLED"
        } else {
            "NOT CONFIGURED - every delivery is refused 503 telnyx_verification_not_configured and \
             nothing is applied; save the Telnyx API key in the operator console (panel 5, Telnyx \
             Config & Numbers) so the app reads the account key, or paste the account public key \
             from Telnyx Mission Control, or set TELNYX_PUBLIC_KEY"
        },
        telnyx_signing_key_source.as_str(),
        cfg.telnyx_signature_tolerance_secs,
        security::telnyx_signature::DEFAULT_SIGNATURE_TOLERANCE_SECS
    );

    // Body-read deadline (kanban t_7f688018): how long a request body may take to arrive before the
    // request is answered 408 and its task, connection and partially-read buffer are released. In
    // the boot log for the same reason as the bounds above — an operator diagnosing "a webhook
    // sender is being refused / the app is holding connections" has to read the value in force, and
    // it is also the number that says whether this host's inbound path is the suspect.
    tracing::info!(
        "Request body-read deadline: {}s on every route that reads a body, 408 above that \
         (BODY_READ_DEADLINE_SECS overrides, clamped {}..={})",
        cfg.body_read_deadline_secs,
        body_deadline::MIN_BODY_READ_DEADLINE_SECS,
        body_deadline::MAX_BODY_READ_DEADLINE_SECS
    );

    let coreswift_url =
        std::env::var("CORESWIFT_URL").unwrap_or_else(|_| "http://localhost:8084".into());

    let funnelswift_url =
        std::env::var("FUNNELSWIFT_URL").unwrap_or_else(|_| "http://localhost:8080".into());

    // Retire harness workspaces that nothing can sign into (cron 2026-11-09). FunnelSwift carried
    // this sweeper and this app did not, so harness rows accumulated here for ever; the marker was
    // being stamped at signup with no retention behind it.
    crate::probe_sweep::spawn_probe_sweeper(service_pool.clone());
    // Outbound delivery worker (card t_797826c8): drains `delivery_job` every 30 s. Started here,
    // beside the other boot workers, because it must run for the whole life of the process and it
    // must never be reachable from a request handler (contract §4).
    crate::delivery::worker::spawn(service_pool.clone());

    // SMS compliance queue worker (card t_6f1e1587): drains `sms_send_queue` every 30 s, releasing
    // texts that were held outside the quiet window. Started beside the other boot workers for the
    // same reason — it must outlive every request, and no handler may block on it.
    crate::sms::spawn_queue_worker(service_pool.clone());

    // Name the plan on a workspace that has none (cron 2026-11-14, measured: three rows in this
    // database carried no `tenant_plans` row). Every surface that shows a level reads that join, so
    // a bare workspace showed no plan at all while its limits silently fell back to free. One
    // indexed anti-join at boot; zero rows is the normal answer.
    crate::plan_seating::spawn_plan_seater(service_pool.clone());

    // Tell the operator when a customer's first password never reached them (cron 2026-11-16,
    // parity with ADASwift/FunnelSwift). The signup door already latches
    // `users.password_undelivered`; a badge nobody opens told nobody, so a customer could sit
    // locked out for days. First tick fires at boot, so a deploy reports the existing backlog.
    crate::credential_watch::spawn_credential_watch(service_pool.clone());

    // CoreSwift lead-sync retry worker (kanban t_4b20c221): re-posts queued captures that a down or
    // refusing hub could not take on the first try. Same shape as the other boot workers.
    crate::handlers::coreswift_external::spawn_push_retry_worker(service_pool.clone());

    // This app's OWN MCP door (kanban t_9e143c06, extended by t_bb4d4d33): the fleet skeleton crate
    // pinned in Cargo.toml, this app's api_keys resolver, nine read tools and sixteen write tools.
    // Built HERE so a registry or config problem is a
    // startup failure — a door that boots with a half-annotated tool list answers 401-shaped
    // nonsense forever and nobody notices. Its audit line goes to a host-mounted file (see
    // deploy context's docker-compose.yml), 0600, created by the crate.
    let mcp_door_audit = crate::mcp_door::audit_path_from_env();
    let mcp_door = std::sync::Arc::new(crate::mcp_door::build(
        service_pool.clone(),
        &mcp_door_audit,
    )?);
    tracing::info!(
        "mcp door mounted at /mcp ({} tools, audit: {})",
        mcp_door.registry().len(),
        mcp_door_audit
    );

    let app_state = state::AppState {
        pool,
        config: cfg.clone(),
        workflowswift_url,
        coreswift_url,
        funnelswift_url,
        login_throttle: crate::login_throttle::LoginThrottle::new(),
        r2: crate::r2_storage::R2::from_env(),
    };

    // Voice + texting drop-in modules (kanban t_79a51143): OFF unless RESPONDR_VOICE_TEXT=1.
    // Built before the router so a broken wiring is a startup failure, and started beside the other
    // boot workers because the crate worker must outlive every request. No-op when the switch is off.
    // The fleet Telnyx key is resolved from the DB seam (`telnyx_config`, sealed at rest) only
    // when the switch is on — kanban t_14f21d76 (no server-wide API-key env var, fleet decision
    // t_cae39905 is ONE shared Telnyx account).
    let voice_text_key = if crate::voice_text::enabled() {
        crate::voice_text::resolve_telnyx_key(&service_pool).await
    } else {
        None
    };
    let voice_text_svc = crate::voice_text::build(service_pool.clone(), voice_text_key);
    crate::voice_text::install(voice_text_svc.clone());
    crate::voice_text::spawn_worker(&voice_text_svc);

    // Campaigns half of the voice + texting crate (kanban t_5f549b34, Duet 01MAWMN84NYC11HTCRQSFQN8E1).
    // OFF unless RESPONDR_VOICE_TEXT=1 AND RESPONDR_VOICE_TEXT_CAMPAIGNS=1; every one of the five
    // per-tenant switches stays OFF. No router, no worker, no event hook while it is off.
    let voice_text_campaigns = crate::voice_text_campaigns::build(service_pool.clone());
    crate::voice_text_campaigns::install(voice_text_campaigns.clone());
    crate::voice_text_campaigns::spawn_worker(&voice_text_campaigns);

    // PATH C (kanban t_e57bb1c3): settles a ring-first call whose webhook never arrived, so a caller
    // can never be left parked on a silent line past the ring window.
    crate::handlers::call_routing::spawn_sweeper(app_state.clone());

    // Spam Shield add-on (2026-12-30): call screening. Ships OFF — init is a no-op unless
    // SPAM_SHIELD_ENABLED=true AND RESPONDR_USE_ENABLED=true, and never fails the boot.
    crate::spam_shield::init(&app_state);

    let app = crate::voice_text::mount(
        routes::create_router(app_state.clone(), mcp_door),
        &voice_text_svc,
    );
    let app = crate::voice_text_campaigns::mount(app, app_state.clone(), &voice_text_campaigns);
    // The Agency plan's client portal (kanban t_f35a94f4): the crate router mounted on the host
    // (client portal on the agency's own domain + the Agency settings API). No-op unless
    // RESPONDR_VOICE_TEXT and the crate switch `agency_portal` are on.
    let app =
        crate::agency_portal::mount(app, app_state, &voice_text_campaigns, service_pool.clone());
    // The credit charging job: 1,100 credits once per new client + 750/month per active client off
    // the agency's balance, and the $10/mo extra-domain add-on as a draft invoice line.
    if crate::voice_text_campaigns::enabled() {
        crate::agency_portal::spawn_agency_charger(service_pool.clone());
        crate::agency_portal::spawn_monthly_reports();
    }
    let addr: SocketAddr = format!("{}:{}", cfg.server_host, cfg.server_port).parse()?;
    tracing::info!("MissedCall Respondr starting on {}", addr);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}

/// `missedcallrespondr check-routes [--self-test-overlap]` — build the COMPLETE router graph and exit
/// without serving a byte (kanban t_2659749f).
///
/// The graph is built by the SAME two calls `main` makes (`routes::create_router(state, door)` with
/// the door built by `mcp_door::build`), so a mount added anywhere in this app appears here too: a
/// duplicate panics in both paths, and the deploy's boot proof (bin/deploy-app.sh step 0f,
/// rules/bootproof/missedcallrespondr.sh) refuses an image whose graph cannot be constructed.
///
/// NO DATABASE, EVER. Both pools are `PgPoolOptions::connect_lazy` with `min_connections(0)`:
/// `connect_lazy` dials nothing and opens no socket, and a non-zero `min_connections` would spawn a
/// background dialler, so it is pinned to 0 — that is what makes the `dbfree` leg of the probe mean
/// something (the runner re-runs this with an unreachable DSN). Nothing here executes a query, binds
/// a listener, spawns a worker or runs a migration.
fn check_routes_mode() {
    // POSITIVE CONTROL, on demand. Mount one path+method twice on purpose and let axum refuse it:
    // the probe runs this FIRST and requires a NON-ZERO exit, so a real-graph pass can never be a
    // vacuous green from an instrument nobody has seen fire. Nothing reaches here without the
    // explicit flag, so the server path is untouched.
    if std::env::args().any(|a| a == "--self-test-overlap") {
        let first: axum::Router = axum::Router::new().route(
            "/__bootproof_overlap__",
            axum::routing::get(|| async { "a" }),
        );
        let _second = first.route(
            "/__bootproof_overlap__",
            axum::routing::get(|| async { "b" }),
        );
        eprintln!("SELFTEST-DID-NOT-PANIC: axum accepted an overlapping method route");
        std::process::exit(3);
    }

    let cfg = config::AppConfig::from_env();

    let lazy = |url: &str| -> sqlx::PgPool {
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .min_connections(0)
            .connect_lazy(url)
            .unwrap_or_else(|e| {
                eprintln!(
                    "check-routes: a construct-only boot still needs a parseable DATABASE_URL \
                     (nothing is dialled): {e}"
                );
                std::process::exit(2);
            })
    };

    let pool = lazy(&cfg.database_url);
    let service_pool = lazy(&cfg.database_url);

    // The door is built exactly as `main` does it: a bad tool registry must be a construction
    // failure here too, not a customer's first 401-shaped surprise.
    let mcp_door = match crate::mcp_door::build(
        service_pool.clone(),
        &crate::mcp_door::audit_path_from_env(),
    ) {
        Ok(door) => std::sync::Arc::new(door),
        Err(e) => {
            eprintln!("check-routes: the MCP door refused to build: {e}");
            std::process::exit(1);
        }
    };

    let app_state = state::AppState {
        pool,
        config: cfg.clone(),
        workflowswift_url: std::env::var("WORKFLOWSWIFT_URL")
            .unwrap_or_else(|_| "http://localhost:8085".into()),
        coreswift_url: std::env::var("CORESWIFT_URL")
            .unwrap_or_else(|_| "http://localhost:8084".into()),
        funnelswift_url: std::env::var("FUNNELSWIFT_URL")
            .unwrap_or_else(|_| "http://localhost:8080".into()),
        login_throttle: crate::login_throttle::LoginThrottle::new(),
        r2: crate::r2_storage::R2::from_env(),
    };

    // The route-graph probe opens NO database (see the header note): the graph is built with a
    // placeholder fleet key when the switch is on, so a mounted crate router still appears here
    // without a query (kanban t_14f21d76).
    let voice_text_key = if crate::voice_text::enabled() {
        Some("check-routes-placeholder".to_string())
    } else {
        None
    };
    let _graph = crate::voice_text::mount(
        routes::create_router(app_state, mcp_door),
        &crate::voice_text::build(service_pool.clone(), voice_text_key),
    );

    println!("ROUTES-OK");
    std::process::exit(0);
}

/// The host-side applier (`missedcallrespondr apply-site-settings`, driven by
/// /opt/swift/bin/mcr-site-apply.sh from cron). It is the ONLY writer of
/// /opt/swift/nginx/www/missedcall/*.html.
///
/// It prints one machine-readable summary line — `site artifacts: written=N skipped=M` — plus one
/// line per file it touched or deliberately left alone, so the cron log and the card's proof can both
/// read what happened without a second probe. `--check` renders and writes NOTHING; `--emit DIR` also
/// drops the rendered bytes elsewhere so they can be compared with the served file byte-for-byte
/// (`MCR_SITE_ROOT` points the whole thing at a throwaway root for a host-run probe).
async fn apply_site_settings_mode() {
    let args: Vec<String> = std::env::args().collect();
    let check = args.iter().any(|a| a == "--check");
    let emit_dir = args
        .iter()
        .position(|a| a == "--emit")
        .and_then(|i| args.get(i + 1))
        .cloned();

    let url = match std::env::var("DATABASE_URL") {
        Ok(u) => u,
        Err(_) => {
            eprintln!("apply-site-settings: DATABASE_URL is not set");
            std::process::exit(2);
        }
    };

    // Host-side applier: system work (no tenant) — the service scope, set on every connection.
    let pool = match db::connect_service(&url, 2).await {
        Ok(p) => p,
        Err(e) => {
            eprintln!("apply-site-settings: cannot connect to the database: {}", e);
            std::process::exit(1);
        }
    };

    let settings = match handlers::site_handler::load_settings(&pool).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "apply-site-settings: cannot read the site settings row: {:?}",
                e
            );
            std::process::exit(1);
        }
    };

    let (targets, skipped) = handlers::site_handler::plan(&settings);

    // --emit: drop the rendered bytes somewhere else so they can be compared byte-for-byte with the
    // served file WITHOUT this process writing anything under the site root.
    if let Some(dir) = emit_dir {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            eprintln!(
                "apply-site-settings: cannot create --emit dir {}: {}",
                dir, e
            );
            std::process::exit(1);
        }
        for (path, rendered) in &targets {
            let name = std::path::Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "rendered".to_string());
            let dest = std::path::Path::new(&dir).join(name);
            if let Err(e) = std::fs::write(&dest, rendered.as_bytes()) {
                eprintln!(
                    "apply-site-settings: cannot write {}: {}",
                    dest.display(),
                    e
                );
                std::process::exit(1);
            }
            println!("emit {} -> {}", path, dest.display());
        }
    }

    let sha = |b: &[u8]| hex::encode(ring::digest::digest(&ring::digest::SHA256, b));

    if check {
        for (path, reason) in &skipped {
            println!("skip {} {}", path, reason);
        }
        for (path, rendered) in &targets {
            let now = std::fs::read_to_string(path).unwrap_or_default();
            let state = if now == *rendered {
                "unchanged"
            } else {
                "would-write"
            };
            println!(
                "check {} state={} sha256={} served_sha256={}",
                path,
                state,
                sha(rendered.as_bytes()),
                sha(now.as_bytes())
            );
        }
        println!(
            "site artifacts (check, nothing written): root={} targets={} skipped={}",
            handlers::site_handler::site_root(),
            targets.len(),
            skipped.len()
        );
        return;
    }

    let (written, skipped) = handlers::site_handler::apply_to_disk(&settings);
    for path in &written {
        println!("write {} (the rendered bytes differ from the file)", path);
    }
    for (path, reason) in &skipped {
        println!("skip {} {}", path, reason);
    }
    println!(
        "site artifacts: written={} skipped={}",
        written.len(),
        skipped.len()
    );
}

/// The request pool's ceiling (`DB_MAX_CONNECTIONS`, fleet default 10).
fn db_max_connections() -> u32 {
    std::env::var("DB_MAX_CONNECTIONS")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(10)
}

/// The ROLE named by a Postgres URL — for the boot line only, never the password.
fn db_url_role(url: &str) -> String {
    url.split("://")
        .nth(1)
        .and_then(|rest| rest.split('@').next())
        .and_then(|userinfo| userinfo.split(':').next())
        .unwrap_or("?")
        .to_string()
}
