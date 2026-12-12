-- TWO RAILS AT THE TILL — the sale record carries the rail, the list price and the discount
-- (David, 2026-12-11 · ARCHITECTURE 4.17). See src/checkout_rails.rs for the arithmetic.
--
-- `amount` stays WHAT WAS CHARGED on the rail the buyer chose (it always meant that). These three
-- columns make a sale reconcilable after the fact: "what did this PayPal customer pay, and why" is
-- answered by (rail, list_amount, discount_amount, amount) without re-deriving a percentage later.
--
-- The columns are nullable on purpose: a historical row written before this migration has no rail
-- of its own, and inventing one in code (`DEFAULT 'card'`) would silently mis-attribute it. The
-- backfill below assigns the only thing the old rows actually prove — the provider they rode.
ALTER TABLE checkout_sessions
    ADD COLUMN IF NOT EXISTS rail            varchar(16),
    ADD COLUMN IF NOT EXISTS list_amount     numeric(12,2),
    ADD COLUMN IF NOT EXISTS discount_amount numeric(12,2);

COMMENT ON COLUMN checkout_sessions.rail IS
    'Way the buyer paid: card | paypal. Never remembered between purchases; chosen at the till.';
COMMENT ON COLUMN checkout_sessions.list_amount IS
    'List price for this sale (what PayPal pays). Equals amount - discount_amount.';
COMMENT ON COLUMN checkout_sessions.discount_amount IS
    'Discount taken off list (5% off on the card rail when two rails are offered, else 0).';

-- Backfill: a session that rode the PayPal provider is a PayPal sale; every other provider is a
-- card sale. Old rows were charged one price with no discount on offer, so list_amount = amount.
UPDATE checkout_sessions
   SET rail = CASE WHEN provider_type = 'paypal' THEN 'paypal' ELSE 'card' END
 WHERE rail IS NULL;

UPDATE checkout_sessions
   SET list_amount = amount
 WHERE list_amount IS NULL;

UPDATE checkout_sessions
   SET discount_amount = COALESCE(list_amount, amount) - amount
 WHERE discount_amount IS NULL;

-- A discount can never be negative (that would be a price ABOVE list) and the three numbers must
-- always add up. Both are refused at write time, not discovered at reconciliation.
ALTER TABLE checkout_sessions
    ADD CONSTRAINT checkout_sessions_discount_not_negative
        CHECK (discount_amount IS NULL OR discount_amount >= 0),
    ADD CONSTRAINT checkout_sessions_amounts_add_up
        CHECK (
            list_amount IS NULL
            OR discount_amount IS NULL
            OR list_amount - discount_amount = amount
        );

CREATE INDEX IF NOT EXISTS idx_checkout_sessions_rail
    ON checkout_sessions (rail, created_at DESC);
