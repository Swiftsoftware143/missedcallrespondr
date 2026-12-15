-- 000112_legal_library.sql — per-account Legal Library (fleet standard 2026-12-15, kanban t_229ffb56).
--
-- WHY. Each account stores its legal text ONCE (campaign rules / SMS & voice terms, privacy
-- policy, the opt-in acknowledgement line). A new campaign inherits the account default — nothing
-- is copy-pasted into the campaign row — and editing the account default updates every campaign
-- still pointing at it. A per-campaign override is possible and lives only on the campaign that
-- was explicitly overridden (the override columns below are NULL until somebody overrides).
--
-- WHAT THIS FILE ADDS
--   1. `legal_documents` — ONE row per (account, doc_key): the account's own text, stored once.
--      `doc_key` is free text (campaign_rules, privacy_policy, sms_terms …) so a new doc kind is
--      a row, never a migration. `ack_line` is the sentence shown beside the consent control.
--   2. four NULLABLE override columns on `campaigns` — NULL means "inherit the account default".
--      No copy of the default is ever written into a campaign row; the column holds a value only
--      when the user explicitly overrode that ONE campaign.
--
-- RESOLUTION ORDER (in code, src/handlers/legal_handler.rs): campaign override -> account default
-- -> unset. Never another account's text, never a hard-coded sentence.
--
-- IDEMPOTENT: CREATE … IF NOT EXISTS / ADD COLUMN IF NOT EXISTS / guarded policy rebuild.

CREATE TABLE IF NOT EXISTS legal_documents (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id  uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    -- Free-text doc kind (campaign_rules, privacy_policy, sms_terms …). Lowercase key.
    doc_key    text NOT NULL,
    title      text NOT NULL DEFAULT '',
    body       text NOT NULL DEFAULT '',
    -- The acknowledgement sentence shown beside the consent checkbox / submit button. NULL when
    -- the account never set one.
    ack_line   text,
    version    integer NOT NULL DEFAULT 1,
    updated_by uuid,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT legal_documents_doc_key_lower CHECK (doc_key = lower(doc_key)),
    CONSTRAINT legal_documents_doc_key_len CHECK (char_length(doc_key) BETWEEN 1 AND 64),
    CONSTRAINT legal_documents_title_len CHECK (char_length(title) <= 200),
    CONSTRAINT legal_documents_body_len CHECK (char_length(body) <= 20000),
    CONSTRAINT legal_documents_ack_len CHECK (ack_line IS NULL OR char_length(ack_line) <= 500)
);

-- ONE row per (account, doc_key): the "store once" rule as an index.
CREATE UNIQUE INDEX IF NOT EXISTS ux_legal_documents_tenant_doc
    ON legal_documents (tenant_id, doc_key);

ALTER TABLE legal_documents ENABLE ROW LEVEL SECURITY;
ALTER TABLE legal_documents FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS tenant_isolation ON legal_documents;
CREATE POLICY tenant_isolation ON legal_documents
    FOR ALL
    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on');

COMMENT ON TABLE legal_documents IS
    'Per-account Legal Library (fleet standard 2026-12-15, kanban t_229ffb56): ONE row per '
    '(tenant_id, doc_key) holding the account''s legal text — campaign rules / SMS & voice terms, '
    'privacy policy, acknowledgement line — stored once and inherited by every campaign. '
    'Resolution: campaign override -> this row -> unset.';
COMMENT ON COLUMN legal_documents.doc_key IS
    'Free-text document kind: campaign_rules, privacy_policy, sms_terms. Lowercase; a new kind is '
    'a new key, never a migration.';
COMMENT ON COLUMN legal_documents.ack_line IS
    'The acknowledgement sentence shown beside the consent control (opt-in checkbox / submit). '
    'NULL when the account never set one.';
COMMENT ON COLUMN legal_documents.updated_by IS
    'The user who last saved this document (users.id), when known.';

-- Per-campaign overrides. NULL = inherit the account default. A value exists ONLY when the user
-- explicitly overrode THAT campaign; no copy of the account default is ever written here.
ALTER TABLE campaigns
    ADD COLUMN IF NOT EXISTS legal_override_campaign_rules text,
    ADD COLUMN IF NOT EXISTS legal_override_privacy_policy text,
    ADD COLUMN IF NOT EXISTS legal_override_sms_terms text,
    ADD COLUMN IF NOT EXISTS legal_override_ack_line text;

COMMENT ON COLUMN campaigns.legal_override_campaign_rules IS
    'Per-campaign override of the account legal_documents(campaign_rules) body (kanban t_229ffb56). '
    'NULL = inherit the account default. Only set when the user explicitly overrode this campaign.';
COMMENT ON COLUMN campaigns.legal_override_privacy_policy IS
    'Per-campaign override of the account legal_documents(privacy_policy) body. NULL = inherit.';
COMMENT ON COLUMN campaigns.legal_override_sms_terms IS
    'Per-campaign override of the account legal_documents(sms_terms) body. NULL = inherit.';
COMMENT ON COLUMN campaigns.legal_override_ack_line IS
    'Per-campaign override of the account acknowledgement line. NULL = inherit the account default.';
