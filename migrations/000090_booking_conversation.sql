-- 000090_booking_conversation.sql
-- REAL BOOKING SLOTS IN THE TEXT CONVERSATION — kanban t_1c2d2314 (David 2026-12-09).
--
-- David: "the bot should have a conversation like a human: ask what day, then come back with
-- available times instead of saying go to this link."
--
-- CoreSwift already answers the two questions this needs, per calendar slug:
--   * GET  /api/public/booking/c/{slug}/availability?from=&to=&w=   (public, no key) — the openings,
--          plus `synced` which says whether availability could be verified against the owner's
--          connected calendar. An unmirrored calendar can double-book, so a caller must not promise
--          a time while `synced` is false.
--   * POST /api/external/bookings  (the workspace's own personal API key) — books the slot or
--          refuses it ("that time is not offered"), idempotent on `external_ref`.
--   * GET  /api/external/calendars (same key) — the catalogue the picker shows: id, name, slug,
--          timezone, duration and the customer-facing booking URL.
--
-- This migration adds the two places MissedCall has to keep state:
--
--   1. `campaigns.coreswift_calendar_*` — the calendar a campaign books into. Per CAMPAIGN, not per
--      account, because one business has several services with their own hours (David's rule on this
--      card). The picker is a dropdown fed by /api/external/calendars; the slug is never free text.
--      All five columns are NULLABLE: a workspace that has not chosen a calendar stays exactly in
--      today's link-only behaviour.
--
--   2. `booking_conversations` — one row per (workspace, phone): which day was asked for, the (at
--      most three) slots that were OFFERED, which of them was chosen, and the CoreSwift booking id
--      once CoreSwift has recorded it. Storing the offered slots is what makes "did the buyer pick a
--      time we actually offered?" a database check rather than a guess — a reply can never confirm a
--      slot CoreSwift did not record.
--
-- The workspace-level default lives in `tenant_settings` under key 'coreswift_booking' (JSON), so no
-- schema is needed for it: {"calendar_id","calendar_slug","calendar_name","calendar_tz",
-- "workspace_slug","booking_url"}.
--
-- Measured before writing (live, 2026-12-10 11:20 UTC): campaigns holds 0 rows in this database, so
-- the ALTER TABLE adds nullable columns to an empty table and rewrites nothing. booking_conversations
-- does not exist (checked: information_schema.tables).

ALTER TABLE campaigns
    ADD COLUMN IF NOT EXISTS coreswift_calendar_id   uuid,
    ADD COLUMN IF NOT EXISTS coreswift_calendar_slug text,
    ADD COLUMN IF NOT EXISTS coreswift_calendar_name text,
    ADD COLUMN IF NOT EXISTS coreswift_calendar_tz   text,
    ADD COLUMN IF NOT EXISTS coreswift_booking_url   text;

CREATE TABLE IF NOT EXISTS booking_conversations (
    id                uuid PRIMARY KEY,
    tenant_id         uuid NOT NULL REFERENCES tenants(id) ON DELETE CASCADE,
    -- The number as the carrier presents it, and the 10-digit form the rest of the app matches on.
    phone             text NOT NULL,
    phone_normalized  text NOT NULL,
    campaign_id       uuid REFERENCES campaigns(id) ON DELETE SET NULL,
    -- The calendar this conversation commits to. Copied at start, so a later settings change cannot
    -- move a conversation that is mid-flight to a different service's calendar.
    calendar_slug     text NOT NULL,
    calendar_name     text,
    calendar_tz       text NOT NULL DEFAULT 'America/New_York',
    booking_url       text,
    -- awaiting_day -> awaiting_slot -> booked | closed
    state             text NOT NULL DEFAULT 'awaiting_day',
    requested_date    date,
    -- What we SAID we have. A choice must match one of these before CoreSwift is asked to book it.
    offered_slots     timestamptz[] NOT NULL DEFAULT '{}',
    offered_labels    text[] NOT NULL DEFAULT '{}',
    offered_at        timestamptz,
    -- How many times we have re-asked without progress. One re-ask, then the link (card rule 3).
    asks              integer NOT NULL DEFAULT 0,
    -- The idempotency key presented to CoreSwift: survives a retry without booking twice.
    external_ref      text NOT NULL,
    lead_id           uuid REFERENCES leads(id) ON DELETE SET NULL,
    coreswift_booking_id uuid,
    coreswift_order_id   uuid,
    booked_start      timestamptz,
    last_error        text,
    created_at        timestamptz NOT NULL DEFAULT now(),
    updated_at        timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT booking_conversations_state_check
        CHECK (state IN ('awaiting_day', 'awaiting_slot', 'booked', 'closed')),
    -- ONE conversation per number per workspace: a second inbound either continues this one or
    -- resets it, never forks a parallel booking.
    CONSTRAINT booking_conversations_phone_key UNIQUE (tenant_id, phone_normalized)
);

CREATE INDEX IF NOT EXISTS booking_conversations_recent_idx
    ON booking_conversations (tenant_id, updated_at DESC);

-- Fleet tenant isolation, identical to every other tenant table in this app (ENABLE + FORCE, role
-- `app_mcr` does not own the table and has no BYPASSRLS, so the policy is the enforcement).
ALTER TABLE booking_conversations ENABLE ROW LEVEL SECURITY;
ALTER TABLE booking_conversations FORCE ROW LEVEL SECURITY;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_policies
         WHERE schemaname = 'public'
           AND tablename = 'booking_conversations'
           AND policyname = 'tenant_isolation'
    ) THEN
        CREATE POLICY tenant_isolation ON booking_conversations
            USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid
                   OR current_setting('app.service', true) = 'on')
            WITH CHECK (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid
                   OR current_setting('app.service', true) = 'on');
    END IF;
END $$;

-- The app connects as `app_mcr` (not the owner), so it needs its own grants.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'app_mcr') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON booking_conversations TO app_mcr;
    END IF;
END $$;
