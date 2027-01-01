//! The pre-sales DEMO LINE (Claude design df365616, David approved 2027-01-01, Muse seq 12645).
//!
//! What it is, in David's words: ONE demo number, the visitor picks a NICHE from FLIP CARDS
//! (Home Services first, a few other niches, then Generic / Other — Muse seq 12675), types the
//! last 4 digits of their phone, and the page simulates ring -> miss and shows the
//! text-back ON SCREEN — no SMS is sent because A2P 10DLC is not registered yet (pre-10DLC).
//! The picked niche selects its own flow template(s) from the template library
//! (`respondr_campaign_templates`, by template-id prefix; Generic / Other uses the generic
//! `general-*` template). `/demo/:niche` is the combined page; `/demo/saas` and `/demo/managed`
//! are the two side pages (SaaS do-it-yourself with the signup redirect, managed with the
//! SwiftImpact Solutions onboarding callback) — the same flip cards on all of them, no
//! cross-reference between the two side pages.
//! A small calculator compares the two sides (SaaS do-it-yourself — no setup fee, plan price
//! blank until you pick one — against managed by SwiftImpact Solutions at $149/month + $299
//! one-time setup, with the managed default inclusions 1,500 texts / 300 call minutes / 1 phone
//! number a month and the managed-only add-on pack 1,000 texts + 200 minutes for $26 a month;
//! David's ruling, Muse seq 12653). David's two-sides ruling (Muse seq 12646): the copy keeps the sides separate
//! and never blurs them — the setup fee and the $100-off-setup offer exist on the MANAGED side
//! only, the SaaS side has no setup fee at all. The page carries NO purchase path (no checkout,
//! no register link, no card form).
//!
//! Caps (all admin-editable, defaults fixed by the design): 45 seconds per demo call, 3 demo
//! calls per visitor per day, 30-day demo window per visitor.
//!
//! The switch is ADMIN ONLY and SHIPS OFF: `admin_settings` key `demo_line_calls`, written from
//! the admin console (Demo Line screen). A missing row is OFF — with the switch off the demo page
//! answers 404 and the public API refuses, so shipping this code publishes nothing.
//!
//! Nothing existing changes: no plan row, no price, no template, no account, no billing setting is
//! read or written by this module. Every demo session is recorded in `demo_line_calls` with
//! `sms_sent = false`.

use serde::{Deserialize, Serialize};
use sqlx::PgPool;

/// The `admin_settings` key holding the whole demo-line document.
pub const SETTINGS_KEY: &str = "demo_line_calls";

/// One niche flip card on the demo page (David's demo UI refinement, Muse seq 12675): the page
/// shows the niche as a FLIP CARD, and the picked niche selects its own flow template(s) from
/// the library. `prefix` is the id prefix of the niche's rows in `respondr_campaign_templates`;
/// `business` is the demo business name the on-screen text-back is filled with.
#[derive(Debug, Clone, Copy)]
pub struct Niche {
    pub slug: &'static str,
    pub title: &'static str,
    pub blurb: &'static str,
    pub icon: &'static str,
    pub prefix: &'static str,
    pub business: &'static str,
    /// Default "average job value" for the clone calculator (swiftimpactsolutions.com's
    /// "What are missed calls costing you?" card, Muse seq 12677: Home Services $350, ...,
    /// Generic $500). Editable on the page.
    pub job_value: &'static str,
}

/// The niche cards, in page order: HOME SERVICES first, a few other niches, then GENERIC /
/// OTHER last (the `general-*` generic fallback flow template). Each prefix above has its own
/// three library templates (apologize / discount / with-another-client), read-only.
pub static NICHES: [Niche; 6] = [
    Niche {
        slug: "home-services",
        title: "Home Services",
        blurb: "Plumbing · HVAC · electrical · repairs",
        icon: "🏠",
        prefix: "home-services-",
        business: "Rivera & Sons",
        job_value: "350",
    },
    Niche {
        slug: "plumbing",
        title: "Plumbing",
        blurb: "Leaks · drain clogs · water heaters",
        icon: "🚿",
        prefix: "plumbing-",
        business: "Rivera & Sons",
        job_value: "350",
    },
    Niche {
        slug: "hvac",
        title: "HVAC",
        blurb: "AC out · heating · no-cool calls",
        icon: "❄️",
        prefix: "hvac-",
        business: "Northgate Air",
        job_value: "600",
    },
    Niche {
        slug: "handyman",
        title: "Handyman",
        blurb: "Repairs · installs · odd jobs",
        icon: "🛠️",
        prefix: "handyman-",
        business: "Cornerstone Home Repair",
        job_value: "250",
    },
    Niche {
        slug: "junk-removal",
        title: "Junk Removal",
        blurb: "Hauling · cleanouts · debris",
        icon: "🚚",
        prefix: "junk-removal-",
        business: "ClearOut",
        job_value: "300",
    },
    Niche {
        slug: "generic",
        title: "Generic / Other",
        blurb: "Any other trade or business",
        icon: "✨",
        prefix: "general-",
        business: "Summit Services",
        job_value: "500",
    },
];

