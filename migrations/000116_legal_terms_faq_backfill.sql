-- 000116_legal_terms_faq_backfill.sql — backfill the pre-populated FAQ into any 'Terms & Rules'
-- banner whose FAQ list is still empty (fleet standard 2026-12-15, bus seq 6177; kanban
-- t_1ef80c10).
--
-- WHY. 000115 renamed each account's own `campaign_rules` row to `terms_manual`, preserving the
-- text the account had written — those renamed rows carry `faqs = '[]'`. The standard says the
-- banner holds BOTH the terms text and the FAQ Q&A list, and every account starts pre-populated
-- (override -> account default -> sample). This puts the sample FAQ into any type banner that
-- has none; an account's own FAQ is never touched, and a banner that already lists questions is
-- left alone.
--
-- IDEMPOTENT: the WHERE clause is only true for an empty FAQ, so a re-run changes nothing.
-- No jsonb column is added here (the column and its E1 exception live in 000115).

UPDATE legal_documents
   SET faqs = $faq$[
      {"q":"What is a Manual campaign?","a":"A one-off text you send yourself to a caller who missed your call. Nothing is scheduled and no sequence is sent."},
      {"q":"Will the caller get more than one text?","a":"No. A Manual campaign sends one reply unless the caller gets back in touch with you."},
      {"q":"How does a caller opt out?","a":"They reply STOP and no further texts are sent to that number."}
    ]$faq$::jsonb,
       updated_at = now()
 WHERE doc_key = 'terms_manual'
   AND (faqs IS NULL OR faqs = '[]'::jsonb);

UPDATE legal_documents
   SET faqs = $faq$[
      {"q":"What is a Drip campaign?","a":"A scheduled sequence of texts that follows up with a caller over several days."},
      {"q":"How often will a caller hear from us?","a":"As often as the schedule on the campaign says. Message frequency varies by campaign."},
      {"q":"How does a caller stop the texts?","a":"They reply STOP and every scheduled message to that number stops."}
    ]$faq$::jsonb,
       updated_at = now()
 WHERE doc_key = 'terms_drip'
   AND (faqs IS NULL OR faqs = '[]'::jsonb);

UPDATE legal_documents
   SET faqs = $faq$[
      {"q":"What is a Blast campaign?","a":"One message sent to a whole list at the same time."},
      {"q":"How many texts will a contact receive?","a":"One per blast. The account decides how many blasts it runs."},
      {"q":"How does a contact opt out?","a":"They reply STOP and that number is removed from future blasts."}
    ]$faq$::jsonb,
       updated_at = now()
 WHERE doc_key = 'terms_blast'
   AND (faqs IS NULL OR faqs = '[]'::jsonb);
