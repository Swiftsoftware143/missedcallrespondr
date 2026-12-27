# Change list: MissedCall Respondr voice and texting update (Dec 27, 2026)

Source: the parked MissedCall Respondr list (16 items) in the "Agent Hub session audit", and
David's Dec 27 decision that anything voice or text belongs in MissedCall Respondr.

## Built (one module each, all behind switches that are off by default)

| # | Item | Module | Notes |
|---|---|---|---|
| 1 | Voice Receptionist | `features/receptionist.rs` | After hours by default or always; says it's an automated assistant; answers from `knowledge.faq`; books 3 CoreSwift slots by voice; transfers to owner on request; takes a message (CoreSwift note + owner text); turn limit. |
| 2 | Outbound Caller | `features/outbound_caller.rs` | Callback 60 s after a missed call (setting); voice consent required; machine detection; a person gets the receptionist. |
| 3 | Call recording and urgency scoring | `features/recording.rs` | Announcement spoken before recording starts; transcript + recording link to CoreSwift; 0–100 score; hot-lead text to owner at 70+. |
| 4 | Voicemail drops | `features/voicemail_drop.rs` | Plays after the beep, hangs up; a live person gets a short line instead of the recording. Treated as a call (consent, hours, limits). |
| 5 | Book inside the text thread | `features/thread_booking.rs` | Numbered slots + booking link; reply 1–3 books; offer lasts 30 min. |
| 6 | Respondr white label | `features/white_label.rs` | Agencies, client brands, brand falls back client → agency → default; can hide the product name. |
| 7 | Two-minute alarm | `features/alarm.rs` | Pages the VA once when a missed call has no text after 120 s; sends from the alert number. |
| 8 | Text-back that finds leads | `features/lead_finder.rs` | Caller-name and line-type lookup; no text to landlines; asks the client's qualifying questions; scores; pushes to CoreSwift with tags. Only people who called. |
| 9 | Link an existing Respondr account | `features/hub_link.rs` | Hands missed calls to the client's Agent Hub deployment through its existing missed-call hook; Respondr then skips its own text-back (no double texts); falls back to Respondr if the hub call fails. |
| 10 | Texting registration in the intake | `features/tendlc.rs` | All brand/campaign fields, checked for common carrier rejections before saving. |
| 11 | 10DLC send gate | `gate.rs` | No text before approval. Status set by admin route (or imported). |
| 12 | Quiet hours and text limits | `gate.rs` | 8am–9pm in the lead's time (area code, else client zone); 3 unprompted texts and 3 calls per person per 24 h; held messages go out at 8am. |
| 13 | Consent records | `features/consent.rs` | Append-only, never deleted; CSV export (formula-safe); STOP honored across the whole client account for texts and calls. |
| 14 | Per-client kill switch | `features/kill_switch.rs` | Stops every text and call for the client; staff alerts still go. |
| 15 | Pause or cancel by text reply | `features/pause_by_text.rs` | PAUSE, RESUME, SKIP; cancel needs CANCEL PLAN then CONFIRM. |
| 16 | Leak Check text intake | `features/leak_check.rs` | LEAK keyword = recorded consent; asks business name and main number; tells the VA. |

Shared: `gate.rs` (the only way out for texts and calls), `events.rs` (hooks for Respondr's
existing webhook and missed-call path), `worker.rs`, `routes.rs` (admin JSON, bearer key),
`store.rs` + `store/sqlite.rs`, migrations for SQLite and Postgres, `examples/host_wiring.rs`.

## Design choices worth knowing

- "CANCEL" alone is a carrier opt-out word, so it is treated as STOP; plans cancel with "CANCEL PLAN".
- STOP blocks both texts and calls for that number across the client's account.
- Florida numbers need written consent (any source not starting "verbal") for unprompted texts and calls.
- The missed-call text-back doesn't need a consent record unless `RESPONDR_TEXT_BACK_REQUIRES_CONSENT` is on (matches today's behavior).
- Every text-back or unprompted text gets "Reply STOP to opt out." if it doesn't mention STOP.
- A refused or held send is never silently retried: held sends become a job that is checked again; refusals (opt-out, kill switch) drop the job.

## Left out on purpose

- The 12 voice/SMS features already live in Agent Hub (SMS channel, Callback Closer, inbound SMS agent, reminder texts, follow-up texts, SMS consent/STOP, alerts, numbered menu, Texting Registrar, SMS broadcasts, inbound voice line, report line). They stay in Agent Hub, unchanged.
- SMS/WhatsApp broadcasts: David placed them with Respondr, but SMS broadcasts are already deployed in Agent Hub (switch off), so they are on the "may move later" list, not rebuilt here. WhatsApp stays in Agent Hub as a chat channel.
- A Postgres `Store` impl (tables are provided).
- Submitting 10DLC to Telnyx (Agent Hub's Texting Registrar or the portal does that).

## Tested

53 offline unit tests with mocked Telnyx, CoreSwift, Agent Hub and plans, test numbers only
(555-01xx), run twice: in-memory store and SQLite with the real migration. Also builds with no
optional features. Nothing was run against live Telnyx, CoreSwift, Agent Hub or Respondr.
