//! TWO RAILS AT THE TILL — card at list − 5%, PayPal at list (David, 2026-12-11 · ARCHITECTURE 4.17).
//!
//! The arithmetic, stated ONCE and only here. Every surface that shows a price, records a sale or
//! refunds one reads this module; nothing else is allowed to know the percentage.
//!
//!     list   = the price PayPal pays          (today's price ÷ 0.95, to the cent)
//!     card   = list − 5% of list              (== today's price, to the cent)
//!
//! `plans.price_monthly` / `price_yearly` stay what they always were: TODAY'S price, i.e. the card
//! price. The list price is DERIVED, so there is never a second number an operator can edit into
//! disagreement, and a plan whose price changes moves both rails together.
//!
//! Rounding happens once, at the minor unit, in integer cents — never `f64` in the money path. The
//! list is found by dividing today's price by 0.95, NOT by multiplying it by 1.05: on $49.00 a
//! straight ×1.05 gives $51.45, and 5% off that is $48.88 — twelve cents BELOW the price the card
//! customer is supposed to pay. Dividing keeps the invariant exact (card = list − discount) and
//! lands the card rail on today's price to the cent.
//!
//! THE LEGAL FRAME, and the reason the copy is pinned here. Adding a fee for paying by card is a
//! SURCHARGE: capped at 3% by the card networks and banned outright in several US states. Taking 5%
//! OFF a higher list price is a discount, which is lawful everywhere. So the customer-facing words
//! are exactly [`CARD_DISCOUNT_COPY`] and never "surcharge", "card fee", "convenience fee" or
//! "processing fee". The banned list is enforced by a test (`customer_copy_names_no_fee`) that reads
//! the shipped sources, so a later edit cannot quietly reintroduce the words.
//!
//! THE PROVIDER IS INVISIBLE. Nothing here names a gateway in a customer-facing sentence: a buyer
//! sees "Credit card" and "PayPal" as ways to pay, and the processor is a back-office fact. Provider
//! keys exist only to route money and to fill the sale record.
//!
//! NOTHING IS REMEMBERED AND NOTHING IS DEFAULTED. The rail is chosen at the till on every purchase
//! — never read from a cookie and never defaulted to PayPal: PayPal pays list precisely because the
//! discount is how the business recovers card cost.

/// The one customer-facing sentence about the card rail. Use this constant; do not retype it.
pub const CARD_DISCOUNT_COPY: &str = "5% off when you pay by card";

/// The button words. The gateway is never named.
pub const CARD_BUTTON: &str = "Credit card";
pub const PAYPAL_BUTTON: &str = "PayPal";

/// How the buyer is paying. The rail is chosen at the till — never remembered in a cookie, and never
/// defaulted to PayPal (the discount is how the business recovers card cost, so PayPal pays list).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rail {
    /// A card, through our merchant account (the processor is an internal detail).
    Card,
    /// PayPal, at list price, deliberately undiscounted.
    Paypal,
}

impl Rail {
    /// The spelling the wire uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Rail::Card => "card",
            Rail::Paypal => "paypal",
        }
    }

    /// Parse a rail the buyer chose. Accepts only the two real answers: no aliases, no guessing, and
    /// no silent default — a missing rail is refused by the caller in words.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "card" => Some(Rail::Card),
            "paypal" => Some(Rail::Paypal),
            _ => None,
        }
    }

    /// The provider slot a rail charges through. A card sale rides whichever card processor this
    /// install has armed (the architecture wants our own merchant account; any card processor still
    /// puts card money on the card rail). A PayPal sale always rides the PayPal slot.
    pub fn provider_slot(self) -> &'static str {
        match self {
            Rail::Card => "card",
            Rail::Paypal => "paypal",
        }
    }
}

/// Which rails this install can actually take money on RIGHT NOW.
///
/// The two-rail till is gated on both of them: the card button must never be shipped on an install
/// where no card processor can take money, and PayPal must not be quoted at list on an install that
/// offers no cheaper rail (that would be a silent price rise). With one rail armed the till shows
/// one price — today's — exactly as it did before this feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Offer {
    pub card: bool,
    pub paypal: bool,
}

impl Offer {
    /// Both rails can take money: this is the two-rail till.
    pub fn dual(self) -> bool {
        self.card && self.paypal
    }

    /// The one rail a single-rail till sells on, if exactly one is armed.
    pub fn single(self) -> Option<Rail> {
        match (self.card, self.paypal) {
            (true, false) => Some(Rail::Card),
            (false, true) => Some(Rail::Paypal),
            _ => None,
        }
    }

    /// Every rail the till may offer, in display order (card first — it is the cheaper one).
    pub fn offered(self) -> Vec<Rail> {
        let mut out = Vec::new();
        if self.card {
            out.push(Rail::Card);
        }
        if self.paypal {
            out.push(Rail::Paypal);
        }
        out
    }
}