/// The SwiftImpact Solutions managed-service demo page (David's final demo build, Muse seq
/// 12662): the managed side is a CLONE of the swiftimpactsolutions.com MissedCallRespondr page
/// (same brand, same "What are missed calls costing you?" calculator, same managed plan card,
/// same FAQ), with the demo line and the onboarding on it.
///
/// The 6-step onboarding is the managed path only (swiftimpact-ceo terms, seq 12666/12677):
/// step 2 is the niche intake ("Which trades and service area?"). The callback books into the
/// SwiftImpact Solutions booking destination — the same link the live SwiftImpact page uses,
/// so the button is never a dead link.
pub const CAL_CALLBACK_URL: &str = "https://chat.swiftimpactsolutions.com/c/sofia-e5ad4";
pub const CAL_CALLBACK_LABEL: &str = "Book your onboarding call — pick a time";

/// The hero the managed clone clones verbatim from the swiftimpactsolutions.com
/// MissedCallRespondr page (h1 + hero sub).
pub const MANAGED_HEADING: &str = "MissedCall Respondr: Automatic Text Backs for Missed Calls";
pub const MANAGED_LEDE: &str = "A personalized text reply goes back automatically when you miss a call, so you can pick up the conversation.";

/// The six onboarding steps (managed side only): (title, detail).
pub const ONBOARDING_STEPS: [(&str, &str); 6] = [
    (
        "Book your onboarding call",
        "Pick a time on the calendar. A SwiftImpact Solutions person calls you back at that time.",
    ),
    (
        "Niche intake",
        "Which trades and service area do you cover? Tell us what you do and where you work.",
    ),
    (
        "Your text-back copy",
        "We write the missed-call reply for your business. You read it and approve the wording.",
    ),
    (
        "Your business number",
        "We connect your business number and set the missed-call text-back on it.",
    ),
    (
        "We switch it on",
        "SwiftImpact Solutions configures and tests everything, then turns your line live.",
    ),
    (
        "You're live — hands off",
        "We monitor and support it month to month. You just answer the customers who text back.",
    ),
];

/// The two side-specific demo pages: the SaaS do-it-yourself page and the managed-service
/// (SwiftImpact Solutions) page. Both carry the SAME niche flip cards; each shows its own
/// pricing side only and never cross-references the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Saas,
    Managed,
}

impl Side {
    pub fn slug(self) -> &'static str {
        match self {
            Side::Saas => "saas",
            Side::Managed => "managed",
        }
    }
}

/// `/demo/saas` and `/demo/managed` are the two side pages; every other demo slug is a niche.
pub fn side_of(slug: &str) -> Option<Side> {
    match slug.trim().to_ascii_lowercase().as_str() {
        "saas" => Some(Side::Saas),
        "managed" => Some(Side::Managed),
        _ => None,
    }
}

/// The niche the side pages open on (and the first card in the grid).
pub fn landing_niche() -> &'static Niche {
    &NICHES[0]
}

/// The niche for a slug, with the v1 slugs kept as aliases so every old `/demo/...` link still
/// answers: `plumbers` -> plumbing, `junk` -> junk-removal, `other` -> generic.
pub fn niche(slug: &str) -> Option<&'static Niche> {
    let raw = slug.trim().to_ascii_lowercase();
    let canonical: &str = match raw.as_str() {
        "plumbers" | "plumber" => "plumbing",
        "junk" => "junk-removal",
        "other" => "generic",
        other => other,
    };
    NICHES.iter().find(|n| n.slug == canonical)
}

/// Keep only the `<!--BEGIN name--> ... <!--END name-->` blocks whose name is in `keep`, and
/// drop every block (and every marker line) that is not kept. The markers never reach the
/// browser, so one page template serves the combined page and the two side pages without any
/// cross-reference between them.
pub fn keep_blocks(html: &str, keep: &[&str]) -> String {
    let mut out = String::with_capacity(html.len());
    let mut skipping: Option<String> = None;
    for line in html.split_inclusive('\n') {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("<!--BEGIN ") {
            let name = rest.trim_end_matches("-->").trim().to_string();
            if !keep.contains(&name.as_str()) {
                skipping = Some(name);
            }
            continue;
        }
        if t.starts_with("<!--END ") {
            if let Some(open) = skipping.clone() {
                if t == format!("<!--END {open}-->") {
                    skipping = None;
                }
            }
            continue;
        }
        if skipping.is_none() {
            out.push_str(line);
        }
    }
    out
}

