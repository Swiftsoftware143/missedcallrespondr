-- 000136_demo_line_calls.sql — the pre-sales DEMO LINE (Claude design df365616, David approved
-- 2027-01-01 via Muse seq 12645): ONE shared demo number, per-vertical public demo page
-- /demo/<vertical> (plumbers, handyman, junk) that simulates ring -> miss -> on-screen text-back.
--
-- Nothing is sent: pre-10DLC (no A2P registration) means the demo shows the text on screen and
-- `sms_sent` stays false for every row. No money moves: the demo has no purchase path, and this
-- migration touches no existing table, plan, price, template or account row.
--
-- The switch itself lives in `admin_settings` key `demo_line_calls` (admin console only,
-- ships OFF); a missing row = OFF. Caps: 45 seconds per demo call, 3 demo calls per visitor per
-- day, 30-day demo window.
--
-- Platform table (no tenant_id — the demo line is one shared pre-sales line): it MUST be in
-- tenant_isolation_exempt or the boot tenant-isolation gate refuses to serve.
-- Idempotent: CREATE TABLE / INDEX IF NOT EXISTS, ON CONFLICT DO NOTHING.

CREATE TABLE IF NOT EXISTS demo_line_calls (
    id uuid PRIMARY KEY,
    -- which demo vertical the visit used: plumbers | handyman | junk
    vertical text NOT NULL,
    -- the visitor's own last 4 digits (typed on the demo page; the demo identity)
    caller_last4 text NOT NULL,
    -- sha256 of the visitor's address + last4: the cap key, never the raw address
    visitor_key text NOT NULL,
    -- the ONE shared demo number shown on the page (blank until the admin sets it)
    demo_number text NOT NULL DEFAULT '',
    -- ringing | missed
    status text NOT NULL DEFAULT 'ringing'
        CHECK (status IN ('ringing', 'missed')),
    -- the vertical text-back template the visitor previewed (respondr_campaign_templates.id)
    template_id text,
    started_at timestamptz NOT NULL DEFAULT now(),
    missed_at timestamptz,
    -- seconds the simulated demo call ran, never above the configured cap
    seconds integer NOT NULL DEFAULT 0,
    -- ALWAYS false: no demo sends an SMS (pre-10DLC). Kept as a column so the on-screen-only
    -- promise is a measurable fact, not a comment.
    sms_sent boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- Cap lookups: by visitor over the day (per-day cap) and by visitor's first use (30-day window).
CREATE INDEX IF NOT EXISTS idx_demo_line_calls_visitor
    ON demo_line_calls (visitor_key, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_demo_line_calls_day
    ON demo_line_calls (created_at);

INSERT INTO tenant_isolation_exempt (table_name, reason)
VALUES ('demo_line_calls', 'pre-sales demo line session log: one shared demo line, platform-level, no tenant_id (admin-managed switch lives in admin_settings.demo_line_calls)')
ON CONFLICT DO NOTHING;

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_mcr') THEN
        GRANT SELECT, INSERT, UPDATE ON demo_line_calls TO app_mcr;
    END IF;
END $$;