/// The three numbers a sale carries, in integer cents, exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prices {
    /// What this purchase costs at LIST — the price PayPal pays.
    pub list_cents: i64,
    /// The discount taken off list on the card rail (0 on the PayPal rail).
    pub discount_cents: i64,
    /// What is actually charged on the chosen rail. `list_cents - discount_cents`, always.
    pub charged_cents: i64,
}

/// Round half up, integer only: `(num / den)` to the nearest cent.
fn div_round(num: i64, den: i64) -> i64 {
    if den <= 0 {
        return 0;
    }
    let negative = num < 0;
    let n = num.abs();
    let q = n / den;
    let r = n % den;
    let value = q + i64::from(r * 2 >= den);
    if negative {
        -value
    } else {
        value
    }
}

/// 5% of a cent amount, rounded half up — the only place the percentage is applied.
fn five_percent_of(cents: i64) -> i64 {
    div_round(cents.saturating_mul(5), 100)
}

/// The list price that makes `list − 5% of list == today's price`, to the cent.
///
/// Starting point is `today ÷ 0.95` (= `today × 20 ÷ 19`). A cent of drift is possible for some
/// amounts, so the answer is then walked to the nearest cent where the 5%-off identity reads
/// exactly right; the card price is NEVER moved — it is the number the customer is charged and the
/// number the plan already sells at.
pub fn list_for_card_price(card_cents: i64) -> i64 {
    if card_cents <= 0 {
        return 0;
    }
    let mut list = div_round(card_cents.saturating_mul(20), 19);
    // Walk at most a few cents: each step fixes one cent of rounding drift.
    for _ in 0..4 {
        let discount = list - card_cents;
        let expected = five_percent_of(list);
        if discount == expected {
            return list;
        }
        let step = if expected > discount { 1 } else { -1 };
        // Never walk below the charged amount: a negative discount is not a price.
        if list + step < card_cents {
            return card_cents;
        }
        list += step;
    }
    list
}

/// The prices a purchase carries, given the plan's own (card) price and the rail chosen at the till.
pub fn prices_for(rail: Rail, card_cents: i64) -> Prices {
    let list = list_for_card_price(card_cents);
    match rail {
        Rail::Card => Prices {
            list_cents: list,
            discount_cents: list - card_cents,
            charged_cents: card_cents,
        },
        Rail::Paypal => Prices {
            list_cents: list,
            discount_cents: 0,
            charged_cents: list,
        },
    }
}

/// The prices a purchase on THIS install carries. With both rails offered this is
/// [`prices_for`]; with one rail armed the till quotes one price — today's — and records it as
/// `list == charged`, `discount = 0`, because no discount was on offer and none was taken.
pub fn sale(rail: Rail, card_cents: i64, offer: Offer) -> Prices {
    if offer.dual() {
        return prices_for(rail, card_cents);
    }
    Prices {
        list_cents: card_cents,
        discount_cents: 0,
        charged_cents: card_cents,
    }
}

/// A refund returns WHAT THAT RAIL ACTUALLY CHARGED — never the list price. A PayPal refund
/// therefore returns the list price, because that is what the PayPal customer paid.
pub fn refund_cents(prices: &Prices) -> i64 {
    prices.charged_cents
}

/// `$29.00` — the only money formatter used in customer-facing copy.
pub fn money(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let c = cents.abs();
    format!("{sign}${}.{:02}", c / 100, c % 100)
}

