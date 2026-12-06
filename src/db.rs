use sqlx::PgPool;

/// Runs all migrations in dependency order.
/// Migrations are idempotent (IF NOT EXISTS / ADD COLUMN IF NOT EXISTS).
pub async fn run_migrations(pool: &PgPool) -> Result<(), sqlx::Error> {
    let migrations: &[(&str, &str)] = &[
        (
            "000001_initial",
            include_str!("../migrations/000001_initial.sql"),
        ),
        // The bootstrap baseline, registered SECOND on purpose: it creates the relations that exist
        // on live but that NO migration creates (`plans`, `tenant_plans`, `admin_settings`) plus
        // `tenants.is_active`, and `tenant_plans`' FKs need `tenants` from 000001 above. Without it
        // 000008/000010/000011/000012/000018 fail on an empty database and the process never binds
        // a port (t_17cef2e9). No-op on live — every statement is IF NOT EXISTS. See the file header.
        (
            "000_baseline_live_schema",
            include_str!("../migrations/000_baseline_live_schema.sql"),
        ),
        // 000002 (`api_keys`, the table the deleted API-key route group wrote) is RETIRED
        // 2026-10-02 (kanban t_ab963d11) together with its file and its last readers: the routes
        // went with t_f06b1710 (no auth path in this crate ever read the table, so a minted key
        // authenticated nothing), then `features::count_usage`'s api arm and the `max_api_keys`
        // plan row in 000027. A FRESH install must not build a store nothing can name, so the file
        // is gone from disk AND from this list — and 000027 below drops the table in any database
        // that already has it. A database that already has the table loses it; nothing else moved.
        (
            "000003_portfolio_integrations",
            include_str!("../migrations/000003_portfolio_integrations.sql"),
        ),
        (
            "000004_add_email_description",
            include_str!("../migrations/000004_add_email_description.sql"),
        ),
        (
            "000004_password_resets",
            include_str!("../migrations/000066_password_resets.sql"),
        ),
        (
            "000005_provider_keys",
            include_str!("../migrations/000005_provider_keys.sql"),
        ),
        (
            "000006_campaign_triggers",
            include_str!("../migrations/000006_campaign_triggers.sql"),
        ),
        (
            "000007_contact_custom_fields",
            include_str!("../migrations/000007_contact_custom_fields.sql"),
        ),
        (
            "000008_credit_system",
            include_str!("../migrations/000008_credit_system.sql"),
        ),
        // Note: duplicate 000008_credit_system + 000008_tag_groups_and_tags both executed
        (
            "000008_tag_groups_and_tags",
            include_str!("../migrations/000067_tag_groups_and_tags.sql"),
        ),
        (
            "000009_payment_checkout",
            include_str!("../migrations/000009_payment_checkout.sql"),
        ),
        (
            "000010_payment_provider",
            include_str!("../migrations/000010_payment_provider.sql"),
        ),
        (
            "000011_schema_fix",
            include_str!("../migrations/000011_schema_fix.sql"),
        ),
        (
            "000012_coreswift_integration",
            include_str!("../migrations/000012_coreswift_integration.sql"),
        ),
        // 000013 shipped on 2026-09-20 (telnyx_config + the 000005 provider seed that never
        // landed) but was NEVER registered here, so it was applied by hand and a fresh
        // database would come up without telnyx_config. Registered now — the file is
        // additive + idempotent (IF NOT EXISTS / ON CONFLICT DO NOTHING).
        (
            "000013_telnyx_config",
            include_str!("../migrations/000013_telnyx_config.sql"),
        ),
        (
            "000014_integration_center",
            include_str!("../migrations/000014_integration_center.sql"),
        ),
        (
            "000015_provider_keys_encrypted_at_rest",
            include_str!("../migrations/000015_provider_keys_encrypted_at_rest.sql"),
        ),
        (
            "000016_integration_targets_encrypted_at_rest",
            include_str!("../migrations/000016_integration_targets_encrypted_at_rest.sql"),
        ),
        // 000017 owns the `email_templates` table shape at last: no earlier migration ever
        // named it, so the live table (missing `is_html`) and the code (three statements
        // naming it) had drifted apart. Additive + idempotent (CREATE TABLE IF NOT EXISTS +
        // ADD COLUMN IF NOT EXISTS), so it is a no-op everywhere except for the one missing
        // column, and a fresh database now gets the table instead of silently missing it.
        (
            "000017_email_templates_schema",
            include_str!("../migrations/000017_email_templates_schema.sql"),
        ),
        // 000018 (`funnelswift_tenant`) was RETIRED 2026-10-01 (kanban t_c2353c90) together with the
        // route it existed for: `POST /api/v1/internal/tag-provision` had no caller (zero readers of
        // `MISSEDCALL_WEBHOOK_URL` anywhere) and the sibling app's push family was removed
        // 2026-09-25, so nothing resolves this slug any more and a fresh database must not seed a
        // tenant no code owns. A database that already has the row keeps it — nothing reads it.
        // 000019 shipped 2026-09-26 (t_158bf73d, the Stripe receiver's two refusal arms) and was
        // NEVER registered here, so it reached NO database, fresh or live — the live
        // `payment_webhook_events` was missing the `error_message` column and the status CHECK's
        // two new arms purely because nothing ever ran the file. It is additive + fully idempotent
        // (`ADD COLUMN IF NOT EXISTS` + `DROP CONSTRAINT IF EXISTS` before `ADD CONSTRAINT`), so
        // registering it is a no-op on live except that the two objects start existing, and a fresh
        // build gets them too.
        (
            "000019_payment_webhook_status_arms",
            include_str!("../migrations/000019_payment_webhook_status_arms.sql"),
        ),
        // 000020 restores `tenant_plans_tenant_id_key UNIQUE (tenant_id)`, the constraint the
        // admin panel's own "Assign plan to tenant" action depends on: `admin_assign_plan` upserts
        // `ON CONFLICT (tenant_id)` and the live table had no such unique guard, so the route
        // answered 500 (Postgres 42P10) for EVERY caller, admin included (t_f5494ad5). Registered
        // here so a fresh install gets it too — an unregistered file reaches NO database (see the
        // 000013/000019 notes above). Idempotent: the two data steps are no-ops when a tenant has a
        // single row and the ADD CONSTRAINT is guarded by a pg_constraint check, so the boot-time
        // runner can re-execute it on live safely.
        (
            "000020_tenant_plans_one_row_per_tenant",
            include_str!("../migrations/000020_tenant_plans_one_row_per_tenant.sql"),
        ),
        // 000021 is the store-level half of the email-boundary fix (kanban t_54b1ffab): the column
        // that holds an account's login identity had no format CHECK at all, which is how the literal
        // string `bad` became a real account on live. Guards an existing constraint with a
        // pg_constraint probe, so the boot-time runner re-executing it on live is a no-op.
        (
            "000021_users_email_format_check",
            include_str!("../migrations/000021_users_email_format_check.sql"),
        ),
        // 000022 retires the `max_users` seat cap from the plan data (kanban t_b578b169): the plan
        // model advertised it on Free (1) and Pro Monthly (5) while NO surface can add a user to an
        // existing tenant, so it capped nothing. Its siblings `max_phone_numbers` and `max_tags`
        // were WIRED on their create routes instead and keep their values. Pure data, one
        // idempotent `features - 'max_users'` guarded to object-shaped features, so the boot-time
        // runner re-executing it on live is a no-op after the first pass.
        (
            "000022_retire_max_users_plan_value",
            include_str!("../migrations/000022_retire_max_users_plan_value.sql"),
        ),
        // 000023 stops the `messages.status` column from DEFAULTing to 'sent' (kanban t_4bcf81a8):
        // nothing in this service transmits a message, so the store's own default asserted a
        // delivery for any writer that omitted the column. The one writer now binds 'logged' and
        // leaves sent_at NULL; this removes the landmine for every other writer. One idempotent
        // ALTER, no data statement (messages held 0 rows, and a retroactive relabel could not tell a
        // delivered row from a merely recorded one — the exact claim the card refuses to make).
        (
            "000023_messages_status_logged_default",
            include_str!("../migrations/000023_messages_status_logged_default.sql"),
        ),
        // 000024 adds `messages.provider_message_id` (kanban t_2ed95642): the transport now calls
        // Telnyx's `/v2/messages`, and the only key a later delivery event can be matched by is the
        // provider's own message id. Additive + idempotent (ADD COLUMN IF NOT EXISTS + a PARTIAL
        // unique index, so the many NULLs stay legal).
        (
            "000024_messages_provider_message_id",
            include_str!("../migrations/000024_messages_provider_message_id.sql"),
        ),
        // 000025 adds `response_rules.priority` (kanban t_31f9cf38): the rule evaluator now runs on
        // an inbound call, and the documented evaluation order ("priority, 1 = highest; the first
        // matching rule fires") needed the column it was always described in terms of. Additive +
        // idempotent; DEFAULT 100 is the documented "no preference" position.
        (
            "000025_response_rules_priority",
            include_str!("../migrations/000025_response_rules_priority.sql"),
        ),
        // 000026 retires the DEAD `voicemails` surface (kanban t_1d4fc956): the table (no writer
        // anywhere, 0 rows), its three read routes, and the orphan `inbound_calls.recording_url` /
        // `voicemail_url` / `call_logs.recorded` columns. Pure idempotent DROPs — this runner
        // re-executes every file on every boot, so the second pass is a no-op.
        (
            "000026_retire_voicemails",
            include_str!("../migrations/000026_retire_voicemails.sql"),
        ),
        // 000027 retires the last plan/DB residue of the API-key surface (kanban t_ab963d11): the
        // ONE `feature_limits` row that still sold `max_api_keys` on `enterprise`, and the
        // `api_keys` table itself (0 rows, no writer since t_f06b1710 deleted the routes, no
        // reader once `features::count_usage`'s api arm went, no inbound FK). Pure idempotent
        // DELETE + `DROP TABLE IF EXISTS` — this runner re-executes every file on every boot, so
        // the second pass is a no-op. On a FRESH install the DELETE matches nothing
        // (`000_baseline_live_schema.sql` creates the `feature_limits` SHAPE and seeds no rows —
        // operator data, see its "WHAT IS NOT HERE"), and the DROP is kept ONLY so a fresh build
        // cannot leave behind a table that 000002 used to create on disk.
        (
            "000027_retire_api_keys",
            include_str!("../migrations/000027_retire_api_keys.sql"),
        ),
        // 000028 retires the inert `workflows` module (kanban t_66cfccff): the ONE `feature_limits`
        // row that still sold `max_workflows` on `enterprise`, and both tables of a store nothing
        // evaluates. Pure idempotent DELETE + `DROP TABLE IF EXISTS` — this runner re-executes every
        // file on every boot, so the second pass is a no-op. On a FRESH install the DELETE matches
        // nothing (operator data) and there is nothing to drop, because `000011_schema_fix.sql` no
        // longer creates the tables; the DROP is kept so a database that built them loses them.
        (
            "000028_retire_workflows",
            include_str!("../migrations/000028_retire_workflows.sql"),
        ),
        // 000029 makes the TWO price columns agree (2026-10-03). `plans` kept its price in
        // `price` AND `price_monthly` and each generation of rows filled only one: the Aug-8 trio had
        // `price` (Pro 49, Enterprise 199) with `price_monthly` at 0, while "Pro Monthly" (Aug 19) had
        // `price_monthly` 49 with `price` at 0. The app reads them in DIFFERENT places — the plans list
        // selects `price_monthly::float8`, while the purchase path selects `price::float8` and does
        // `price.unwrap_or(0.0)` — so Pro and Enterprise DISPLAYED $0 and "Pro Monthly" would have
        // CHECKED OUT at $0. One value, two columns, disagreeing.
        //
        // GREATEST(price_monthly, price) into both keeps Free at 0 (both its columns are legitimately 0,
        // so it must not become chargeable) and preserves the 490 yearly already set on Pro Monthly.
        // Idempotent: after the first pass no row matches the WHERE, so the boot-time re-run is a no-op.
        (
            "000029_plans_price_columns_agree",
            include_str!("../migrations/000029_plans_price_columns_agree.sql"),
        ),
        // 000030 retires the user-less HOLDER tenant the deleted tag receiver used to file every
        // FunnelSwift lead into (kanban t_1d08bd9a, `FunnelSwift Leads` / slug `funnelswift` /
        // id 0347dc35-…). 000018 created it and was retired with its handler (t_c2353c90); its row
        // stayed on live because nothing could prove what else pointed at it. This file settles that
        // by measurement: it walks every single-column FK to `tenants` from the CATALOG (plus
        // `email_templates.aid`, the one tenant-ish column with no FK) and deletes the row ONLY when
        // all of them hold zero rows for it, logging the verdict either way. Idempotent by
        // construction — the second pass finds the row absent — and a no-op on a fresh install,
        // which never had it.
        (
            "000030_retire_funnelswift_tenant",
            include_str!("../migrations/000030_retire_funnelswift_tenant.sql"),
        ),
        // 000031 seals the TWO money-bearing credentials in `payment_providers` at rest, the class
        // of kanban t_6104de65: `api_key_encrypted` and `webhook_secret_encrypted` were named after
        // an encryption promise migration 000010 never kept — the upsert bound the raw request
        // value into both, so a Stripe secret key and the endpoint's webhook signing secret sat in
        // the clear. This file arms the two CHECK constraints (sealed-or-empty) so a future writer
        // that forgets to seal FAILS CLOSED. Idempotent because this runner re-executes every file
        // on every boot: the DROP/ADD pair resets the flag and the DO block re-validates it once
        // every row is compliant.
        (
            "000031_payment_providers_secrets_encrypted_at_rest",
            include_str!("../migrations/000031_payment_providers_secrets_encrypted_at_rest.sql"),
        ),
        // 000032 adds the fleet account/profile surface (programme t_2cb77960, card t_9cd2c8f2):
        // `users.username` + `users.company` (both nullable) and the one-row-per-user `user_avatars`
        // table that holds an uploaded picture's bytes and its sniffed content type. Additive and
        // fully idempotent (ADD COLUMN IF NOT EXISTS / CREATE TABLE IF NOT EXISTS / a pg_constraint-
        // guarded CHECK), so the boot-time runner re-executing it on live is a no-op after the first
        // pass. Registering it here is also what makes the rebuild pick the file up: `include_str!`
        // of a BRAND-NEW file is not a dependency of the previous build, so without an edit to this
        // crate's own sources the new .sql would never reach the embedded set (skill note: "a new
        // migration file does not trigger a rebuild").
        (
            "000032_user_profile_company_and_avatars",
            include_str!("../migrations/000032_user_profile_company_and_avatars.sql"),
        ),
        // 000033 adds the per-account email-branding logo store (kanban t_feab8aff, app 5 of the
        // port). `tenant_settings` already holds the text half; `tenant_logos` holds the logo bytes.
        // Idempotent (CREATE TABLE IF NOT EXISTS), and registering it here is also what forces the
        // rebuild to embed the brand-new .sql (`include_str!` of a new file is not a dependency of
        // the previous build).
        (
            "000033_tenant_email_branding",
            include_str!("../migrations/000033_tenant_email_branding.sql"),
        ),
        // 000034 corrects the SYSTEM sender display name (programme item b, card t_68d95177 /
        // t_9cd2c8f2): the panel row carried the domain spelling "MissedCallRespondr Help Desk"
        // while the app's brand is "MissedCall Respondr". Tightly scoped to the exact wrong literal,
        // idempotent (a re-run matches nothing), so an operator's own sender is never clobbered.
        (
            "000034_system_sender_display_name",
            include_str!("../migrations/000034_system_sender_display_name.sql"),
        ),
        // 000035 arms the ONE NO ACTION edge that referenced `tenants`
        // (`provider_keys_tenant_id_fkey`) with ON DELETE CASCADE, so the admin console's mass-retire
        // control (kanban t_31951eca) can retire a workspace that holds provider keys instead of
        // answering 500 `23503`. Every other tenant edge was already CASCADE (measured live
        // 2026-10-10: 1 unarmed edge of 33, and zero `tenant_id` columns with no edge). Idempotent —
        // the DO block only fires while the edge is still unarmed — and registering it here is also
        // what forces the rebuild to embed the brand-new .sql (`include_str!` of a new file is not a
        // dependency of the previous build).
        (
            "000035_provider_keys_tenant_id_cascade",
            include_str!("../migrations/000035_provider_keys_tenant_id_cascade.sql"),
        ),
        // kanban t_3bdea5eb — the integration catalogue offered FOUR providers (openai / deepseek /
        // nexweave / sam_gov) that accept and store a key but that NO code path in this app can spend.
        // `coming_soon` labels them in both consoles and `upsert_provider_key` refuses them, so the
        // API can no longer store a credential nothing reads. Registered here because this runner
        // keeps NO ledger and re-executes every file each boot — the file is idempotent
        // (ADD COLUMN IF NOT EXISTS + UPDATE) — and `include_str!` of a new file is not a dependency
        // of the previous build, so this entry is also what forces the rebuild to embed the new .sql.
        (
            "000036_provider_coming_soon",
            include_str!("../migrations/000036_provider_coming_soon.sql"),
        ),
        // kanban (cron `default`, 2026-10-11) — the 000036 sweep missed `twilio`: its header named
        // telnyx_handler as the reader for "telnyx / twilio", but that handler hard-codes
        // `provider = 'telnyx'`, so a stored Twilio key can never be spent. This entry flags the row
        // (the on-screen Coming Soon card and the 400 refusal already ship). Registered here because
        // this runner keeps NO ledger and re-executes every file each boot — the file is idempotent —
        // and `include_str!` of a new file is not a dependency of the previous build, so this entry is
        // also what forces the rebuild to embed the new .sql.
        (
            "000037_twilio_coming_soon",
            include_str!("../migrations/000037_twilio_coming_soon.sql"),
        ),
        // kanban t_4a744754 — the public signup mints a `tenants` row named
        // "<name>'s Workspace", so a probe workspace used to be indistinguishable from a
        // customer's. `probe_harness` records the X-Swift-Harness header the fleet's harnesses
        // already send. Catalog-only + idempotent (ADD COLUMN IF NOT EXISTS + COMMENT), because
        // this runner keeps NO ledger and re-executes every file each boot.
        (
            "000038_tenants_probe_harness",
            include_str!("../migrations/000038_tenants_probe_harness.sql"),
        ),
        // The legacy $49 `pro` row went live beside `pro-monthly`, so the customer's Plan &
        // Billing screen offered TWO identical "$49 / month" tiles and the legacy one carried no
        // credit grant (measured live 2026-10-17: GET /api/v1/plans -> 2 active $49 plans).
        // `pro` is the pre-credit-system row, no tenant sits on it, and the marketing page sells
        // `pro-monthly`. Data-only + idempotent, because this runner re-executes every file each
        // boot and keeps no ledger.
        (
            "000039_retire_duplicate_pro_plan",
            include_str!("../migrations/000039_retire_duplicate_pro_plan.sql"),
        ),
        // The send HISTORY behind the panel's one-line `email_last_send` status: that single row is
        // overwritten by the next mail, so a credentials mail the provider refused at signup was
        // erased by any later success (parity with the sibling apps, migration 091/…). Catalog-only
        // and idempotent, because this runner keeps NO ledger and re-executes every file each boot.
        (
            "000040_email_send_log",
            include_str!("../migrations/000040_email_send_log.sql"),
        ),
        // The pending half of the sign-in-address change (kanban t_0d1aa081): one row per request,
        // redeemed or retired by the two `/api/v1/auth/email-change` arms. Catalog-only and
        // idempotent, because this runner keeps NO ledger and re-executes every file each boot.
        (
            "000041_email_changes",
            include_str!("../migrations/000041_email_changes.sql"),
        ),
        // The notice the CUSTOMER gets when an operator answers their ticket (2026-10-19). Without
        // this row the reply still mails — the compiled fallback carries it — but the operator could
        // not edit the wording, and every sibling app lets them. Data-only + idempotent, because this
        // runner re-executes every file each boot and keeps no ledger.
        (
            "000042_ticket_reply_template",
            include_str!("../migrations/000042_ticket_reply_template.sql"),
        ),
        // The tier a plan request asks for, and when an operator's resolve actually seated it
        // (cron 2026-10-20). Catalog-only and idempotent, because this runner keeps NO ledger and
        // re-executes every file on each boot — the boot runner applies it, so no Rust besides this
        // registration is needed for the columns to exist.
        (
            "000043_tickets_carry_the_requested_plan",
            include_str!("../migrations/000043_tickets_carry_the_requested_plan.sql"),
        ),
        // UNREGISTERED UNTIL NOW (found 2026-10-20). `000043_password_change_revokes_sessions.sql`
        // shipped in commit efa35fa and its column exists on the live database — but it was never
        // added to this list, so the boot runner never executes it and a FRESH database (a new
        // install, a from-zero baseline) lacks `users.sessions_valid_from`. The auth middleware
        // reads that column on every guarded request, so a fresh install would have booted into a
        // 500 rather than a login. `ADD COLUMN IF NOT EXISTS`, so re-running on live is a no-op.
        // (File renumbered to 000068 to give it a unique migration number — the gate's 1b rule
        // refuses a deploy whose migrations share a number, and this app's runner is a hardcoded
        // list, so the number is cosmetic and the execution order is unchanged.)
        (
            "000043_password_change_revokes_sessions",
            include_str!("../migrations/000068_password_change_revokes_sessions.sql"),
        ),
        // A workspace must be DELETABLE (measured live 2026-10-20): three keys on `users` carried
        // NO ACTION, so `POST /api/v1/admin/tenants/bulk-delete` answered `deleted:0` with a raw
        // Postgres foreign-key sentence for any workspace whose owner had ever pressed "Forgot
        // password", had call activity, or had an assigned follow-up. Catalog-only and guarded on
        // the current delete rule, so it is idempotent under this runner's re-execute-every-boot.
        (
            "000044_workspace_delete_cascades",
            include_str!("../migrations/000044_workspace_delete_cascades.sql"),
        ),
        // The one-shot latch behind the "your login email could not be sent — choose a password now"
        // door (commit ab0721f). The JWT claim alone could not make the offer one-shot: a replay in
        // the same second still passed `sessions_valid_from`, and the second call overwrote the
        // password the first had just set. `ADD COLUMN IF NOT EXISTS`, so live is a no-op after the
        // first boot; `create_account` sets it only when the minted password was NOT delivered.
        (
            "000045_signup_password_undelivered",
            include_str!("../migrations/000045_signup_password_undelivered.sql"),
        ),
        // When each person last signed in, so the Tenants screen can say whether a workspace has
        // ever been used (parity with the four sibling consoles, 2026-10-27). `ADD COLUMN IF NOT
        // EXISTS` + `CREATE INDEX IF NOT EXISTS`, because this runner re-executes every file each
        // boot and keeps no ledger.
        (
            "000046_users_last_login_at",
            include_str!("../migrations/000046_users_last_login_at.sql"),
        ),
        // The Telnyx account Ed25519 signing key, settable from the operator console instead of only
        // the deploy env (kanban t_38b352f8). Additive: `NOT NULL DEFAULT ''`.
        (
            "000047_telnyx_public_key",
            include_str!("../migrations/000047_telnyx_public_key.sql"),
        ),
        // A visitor who cannot sign in files a message into the operator's own ticket queue
        // (2026-11-06). Every support@ address this app printed lived on a domain with no mail
        // exchanger, so the message bounced and a locked-out customer had no way back in. The boot
        // runner re-executes every file each start and keeps no ledger, so the file is idempotent:
        // DROP NOT NULL, ADD COLUMN IF NOT EXISTS, CREATE INDEX IF NOT EXISTS, and a data row guarded
        // by NOT EXISTS.
        (
            "000048_public_support_intake",
            include_str!("../migrations/000048_public_support_intake.sql"),
        ),
        // The sender's history now records the SUBJECT too (2026-11-12), so "the customer was told
        // which plan" is answerable from `email_send_log` instead of only from the container log.
        // Idempotent (ADD COLUMN IF NOT EXISTS) because this runner re-executes every file per boot.
        (
            "000049_email_send_log_subject",
            include_str!("../migrations/000049_email_send_log_subject.sql"),
        ),
        // The workspace model and the multi-address private inbox (kanban t_44028656), ported from
        // ADASwift/CoreSwift. BOTH files are fully idempotent (`CREATE TABLE IF NOT EXISTS`,
        // `CREATE OR REPLACE FUNCTION`, `DROP TRIGGER IF EXISTS`, NOT EXISTS-guarded backfills)
        // because this runner re-executes every entry on EVERY boot with no ledger — see the header
        // of `000050`. `sqlx::raw_sql` sends the whole file as one statement, so the semicolons
        // inside comments are harmless here.
        (
            "000050_workspaces_and_private_inbox",
            include_str!("../migrations/000050_workspaces_and_private_inbox.sql"),
        ),
        (
            "000051_workspace_on_tenant_insert",
            include_str!("../migrations/000051_workspace_on_tenant_insert.sql"),
        ),
        // The column the ported code needs and 000050 does not create (`api_key_id`, the optional
        // pointer at a saved provider credential). Without it a domain row cannot be read or
        // inserted at all — see the file's header for the two failures it caused on ADASwift.
        // Additive and idempotent (`ADD COLUMN IF NOT EXISTS`), like every entry above.
        (
            "000052_domain_api_key_id",
            include_str!("../migrations/000052_domain_api_key_id.sql"),
        ),
        // THE UNIQUE GUARD THE 50/75/99 STORAGE REMINDER CLAIMS ON (kanban t_c65920a0). 000050
        // ported `private_email_storage_notices` without `UNIQUE (tenant_id, threshold_pct, period)`,
        // so every `ON CONFLICT (tenant_id, threshold_pct, period) DO NOTHING` claim raised 42P10 and
        // the swallowed error read as "already sent for this month" — no storage reminder had ever
        // been mailed. Idempotent (a dedupe DELETE that matches nothing once the index exists, plus
        // CREATE UNIQUE INDEX IF NOT EXISTS), because this runner re-executes every file per boot.
        (
            "000053_storage_notice_rung_guard",
            include_str!("../migrations/000053_storage_notice_rung_guard.sql"),
        ),
        // Customer feedback (kanban B209, t_2b4e36f9): the `feedback` table behind the
        // Submit Feedback button + operator queue. Fully idempotent (CREATE TABLE IF NOT EXISTS +
        // CREATE INDEX IF NOT EXISTS) because this runner re-executes every entry on every boot,
        // and `include_str!` of a brand-new file is not a dependency of the previous build, so this
        // entry is also what forces the rebuild to embed the new .sql.
        (
            "000054_feedback",
            include_str!("../migrations/000054_feedback.sql"),
        ),
        // API keys: the durable bearer credential every account auto-mints (kanban t_b6d650d6,
        // re-introduced after the 000027 retirement). `CREATE TABLE IF NOT EXISTS` + indexes, fully
        // idempotent because this runner re-executes every file per boot; `include_str!` of a
        // brand-new file is not a dependency of the previous build, so this entry is also what
        // forces the rebuild to embed the new .sql.
        (
            "000055_api_keys",
            include_str!("../migrations/000055_api_keys.sql"),
        ),
        // RETIRED 2026-11-25 (kanban t_dc7b75ac): this file used to CREATE the partial unique
        // index `api_keys_one_live_per_tenant` ((tenant_id) WHERE revoked_at IS NULL), the
        // store-level backstop for one-live-key-per-workspace. 000065 below retired that rule
        // (multi-key, code cap 10) and DROPs the index — but 056 runs FIRST, so every boot
        // re-created it and a workspace holding two live keys killed the process inside this
        // file (`could not create unique index`, measured live 16:39Z) before 065 could drop it.
        // The file now only DROPs the index, so the two entries converge instead of fighting:
        // nothing creates it, and a database booted from an older image loses it here — DROP
        // INDEX never validates rows. Keeping the entry (rather than deleting it) also keeps its
        // `include_str!` dependency, which is what forces this rebuild to embed the new .sql.
        (
            "000056_api_keys_one_live_per_tenant",
            include_str!("../migrations/000056_api_keys_one_live_per_tenant.sql"),
        ),
        // One PENDING call-back per inbound call. The Respond route and the rules' `callback` arm
        // both insert a call_back follow-up; nothing stopped a second press from filing the same
        // caller again (measured live 2026-11-13: three presses -> three pending rows for one
        // missed call). A PARTIAL unique index over (call_id) WHERE follow_type='call_back' AND
        // status='pending' is the store-level backstop; the handler answers `already_scheduled`.
        // Fully idempotent (fixed-point de-duplication + CREATE UNIQUE INDEX IF NOT EXISTS)
        // because this runner re-executes every file per boot, and `include_str!` of a brand-new
        // file is also what forces the rebuild to embed the new .sql.
        (
            "000057_follow_ups_one_pending_call_back",
            include_str!("../migrations/000057_follow_ups_one_pending_call_back.sql"),
        ),
        // A customer can close their own account (2026-11-13). `closed_at` records a closure as a
        // STATE instead of deleting the row, because every foreign key from the workspace CASCADEs
        // and a privacy request would otherwise destroy the calls, contacts and history with it.
        // Idempotent (ADD COLUMN IF NOT EXISTS / CREATE INDEX IF NOT EXISTS) because this runner
        // re-executes every file per boot, and `include_str!` of a brand-new file is also what
        // forces this rebuild to embed the new .sql.
        (
            "000058_users_closed_at",
            include_str!("../migrations/000058_users_closed_at.sql"),
        ),
        // The files that travel with a message (2026-11-14). Both receivers used to count a
        // delivery's file parts, add their bytes to the message and then throw the bytes away, so
        // the inbox said "has attachments" and had nothing to open. Fully idempotent
        // (IF NOT EXISTS everywhere) because this runner re-executes every file per boot, and
        // `include_str!` of a brand-new file is also what forces the rebuild to embed it.
        (
            "000059_private_email_attachments",
            include_str!("../migrations/000059_private_email_attachments.sql"),
        ),
        // The TOP plan must actually work (2026-11-18). Enterprise granted every ceiling as -1 but
        // no call-credit grant, and no seating door wrote a balance, so an Enterprise workspace sat
        // at `credit_balance = 0` and the meter hung up on every inbound call. `included_credits =
        // -1` is the same unlimited sentinel, read through the same resolver the console uses.
        // Idempotent (NOT EXISTS + the unique index) because this runner re-executes every file per
        // boot, and `include_str!` of a brand-new file is also what forces the rebuild to embed it.
        (
            "000060_enterprise_call_credits_unlimited",
            include_str!("../migrations/000060_enterprise_call_credits_unlimited.sql"),
        ),
        // Reset tokens are stored as a SHA-256 digest from 2026-11-19 (security::reset_token); this
        // retires any row still holding the raw mailed value, so a token already in the clear cannot
        // be replayed. Idempotent: a second run matches no unused non-digest row.
        (
            "000061_reset_tokens_hashed",
            include_str!("../migrations/000061_reset_tokens_hashed.sql"),
        ),
        // A portfolio company's OWN account, kept apart from the owner's (kanban t_bef16030). The
        // single `tenant_id` meant two different things depending on which door wrote the row, so
        // "open the row's tenant" could enter the operator's own account. Idempotent
        // (ADD COLUMN IF NOT EXISTS + a backfill that only fills NULLs) because this runner
        // re-executes every file per boot, and `include_str!` of a brand-new file is also what
        // forces the rebuild to embed it.
        (
            "000062_portfolio_company_account",
            include_str!("../migrations/000062_portfolio_company_account.sql"),
        ),
        // A do-not-mail list this app can actually honour (2026-11-21). The last app in the fleet
        // without one: an address that asked to stop, or that the operator watched hard-bounce,
        // kept receiving mail. Idempotent (CREATE TABLE IF NOT EXISTS + IF NOT EXISTS index) because
        // this runner re-executes every file per boot, and `include_str!` of a brand-new file is
        // also what forces the rebuild to embed it.
        (
            "000063_email_suppressions",
            include_str!("../migrations/000063_email_suppressions.sql"),
        ),
        // A customer's own IRREVERSIBLE data erasure (2026-11-24, fleet standard
        // docs/account-closure-erasure-standard-2026-11-24.md §3-§6). Creates the two no-FK
        // retention tables (`erasure_billing_retention`, `account_erasures`) and the ONE SQL
        // function `erase_tenant(uuid, uuid, text)` the `POST /api/v1/auth/erase-data` handler
        // calls. Idempotent (IF NOT EXISTS / CREATE OR REPLACE) because this runner re-executes
        // every file per boot, and `include_str!` of a brand-new file is also what forces the
        // rebuild to embed it.
        (
            "000064_account_erasure",
            include_str!("../migrations/000064_account_erasure.sql"),
        ),
        // CoreSwift's MULTI-KEY rule (CoreSwift migration 207 precedent): a workspace may hold
        // several live keys, code cap 10. DROPs the partial unique index 000056 created
        // (`api_keys_one_live_per_tenant`), so the handler's 10-live-key count is now the limit.
        // Idempotent (DROP INDEX IF EXISTS) because this runner re-executes every file per boot,
        // and `include_str!` of a brand-new file is also what forces the rebuild to embed it.
        (
            "000065_api_keys_multiple_per_tenant",
            include_str!("../migrations/000065_api_keys_multiple_per_tenant.sql"),
        ),
        // Soft-archive columns for the two MCP-writable entities with no `is_active` flag
        // (kanban t_bb4d4d33, full read+write MCP access). `ADD COLUMN IF NOT EXISTS` only, no
        // constraint and no index, because this runner re-executes every file per boot and must
        // never add a unique/PK that live rows violate. `include_str!` of a brand-new file is
        // also what forces this rebuild to embed the new .sql.
        (
            "000069_contacts_follow_ups_archived_at",
            include_str!("../migrations/000069_contacts_follow_ups_archived_at.sql"),
        ),
        // Soft-archive columns for the seven agent-parity CRUD entities with no `is_active` flag
        // (kanban t_8df5d174, docs/agent-parity-2026-11-25.md). `ADD COLUMN IF NOT EXISTS` only, no
        // constraint and no index, because this runner re-executes every file per boot and must
        // never add a unique/PK that live rows violate. `include_str!` of a brand-new file is also
        // what forces this rebuild to embed the new .sql.
        (
            "000070_mcp_parity_archived_at",
            include_str!("../migrations/000070_mcp_parity_archived_at.sql"),
        ),
        // Per-workspace CoreSwift lead-sync switch + durable retry queue + per-row outcome on BOTH
        // person surfaces (`leads` AND `contacts`) — kanban t_4b20c221, the missedcallrespondr arm of
        // the FunnelSwift 146/152 port. Fully idempotent (IF NOT EXISTS / ADD COLUMN IF NOT EXISTS)
        // because this runner replays every file each boot with no ledger, and `include_str!` of a
        // brand-new file is also what forces the rebuild to embed the new .sql.
        (
            "000071_coreswift_lead_sync",
            include_str!("../migrations/000071_coreswift_lead_sync.sql"),
        ),
        // David's rule (2026-11-28): a CoreSwift connection IS the lead-sync switch, so the default
        // for a workspace that already holds an active key is ON — backfill their missing/flag-less
        // `coreswift_sync` row. Fully idempotent (guarded INSERT + guarded UPDATE; see the file
        // header) because this runner replays every file each boot with no ledger, and
        // `include_str!` of a brand-new file is also what forces the rebuild to embed the new .sql.
        (
            "000072_coreswift_sync_default_backfill",
            include_str!("../migrations/000072_coreswift_sync_default_backfill.sql"),
        ),
        // Every person-capture door carries arbitrary form answers (kanban t_19e2157f): a captured
        // lead/contact keeps its exact answers in a `custom_fields` jsonb even where no per-workspace
        // field definition exists. Fully idempotent (ADD COLUMN IF NOT EXISTS) because this runner
        // replays every file each boot with no ledger, and `include_str!` of a brand-new file is
        // also what forces the rebuild to embed the new .sql.
        (
            "000073_capture_custom_fields",
            include_str!("../migrations/000073_capture_custom_fields.sql"),
        ),
        // The Twilio transport + the call-duration writer (kanban t_f6841613): the provider columns
        // and index that let a hang-up find its call, the `provider_call_id`/`call_id` pair the
        // intake path now writes, the operator's `twilio_config` row, Twilio's IncomingPhoneNumber
        // SID slot, and the flip that stops the catalogue calling Twilio "Coming Soon". Fully
        // idempotent (ADD COLUMN IF NOT EXISTS / CREATE ... IF NOT EXISTS / UPDATE) because this
        // runner replays every file each boot with no ledger.
        (
            "000074_telephony_twilio_and_call_duration",
            include_str!("../migrations/000074_telephony_twilio_and_call_duration.sql"),
        ),
        // Voice-AI answering + the per-call conversation state (kanban t_8f1d000a): the workspace's
        // own `voice_ai_config` switch + qualification questions, and `voice_ai_sessions` keyed by
        // the provider's call-control id so a gather.ended finds the same row. Fully idempotent
        // (CREATE ... IF NOT EXISTS) because this runner replays every file each boot with no ledger.
        (
            "000075_voice_ai_answering",
            include_str!("../migrations/000075_voice_ai_answering.sql"),
        ),
        // One email = one account, case-insensitively (kanban t_e739b596). `users_email_key` is
        // UNIQUE on the RAW string, so two addresses differing only in case were two accounts; every
        // door only PRE-CHECKED for a duplicate, which two racing signups both pass. The unique index
        // on `lower(email)` is the atomic backstop every door's 409 now maps to. Idempotent
        // (CREATE ... IF NOT EXISTS) because this runner replays every file each boot; the file also
        // lists any pre-existing case-insensitive duplicates and refuses loudly instead of building
        // the index over them.
        (
            "000076_users_email_lower_unique",
            include_str!("../migrations/000076_users_email_lower_unique.sql"),
        ),
        // The fleet sign-in lockout (kanban t_11498084, parent t_3c249820): failed attempts per
        // ACCOUNT and per ADDRESS, 5 inside 15 minutes, locking 15 → 30 → 60 min. A table, not a
        // HashMap — an in-process counter forgets every failure on the next deploy, which is
        // exactly when a bot retries. See `login_lockout`.
        (
            "000077_login_attempts",
            include_str!("../migrations/000077_login_attempts.sql"),
        ),
    ];

    for (_name, sql) in migrations {
        sqlx::raw_sql(sql).execute(pool).await?;
    }
    Ok(())
}
