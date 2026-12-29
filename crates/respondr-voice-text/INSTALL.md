# Installing the MissedCall Respondr voice and texting update

Crate: `respondr-voice-text` (Rust 2024, Axum 0.8, sqlx 0.9 SQLite, reqwest 0.13, Tokio).
Everything is **on by default**. A capability this build carries is switched on app-wide and for
every client account with no env edit; an operator turns one off with a leading `-slug` in
`RESPONDR_FEATURES` or `RESPONDR_FEATURE_<NAME>=0`, and a client turns one off for itself with a
`respondr_tenant_features` row of `enabled = 0`.

**Available is not the same as used** (Duet 01MAY9WHXG, David 2026-12-28): a capability being on
only makes it visible and settable. Nothing actually runs or sends — no text, no call, no campaign
run, no receptionist answer, no event acted on — until `RESPONDR_USE_ENABLED=1` (the use gate,
`Config::use_enabled`, **off by default**).

Order of work: this starts **after** the Agent Hub build (work-log entry
01MAW4Y1XM00FS93JSATYDG3KF). **Deploy waits for David's go**, after a database backup and the
migration tested on a copy. The live voice and SMS features in Agent Hub stay where they are.

## 1. Add the crate

Put `respondr-voice-text/` next to the Respondr app and add to Respondr's `Cargo.toml`:

```toml
respondr-voice-text = { path = "../respondr-voice-text" }
# Postgres host, or you have your own DB layer: default-features = false, features = ["http-clients"]
```

Run `cargo test` in the crate first (106 offline tests, no network, no real numbers).
`RESPONDR_TEST_STORE=sqlite cargo test` runs the same tests on SQLite with the real migration.

## 2. Database

- **SQLite:** `migrations/sqlite/20261227000001_respondr_voice_text.sql`, or call
  `SqliteStore::migrate()` at startup (sqlx migrator, its own `_sqlx_migrations` rows).
- **Postgres:** `migrations/postgres/...sql` creates the same tables. There is no Postgres `Store`
  yet: implement the `store::Store` trait over these tables (the SQLite impl is the template; swap
  `?` for `$1..` and `INSERT OR IGNORE` for `ON CONFLICT DO NOTHING`).
- 14 new tables in the first migration, 8 in the second (`20261227000002_respondr_campaigns.sql`) and 8 in the third (`20261227000003_respondr_portal.sql`, the agency portal), all `respondr_*`. Nothing existing is altered or dropped. Rollback = drop them.
- **Fill `respondr_tenants`** with one row per client (id, business name, time zone, the
  Respondr number in E.164, Telnyx Call Control connection id, messaging profile id, owner
  phone, VA phone, `knowledge` JSON). Or implement `Store::get_tenant` / `tenant_by_number`
  over Respondr's own client table instead.
- **Import existing 10DLC approvals** before switching on `tendlc_gate`, or every client with no
  row is blocked: `PUT /respondr/admin/tenants/{id}/tendlc/status {"status":"approved","campaign_id":"..."}`.
- `respondr_tendlc.intake` holds the business tax id, and `respondr_hub_links.shared_secret` a
  secret: keep the database file readable only by the app.

## 3. Wire it in (see `examples/host_wiring.rs`)

```rust
let svc = respondr_voice_text::Services::from_env(Arc::new(store), Arc::new(RuleBrain), Arc::new(NoPlans))?;
respondr_voice_text::worker::spawn(svc.clone());              // every 15 s
let app = app.merge(respondr_voice_text::routes::router(svc.clone()));
```

| Where in Respondr | Call | What it does |
|---|---|---|
| Telnyx Call Control webhook, before existing logic | `events::on_call_event(&svc, event_type, &payload)` | `Handled::Yes`: stop there. `No`: carry on as today. Picks up incoming calls only when the receptionist is on and should answer; runs callbacks and voicemail drops. |
| Telnyx `message.received`, before existing logic | `events::on_inbound_sms(&svc, to, from, text)` | Always handles STOP/START/HELP; then pause-by-text, Leak Check, booking in the thread and lead questions, each only if on. |
| Missed-call path, before the text-back | `events::on_missed_call(&svc, tenant_id, caller)` | Records it for the alarm, hands to Agent Hub if linked, looks up the line (no text to landlines), schedules a callback if allowed. Skip the text-back when `plan.text_back` is false. |
| The text-back send | `gate::legacy_guard(&svc, tenant_id, caller, SendKind::TextBack)` then `features::alarm::mark_texted(...)` after sending; **or** replace the send with `events::text_back(...)` | Applies the compliance switches that are on for that client to the existing text-back. |

