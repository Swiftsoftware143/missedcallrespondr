-- 000100_affiliate_provision_receiver.sql — the affiliate provisioning receiver (kanban t_c5bfbb0a).
--
-- Target-side half of the affiliate blueprint: `POST /api/internal/provision` creates (or
-- attributes) a free account for a customer a partner referred. Contract:
-- /opt/swift/docs/affiliate-target-side-contract-20261211.md §"Behaviour".
--
-- ATTRIBUTION LIVES ON THE ACCOUNT (the `tenants` row), write-once — never on a user row. One
-- address is one account here and an account has several users, so a per-user column would lose the
-- attribution the moment a teammate is invited. "Write-once" is enforced by every writer passing the
-- same `WHERE referred_by_affiliate_id IS NULL` guard: first touch wins and is never overwritten.
ALTER TABLE tenants ADD COLUMN IF NOT EXISTS referred_by_affiliate_id uuid;

-- The checkout reads it at charge time; a partial index keeps that lookup off a full scan as the
-- table grows. Only attributed accounts are indexed.
CREATE INDEX IF NOT EXISTS idx_tenants_referred_by_affiliate
    ON tenants (referred_by_affiliate_id)
    WHERE referred_by_affiliate_id IS NOT NULL;

-- IDEMPOTENCY: the flagship retries an outbox event after a timeout, so the SAME event id must never
-- mint a second account. The primary key IS the guard: an insert that conflicts means "already done".
CREATE TABLE IF NOT EXISTS processed_provisioning_events (
    event_id    text PRIMARY KEY,
    app         text NOT NULL,
    status      text NOT NULL,
    email       text,
    tenant_id   uuid,
    created_at  timestamptz NOT NULL DEFAULT now()
);

-- The app role owns no table and writes every row through it: without this GRANT the receiver's
-- own idempotency insert fails 42501 while the migration itself succeeds (the runner connects as
-- the owner). Same pattern as 000079 / 000086.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_mcr') THEN
        EXECUTE 'GRANT SELECT, INSERT, UPDATE, DELETE ON public.processed_provisioning_events TO app_mcr';
    END IF;
END $$;

-- THE SINGLE-USE SETUP TOKEN: `password_resets` already backs the reset flow and carries a `used`
-- boolean (the column stores a DIGEST — `security::reset_token::hash` — never the mailed value). The
-- contract asks for a `used_at` stamp so "when was this consumed" is a fact rather than an
-- inference; added here (it did not exist), and `auth::handlers::reset_password` now stamps it in
-- the same transaction that writes the password hash.
ALTER TABLE password_resets ADD COLUMN IF NOT EXISTS used_at timestamptz;
