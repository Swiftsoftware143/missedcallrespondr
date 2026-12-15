-- 000115_legal_terms_by_type.sql — 'Terms & Rules' banner PER CAMPAIGN TYPE, the FAQ inside the
-- SAME banner, merge fields resolved at runtime (David fleet standard 2026-12-15, bus seq 6177 /
-- prime seq 6174; kanban t_1ef80c10).
--
-- WHY THIS FILE. The legal library is keyed by TYPE, never by item. The type axis this app ships
-- is the campaign kind (`campaigns.kind`): manual, drip, blast. Each kind therefore has ONE
-- "Terms & Rules" banner — the terms text AND the FAQ Q&A list live inside that one row
-- (`legal_documents.faqs`). Two manual campaigns share the same terms because the count of
-- callers does not change the terms. NOT one banner per campaign, NOT loose FAQ rows.
--
-- The account-wide documents (privacy_policy, sms_voice_terms, affiliate_disclosure, gdpr,
-- cookie_settings) are unchanged: they are not tied to a campaign type.
--
-- MERGE FIELDS. The stored text carries tokens resolved at RUNTIME, in the order surface override
-- (campaigns.legal_override_campaign_rules) -> account default (this row) -> built-in sample:
--   {{business_name}}  the account's workspace / business name
--   {{terms}}          a campaign or message stores this TOKEN, never a pasted copy; the server
--   {{legal}}            swaps in the resolved Terms & Rules banner ({{terms}} = the terms text,
--                        {{legal}} = the terms text + the FAQ list) at render time
--
-- FEES ARE DATA — not applicable in this app, with proof: MissedCall Respondr has no rewards,
-- no points and no fee column (no reward/loyalty table exists and the schema census shows none),
-- so field 4 of the standard has no row to live on here. The retired campaign_rules text carried
-- no fee figure either.
--
-- Retires `campaign_rules`: the account's own text is moved to `terms_manual` (the account's
-- first type banner) so nothing an account wrote is lost. Accounts without one get the
-- pre-populated sample below.
--
-- IDEMPOTENT: ADD COLUMN IF NOT EXISTS / guarded rename / ON CONFLICT DO NOTHING.
--
-- jsonb-exception: legal_documents.faqs — the FAQ Q&A list that lives INSIDE the Terms & Rules
-- banner (ordered {"q","a"} pairs). It is structured content owned by the document row and
-- validated in one place (legal_handler::clean_faqs: array of {q,a} strings, per-answer and
-- whole-list caps), so a typed table would split one banner into two and freeze the FAQ shape per
-- document kind that the free-text doc_key design deliberately leaves open.

ALTER TABLE legal_documents
    ADD COLUMN IF NOT EXISTS faqs jsonb NOT NULL DEFAULT '[]'::jsonb;

COMMENT ON COLUMN legal_documents.faqs IS
    'FAQ Q&A list stored INSIDE the same "Terms & Rules" banner: [{"q": "...", "a": "..."}]. '
    'Terms and FAQ are per TYPE (doc_key = terms_<campaign kind>), never per item '
    '(migration 000115, kanban t_1ef80c10).';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
         WHERE conname = 'legal_documents_faqs_is_array'
           AND conrelid = 'legal_documents'::regclass
    ) THEN
        ALTER TABLE legal_documents
            ADD CONSTRAINT legal_documents_faqs_is_array
            CHECK (jsonb_typeof(faqs) = 'array');
    END IF;
END $$;

COMMENT ON COLUMN legal_documents.doc_key IS
    'Free-text document kind. One "Terms & Rules" banner per campaign type: terms_manual, '
    'terms_drip, terms_blast. Account-wide kinds: privacy_policy, sms_voice_terms, '
    'affiliate_disclosure, gdpr, cookie_settings. Lowercase; a new kind is a new key, never a '
    'migration.';

-- The account's own campaign_rules text becomes its Manual-campaign Terms & Rules banner.
UPDATE legal_documents d
   SET doc_key = 'terms_manual', updated_at = now()
 WHERE d.doc_key = 'campaign_rules'
   AND NOT EXISTS (
       SELECT 1 FROM legal_documents x
        WHERE x.tenant_id = d.tenant_id AND x.doc_key = 'terms_manual'
   );

-- Pre-populate one 'Terms & Rules' banner per campaign type for every account that has none.
-- ON CONFLICT DO NOTHING: an account's own text is never overwritten.
INSERT INTO legal_documents
    (tenant_id, doc_key, title, body, ack_line, faqs, version, created_at, updated_at)
SELECT t.id, s.doc_key, s.title, s.body, NULL, s.faqs::jsonb, 1, now(), now()
  FROM tenants t
 CROSS JOIN (VALUES
  (
    'terms_manual',
    'Manual campaigns — Terms & Rules',
    $doc$These Terms & Rules apply to every Manual campaign run by {{business_name}}. A Manual campaign is a one-off reply to a caller you answer yourself: the number of callers, or the size of the job, never changes these terms.

Message and data rates may apply. Reply STOP to opt out of texts at any time, HELP for help. Consent to receive texts is not a condition of purchase.$doc$,
    $faq$[
      {"q":"What is a Manual campaign?","a":"A one-off text you send yourself to a caller who missed your call. Nothing is scheduled and no sequence is sent."},
      {"q":"Will the caller get more than one text?","a":"No. A Manual campaign sends one reply unless the caller gets back in touch with you."},
      {"q":"How does a caller opt out?","a":"They reply STOP and no further texts are sent to that number."}
    ]$faq$
  ),
  (
    'terms_drip',
    'Drip campaigns — Terms & Rules',
    $doc$These Terms & Rules apply to every Drip campaign run by {{business_name}}. A Drip campaign is a scheduled series of follow-up texts sent over several days; the number of messages and the timing are set on the campaign, not in these terms.

Message frequency varies with the schedule you set. Message and data rates may apply. Reply STOP to opt out of texts at any time, HELP for help. Consent to receive texts is not a condition of purchase.$doc$,
    $faq$[
      {"q":"What is a Drip campaign?","a":"A scheduled sequence of texts that follows up with a caller over several days."},
      {"q":"How often will a caller hear from us?","a":"As often as the schedule on the campaign says. Message frequency varies by campaign."},
      {"q":"How does a caller stop the texts?","a":"They reply STOP and every scheduled message to that number stops."}
    ]$faq$
  ),
  (
    'terms_blast',
    'Blast campaigns — Terms & Rules',
    $doc$These Terms & Rules apply to every Blast campaign run by {{business_name}}. A Blast campaign sends one message to a whole list at the same time; the size of the list never changes these terms.

Message frequency varies. Message and data rates may apply. Reply STOP to opt out of texts at any time, HELP for help. Consent to receive texts is not a condition of purchase.$doc$,
    $faq$[
      {"q":"What is a Blast campaign?","a":"One message sent to a whole list at the same time."},
      {"q":"How many texts will a contact receive?","a":"One per blast. The account decides how many blasts it runs."},
      {"q":"How does a contact opt out?","a":"They reply STOP and that number is removed from future blasts."}
    ]$faq$
  )
 ) AS s(doc_key, title, body, faqs)
ON CONFLICT (tenant_id, doc_key) DO NOTHING;