/// Design defaults: 45 seconds a call, 3 calls a visitor a day, 30-day window. Managed price
/// $149/month + $299 setup (David's ruling, managed side only — the DIY side has no setup fee).
pub const DEFAULT_SECONDS: i64 = 45;
pub const DEFAULT_PER_DAY: i64 = 3;
pub const DEFAULT_WINDOW_DAYS: i64 = 30;
pub const DEFAULT_MANAGED_MONTHLY: i64 = 149;
pub const DEFAULT_MANAGED_SETUP: i64 = 299;
/// The managed-side-only setup offer (David yes, Muse seq 12664 / 12666): $100 off setup, first 5
/// clients, 7-day window. SaaS DIY has no setup fee, so it never carries this offer.
pub const DEFAULT_OFFER_ENABLED: bool = true;
pub const DEFAULT_OFFER_AMOUNT: i64 = 100;
pub const DEFAULT_OFFER_FIRST_N: i64 = 5;
pub const DEFAULT_OFFER_DAYS: i64 = 7;

/// The managed DEFAULT plan (David's ruling, Muse seq 12653): SwiftImpact Solutions sets it up
/// and runs it — 1,500 texts, 300 call minutes, 1 phone number a month, $149/month + $299
/// one-time setup. The SAME inclusions as the Starter row, but managed: this is the managed-side
/// document only and NEVER touches a `plans`, `plan_addons` or customer row.
pub const DEFAULT_MANAGED_TEXTS: i64 = 1500;
pub const DEFAULT_MANAGED_MINUTES: i64 = 300;
pub const DEFAULT_MANAGED_NUMBERS: i64 = 1;
/// The managed-side ADD-ON PACK: 1,000 texts + 200 minutes for $26 a month. Managed side only —
/// the SaaS credit packs in `admin_settings.sms_credit_packs` are a different product and stay
/// untouched.
pub const DEFAULT_PACK_ENABLED: bool = true;
pub const DEFAULT_PACK_TEXTS: i64 = 1000;
pub const DEFAULT_PACK_MINUTES: i64 = 200;
pub const DEFAULT_PACK_PRICE: i64 = 26;

/// The whole demo-line document. `enabled` defaults to FALSE — a missing row or a missing field
/// is the switch being off, never on.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DemoSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub demo_number: String,
    #[serde(default)]
    pub caps: Caps,
    #[serde(default)]
    pub managed: Managed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Caps {
    #[serde(default = "default_seconds")]
    pub seconds: i64,
    #[serde(default = "default_per_day")]
    pub per_day: i64,
    #[serde(default = "default_window_days")]
    pub window_days: i64,
}

