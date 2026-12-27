-- 000125_drop_white_label.sql — remove the white-label plan flag from the live catalogue.
--
-- David 2026-12-27 ~3:05 PM EST (kanban t_79a51143): white label is DELETED from the code
-- altogether — no white-label plan, flag, price, tab, add-on or feature switch. The 16 voice +
-- texting capabilities become 15 (the crate's white_label module and its tables were removed in
-- migration 000124 / the same commit).
--
-- `plans.has_white_label` has existed since the baseline (000002_baseline_live_schema.sql) and the
-- Enterprise row carried it (has_white_label = true, features JSON contained "white_label", and
-- its description named white label). Historical migrations are NOT edited (David's rule): this
-- forward migration drops the column and removes the flag from the JSON and the description.
--
-- Idempotent: DROP COLUMN IF EXISTS, JSON updates guarded by the flag being present.

ALTER TABLE plans DROP COLUMN IF EXISTS has_white_label;

-- plans.features is a jsonb ARRAY on this schema; handle an object too so a future shape cannot
-- leave the flag behind.
UPDATE plans
SET features = features - 'white_label'
WHERE jsonb_typeof(features) = 'object' AND features ? 'white_label';

UPDATE plans
SET features = (
    SELECT COALESCE(jsonb_agg(x ORDER BY ord), '[]'::jsonb)
    FROM jsonb_array_elements(plans.features) WITH ORDINALITY AS t(x, ord)
    WHERE x <> '"white_label"'::jsonb
)
WHERE jsonb_typeof(features) = 'array' AND features ? 'white_label';

UPDATE plans
SET description = NULLIF(trim(replace(replace(description, ' · white label', ''), 'white label', '')), '')
WHERE description ILIKE '%white label%';
