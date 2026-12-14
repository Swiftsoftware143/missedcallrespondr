-- BUSINESS DOMAIN (David, 2026-12-14): the FunnelSwift tag must be able to pass a business's
-- website address, and the account must be able to add it later if the tag did not.
--
-- 1. `tenants.business_domain` — the workspace's own business domain, canonical hostname only
--    (`acme.com`), normalised by every door that writes it (business_domain.rs — ONE normaliser).
--    Empty string = "not set yet": the wizard asks for it, the account settings screen offers a
--    Business domain field, and the welcome/first-sign-in text says where.
-- 2. The default onboarding questionnaire gains a **business domain** question (key
--    `business_domain`, type url, OPTIONAL so it never blocks activation, maps_to
--    `business.business_domain`). It is added to the platform-default PUBLISHED version, which is
--    the version every customer sees (no workspace has published a form of its own — measured
--    2026-12-14: 1 workspace form, 0 published).
-- 3. The global `welcome` default mail names where the business domain can be added.
--
-- RLS: onboarding_questions is FORCEd with tenant_isolation + a SELECT-only platform_default
-- policy, so the seed below runs in the SERVICE scope (app.service = 'on'), never as a tenant.

ALTER TABLE tenants ADD COLUMN IF NOT EXISTS business_domain text NOT NULL DEFAULT '';

COMMENT ON COLUMN tenants.business_domain IS
  'The business''s own website address as one canonical hostname (no scheme, no www., lowercase). Empty = not set yet.';

-- The platform-default published questionnaire (000087 seeds it at 0f0f0f0f-…-0002). The seed runs
-- in the SERVICE scope: RLS is FORCED on onboarding_questions and a tenant_id-NULL row is only
-- writable there.
SELECT set_config('app.service', 'on', true);

INSERT INTO onboarding_questions
    (id, form_version_id, tenant_id, key, label, help_text, type, options, required, position,
     validation, conditional, maps_to, is_active)
SELECT '0f0f0f0f-0000-4000-8000-000000000108',
       v.id,
       NULL,
       'business_domain',
       'Business domain',
       'Your business website address, for example yourbusiness.com. Optional — you can add it any time on Profile → Business domain.',
       'url',
       '[]'::jsonb,
       false,
       COALESCE((SELECT MAX(position) + 1 FROM onboarding_questions q WHERE q.form_version_id = v.id), 0),
       NULL,
       NULL,
       'business.business_domain',
       true
FROM onboarding_form_versions v
JOIN onboarding_forms f ON f.id = v.form_id
WHERE f.tenant_id IS NULL
  AND v.status = 'published'
  AND NOT EXISTS (
      SELECT 1 FROM onboarding_questions q
      WHERE q.form_version_id = v.id AND q.key = 'business_domain'
  );

-- A customer form copied from the default BEFORE this migration (workspace draft) keeps its own
-- rows; nothing to backfill — no workspace has a published version.
UPDATE email_templates
   SET body = replace(
           body,
           'Your account has been created successfully.',
           'Your account has been created successfully.

Add your business domain (your website address, for example yourbusiness.com) in Business setup, or any time on Profile → Business domain in your console.'
       ),
       updated_at = NOW()
 WHERE template_type = 'welcome'
   AND is_default = true
   AND body LIKE '%Your account has been created successfully.%'
   AND body NOT LIKE '%Business domain%';