impl Default for Caps {
    fn default() -> Self {
        Caps {
            seconds: DEFAULT_SECONDS,
            per_day: DEFAULT_PER_DAY,
            window_days: DEFAULT_WINDOW_DAYS,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Managed {
    #[serde(default = "default_managed_monthly")]
    pub monthly: i64,
    #[serde(default = "default_managed_setup")]
    pub setup: i64,
    /// The managed default plan inclusions: 1,500 texts, 300 call minutes, 1 phone number a month.
    /// A stored document written before these existed reads the approved managed default.
    #[serde(default = "default_managed_texts")]
    pub texts: i64,
    #[serde(default = "default_managed_minutes")]
    pub minutes: i64,
    #[serde(default = "default_managed_numbers")]
    pub numbers: i64,
    /// The managed-side add-on pack (1,000 texts + 200 minutes for $26 a month). Managed only —
    /// never shown on the SaaS side and never a `plan_addons` row.
    #[serde(default)]
    pub pack: Pack,
    /// The managed-only setup offer. A stored document written before the offer existed reads
    /// the offer as ON with the approved terms ($100 off, first 5 clients, 7 days).
    #[serde(default = "default_offer_enabled")]
    pub offer_enabled: bool,
    #[serde(default = "default_offer_amount")]
    pub offer_amount: i64,
    #[serde(default = "default_offer_first_n")]
    pub offer_first_n: i64,
    #[serde(default = "default_offer_days")]
    pub offer_days: i64,
}

/// The managed-side add-on pack: extra texts and extra call minutes for one monthly price.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pack {
    #[serde(default = "default_pack_enabled")]
    pub enabled: bool,
    #[serde(default = "default_pack_texts")]
    pub texts: i64,
    #[serde(default = "default_pack_minutes")]
    pub minutes: i64,
    #[serde(default = "default_pack_price")]
    pub price: i64,
}

impl Default for Pack {
    fn default() -> Self {
        Pack {
            enabled: DEFAULT_PACK_ENABLED,
            texts: DEFAULT_PACK_TEXTS,
            minutes: DEFAULT_PACK_MINUTES,
            price: DEFAULT_PACK_PRICE,
        }
    }
}

impl Default for Managed {
    fn default() -> Self {
        Managed {
            monthly: DEFAULT_MANAGED_MONTHLY,
            setup: DEFAULT_MANAGED_SETUP,
            texts: DEFAULT_MANAGED_TEXTS,
            minutes: DEFAULT_MANAGED_MINUTES,
            numbers: DEFAULT_MANAGED_NUMBERS,
            pack: Pack::default(),
            offer_enabled: DEFAULT_OFFER_ENABLED,
            offer_amount: DEFAULT_OFFER_AMOUNT,
            offer_first_n: DEFAULT_OFFER_FIRST_N,
            offer_days: DEFAULT_OFFER_DAYS,
        }
    }
}

/// Keep the managed numbers, the inclusions, the pack and the managed-only offer inside sane
/// bounds. The discount can never exceed the setup fee, and a zeroed term switches the offer (or
/// the pack) off rather than printing a half-empty line.
pub fn clamp_managed(m: &mut Managed) {
    m.monthly = m.monthly.clamp(0, 10_000);
    m.setup = m.setup.clamp(0, 100_000);
    m.texts = m.texts.clamp(0, 10_000_000);
    m.minutes = m.minutes.clamp(0, 10_000_000);
    m.numbers = m.numbers.clamp(0, 100);
    m.pack.texts = m.pack.texts.clamp(0, 10_000_000);
    m.pack.minutes = m.pack.minutes.clamp(0, 10_000_000);
    m.pack.price = m.pack.price.clamp(0, 10_000);
    if m.pack.texts == 0 || m.pack.minutes == 0 || m.pack.price == 0 {
        m.pack.enabled = false;
    }
    m.offer_amount = m.offer_amount.clamp(0, m.setup);
    m.offer_first_n = m.offer_first_n.clamp(0, 100);
    m.offer_days = m.offer_days.clamp(0, 365);
    if m.offer_amount == 0 || m.offer_first_n == 0 || m.offer_days == 0 || m.offer_amount >= m.setup
    {
        m.offer_enabled = false;
    }
}

/// 1500 -> "1,500" (the pricing copy reads in thousands, never "1500").
pub fn thousands(n: i64) -> String {
    let digits = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

/// The managed default plan inclusions, as they appear INSIDE the managed column only:
/// "1,500 texts a month · 300 call minutes · 1 phone number". Empty when every inclusion is 0.
pub fn inclusions_line(m: &Managed) -> String {
    if m.texts <= 0 && m.minutes <= 0 && m.numbers <= 0 {
        return String::new();
    }
    let mut parts = Vec::new();
    if m.texts > 0 {
        parts.push(format!("{} texts a month", thousands(m.texts)));
    }
    if m.minutes > 0 {
        parts.push(format!("{} call minutes", thousands(m.minutes)));
    }
    if m.numbers > 0 {
        parts.push(format!(
            "{} phone number{}",
            thousands(m.numbers),
            if m.numbers == 1 { "" } else { "s" }
        ));
    }
    format!("<div class=\"inc\">{}</div>", parts.join(" · "))
}

/// The managed add-on pack line. Empty when the pack is off or any term is zero. Managed only.
pub fn pack_line(m: &Managed) -> String {
    if !m.pack.enabled || m.pack.texts <= 0 || m.pack.minutes <= 0 || m.pack.price <= 0 {
        return String::new();
    }
    format!(
        "<div class=\"pack\"><b>Add-on pack</b> — {} texts + {} minutes a month for ${}/month</div>",
        thousands(m.pack.texts),
        thousands(m.pack.minutes),
        thousands(m.pack.price)
    )
}

/// The MANAGED-side-only offer line for the pricing copy. Empty when the offer is off. Never
/// shown on the SaaS side — that side has no setup fee, so there is nothing to discount.
pub fn offer_line(m: &Managed) -> String {
    if !m.offer_enabled || m.offer_amount <= 0 || m.offer_first_n <= 0 || m.offer_days <= 0 {
        return String::new();
    }
    let after = (m.setup - m.offer_amount).max(0);
    format!(
        "<div class=\"offer\"><b>${} off setup</b> — first {} clients, {} days · setup becomes ${} · managed side only</div>",
        m.offer_amount, m.offer_first_n, m.offer_days, after
    )
}

fn default_offer_enabled() -> bool {
    DEFAULT_OFFER_ENABLED
}
fn default_offer_amount() -> i64 {
    DEFAULT_OFFER_AMOUNT
}
fn default_offer_first_n() -> i64 {
    DEFAULT_OFFER_FIRST_N
}
fn default_offer_days() -> i64 {
    DEFAULT_OFFER_DAYS
}

fn default_seconds() -> i64 {
    DEFAULT_SECONDS
}
fn default_per_day() -> i64 {
    DEFAULT_PER_DAY
}
fn default_window_days() -> i64 {
    DEFAULT_WINDOW_DAYS
}
fn default_managed_monthly() -> i64 {
    DEFAULT_MANAGED_MONTHLY
}
fn default_managed_setup() -> i64 {
    DEFAULT_MANAGED_SETUP
}
fn default_managed_texts() -> i64 {
    DEFAULT_MANAGED_TEXTS
}
fn default_managed_minutes() -> i64 {
    DEFAULT_MANAGED_MINUTES
}
fn default_managed_numbers() -> i64 {
    DEFAULT_MANAGED_NUMBERS
}
fn default_pack_enabled() -> bool {
    DEFAULT_PACK_ENABLED
}
fn default_pack_texts() -> i64 {
    DEFAULT_PACK_TEXTS
}
fn default_pack_minutes() -> i64 {
    DEFAULT_PACK_MINUTES
}
fn default_pack_price() -> i64 {
    DEFAULT_PACK_PRICE
}

/// Read the document. A missing row, an unreadable row or a malformed one all mean OFF with the
/// design defaults — fail-closed on the switch, never a 500 on a public page.
pub async fn load(pool: &PgPool) -> DemoSettings {
    let raw: Option<String> =
        sqlx::query_scalar("SELECT value::text FROM admin_settings WHERE key = 'demo_line_calls'")
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    match raw {
        Some(text) => serde_json::from_str::<DemoSettings>(&text).unwrap_or_default(),
        None => DemoSettings::default(),
    }
}

/// Save the document (admin console). The caps and prices are clamped to sane bounds so the
/// console cannot store a 0-second call or a 100 000-call day.
pub async fn save(pool: &PgPool, settings: &DemoSettings) -> Result<DemoSettings, String> {
    let mut s = settings.clone();
    s.demo_number = s
        .demo_number
        .chars()
        .filter(|c| {
            c.is_ascii_digit() || *c == '+' || *c == '-' || *c == ' ' || *c == '(' || *c == ')'
        })
        .collect::<String>()
        .trim()
        .to_string();
    if s.demo_number.chars().count() > 32 {
        return Err("The demo number is too long.".to_string());
    }
    s.caps.seconds = s.caps.seconds.clamp(5, 600);
    s.caps.per_day = s.caps.per_day.clamp(1, 100);
    s.caps.window_days = s.caps.window_days.clamp(1, 365);
    clamp_managed(&mut s.managed);
    let body = serde_json::to_string(&s).map_err(|e| format!("bad settings: {e}"))?;
    sqlx::query(
        "INSERT INTO admin_settings (key, value, description, updated_at)
         VALUES ('demo_line_calls', $1::text::jsonb,
                 'Pre-sales demo line (one demo number, /demo/<vertical>, admin switch ships OFF)', NOW())
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW()",
    )
    .bind(body)
    .execute(pool)
    .await
    .map_err(|e| format!("Failed to save the demo line settings: {e}"))?;
    Ok(s)
}

/// One on-screen text-back template for the demo.
#[derive(Debug, Clone, Serialize)]
pub struct DemoTemplate {
    pub id: String,
    pub name: String,
    pub text: String,
}

/// The three vertical text-back templates already in the library for this vertical, in id order.
/// These are the shipped rows (`plumbing-apologize`, `plumbing-with-another-client`,
/// `plumbing-discount`, …) — the demo never writes or edits a template.
pub async fn templates_for(pool: &PgPool, prefix: &str) -> Vec<DemoTemplate> {
    let like = format!("{prefix}%");
    let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT id, data->>'name', data->'script'->0->>'text'
           FROM respondr_campaign_templates
          WHERE id LIKE $1
          ORDER BY id",
    )
    .bind(like)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    rows.into_iter()
        .map(|(id, name, text)| DemoTemplate {
            name: name.unwrap_or_else(|| id.clone()),
            text: text.unwrap_or_default(),
            id,
        })
        .collect()
}

/// Every niche card with the flow templates its prefix selects from the library, in page order.
/// Read-only: the demo never writes or edits a template row.
pub async fn niche_templates(pool: &PgPool) -> Vec<(&'static Niche, Vec<DemoTemplate>)> {
    let mut out = Vec::with_capacity(NICHES.len());
    for n in NICHES.iter() {
        out.push((n, templates_for(pool, n.prefix).await));
    }
    out
}

/// The active self-serve (DIY) plans for the calculator's "do it yourself" column — the real
/// `plans` rows, read-only. The agency plans are excluded (they are a different product).
pub async fn diy_plans(pool: &PgPool) -> Vec<(String, String)> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT name, to_char(price_monthly, 'FM999990.00')
           FROM plans
          WHERE is_active = true AND is_agency_plan = false
          ORDER BY price_monthly",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
}

/// The cap decision for one visitor.
#[derive(Debug, Clone, Serialize)]
pub struct CapDecision {
    pub allowed: bool,
    pub reason: String,
    pub used_today: i64,
    pub remaining_today: i64,
    pub first_seen_days_ago: Option<i64>,
}

/// Decide whether this visitor may start another demo call.
///
/// * per-day cap: rows created in the last 24 hours for this visitor key < `caps.per_day`
/// * window: the visitor's FIRST demo row must be younger than `caps.window_days` days
pub async fn check_caps(pool: &PgPool, visitor_key: &str, caps: &Caps) -> CapDecision {
    let used_today: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM demo_line_calls
          WHERE visitor_key = $1 AND created_at > NOW() - interval '1 day'",
    )
    .bind(visitor_key)
    .fetch_one(pool)
    .await
    .unwrap_or(0);

