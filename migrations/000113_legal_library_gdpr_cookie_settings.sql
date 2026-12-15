-- 000113_legal_library_gdpr_cookie_settings.sql — Legal Library additions (CEO approval bus seq
-- 6140, David 2026-12-15, kanban t_7869cb8e).
--
-- WHY. The approved Legal Library contract carries six shipped doc kinds — campaign_rules,
-- privacy_policy, sms_voice_terms, affiliate_disclosure, gdpr, cookie_settings — plus the opt-in
-- acknowledgement line, and `doc_key` stays FREE TEXT so a new kind is a row, never an enum
-- migration. Two things changed from 000112:
--   1. `meta` (jsonb, default '{}') — structured settings for a doc kind that is settings and not
--      only prose. `cookie_settings` carries banner_text, categories, retention_wording,
--      erasure_wording and dpo_contact there; prose-only documents keep {}.
--   2. the seeded doc_key `sms_terms` is renamed to `sms_voice_terms` (the approved key name).
--      The per-campaign override COLUMN keeps its name `legal_override_sms_terms` (internal DB
--      name; the key maps to it in src/handlers/legal_handler.rs), so no override value moves.
--
-- IDEMPOTENT: ADD COLUMN IF NOT EXISTS; the rename only touches rows still carrying the old key
-- and only when the account has no row under the new key yet.

ALTER TABLE legal_documents
    ADD COLUMN IF NOT EXISTS meta jsonb NOT NULL DEFAULT '{}'::jsonb;

COMMENT ON COLUMN legal_documents.meta IS
    'Structured settings for a document kind that carries settings (cookie_settings: banner_text, '
    'categories, retention_wording, erasure_wording, dpo_contact). Empty object for prose-only '
    'documents. kanban t_7869cb8e.';

UPDATE legal_documents d
   SET doc_key = 'sms_voice_terms', updated_at = now()
 WHERE d.doc_key = 'sms_terms'
   AND NOT EXISTS (
       SELECT 1 FROM legal_documents x
        WHERE x.tenant_id = d.tenant_id AND x.doc_key = 'sms_voice_terms'
   );

COMMENT ON COLUMN legal_documents.doc_key IS
    'Free-text document kind (campaign_rules, privacy_policy, sms_voice_terms, affiliate_disclosure, '
    'gdpr, cookie_settings …). Lowercase; a new kind is a new key, never a migration.';