Optional: `POST /respondr/telnyx/webhook` if you point a new Call Control app or messaging profile
straight at the crate (needs `TELNYX_PUBLIC_KEY`; every signature checked).

`Brain`: `RuleBrain` is keyword rules, offline. For real answers write an adapter over the AI
Router implementing `brain::Brain` (two methods). `RecurringPlans`: `NoPlans` until plans exist;
implement it over wherever recurring plans live.

## 4. Environment

Secrets (never in code): `TELNYX_API_KEY`, `TELNYX_PUBLIC_KEY`, `CORESWIFT_BASE_URL`,
`CORESWIFT_API_KEY`, `RESPONDR_ADMIN_KEY` (24+ characters; unset = admin routes refuse everything).

Settings: `RESPONDR_DATABASE_URL`, `RESPONDR_ALERT_FROM_NUMBER` (number the VA/owner alerts come
from, so a client's kill switch doesn't silence the alarm), `RESPONDR_VA_PHONE` (fallback VA),
`RESPONDR_QUIET_START_HOUR` (8), `RESPONDR_QUIET_END_HOUR` (21),
`RESPONDR_MAX_TEXTS_PER_DAY` (3), `RESPONDR_MAX_CALLS_PER_DAY` (3), `RESPONDR_CALLBACK_DELAY_SECS`
(60), `RESPONDR_ALARM_AFTER_SECS` (120), `RESPONDR_TEXT_BACK_REQUIRES_CONSENT` (off),
`RESPONDR_USE_ENABLED` (**off** — the use gate: capabilities stay available and settable, but while
this is not `1` the gate refuses every send and dial, the worker and campaign runner do nothing
and the event entry points are no-ops; Duet 01MAY9WHXG).

CoreSwift paths were **not confirmed**; defaults are guesses. Set them to the real API:
`CORESWIFT_PATH_SLOTS`, `CORESWIFT_PATH_BOOK`, `CORESWIFT_PATH_BOOKING_LINK`,
`CORESWIFT_PATH_CONTACTS`, `CORESWIFT_PATH_NOTES` (`{tenant}` is replaced with the account id).

## 5. Feature switches

App-wide: `RESPONDR_FEATURES=voice_receptionist,kill_switch` or `RESPONDR_FEATURE_<NAME>=1`.
Per client: `PUT /respondr/admin/tenants/{id}/features/{name} {"on": true}`.
Both must be on. Turn on one at a time, on SwiftSoftware's own line first.

| Switch | Mounts / runs | Needs first |
|---|---|---|
| `kill_switch` | `PUT .../kill-switch`; legacy text-back checks it | — (turn on first) |
| `consent_records` | `POST .../consent`, `GET .../consent.csv`; legacy text-back consent rule | — |
| `quiet_hours` | legacy text-back quiet hours and daily limit | — |
| `tendlc_intake` | `PUT .../tendlc` (intake + problem list) | — |
| `tendlc_gate` | legacy text-back blocked until 10DLC approved | approvals imported |
| `two_minute_alarm` | worker pages the VA | VA phone, alert number |
| `hub_link` | `PUT/DELETE .../hub-link`; missed calls go to Agent Hub | Agent Hub deployment with the same `shared_secret` |
| `lead_finder` | number lookup + qualifying questions + CoreSwift lead push | CoreSwift contacts path |
| `thread_booking` | slot list + link in the text thread | CoreSwift slots/book/link paths |
| `pause_by_text` | PAUSE / RESUME / SKIP / CANCEL PLAN + CONFIRM | a real `RecurringPlans` |
| `leak_check` | LEAK keyword intake | on SwiftImpact's own number only |
| `voice_receptionist` | answers calls (after hours by default; `knowledge.receptionist.mode = "always"`) | Call Control app on the number, transcription on the Telnyx account |
| `call_recording` | announcement + recording + urgency score + hot-lead text | `voice_receptionist` |
| `outbound_caller` | `POST .../callback`; callbacks after missed calls | voice consent records |
| `voicemail_drop` | `POST .../voicemail-drop`; machine branch of callbacks | voice consent, https audio |

The rules in `gate.rs` (kill switch, STOP, 10DLC, consent, Florida written consent, quiet hours,
daily limits) **always** apply to everything the new modules send or dial; the switches above
only decide whether they also apply to the old text-back and whether the admin routes answer.

## 6. Before switching on in production (not confirmed here)

- Webhook field names (`transcription_data`, `result` on machine detection, `recording_urls`)
  against Respondr's live Telnyx webhook log.