    let first_seen_days: Option<i64> = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM (NOW() - MIN(created_at)))::bigint / 86400
           FROM demo_line_calls WHERE visitor_key = $1",
    )
    .bind(visitor_key)
    .fetch_one(pool)
    .await
    .ok()
    .flatten();

    let remaining = (caps.per_day - used_today).max(0);
    if used_today >= caps.per_day {
        return CapDecision {
            allowed: false,
            reason: format!(
                "That is {} demo calls today — the daily limit. Try again tomorrow.",
                caps.per_day
            ),
            used_today,
            remaining_today: 0,
            first_seen_days_ago: first_seen_days,
        };
    }
    if let Some(days) = first_seen_days {
        if days >= caps.window_days {
            return CapDecision {
                allowed: false,
                reason: format!(
                    "This demo line is open for {} days from the first demo call — that window has ended.",
                    caps.window_days
                ),
                used_today,
                remaining_today: remaining,
                first_seen_days_ago: first_seen_days,
            };
        }
    }
    CapDecision {
        allowed: true,
        reason: String::new(),
        used_today,
        remaining_today: remaining,
        first_seen_days_ago: first_seen_days,
    }
}

/// The visitor's own business name for the on-screen text-back (optional personalisation,
/// Demo v2): trimmed, control characters dropped, capped at 60 chars. Empty -> None, so the
/// niche's demo business name is used.
pub fn clean_business(raw: Option<&str>) -> Option<String> {
    let cleaned: String = raw?
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(60)
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Replace the merge tokens with demo values so the on-screen text reads like a real text-back.
pub fn fill_tokens(text: &str, business: &str, caller_first_name: &str) -> String {
    text.replace("{business}", business)
        .replace("{caller_first_name}", caller_first_name)
        .replace("{caller_name}", caller_first_name)
        // The library's booking tokens: on a DEMO there is no calendar or booking link to read,
        // so the preview shows plain words instead of a raw {token}.
        .replace("{next_open_time}", "10:30 AM")
        .replace("{next_open_date}", "Tuesday")
        .replace("{booking_link}", "our booking page")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_off_and_the_design_caps() {
        let d = DemoSettings::default();
        assert!(!d.enabled, "the demo switch ships OFF");
        assert_eq!(d.caps.seconds, 45);
        assert_eq!(d.caps.per_day, 3);
        assert_eq!(d.caps.window_days, 30);
        assert_eq!(d.managed.monthly, 149);
        assert_eq!(d.managed.setup, 299);
        assert_eq!(d.managed.texts, 1500);
        assert_eq!(d.managed.minutes, 300);
        assert_eq!(d.managed.numbers, 1);
        assert!(d.managed.pack.enabled);
        assert_eq!(d.managed.pack.texts, 1000);
        assert_eq!(d.managed.pack.minutes, 200);
        assert_eq!(d.managed.pack.price, 26);
    }

    #[test]
    fn managed_default_and_pack_lines_read_as_approved() {
        // Muse seq 12653: new managed default 1,500 texts / 300 min / 1 number, setup $299,
        // $149/mo; add-on pack 1,000 texts + 200 minutes for $26. Managed column only.
        let m = Managed::default();
        let inc = inclusions_line(&m);
        assert!(inc.contains("1,500 texts a month"), "{inc}");
        assert!(inc.contains("300 call minutes"), "{inc}");
        assert!(inc.contains("1 phone number"), "{inc}");
        assert!(!inc.contains("1 phone numbers"), "{inc}");
        let pack = pack_line(&m);
        assert!(pack.contains("Add-on pack"), "{pack}");
        assert!(pack.contains("1,000 texts + 200 minutes"), "{pack}");
        assert!(pack.contains("$26/month"), "{pack}");
        assert_eq!(thousands(1500), "1,500");
        assert_eq!(thousands(300), "300");
        assert_eq!(thousands(26), "26");
    }

    #[test]
    fn a_stored_managed_document_without_inclusions_reads_the_new_default() {
        // The stored admin_settings row today is {"monthly":149,"setup":299} — it must read the
        // managed default inclusions and pack, never zeros.
        let m: Managed = serde_json::from_str(r#"{"monthly":149,"setup":299}"#).unwrap();
        assert_eq!(m.texts, 1500);
        assert_eq!(m.minutes, 300);
        assert_eq!(m.numbers, 1);
        assert!(m.pack.enabled);
        assert_eq!(m.pack.price, 26);
        assert!(inclusions_line(&m).contains("1,500 texts a month"));
        assert!(pack_line(&m).contains("$26/month"));
    }

    #[test]
    fn a_zeroed_pack_term_hides_the_pack_and_clamp_bounds_the_inclusions() {
        let mut off = Managed {
            pack: Pack {
                price: 0,
                ..Pack::default()
            },
            ..Managed::default()
        };
        clamp_managed(&mut off);
        assert!(!off.pack.enabled, "a zeroed term switches the pack off");
        assert_eq!(pack_line(&off), "");

        let mut big = Managed {
            texts: -5,
            numbers: 500,
            ..Managed::default()
        };
        clamp_managed(&mut big);
        assert_eq!(big.texts, 0);
        assert_eq!(big.numbers, 100);
        let inc = inclusions_line(&big);
        assert!(inc.contains("100 phone numbers"), "{inc}");
    }

    #[test]
    fn a_missing_enabled_field_is_off() {
        let s: DemoSettings = serde_json::from_str(r#"{"demo_number":"4075550100"}"#).unwrap();
        assert!(!s.enabled);
        assert_eq!(s.caps.seconds, 45);
        assert_eq!(s.demo_number, "4075550100");
    }

    #[test]
    fn niches_are_home_services_others_and_generic() {
        // Muse seq 12675: HOME SERVICES first, a few other niches, then GENERIC / OTHER.
        assert_eq!(NICHES[0].slug, "home-services");
        assert_eq!(NICHES[0].prefix, "home-services-");
        let last = NICHES.last().unwrap();
        assert_eq!(last.slug, "generic");
        assert_eq!(last.prefix, "general-");
        assert!(last.title.contains("Generic") && last.title.contains("Other"));
        // A few other niches between them, each with its own library template prefix.
        assert!(
            NICHES.len() >= 5,
            "expected a few niches beyond Home Services"
        );
        for n in &NICHES {
            assert!(
                n.prefix.ends_with('-'),
                "{} must select its flow template by a template-id prefix",
                n.slug
            );
            assert!(!n.business.is_empty());
        }
        assert!(NICHES.iter().any(|n| n.prefix == "plumbing-"));
        assert!(NICHES.iter().any(|n| n.prefix == "hvac-"));
        // v1 slugs keep answering through the aliases.
        assert_eq!(niche("plumbers").unwrap().prefix, "plumbing-");
        assert_eq!(niche("junk").unwrap().prefix, "junk-removal-");
        assert_eq!(niche("handyman").unwrap().prefix, "handyman-");
        assert_eq!(niche("other").unwrap().slug, "generic");
        assert!(niche("dentists").is_none());
    }

    #[test]
    fn the_two_side_pages_are_saas_and_managed() {
        assert_eq!(side_of("saas"), Some(Side::Saas));
        assert_eq!(side_of("Managed"), Some(Side::Managed));
        assert_eq!(side_of("home-services"), None);
        assert_eq!(landing_niche().slug, "home-services");
    }

    #[test]
    fn keep_blocks_serves_one_template_to_the_combined_and_the_two_side_pages() {
        let html = "top\n<!--BEGIN saas-->\nSAAS ONLY\n<!--END saas-->\n<!--BEGIN managed-->\nMANAGED ONLY\n<!--END managed-->\nbottom\n";
        let saas = keep_blocks(html, &["saas"]);
        assert!(saas.contains("SAAS ONLY"));
        assert!(!saas.contains("MANAGED ONLY"));
        assert!(!saas.contains("<!--"), "markers never reach the browser");
        let managed = keep_blocks(html, &["managed"]);
        assert!(managed.contains("MANAGED ONLY") && !managed.contains("SAAS ONLY"));
        let both = keep_blocks(html, &["saas", "managed"]);
        assert!(both.contains("SAAS ONLY") && both.contains("MANAGED ONLY"));
        assert!(both.starts_with("top\n") && both.ends_with("bottom\n"));
    }

    #[test]
    fn tokens_are_filled() {
        let out = fill_tokens(
            "Hi {caller_first_name}, sorry we missed your call! This is {business}.",
            "Rivera Plumbing",
            "there",
        );
        assert_eq!(
            out,
            "Hi there, sorry we missed your call! This is Rivera Plumbing."
        );
    }

    #[test]
    fn the_setup_offer_is_managed_only_and_defaults_on() {
        // An admin_settings document saved before the offer existed still reads the offer ON.
        let m: Managed = serde_json::from_str(r#"{"monthly":149,"setup":299}"#).unwrap();
        assert!(m.offer_enabled);
        assert_eq!(m.offer_amount, 100);
        assert_eq!(m.offer_first_n, 5);
        assert_eq!(m.offer_days, 7);
        let line = offer_line(&m);
        assert!(line.contains("$100 off setup"), "{line}");
        assert!(line.contains("first 5 clients"), "{line}");
        assert!(line.contains("7 days"), "{line}");
        assert!(
            line.contains("$199"),
            "the discounted setup is shown: {line}"
        );
        assert!(line.contains("managed side only"), "{line}");
    }

    #[test]
    fn a_zeroed_term_switches_the_offer_off_and_discount_never_exceeds_setup() {
        let mut m = Managed {
            offer_amount: 500,
            ..Managed::default()
        };
        clamp_managed(&mut m);
        assert_eq!(
            m.offer_amount, 299,
            "the discount cannot exceed the setup fee"
        );
        assert_eq!(
            offer_line(&m),
            "",
            "a full discount leaves nothing to quote"
        );

        let mut off = Managed {
            offer_enabled: false,
            ..Managed::default()
        };
        clamp_managed(&mut off);
        assert_eq!(offer_line(&off), "");
    }

    #[test]
    fn booking_tokens_never_reach_the_demo_screen_raw() {
        let out = fill_tokens(
            "grab {next_open_time} on {next_open_date}, or use {booking_link}",
            "Rivera Plumbing",
            "there",
        );
        assert!(!out.contains('{'), "a raw merge token leaked: {out}");
        assert!(out.contains("10:30 AM"));
    }

    #[test]
    fn the_visitor_business_name_is_cleaned_and_capped() {
        assert_eq!(clean_business(None), None);
        assert_eq!(clean_business(Some("   ")), None);
        assert_eq!(
            clean_business(Some("  Alvarez Plumbing ")),
            Some("Alvarez Plumbing".to_string())
        );
        assert_eq!(
            clean_business(Some("A\u{0}B\nC")),
            Some("ABC".to_string()),
            "control characters are dropped"
        );
        assert_eq!(
            clean_business(Some(&"x".repeat(80))).unwrap().len(),
            60,
            "the name is capped"
        );
    }

    #[test]
    fn every_niche_carries_a_calculator_job_value_and_six_onboarding_steps() {
        for n in &NICHES {
            assert!(
                n.job_value.parse::<u32>().is_ok(),
                "{} has a numeric job value for the clone calculator",
                n.slug
            );
        }
        assert_eq!(ONBOARDING_STEPS.len(), 6);
        assert!(ONBOARDING_STEPS[1]
            .0
            .to_lowercase()
            .contains("niche intake"));
        assert!(ONBOARDING_STEPS
            .iter()
            .all(|(t, d)| !t.is_empty() && !d.is_empty()));
    }
}
