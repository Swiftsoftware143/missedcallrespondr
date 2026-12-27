# Installing the MissedCall Respondr voice and texting update

Crate: `respondr-voice-text` (Rust 2024, Axum 0.8, sqlx 0.9 SQLite, reqwest 0.13, Tokio).
Everything is **off by default**. Installing it changes nothing until a feature is switched on
twice: app-wide in env, and for the client in `respondr_tenant_features`.

Order of work: this starts **after** the Agent Hub build (work-log entry
01MAW4Y1XM00FS93JSATYDG3KF). **Deploy waits for David's go**, after a database backup and the
migration tested on a copy. The live voice and SMS features in Agent Hub stay where they are.

## 1. Add the crate

Put `respondr-voice-text/` next to the Respondr app and add to Respondr's `Cargo.toml`:

```toml
respondr-voice-text = { path = "../respondr-voice-text" }
# Postgres host, or you have your own DB layer: default-features = false, features = ["http-clients"]
```

Run `cargo test` in the crate first (53 offline tests, no network, no real numbers).
`RESPONDR_TEST_STORE=sqlite cargo test` runs the same tests on SQLite with the real migration.

## 2. Database

- **SQLite:** `migrations/sqlite/20261227000001_respondr_voice_text.sql`, or call
  `SqliteStore::migrate()` at startup (sqlx migrator, its own `_sqlx_migrations` rows).
- **Postgres:** `migrations/postgres/...sql` creates the same tables. There is no Postgres `Store`
  yet: implement the `store::Store` trait over these tables (the SQLite impl is the template; swap
  `?` for `$1..` and `INSERT OR IGNORE` for `ON CONFLICT DO NOTHING`).
- 16 new tables, all `respondr_*`. Nothing existing is altered or dropped. Rollback = drop them.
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
`RESPONDR_DEFAULT_BRAND`, `RESPONDR_QUIET_START_HOUR` (8), `RESPONDR_QUIET_END_HOUR` (21),
`RESPONDR_MAX_TEXTS_PER_DAY` (3), `RESPONDR_MAX_CALLS_PER_DAY` (3), `RESPONDR_CALLBACK_DELAY_SECS`
(60), `RESPONDR_ALARM_AFTER_SECS` (120), `RESPONDR_TEXT_BACK_REQUIRES_CONSENT` (off).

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
| `white_label` | `PUT .../brand`, agencies routes; brand in all copy | — |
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
