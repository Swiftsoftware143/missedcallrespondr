-- 000104_affiliate_attribution_at.sql — attributed WHEN, not just by WHOM (kanban t_784354d0).
--
-- `tenants.referred_by_affiliate_id` already records the FIRST affiliate that touched an account,
-- write-once. What it cannot answer is WHEN that touch happened: `updated_at` moves every time
-- anything else on the tenant changes (a plan rename, a branding save), so it is not the referral
-- date and must not be reported as one. The affiliate promise is "first attribution wins, and it is
-- dated", so the date gets its own column.
--
-- Written by the same two statements that write the affiliate id, under the same
-- `WHERE referred_by_affiliate_id IS NULL` guard — so an account can gain a referral date exactly
-- once, in the same statement that gains the referral. Never updated afterwards, never cleared.
--
-- The backfill dates the rows that already exist: the write-once UPDATE always set `updated_at` to
-- the referral moment, so for attributed tenants `updated_at` IS the closest true date available.
-- It runs only where the column is still NULL, so a second apply cannot move a real date.

ALTER TABLE tenants ADD COLUMN IF NOT EXISTS referred_at TIMESTAMPTZ;

COMMENT ON COLUMN tenants.referred_at IS
    'When the first-touch affiliate attribution was recorded (kanban t_784354d0). Write-once with referred_by_affiliate_id: set by the provisioning receiver or the attribution attach path, never overwritten. NULL means the account has no attributable referral.';

UPDATE tenants
   SET referred_at = updated_at
 WHERE referred_by_affiliate_id IS NOT NULL
   AND referred_at IS NULL;
