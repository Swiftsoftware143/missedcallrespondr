-- 000130_arch_gate_hygiene.sql — forward fixes for the audit-pack findings that migrations
-- 000124..000129 introduced. Purely additive / index-shape / declaration work: no behaviour
-- change, no data rewrite, no column dropped.
--
-- Findings closed here (measured by scripts/arch/arch-gate.sh on the live catalog after 000124..000129):
--   H2  respondr_campaign_events, respondr_campaign_runs, respondr_campaigns, respondr_client_caps,
--       respondr_closed_leads, respondr_number_plans, respondr_split_tests,
--       respondr_template_assignments — tenant tables with no created_at  -> ADD COLUMN created_at
--   C2  respondr_campaign_runs.status — text status with no CHECK          -> CHECK ('active','done')
--   D1  respondr_calls_call_control_id_key (call_control_id),
--       respondr_campaign_runs_call (call_control_id),
--       respondr_campaign_runs_due (status, due_at),
--       respondr_campaign_events_at (at),
--       idx_credit_usage_events_agency_client (agency_client_id, day)      -> rebuilt leading tenant_id
--   E1  the free-form `data` jsonb payload columns on the respondr_* tables (15) plus
--       admin_audit_log.before / .after, admin_overrides.plan_features, agency_settings.report_fields
--       -> declared with a `-- jsonb-exception:` line below (the audit pack harvests them).
-- Two findings stay and are recorded in scripts/arch/audit-baseline.tsv with their reason, the same
-- way the pre-existing ones are: A1 admin_audit_log.tenant_id stays NULLABLE on purpose (a
-- platform-wide audit row names no workspace — documented in 000128's column comment), and C3
-- plan_addons.is_active / admin_overrides.is_active are the two-state draft lifecycle flags of the
-- credit-pricing / agency-plan catalogues (000126, 000128).
--
-- Idempotent: ADD COLUMN IF NOT EXISTS / DROP ... IF EXISTS / ON CONFLICT DO NOTHING.

-- ── 1. H2: created_at audit floor on the 8 respondr_* tables that lacked it ────────────────────
ALTER TABLE respondr_campaign_events     ADD COLUMN IF NOT EXISTS created_at TIMESTAMPTZ NOT NULL DEFAULT NOW();
ALTER TABLE respondr_campaign_runs       ADD COLUMN IF NOT EXISTS created_at TIMESTAMPTZ NOT NULL DEFAULT NOW();
ALTER TABLE respondr_campaigns           ADD COLUMN IF NOT EXISTS created_at TIMESTAMPTZ NOT NULL DEFAULT NOW();
ALTER TABLE respondr_client_caps         ADD COLUMN IF NOT EXISTS created_at TIMESTAMPTZ NOT NULL DEFAULT NOW();
ALTER TABLE respondr_closed_leads        ADD COLUMN IF NOT EXISTS created_at TIMESTAMPTZ NOT NULL DEFAULT NOW();
ALTER TABLE respondr_number_plans        ADD COLUMN IF NOT EXISTS created_at TIMESTAMPTZ NOT NULL DEFAULT NOW();
ALTER TABLE respondr_split_tests         ADD COLUMN IF NOT EXISTS created_at TIMESTAMPTZ NOT NULL DEFAULT NOW();
ALTER TABLE respondr_template_assignments ADD COLUMN IF NOT EXISTS created_at TIMESTAMPTZ NOT NULL DEFAULT NOW();

-- ── 2. C2: respondr_campaign_runs.status CHECK ────────────────────────────────────────────────
-- The crate/host store only ever writes 'active' (RunStatus::Active) or 'done' (RunStatus::Done).
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint
                    WHERE conrelid = 'public.respondr_campaign_runs'::regclass
                      AND contype = 'c'
                      AND pg_get_constraintdef(oid) LIKE '%status%') THEN
        ALTER TABLE respondr_campaign_runs
            ADD CONSTRAINT respondr_campaign_runs_status_check CHECK (status IN ('active', 'done'));
    END IF;