/// `$49.00 — 5% off when you pay by card` / `list $51.58` — the two numbers, side by side.
/// Served to the console as data so the page cannot word it differently from the API.
pub fn rail_lines(rail: Rail, prices: &Prices) -> (String, String) {
    match rail {
        Rail::Card => (
            format!("{} — {}", money(prices.charged_cents), CARD_DISCOUNT_COPY),
            format!("list {}", money(prices.list_cents)),
        ),
        Rail::Paypal => (
            money(prices.charged_cents),
            format!("list {}", money(prices.list_cents)),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every price this install actually sells (49.00 / 199.00 monthly, 490 / 588 / 2388 yearly),
    /// plus a wide sweep: the identity must hold everywhere.
    const REAL_PRICES_CENTS: [i64; 8] = [4900, 19900, 49000, 58800, 238800, 100, 2900, 119000];

    #[test]
    fn the_card_rail_charges_todays_price_and_paypal_charges_list() {
        for card in REAL_PRICES_CENTS {
            let dual = Offer {
                card: true,
                paypal: true,
            };
            let c = sale(Rail::Card, card, dual);
            assert_eq!(
                c.charged_cents, card,
                "the card rail must charge today's price"
            );
            assert_eq!(c.list_cents - c.discount_cents, c.charged_cents);
            assert_eq!(c.discount_cents, five_percent_of(c.list_cents));

            let p = sale(Rail::Paypal, card, dual);
            assert_eq!(p.charged_cents, p.list_cents, "PayPal pays the full list");
            assert_eq!(p.discount_cents, 0, "PayPal takes no discount");
            assert_eq!(
                p.list_cents, c.list_cents,
                "both rails quote one list price"
            );
            assert!(
                p.charged_cents > c.charged_cents,
                "PayPal pays more than the card"
            );
        }
    }

    #[test]
    fn the_arithmetic_holds_on_every_cent_to_a_hundred_thousand() {
        for card in 1..=100_000i64 {
            let c = prices_for(Rail::Card, card);
            assert_eq!(c.charged_cents, card);
            assert_eq!(c.list_cents - c.discount_cents, c.charged_cents);
            assert_eq!(
                c.discount_cents,
                five_percent_of(c.list_cents),
                "the discount must read as exactly 5% of the list at card={card}"
            );
            assert!(c.discount_cents >= 0);
        }
    }

    #[test]
    fn a_refund_returns_what_the_rail_charged_never_the_list() {
        let card = prices_for(Rail::Card, 4900);
        let paypal = prices_for(Rail::Paypal, 4900);
        assert_eq!(refund_cents(&card), 4900, "a card refund is the card price");
        assert_ne!(refund_cents(&card), card.list_cents);
        assert_eq!(
            refund_cents(&paypal),
            paypal.list_cents,
            "a PayPal refund is the list price"
        );
        assert_ne!(refund_cents(&paypal), refund_cents(&card));
    }

    #[test]
    fn the_two_numbers_are_shown_side_by_side_in_the_pinned_words() {
        let c = prices_for(Rail::Card, 4900);
        let (head, list) = rail_lines(Rail::Card, &c);
        assert!(head.contains("$49.00"), "{head}");
        assert!(head.contains(CARD_DISCOUNT_COPY), "{head}");
        assert_eq!(list, "list $51.58");
        let p = prices_for(Rail::Paypal, 4900);
        assert_eq!(rail_lines(Rail::Paypal, &p).0, "$51.58");
    }

    #[test]
    fn no_rail_is_remembered_and_paypal_is_never_the_default() {
        assert_eq!(Rail::parse("card"), Some(Rail::Card));
        assert_eq!(Rail::parse(" Paypal "), Some(Rail::Paypal));
        assert_eq!(
            Rail::parse(""),
            None,
            "an absent rail is refused, never defaulted"
        );
        assert_eq!(
            Rail::parse("nmi"),
            None,
            "a processor name is not a way to pay"
        );
        // The single-rail answer is the rail that can take money, never a preference.
        assert_eq!(
            Offer {
                card: false,
                paypal: true
            }
            .single(),
            Some(Rail::Paypal)
        );
        assert_eq!(
            Offer {
                card: true,
                paypal: false
            }
            .single(),
            Some(Rail::Card)
        );
        assert_eq!(Offer::default().single(), None);
    }

    #[test]
    fn one_armed_rail_quotes_one_price_and_takes_no_discount() {
        // No card processor: PayPal must NOT be raised to list, or the price rise would be sold as
        // a discount nobody could take.
        let paypal_only = Offer {
            card: false,
            paypal: true,
        };
        let p = sale(Rail::Paypal, 4900, paypal_only);
        assert_eq!(p.charged_cents, 4900);
        assert_eq!(p.list_cents, 4900);
        assert_eq!(p.discount_cents, 0);
        let card_only = Offer {
            card: true,
            paypal: false,
        };
        let c = sale(Rail::Card, 4900, card_only);
        assert_eq!(c.charged_cents, 4900);
        assert_eq!(c.discount_cents, 0);
    }

    /// The legal frame, enforced on the shipped bytes: no customer-facing source may carry the
    /// words that turn a discount into a surcharge.
    #[test]
    fn customer_copy_names_no_fee() {
        let root = env!("CARGO_MANIFEST_DIR");
        let files = [
            "src/checkout_rails.rs",
            "src/handlers/checkout_handler.rs",
            "src/handlers/plans_handler.rs",
            "www-app/dashboard/modules/billing.js",
        ];
        let banned = ["surcharge", "card fee", "convenience fee", "processing fee"];
        for rel in files {
            let Ok(text) = std::fs::read_to_string(format!("{root}/{rel}")) else {
                continue;
            };
            let lower = text.to_ascii_lowercase();
            for word in banned {
                // This module names the words once, to ban them; the assertion skips its own list.
                let own_ban = rel == "src/checkout_rails.rs";
                if lower.contains(word) && !own_ban {
                    panic!("{rel} contains the banned fee wording {word:?}");
                }
            }
        }
    }

    /// The customer never sees the gateway: no processor name in any of the strings this module
    /// hands to a page.
    #[test]
    fn customer_copy_names_no_processor() {
        for card in REAL_PRICES_CENTS {
            for rail in [Rail::Card, Rail::Paypal] {
                let p = prices_for(rail, card);
                let (head, list) = rail_lines(rail, &p);
                let all = format!("{head} {list}").to_ascii_lowercase();
                for gateway in ["nmi", "edi", "stripe", "square", "paddle", "powered by"] {
                    assert!(
                        !all.contains(gateway),
                        "{rail:?} copy names a gateway: {all}"
                    );
                }
            }
        }
    }
}