- CoreSwift API paths and response shapes.
- A lawyer's read on: AI voice disclosure and consent for callbacks and voicemail drops (TCPA,
  Florida s. 501.059), whether the missed-call text-back needs prior consent, 8am–9pm and 3 a day
  as the limits, and the recording announcement wording (Florida is all-party consent).

## 7. Campaigns: template library, visual builder, switching, split tests, analytics

Added Dec 27 (second update). Everything lives in `src/campaigns/` and `ui/`, next to the 16
modules, not inside them. With the five new switches off nothing changes.

### Wiring

```rust
use respondr_voice_text::campaigns::{self, CampaignServices};
let cstore = Arc::new(campaigns::store::sqlite::SqliteCampaignStore::new(store.pool.clone())); // same pool, migrations already run
let cs = CampaignServices::new(svc.clone(), cstore, Arc::new(MyWallet)); // MyWallet: UsageMeter over sms_wallet
campaigns::runner::spawn(cs.clone());                                   // reply timeouts and Wait steps, every 30 s
let app = app.merge(campaigns::routes::router(cs.clone()));
```

Then call the **campaign** entry points instead of the ones in section 3 (they fall through to
the old ones for everything a campaign doesn't take, STOP/HELP included):

| Where in Respondr | Call | Notes |
|---|---|---|
| Telnyx Call Control webhook | `campaigns::events::on_call_event(&cs, event_type, &payload)` | Answers an incoming call when the number's active campaign starts from a call (call menu), else the existing modules run. Out of credits or kill switch on = the call rings through as today. |
| Telnyx `message.received` | `campaigns::events::on_inbound_sms(&cs, to, from, text)` | STOP first, then YES/NO replies, then a reply to offered times, then an inbound-text campaign, then the old modules. |
| Missed-call path | `campaigns::events::on_missed_call(&cs, tenant_id, caller)` | When `campaign_run` is `Some`, the campaign sent the text: **skip the host's own text-back**. When `None`, send it as today (honor `plan.text_back`). |
| CoreSwift booking webhook (bookings made through the link) | `campaigns::events::record_booking(&cs, tenant_id, phone, Some(booking_id))`, or `POST /respondr/admin/tenants/{id}/campaigns/booked` | Credits the booking to the person's latest campaign run, for the dashboard and split tests. Bookings made by text are counted already. |

`UsageMeter` (in `campaigns/usage.rs`): implement over Respondr's `sms_wallet`.
`can_spend` applies your caps (balance, 100-credit text-back buffer, daily ceiling, free tier,
BYOK); `charge` records the spend; `plan_status` feeds the "credits used vs plan" tile. If your
`TelnyxApi` impl already charges the wallet on every send, skip `Action::SmsSent` in `charge`
so a text isn't charged twice. Per-action costs in `CreditCosts::default()` follow David's
Dec 27 decision (entry 01MAWK3RV1C9TRCAYGA2WM1G1T: 1 credit = 1 text at $0.02; text 1 per
segment, received 1, MMS 3, call minute 1, AI minute 8, recording +1/min, transfer 10,
callback 2, voicemail drop 2, lookup 1). The caps there (50-credit text-back buffer,
750/day) belong in your `can_spend`.

### App screens (`ui/`)

Plain ES modules, no build step, no dependencies: `respondr-ui.css`, `flow-canvas.js`
(builder canvas: Respondr's `NODE_TYPES` / `ports(node)` / `quickCheck(flow)` over the
fleet-shared block-map in `shared/flow-canvas.js` + `shared/flow-canvas.css` — byte-identical
copies of `/opt/swift/shared/js/`, the same component Agent Hub's Flows tab uses;
`scripts/flow-canvas-parity.sh` in the app repo fails on drift), `campaigns-app.js` (client
screens + admin menu), `analytics.js` (dashboard). `ui/preview.html` runs them all with sample
data and no network: open it from a local web server (`python3 -m http.server` in the crate
folder, then `/ui/preview.html`).

- Client app: `mountCampaigns(el, makeApi("", tenantId), { tenantId, number })`. Tabs:
  Template library, Campaign builder, Number schedule and split tests, Analytics.
- Admin (SwiftSoftware): `mountAdmin(el, adminApi)`: master library with Assign to account and
  downloads, and the all-clients analytics. `adminApi` wraps `/respondr/admin/...` with the
  bearer key; never ship the admin key to a browser of a client account.
- App routes need the signed-in client's id in the request extensions:
  `req.extensions_mut().insert(campaigns::routes::AppTenant(tenant_id))` from Respondr's own
  login middleware. Without it every `/respondr/app/...` route answers 401.
- If Agent Hub's flow canvas component exists, keep the flow JSON and the node look and swap
  `flow-canvas.js` for that component, so both apps match. The node types and their outputs
  are listed by `GET /respondr/app/tenants/{id}/node-types`.
- I could not open these screens in a real browser here (none available in my workspace); they
  were run through a small DOM stand-in with every tab and the admin view and threw no errors.
  Check them in a browser before showing clients.

### Switches

| Switch | What it turns on | Needs first |
|---|---|---|
| `campaign_templates` | library, downloads, builder save/validate, admin template routes | — |
| `campaign_flows` | campaigns run: answering calls with a menu, flow texts, YES/NO | `consent_records`, `quiet_hours`, `kill_switch` on; a real `UsageMeter` |
| `campaign_switching` | schedules and the manual toggle; the Day and time step | `campaign_flows` |
| `split_testing` | split tests between campaigns and the Split test step | `campaign_flows` |
| (no switch) | analytics dashboards (client and admin) are always on and are the first screen after sign-in (David, Dec 28). `analytics` is no longer a switch name: drop it from `RESPONDR_FEATURES` and `respondr_tenant_features`; an old row is ignored. | — |

A step that needs an add-on that is off for the client (Voice receptionist step, Offer times,
Split test, Day and time) is skipped at run time, and the campaign can't go live with it.

### Booking always reads the CoreSwift calendar

`src/booking.rs` is now the one booking path for the receptionist, booking in the text thread,
the Offer times step and the YES reply. It reads open times from CoreSwift, drops times sooner
than `RESPONDR_BOOKING_MIN_NOTICE_MINS` (60) or further than `RESPONDR_BOOKING_DAYS_AHEAD` (14)
or outside the client's `knowledge.booking_hours`, checks the time is still open right before
booking, and sends the booking link when CoreSwift can't be read. CoreSwift's own calendar
hours and buffers are trusted as the source. **The slots path is still a guess**
(`/api/v1/{tenant}/calendar/slots`): confirm it and the response shape (`id`, `starts_at`,
`label`) against the live CoreSwift API and set `CORESWIFT_PATH_SLOTS`.

### Also to confirm before switching campaigns on

- Telnyx `gather_using_speak` and `call.gather.ended` fields (`digits`, `status`), `record_start`
  options (`play_beep`, `max_length`, `timeout_secs`), and `recording_urls.mp3` on the live log.
- YES as built (thank them, offer open CoreSwift times, alert the owner). NO is settled: David chose it on Dec 27 (see section 8 of CHANGES.md).
- Strategy labels on the templates (Speed to Lead, Yes Ladder, Always Answered, Give Give Ask,
  Win Back) against Agent Hub's label list, so both libraries filter the same way.
- The second migration on a copy of the database, with the first.

## 8. Agency plan: Agency settings tab and the white-label client portal

Added Dec 27 from David's messages. Everything here is behind one new switch,
`agency_portal`, **and** the agency being on a paid Agency plan. With either missing, every
agency and portal route answers 403 or 404 and nothing shows.

**Agency/brand data (semi white label, no `white_label` module).** The Dec 27 3:05 PM change
removed the `white_label` feature module and its tables, and David's later call kept it deleted:
only the client portal on the agency's own domain is unbranded (semi white label). This install
therefore restores the DATA plumbing the portal reads through `Store` — `Brand` + `Agency` types,
`Tenant.agency_id`, `get_brand`/`save_brand`/`get_agency`/`save_agency`/`tenants_for_agency`, and
the `respondr_brands` / `respondr_agencies` tables plus `respondr_tenants.agency_id` in migration
0003 — and does NOT reinstate `src/features/white_label.rs`, `Feature::WhiteLabel` or the
white-label plan flag. The portal routes are not mounted in the host yet (no Postgres
`PortalStore` in this crate); that wiring waits for David's go.

### Wiring

```rust
use respondr_voice_text::portal::{self, PortalServices, PortalConfig, CappedMeter};
let ps = PortalServices {
    cs: campaign_services.clone(),
    store: Arc::new(portal::store::sqlite::SqlitePortalStore::new(pool.clone())),
    billing: Arc::new(MyAgencyBilling),   // reads the agency's plan and credit balance from Respondr billing
    dns: Arc::new(portal::DohDns::default()), // TXT/CNAME lookups (feature http-clients)
    mailer: Arc::new(MyCoreSwiftMail),    // invites, sign-in links, monthly reports, via CoreSwift email
    cfg: PortalConfig::from_env(),
};
app = app.merge(portal::routes::router(ps.clone()));
```

| Piece | What the host provides |
|---|---|
| `AgencyBilling::plan(agency_id)` | `Some(AgencyPlan)` when the agency pays for an Agency tier, else `None`. `balance()` for the Credits tab (optional). Never charge from here. |
| `AgencyMember(email)` | Respondr's own login middleware inserts this extension on `/respondr/agency/...` requests after checking the person is signed in. The crate then checks they belong to that agency (owner or team member) and their role. |
| Admin key | `PUT /respondr/admin/agencies/{aid}/limits` (override a tier's limits, reason required, logged) uses the same admin key check as the other admin routes. |
| `PortalMailer` | Sends email with the agency's sender name and reply-to, never the product name. Use CoreSwift email, as decided for Agent Hub. |
| `CappedMeter` | Wrap the `UsageMeter` with it so a client's monthly credit cap set by the agency stops paid steps when reached. |
| Agency settings tab | `ui/agency-settings.js`: `agencyTabVisible(api)` shows the "Agency settings" tab only for Agency plan accounts; `mountAgencySettings(el, agencyApi("/respondr/agency/" + id))`. Styles are in `ui/respondr-ui.css` (`.rui-*`). |

### Custom domains and HTTPS

- Set `RESPONDR_PORTAL_CNAME_TARGET` to a **neutral** host that doesn't say MissedCall Respondr
  (for example a plain domain bought for this), pointed at the server. Agencies point their
  subdomain at it with a CNAME and prove it with a TXT record `_portal-verify.<their host>`.
  The Domain tab shows both records and a Check now button.
- `RESPONDR_PORTAL_RESERVED_DOMAINS`: comma list of your own domains that agencies may never
  claim (add missedcallrespondr.com, swiftsoftware domains).
- HTTPS for agency domains: on-demand TLS. With Caddy, `on_demand_tls { ask
  http://127.0.0.1:<port>/portal-tls/allowed }`, which answers 200 only for verified domains of
  agencies still on the plan. Caddy then gets the certificate itself.
- The portal pages (`/portal`, sign in by emailed one-time link, the dashboard, PDF/CSV
  downloads) use the agency's name, logo, favicon and colors. **Semi white label (David, Dec 27):**
  the login page, dashboard footer, sign-in/invite/report emails and the PDF end with one line,
  "Powered by MissedCall Respondr" (`portal::POWERED_BY`). The product name appears nowhere
  else on client-facing surfaces. Agencies can't remove it; the platform admin can for one
  agency with `hide_powered_by: true` on `PUT /respondr/admin/agencies/{aid}/limits` (logged).

### Jobs to run once a day (in the existing worker)

- `campaigns::digest::send_daily(&cs, &tenant, yesterday)` for each client: the owner's daily
  summary text, where NO replies now land.
- `portal::reports::send_monthly(&ps)`: on each agency's chosen day, emails each client login
  last month's report (PDF and CSV attached), once per month.

### Plan tiers

`portal::agency_tiers()` matches the plans David approved on Dec 27 (entry
01MAWPQ4P1JKJ61N5W3M5JR0VY): Agency 1 / 2 / 3 at up to 25 / 50 / 100 clients and 1 / 3 / 10 own
domains. The real limits come from `AgencyBilling::plan`, so read them from the `plans` rows,
not from code. This crate does not charge anything: the plan price, included credits, the
750-credit client line fee, the 1,100-credit setup and the agency discount stay in Respondr
billing (no payment processor objects, as David said). The Credits tab only shows the balance
billing reports; `buy_url` can stay empty.

### Not checked

- Not seen in a real browser; checked with a small offline page shim only. `ui/agency-preview.html`
  shows both screens with sample data.
- Agent Hub's own analytics-only client logins weren't available to compare, so the two may
  differ in look and sign-in flow. Line them up before both go live.
- Migration 0003 on a copy of the database, with 0001 and 0002.

## 9. Analytics is always on (Dec 28)

David's rule: every analytics dashboard starts on when people sign in, with no way to switch it
off. In this crate:

- The `analytics` switch is gone. The client and admin analytics routes only check sign-in.
- `ui/campaigns-app.js` opens on Analytics for clients, and the admin menu opens on All clients
  analytics. Make the host's post-login redirect land there too (for example
  `/respondr/app/tenants/{id}` opens the Analytics tab).
- Agency client portal: after sign-in, `/portal` is the dashboard. Agencies choose which numbers
  clients see but can't empty the dashboard (saving with none picked is refused).
- Every other switch is unchanged and still off by default. The portal itself still needs the
  `agency_portal` switch and an Agency plan.