END $$;

-- ── 3. D1: tenant-led indexes ─────────────────────────────────────────────────────────────────
-- respondr_calls: call_control_id was globally UNIQUE (inline constraint). A call still belongs to
-- exactly one tenant, so uniqueness is kept, now led by tenant_id.
ALTER TABLE respondr_calls DROP CONSTRAINT IF EXISTS respondr_calls_call_control_id_key;
CREATE UNIQUE INDEX IF NOT EXISTS respondr_calls_tenant_call
    ON respondr_calls (tenant_id, call_control_id);

DROP INDEX IF EXISTS respondr_campaign_runs_call;
CREATE INDEX IF NOT EXISTS respondr_campaign_runs_call
    ON respondr_campaign_runs (tenant_id, call_control_id);

DROP INDEX IF EXISTS respondr_campaign_runs_due;
CREATE INDEX IF NOT EXISTS respondr_campaign_runs_due
    ON respondr_campaign_runs (tenant_id, status, due_at);

DROP INDEX IF EXISTS respondr_campaign_events_at;
CREATE INDEX IF NOT EXISTS respondr_campaign_events_at
    ON respondr_campaign_events (tenant_id, at);

DROP INDEX IF EXISTS idx_credit_usage_events_agency_client;
CREATE INDEX IF NOT EXISTS idx_credit_usage_events_agency_client
    ON credit_usage_events (tenant_id, agency_client_id, day)
    WHERE agency_client_id IS NOT NULL;

-- ── 4. E1: free-form jsonb payload columns declared as exceptions (audit pack harvests these) ──
-- The respondr_* tables are keyed by their own text ids (tenant_id / campaign_id / phone) and
-- store the feature's serialised record as one opaque `data` jsonb document — the same shape the
-- crate's SQLite store keeps as TEXT. They are not relational jsonb columns and have no schema to
-- promote.
-- jsonb-exception: respondr_agency_audit.data — opaque agency audit record written by the agency portal module
-- jsonb-exception: respondr_agency_members.data — opaque agency-member record (role, client scope) written by the agency portal module
-- jsonb-exception: respondr_agency_overrides.data — opaque super-admin override record written by the agency portal module
-- jsonb-exception: respondr_campaign_events.data — opaque campaign event payload written by the campaigns module
-- jsonb-exception: respondr_campaign_runs.data — opaque live campaign-run state document written by the campaigns module
-- jsonb-exception: respondr_campaign_templates.data — opaque campaign template document written by the campaigns module
-- jsonb-exception: respondr_campaigns.data — opaque campaign definition document written by the campaigns module
-- jsonb-exception: respondr_client_caps.data — opaque client plan / cap record written by the agency plans module
-- jsonb-exception: respondr_number_plans.data — opaque 10DLC number plan document written by the campaigns module
-- jsonb-exception: respondr_portal_domains.data — opaque client-portal domain record written by the agency portal module
-- jsonb-exception: respondr_portal_settings.data — opaque client-portal settings record written by the agency portal module
-- jsonb-exception: respondr_portal_tokens.data — opaque client-portal token record written by the agency portal module
-- jsonb-exception: respondr_portal_users.data — opaque client-portal user record written by the agency portal module
-- jsonb-exception: respondr_split_tests.data — opaque A/B split-test record written by the campaigns module
-- jsonb-exception: respondr_template_assignments.data — opaque template assignment record written by the campaigns module
-- jsonb-exception: admin_audit_log.before — snapshot of the overridden row before a super-admin change (schema-free by definition)
-- jsonb-exception: admin_audit_log.after — snapshot of the overridden row after a super-admin change (schema-free by definition)
-- jsonb-exception: admin_overrides.plan_features — the per-workspace plan-feature override, same shape as plans.features (already exempt)
-- jsonb-exception: agency_settings.report_fields — the per-agency report column selection, free-form field list
