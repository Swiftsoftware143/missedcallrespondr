-- 000117_media_library_r2.sql — the per-account MEDIA LIBRARY on Cloudflare R2
-- (kanban t_b143bd0c, David 2026-12-16).
--
-- WHY. An account needs ONE place for the images its texts and emails show (the logo, an image
-- sent beside a text response). The bytes do NOT live in this database and never on local disk:
-- the container only holds its release binary (image-baked), so a file written at run time dies on
-- the next recreate, and picture bytes in Postgres bloat the backups. The object lives in the
-- app's own Cloudflare R2 bucket under `missedcallrespondr/<tenant_id>/<asset_id>.<ext>`; the row
-- keeps the bucket key (`r2_key`) plus the facts the console lists — never the bytes.
--
-- Every surface REFERENCES the asset row's id (a signed URL is minted per view from its r2_key):
-- nothing copies the bytes per item, so replacing or deleting the asset is one row + one object.
--
-- IDEMPOTENT: CREATE … IF NOT EXISTS / guarded policy rebuild.

CREATE TABLE IF NOT EXISTS media_assets (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id    uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    name         text NOT NULL,
    purpose      text NOT NULL DEFAULT 'general',
    content_type text NOT NULL,
    byte_size    integer NOT NULL,
    -- The bucket object key. Prefix rule: missedcallrespondr/<account_id>/<asset_id>.<ext>.
    r2_key       text NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT media_assets_tenant_name UNIQUE (tenant_id, name),
    CONSTRAINT media_assets_name_shape CHECK (char_length(btrim(name)) BETWEEN 1 AND 120),
    CONSTRAINT media_assets_purpose_shape
        CHECK (purpose IN ('logo', 'email_image', 'avatar', 'general')),
    CONSTRAINT media_assets_content_type_shape
        CHECK (content_type IN ('image/png', 'image/jpeg', 'image/gif', 'image/webp')),
    CONSTRAINT media_assets_byte_size_shape CHECK (byte_size > 0),
    CONSTRAINT media_assets_r2_key_shape
        CHECK (r2_key LIKE 'missedcallrespondr/' || tenant_id::text || '/%')
);

CREATE INDEX IF NOT EXISTS idx_media_assets_tenant
    ON media_assets (tenant_id, created_at DESC);

ALTER TABLE media_assets ENABLE ROW LEVEL SECURITY;
ALTER TABLE media_assets FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS tenant_isolation ON media_assets;
CREATE POLICY tenant_isolation ON media_assets
    FOR ALL
    USING (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on')
    WITH CHECK (tenant_id = nullif(current_setting('app.tenant_id', true), '')::uuid
           OR current_setting('app.service', true) = 'on');

COMMENT ON TABLE media_assets IS
    'Per-account Media Library (kanban t_b143bd0c, David 2026-12-16): ONE row per image, bytes in '
    'Cloudflare R2 at r2_key (prefix missedcallrespondr/<tenant_id>/). The console and every '
    'surface reference the asset id; URLs are signed from r2_key on each view. Tenant table under '
    'the standard tenant_isolation policy (migrations/000117).';
COMMENT ON COLUMN media_assets.r2_key IS
    'Cloudflare R2 object key: missedcallrespondr/<tenant_id>/<asset_id>.<ext>. Never a URL — the '
    'serving host is deployment configuration.';
