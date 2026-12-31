//! End-to-end tests for campaigns, offline (mock Telnyx and CoreSwift, 555-01xx numbers only).

use super::flow::Trigger;
use super::usage::mock::TestMeter;
use super::*;
use crate::events::Handled;
use crate::testkit::*;
use crate::types::Channel;
use crate::{Feature, Switches};
use chrono::Duration;
use serde_json::json;
use std::sync::Arc;

pub struct CKit {
    pub k: Kit,
    pub cs: CampaignServices,
    #[allow(dead_code)]
    pub meter: Arc<TestMeter>,
}

pub async fn ckit_with(sw: Switches, balance: i64) -> CKit {
    let k = kit_with(sw).await;
    let store: Arc<dyn store::CampaignStore> = match std::env::var("RESPONDR_TEST_STORE").as_deref()
    {
        #[cfg(feature = "sqlite-store")]
        Ok("sqlite") => Arc::new(store::sqlite::SqliteCampaignStore::new(
            crate::store::sqlite::SqliteStore::memory()
                .await
                .unwrap()
                .pool,
        )),
        _ => Arc::new(store::MemoryCampaignStore::new()),
    };
    let meter = Arc::new(TestMeter::with(balance));
    let cs = CampaignServices::new(k.svc.clone(), store, meter.clone());
    CKit { k, cs, meter }
}

pub async fn ckit() -> CKit {
    ckit_with(Switches::all(), 10_000).await
}

impl CKit {
    /// A live campaign from a built-in template, set as the number's default.
    async fn live(&self, template: &str) -> Campaign {
        let mut c = library::use_template(&self.cs, "t1", template, None)
            .await
            .unwrap();
        c.status = CampaignStatus::Live;
        self.cs.store.save_campaign(&c).await.unwrap();
        c
    }
    async fn default_to(&self, c: &Campaign) {
        self.cs
            .store
            .save_plan(&NumberPlan {
                tenant_id: "t1".into(),
                number: CLIENT_NUMBER.into(),
                slots: vec![],
                default_target: Some(Target::Campaign {
                    campaign_id: c.id.clone(),
                }),
                manual: None,
                updated_at: self.k.svc.clock.now(),
            })
            .await
            .unwrap();
    }
    async fn call(&self, event: &str, extra: serde_json::Value) -> Handled {
        let mut p = json!({"call_control_id": "cc-7", "direction": "incoming", "from": CALLER, "to": CLIENT_NUMBER});
        for (a, b) in extra.as_object().unwrap() {
            p[a] = b.clone();
        }
        events::on_call_event(&self.cs, event, &p).await.unwrap()
    }
    async fn text(&self, body: &str) -> Handled {
        events::on_inbound_sms(&self.cs, CLIENT_NUMBER, CALLER, body)
            .await
            .unwrap()
    }
    fn texts(&self) -> Vec<String> {
        self.k.telnyx.texts_to(CALLER)
    }
    fn owner_texts(&self) -> Vec<String> {
        self.k.telnyx.texts_to(OWNER)
    }
    async fn events(&self) -> Vec<Event> {
        let now = self.k.svc.clock.now();
        self.cs
            .store
            .events(
                Some("t1"),
                now - Duration::days(30),
                now + Duration::days(30),
            )
            .await
            .unwrap()
    }
    async fn count(&self, kind: &str) -> usize {
        self.events()
            .await
            .iter()
            .filter(|e| e.kind == kind)
            .count()
    }
}

#[tokio::test]
async fn call_menu_press_1_takes_a_voicemail_then_texts() {
    let c = ckit().await;
    let camp = c.live("call-menu-voicemail-or-text").await;
    c.default_to(&camp).await;
    assert_eq!(c.call("call.initiated", json!({})).await, Handled::Yes);
    assert_eq!(c.k.telnyx.actions_named("answer").len(), 1);
    c.call("call.answered", json!({})).await;
    assert!(c.k.telnyx.spoken()[0].starts_with("Thanks for calling Acme Plumbing."));
    c.call("call.speak.ended", json!({})).await;
    let g = c.k.telnyx.actions_named("gather_using_speak");
    assert_eq!(g[0].1["valid_digits"], "1");
    c.k.clock.advance(Duration::seconds(5));
    c.call(
        "call.gather.ended",
        json!({"digits": "1", "status": "valid"}),
    )
    .await;
    assert!(c
        .k
        .telnyx
        .spoken()
        .last()
        .unwrap()
        .contains("will be recorded"));
    c.call("call.speak.ended", json!({})).await;
    assert_eq!(
        c.k.telnyx.actions_named("record_start")[0].1["play_beep"],
        true
    );
    c.k.clock.advance(Duration::seconds(40));
    c.call("call.recording.saved", json!({"recording_urls": {"mp3": "https://rec.example.com/vm1.mp3"}, "recording_duration_millis": 30000})).await;
    assert_eq!(c.k.telnyx.actions_named("hangup").len(), 1);
    let t = c.texts();
    assert_eq!(t.len(), 1);
    assert!(
        t[0].starts_with("Thanks for your message! This is Acme Plumbing.")
            && t[0].contains("our team will call you back")
            && t[0].ends_with("Reply STOP to opt out."),
        "{t:?}"
    );
    assert!(c.k.cs.notes.lock().unwrap()[0].contains("vm1.mp3"));
    assert_eq!(c.count(kinds::VOICEMAIL).await, 1);
    assert_eq!(c.count(kinds::CALL_MINUTES).await, 1);
    assert_eq!(c.count(kinds::FINISHED).await, 1);
    // The hang-up event that follows changes nothing.
    assert_eq!(c.call("call.hangup", json!({})).await, Handled::Yes);
    assert_eq!(c.count(kinds::CALL_MINUTES).await, 1, "minutes billed once");
}

async fn to_yes_no_question(c: &CKit) {
    let camp = c.live("call-menu-voicemail-or-text").await;
    c.default_to(&camp).await;
    c.call("call.initiated", json!({})).await;
    c.call("call.answered", json!({})).await;
    c.call("call.speak.ended", json!({})).await;
    c.call(
        "call.gather.ended",
        json!({"digits": "", "status": "timeout"}),
    )
    .await;
    assert!(c
        .k
        .telnyx
        .spoken()
        .last()
        .unwrap()
        .contains("sending you a text"));
    c.call("call.speak.ended", json!({})).await;
    assert_eq!(c.k.telnyx.actions_named("hangup").len(), 1);
    let t = c.texts();
    assert!(
        t[0].contains("Is this about getting your website ADA compliant? Reply YES or NO."),
        "{t:?}"
    );
}

#[tokio::test]
async fn no_key_texts_then_yes_offers_calendar_times_and_books() {
    let c = ckit().await;
    to_yes_no_question(&c).await;
    assert_eq!(c.text("Yes").await, Handled::Yes);
    let t = c.texts();
    assert!(t[1].contains("our team will call you back"), "{t:?}");
    assert!(
        t[2].contains("1) Wed 2 PM") && t[2].contains("Reply 1, 2, 3 to book."),
        "{t:?}"
    );
    assert!(!t[1].contains("STOP"), "replies don't get the opt-out line");
    assert!(c.owner_texts().iter().any(|m| m.contains("replied YES")));
    assert_eq!(c.text("2").await, Handled::Yes);
    assert_eq!(c.k.cs.booked.lock().unwrap()[0].0, "slot-2");
    assert!(c.texts().last().unwrap().contains("you're booked"));
    assert_eq!(c.count(kinds::BOOKED).await, 1);
    let d = analytics::dashboard(
        &c.cs,
        Some(&c.k.tenant),
        c.k.svc.clock.now() - Duration::days(1),
        c.k.svc.clock.now() + Duration::hours(1),
    )
    .await
    .unwrap();
    assert_eq!(
        (
            d.totals.people,
            d.totals.people_replied,
            d.totals.yes,
            d.totals.booked
        ),
        (1, 1, 1, 1)
    );
    assert_eq!(d.campaigns[0].booked, 1);
    assert!(d
        .costs
        .iter()
        .any(|r| r.action == "sms_sent" && r.credits > 0));
    assert!(d.plan.unwrap().used_credits > 0);
}

#[tokio::test]
async fn no_reply_closes_the_lead_with_one_friendly_text() {
    let c = ckit().await;
    to_yes_no_question(&c).await;
    let owner_before = c.owner_texts().len();
    c.text("no").await;
    let t = c.texts();
    assert_eq!(t.len(), 2, "one closing text and nothing more: {t:?}");
    assert!(
        t[1].starts_with(
            "No problem, thanks for letting us know. If anything changes, just reply here."
        ),
        "{t:?}"
    );
    assert_eq!(
        c.owner_texts().len(),
        owner_before,
        "NO goes to the daily summary, not an instant alert"
    );
    assert!(
        c.cs.store.is_closed("t1", CALLER).await.unwrap(),
        "NO closes the lead"
    );
    assert!(c.cs.store.active_run("t1", CALLER).await.unwrap().is_none());
    assert_eq!(c.count(kinds::CLOSED).await, 1);
    assert_eq!(c.count(kinds::OWNER_SUMMARY).await, 1);
    // Kept on record: the events and the closed flag are still there.
    assert!(c.count(kinds::NO).await == 1);
}

#[tokio::test]
async fn daily_summary_lists_no_replies_once_a_day() {
    let c = ckit().await;
    to_yes_no_question(&c).await;
    c.text("no").await;
    let now = c.k.svc.clock.now();
    let s = digest::summary(
        &c.cs,
        &c.k.tenant,
        now - Duration::hours(1),
        now + Duration::hours(1),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(s.contains("1 lead to know about"), "{s}");
    assert!(
        s.contains(CALLER) && s.contains("Closed as not interested"),
        "{s}"
    );
    assert!(
        !s.to_lowercase().contains("respondr"),
        "no product name in the owner's summary"
    );
    let day = now
        .with_timezone(&c.k.tenant.timezone.parse::<chrono_tz::Tz>().unwrap())
        .date_naive();
    assert!(digest::send_daily(&c.cs, &c.k.tenant, day).await.unwrap());
    assert!(c.owner_texts().last().unwrap().contains("daily summary"));
    // Nothing to report: nothing sent.
    let quiet = day - Duration::days(3);
    assert!(!digest::send_daily(&c.cs, &c.k.tenant, quiet).await.unwrap());
}

#[tokio::test]
async fn closed_lead_reopens_when_they_text_back() {
    let c = ckit().await;
    to_yes_no_question(&c).await;
    c.text("no").await;
    assert!(c.cs.store.is_closed("t1", CALLER).await.unwrap());
    c.k.clock.advance(Duration::days(5));
    c.text("Actually I do need help with my site").await;
    assert!(
        !c.cs.store.is_closed("t1", CALLER).await.unwrap(),
        "texting back reopens the lead"
    );
    assert_eq!(c.count(kinds::REOPENED).await, 1);
    assert!(c
        .owner_texts()
        .iter()
        .any(|m| m.contains("texted back, so it's open again")));
}

#[tokio::test]
async fn stop_after_no_is_still_an_opt_out() {
    let c = ckit().await;
    to_yes_no_question(&c).await;
    c.text("no").await;
    let n = c.texts().len();
    assert_eq!(c.text("STOP").await, Handled::Yes);
    assert!(c
        .k
        .store
        .is_suppressed("t1", CALLER, Channel::Sms)
        .await
        .unwrap());
    assert_eq!(
        c.count(kinds::REOPENED).await,
        0,
        "STOP never reopens a lead"
    );
    assert!(
        c.texts().len() <= n + 1,
        "STOP gets at most the required confirmation"
    );
}

#[tokio::test]
async fn unclear_reply_asks_again_then_times_out() {
    let c = ckit().await;
    to_yes_no_question(&c).await;
    c.text("what time do you close").await;
    assert!(c.texts()[1].starts_with("Sorry, I didn't catch that."));
    c.k.clock.advance(Duration::hours(25));
    assert_eq!(runner::tick(&c.cs).await.unwrap(), 1);
    assert_eq!(c.count(kinds::NO_REPLY).await, 1);
    assert!(c.cs.store.active_run("t1", CALLER).await.unwrap().is_none());
}

#[tokio::test]
async fn stop_ends_the_run_and_nothing_more_goes_out() {
    let c = ckit().await;
    to_yes_no_question(&c).await;
    assert_eq!(c.text("STOP").await, Handled::Yes);
    assert_eq!(c.count(kinds::OPTED_OUT).await, 1);
    assert!(c.cs.store.active_run("t1", CALLER).await.unwrap().is_none());
    let n = c.texts().len();
    assert_eq!(c.text("yes").await, Handled::Yes);
    assert_eq!(c.texts().len(), n);
}

#[tokio::test]
async fn hang_up_during_menu_still_texts() {
    let c = ckit().await;
    let camp = c.live("call-menu-voicemail-or-text").await;
    c.default_to(&camp).await;
    c.call("call.initiated", json!({})).await;
    c.call("call.answered", json!({})).await;
    c.call("call.speak.ended", json!({})).await;
    c.call("call.hangup", json!({})).await;
    assert!(c.texts()[0].contains("Reply YES or NO"));
    assert_eq!(
        c.k.telnyx.actions_named("hangup").len(),
        0,
        "already hung up; no hang-up sent"
    );
}

#[tokio::test]
async fn missed_call_campaign_replaces_the_host_text_back() {
    let c = ckit().await;
    let camp = c.live("missed-call-text-back").await;
    c.default_to(&camp).await;
    let r = events::on_missed_call(&c.cs, "t1", CALLER).await.unwrap();
    assert!(r.campaign_run.is_some() && r.plan.text_back);
    assert!(c.texts()[0].starts_with("Hi, this is Acme Plumbing."));
    assert_eq!(c.count(kinds::MISSED_CALL).await, 1);
    c.text("A leak under my sink").await;
    assert!(c.owner_texts().iter().any(|m| m.contains("texted back")));
}

#[tokio::test]
async fn schedule_switches_campaigns_on_one_number() {
    let c = ckit().await;
    let tb = c.live("missed-call-text-back").await;
    let inbound = c.live("inbound-text").await;
    let menu = c.live("call-menu-voicemail-or-text").await;
    let plan = NumberPlan {
        tenant_id: "t1".into(),
        number: CLIENT_NUMBER.into(),
        slots: vec![
            ScheduleSlot {
                id: "mon-wed".into(),
                label: "Text-back Mon and Wed".into(),
                window: flow::TimeWindow::all_day(vec![0, 2]),
                target: Target::Campaign {
                    campaign_id: tb.id.clone(),
                },
            },
            ScheduleSlot {
                id: "tue".into(),
                label: "Inbound texts Tuesday".into(),
                window: flow::TimeWindow::all_day(vec![1]),
                target: Target::Campaign {
                    campaign_id: inbound.id.clone(),
                },
            },
        ],
        default_target: Some(Target::Campaign {
            campaign_id: tb.id.clone(),
        }),
        manual: None,
        updated_at: c.k.svc.clock.now(),
    };
    assert!(!flow::has_errors(
        &schedule::check(&c.cs, &plan).await.unwrap()
    ));
    c.cs.store.save_plan(&plan).await.unwrap();
    // Kit clock: Tuesday noon. A missed call doesn't start the inbound-text campaign; the host texts back as usual.
    let r = events::on_missed_call(&c.cs, "t1", CALLER).await.unwrap();
    assert!(r.campaign_run.is_none());
    // A text in starts it.
    assert_eq!(c.text("Hi, do you do drain cleaning?").await, Handled::Yes);
    assert!(c.texts()[0].starts_with("Thanks for texting Acme Plumbing!"));
    // Wednesday: text-back days.
    c.k.clock.advance(Duration::days(1));
    let r = events::on_missed_call(&c.cs, "t1", OWNER).await.unwrap();
    assert!(r.campaign_run.is_some());
    // Manual toggle to the call menu for 2 hours.
    let mut p =
        c.cs.store
            .get_plan("t1", CLIENT_NUMBER)
            .await
            .unwrap()
            .unwrap();
    p.manual = Some(ManualOverride {
        target: Target::Campaign {
            campaign_id: menu.id.clone(),
        },
        until: Some(c.k.svc.clock.now() + Duration::hours(2)),
        set_at: c.k.svc.clock.now(),
    });
    c.cs.store.save_plan(&p).await.unwrap();
    assert_eq!(
        c.call(
            "call.initiated",
            json!({"from": VA, "call_control_id": "cc-9"})
        )
        .await,
        Handled::Yes
    );
    let d = analytics::dashboard(
        &c.cs,
        Some(&c.k.tenant),
        c.k.svc.clock.now() - Duration::days(2),
        c.k.svc.clock.now() + Duration::hours(1),
    )
    .await
    .unwrap();
    let slots: Vec<&str> = d.schedule_slots.iter().map(|s| s.id.as_str()).collect();
    assert!(
        slots.contains(&"tue") && slots.contains(&"mon-wed") && slots.contains(&"manual"),
        "{slots:?}"
    );
}

#[tokio::test]
async fn split_test_between_two_campaigns() {
    let c = ckit().await;
    let a = c.live("missed-call-text-back").await;
    let b = c.live("missed-call-yes-no").await;
    let s = SplitTest {
        id: "split-1".into(),
        tenant_id: "t1".into(),
        name: "Open question vs YES/NO".into(),
        arms: vec![
            Arm {
                key: "a".into(),
                campaign_id: a.id.clone(),
                weight: 50,
            },
            Arm {
                key: "b".into(),
                campaign_id: b.id.clone(),
                weight: 50,
            },
        ],
        goal: Goal::Replied,
        min_sample: 10,
        status: SplitStatus::Running,
        started_at: c.k.svc.clock.now(),
        ended_at: None,
    };
    c.cs.store.save_split(&s).await.unwrap();
    c.cs.store
        .save_plan(&NumberPlan {
            tenant_id: "t1".into(),
            number: CLIENT_NUMBER.into(),
            slots: vec![],
            default_target: Some(Target::Split {
                test_id: s.id.clone(),
            }),
            manual: None,
            updated_at: c.k.svc.clock.now(),
        })
        .await
        .unwrap();
    let mut arms = std::collections::HashMap::new();
    for i in 0..30 {
        let phone = format!("+1813555{:04}", 200 + i);
        events::on_missed_call(&c.cs, "t1", &phone).await.unwrap();
        let run = c.cs.store.active_run("t1", &phone).await.unwrap().unwrap();
        *arms.entry(run.arm.clone().unwrap()).or_insert(0) += 1;
        assert_eq!(
            run.campaign_id,
            if run.arm.as_deref() == Some("a") {
                a.id.clone()
            } else {
                b.id.clone()
            }
        );
        if run.arm.as_deref() == Some("b") {
            events::on_inbound_sms(&c.cs, CLIENT_NUMBER, &phone, "yes")
                .await
                .unwrap();
        }
    }
    assert!(arms.len() == 2, "{arms:?}");
    let d = analytics::dashboard(
        &c.cs,
        Some(&c.k.tenant),
        c.k.svc.clock.now() - Duration::days(1),
        c.k.svc.clock.now() + Duration::hours(1),
    )
    .await
    .unwrap();
    let r = &d.splits[0];
    assert_eq!(r.arms.iter().map(|x| x.people).sum::<u32>(), 30);
    let rb = r.arms.iter().find(|x| x.key == "b").unwrap();
    assert_eq!(rb.replied, rb.people);
    if r.arms.iter().all(|x| x.people >= 10) {
        assert_eq!(r.winner.as_deref(), Some("b"), "{}", r.verdict);
    }
}

#[tokio::test]
async fn in_flow_split_shows_on_the_dashboard() {
    let c = ckit().await;
    let camp = c.live("split-test-first-text").await;
    c.default_to(&camp).await;
    for i in 0..6 {
        events::on_missed_call(&c.cs, "t1", &format!("+1813555{:04}", 300 + i))
            .await
            .unwrap();
    }
    let d = analytics::dashboard(
        &c.cs,
        Some(&c.k.tenant),
        c.k.svc.clock.now() - Duration::days(1),
        c.k.svc.clock.now() + Duration::hours(1),
    )
    .await
    .unwrap();
    assert_eq!(d.splits.len(), 1);
    assert_eq!(d.splits[0].arms.iter().map(|a| a.people).sum::<u32>(), 6);
}

#[tokio::test]
async fn kill_switch_and_credits_keep_calls_ringing_through() {
    let c = ckit_with(Switches::all(), 0).await;
    let camp = c.live("call-menu-voicemail-or-text").await;
    c.default_to(&camp).await;
    // Out of credits: the campaign doesn't answer.
    c.call("call.initiated", json!({})).await;
    assert!(
        c.k.telnyx
            .actions_named("answer")
            .iter()
            .all(|(id, _)| id != "cc-7")
            || c.cs.store.run_by_call("cc-7").await.unwrap().is_none()
    );
    assert!(c.cs.store.run_by_call("cc-7").await.unwrap().is_none());
    // Kill switch on: no campaign either.
    let c = ckit().await;
    let camp = c.live("call-menu-voicemail-or-text").await;
    c.default_to(&camp).await;
    crate::features::kill_switch::set(&c.k.svc, "t1", true, "test", "admin")
        .await
        .unwrap();
    c.call("call.initiated", json!({"call_control_id": "cc-8"}))
        .await;
    assert!(c.cs.store.run_by_call("cc-8").await.unwrap().is_none());
}

#[tokio::test]
async fn switches_off_means_nothing_changes() {
    let c = ckit_with(Switches::none(), 10_000).await;
    let camp = c.live("call-menu-voicemail-or-text").await;
    c.default_to(&camp).await;
    assert_eq!(c.call("call.initiated", json!({})).await, Handled::No);
    let r = events::on_missed_call(&c.cs, "t1", CALLER).await.unwrap();
    assert!(r.campaign_run.is_none() && r.plan.text_back);
    assert_eq!(c.text("hello").await, Handled::No);
    assert!(c.k.telnyx.sms.lock().unwrap().is_empty());
}

#[tokio::test]
async fn add_on_step_is_skipped_when_its_add_on_is_off() {
    let c = ckit().await;
    let camp = c.live("call-menu-voicemail-or-text").await;
    c.default_to(&camp).await;
    c.k.store
        .set_tenant_feature("t1", Feature::ThreadBooking, false)
        .await
        .unwrap();
    to_yes_no_question_existing(&c).await;
    c.text("yes").await;
    let t = c.texts();
    assert!(
        t.iter()
            .any(|m| m.contains("https://book.example.com/acme")),
        "link instead of times: {t:?}"
    );
    assert!(!t.iter().any(|m| m.contains("1) ")));
}

async fn to_yes_no_question_existing(c: &CKit) {
    c.call("call.initiated", json!({})).await;
    c.call("call.answered", json!({})).await;
    c.call("call.speak.ended", json!({})).await;
    c.call(
        "call.gather.ended",
        json!({"digits": "9", "status": "invalid"}),
    )
    .await;
    c.call("call.speak.ended", json!({})).await;
}

#[tokio::test]
async fn quiet_hours_and_consent_still_apply_to_follow_ups() {
    let c = ckit().await;
    // A flow whose second text is unprompted (no reply yet): needs consent, so it's blocked.
    let mut camp = c.live("missed-call-text-back").await;
    let f = &mut camp.flow;
    f.nodes.retain(|n| n.id != "wait" && n.id != "owner");
    f.edges
        .retain(|e| e.from != "wait" && e.from != "owner" && e.from != "text");
    f.nodes.push(flow::Node {
        id: "wait5".into(),
        kind: flow::NodeKind::Wait { minutes: 60 },
        label: None,
        x: 0.0,
        y: 0.0,
    });
    f.nodes.push(flow::Node {
        id: "nudge".into(),
        kind: flow::NodeKind::SendSms {
            text: "Just checking in from {business}.".into(),
            media_url: None,
        },
        label: None,
        x: 0.0,
        y: 0.0,
    });
    f.edges.push(flow::Edge {
        from: "text".into(),
        port: "next".into(),
        to: "wait5".into(),
    });
    f.edges.push(flow::Edge {
        from: "wait5".into(),
        port: "next".into(),
        to: "nudge".into(),
    });
    f.edges.push(flow::Edge {
        from: "nudge".into(),
        port: "next".into(),
        to: "end".into(),
    });
    assert!(
        !flow::has_errors(&flow::validate(f)),
        "{:?}",
        flow::validate(f)
    );
    c.cs.store.save_campaign(&camp).await.unwrap();
    c.default_to(&camp).await;
    events::on_missed_call(&c.cs, "t1", CALLER).await.unwrap();
    c.k.clock.advance(Duration::minutes(61));
    runner::tick(&c.cs).await.unwrap();
    assert_eq!(c.texts().len(), 1, "follow-up without consent is blocked");
    assert!(c.events().await.iter().any(
        |e| e.kind == kinds::SMS_BLOCKED && e.detail.as_deref() == Some("no consent on record")
    ));
    let _ = Channel::Sms;
}

#[tokio::test]
async fn library_routes_menus_and_downloads() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;
    let c = ckit().await;
    c.k.store
        .set_tenant_feature("t1", Feature::VoiceReceptionist, false)
        .await
        .unwrap();
    let app = routes::router(c.cs.clone());
    let key = "Bearer test-admin-key-0123456789abcdef";
    let req = |m: &str, u: &str, auth: Option<&str>, body: Option<serde_json::Value>| {
        let mut b = Request::builder().method(m).uri(u);
        if let Some(a) = auth {
            b = b.header("authorization", a);
        }
        match body {
            Some(j) => b
                .header("content-type", "application/json")
                .body(Body::from(j.to_string()))
                .unwrap(),
            None => b.body(Body::empty()).unwrap(),
        }
    };
    // No login: refused.
    let r = app
        .clone()
        .oneshot(req("GET", "/respondr/app/tenants/t1/library", None, None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    // Signed in as the client.
    let mut rq = req("GET", "/respondr/app/tenants/t1/library", None, None);
    rq.extensions_mut().insert(routes::AppTenant("t1".into()));
    let r = app.clone().oneshot(rq).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(
        &http_body_util::BodyExt::collect(r.into_body())
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    let rec = v
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["template"]["id"] == "voice-receptionist")
        .unwrap();
    assert_eq!(rec["locked"], true);
    assert_eq!(rec["lock_reason"], "Part of the Voice receptionist add-on");
    // Another client's id: refused.
    let mut rq = req("GET", "/respondr/app/tenants/t2/library", None, None);
    rq.extensions_mut().insert(routes::AppTenant("t1".into()));
    assert_eq!(
        app.clone().oneshot(rq).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    // Download as Word.
    let r = app
        .clone()
        .oneshot(req(
            "GET",
            "/respondr/app/tenants/t1/library/call-menu-voicemail-or-text/download?format=docx",
            Some(key),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert!(r.headers()["content-type"]
        .to_str()
        .unwrap()
        .contains("wordprocessingml"));
    // Admin assigns a custom template to the client.
    let mut t = library::builtins()[1].clone();
    t.id = "acme-special".into();
    t.name = "Acme special".into();
    t.plan_slugs = vec!["enterprise".into()];
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/respondr/admin/campaign-templates",
            Some(key),
            Some(serde_json::to_value(&t).unwrap()),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app
        .clone()
        .oneshot(req(
            "PUT",
            "/respondr/admin/campaign-templates/acme-special/assign",
            Some(key),
            Some(json!({"tenant_ids": ["t1"]})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let items = library::for_tenant(&c.cs, "t1", Some("starter"))
        .await
        .unwrap();
    assert!(items
        .iter()
        .any(|i| i.template.id == "acme-special" && i.assigned));
    // Use it, then try to go live with a broken flow.
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/respondr/app/tenants/t1/campaigns",
            Some(key),
            Some(json!({"template_id": "acme-special"})),
        ))
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(
        &http_body_util::BodyExt::collect(r.into_body())
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    let cid = v["id"].as_str().unwrap().to_string();
    let mut broken = t.flow.clone().unwrap();
    broken.edges.clear();
    let r = app
        .clone()
        .oneshot(req(
            "PUT",
            &format!("/respondr/app/tenants/t1/campaigns/{cid}"),
            Some(key),
            Some(json!({"flow": broken})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let r = app
        .clone()
        .oneshot(req(
            "PUT",
            &format!("/respondr/app/tenants/t1/campaigns/{cid}/status"),
            Some(key),
            Some(json!({"status": "live"})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    // Schedule and toggle through the API.
    let r = app
        .clone()
        .oneshot(req(
            "PUT",
            &format!("/respondr/app/tenants/t1/numbers/{CLIENT_NUMBER}/toggle"),
            Some(key),
            Some(json!({"target": {"type": "campaign", "campaign_id": cid}, "hours": 4})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app
        .clone()
        .oneshot(req(
            "GET",
            "/respondr/app/tenants/t1/analytics?days=7",
            Some(key),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let r = app
        .clone()
        .oneshot(req("GET", "/respondr/admin/analytics", Some(key), None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
}

#[tokio::test]
async fn receptionist_from_a_flow_and_its_minutes() {
    let c = ckit().await;
    let camp = c.live("voice-receptionist").await;
    c.default_to(&camp).await;
    c.call("call.initiated", json!({})).await;
    c.call("call.answered", json!({})).await;
    assert!(c.k.telnyx.spoken()[0].contains("automated assistant"));
    // From here the receptionist module owns the call.
    c.k.clock.advance(Duration::seconds(130));
    c.call("call.hangup", json!({"hangup_cause": "normal_clearing"}))
        .await;
    let ev = c.events().await;
    assert!(ev.iter().any(|e| e.kind == kinds::TO_RECEPTIONIST));
    let m = ev
        .iter()
        .find(|e| e.kind == kinds::RECEPTIONIST_MINUTES)
        .unwrap();
    assert_eq!(m.units, 3);
    let _ = Trigger::Script;
}

/// Per-client branding in texts (kanban t_f35a94f4, Duet 01MAWPQ4 note 185, semi white label):
/// a client of an agency signs its text with its own name and the agency behind it; a tenant with
/// no agency, or an agency with no brand, is unchanged.
#[tokio::test]
async fn agency_brand_signs_client_texts() {
    use crate::types::Brand;
    let c = ckit().await;
    let s = &c.cs.svc.store;
    let mut t = s.get_tenant("t1").await.unwrap().unwrap();
    assert_eq!(
        runner::agency_signed(&c.cs, &t, "Hi there").await,
        "Hi there"
    );

    t.agency_id = Some("ag1".into());
    s.save_tenant(&t).await.unwrap();
    // No brand yet: still untouched.
    assert_eq!(
        runner::agency_signed(&c.cs, &t, "Hi there").await,
        "Hi there"
    );

    s.save_brand(&Brand {
        owner_id: "ag1".into(),
        display_name: "Agency One Group".into(),
        sender_name: "Agency One".into(),
        support_phone: None,
        support_url: None,
        logo_url: None,
        domain: None,
        hide_product_name: false,
    })
    .await
    .unwrap();
    let out = runner::agency_signed(&c.cs, &t, "Hi there").await;
    assert!(out.starts_with("Hi there"), "{out}");
    assert!(out.ends_with(&format!("- via Agency One")), "{out}");
    assert!(
        out.contains(&t.business_name),
        "the client's own name comes first: {out}"
    );
    // A text that already names the agency is not signed twice.
    let already = "Hi there, this is Agency One calling";
    assert_eq!(runner::agency_signed(&c.cs, &t, already).await, already);
}

#[tokio::test]
async fn analytics_is_always_on_with_every_switch_off() {
    // David, Dec 28: dashboards start on at login and can't be switched off.
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;
    let c = ckit_with(Switches::none(), 10_000).await;
    let app = routes::router(c.cs.clone());
    let get = |u: &str, auth: Option<&str>| {
        let mut b = Request::builder().method("GET").uri(u);
        if let Some(a) = auth {
            b = b.header("authorization", a);
        }
        b.body(Body::empty()).unwrap()
    };
    let key = "Bearer test-admin-key-0123456789abcdef";
    assert_eq!(
        app.clone()
            .oneshot(get("/respondr/app/tenants/t1/analytics?days=7", Some(key)))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.clone()
            .oneshot(get("/respondr/admin/analytics", Some(key)))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    // Still needs a sign-in.
    assert_eq!(
        app.clone()
            .oneshot(get("/respondr/app/tenants/t1/analytics", None))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert!(
        Feature::parse("analytics").is_none(),
        "there is no analytics switch to turn off"
    );
}

/// Duet 01MAY9WHXG: every capability is on and the campaign is Live and scheduled on the number,
/// but while the use gate is off (RESPONDR_USE_ENABLED unset) NOTHING runs — no call answered, no
/// campaign started, no text sent.
#[tokio::test]
async fn use_gate_off_blocks_campaigns_calls_and_texts() {
    let mut c = ckit().await;
    let camp = c.live("call-menu-voicemail-or-text").await;
    c.default_to(&camp).await;
    c.cs.svc.cfg.use_enabled = false;
    c.k.svc.cfg.use_enabled = false;

    // An inbound call is not answered by the campaign.
    assert_eq!(c.call("call.initiated", json!({})).await, Handled::No);
    assert!(c.k.telnyx.actions_named("answer").is_empty());

    // A missed call plans no text back and starts no campaign run.
    let res = events::on_missed_call(&c.cs, "t1", CALLER).await.unwrap();
    assert!(!res.plan.text_back);
    assert_eq!(res.campaign_run, None);

    // A reply takes no step, the runner tick is a no-op, no run exists, nothing was texted.
    assert_eq!(runner::tick(&c.cs).await.unwrap(), 0);
    assert!(c.cs.store.active_run("t1", CALLER).await.unwrap().is_none());
    assert!(c.texts().is_empty());
    assert!(c.owner_texts().is_empty());
}

/// Calendar merge fields: `{next_open_date}` / `{next_open_time}` come from the CoreSwift calendar's
/// first open time when the text goes out, in the workspace's own timezone; when the calendar is
/// unreachable the neutral wording is used instead (no time is ever promised off a dead calendar).
#[tokio::test]
async fn calendar_merge_fields_fill_from_the_next_open_time() {
    let c = ckit().await;
    let mut camp = c.live("missed-call-text-back").await;
    for n in &mut camp.flow.nodes {
        if n.id == "text" {
            n.kind = flow::NodeKind::SendSms {
                text: "Hi {caller_first_name}, we can fit you in {next_open_date} at {next_open_time}.".into(),
                media_url: None,
            };
        }
    }
    c.cs.store.save_campaign(&camp).await.unwrap();
    c.default_to(&camp).await;
    events::on_missed_call(&c.cs, "t1", CALLER).await.unwrap();
    let t = c.texts();
    // The mock calendar's first open time is 2027-01-06 14:00 UTC = Wed, Jan 6 at 9:00 AM in New York.
    assert!(
        t[0].contains("we can fit you in Wed, Jan 6 at 9:00 AM."),
        "{t:?}"
    );
}

#[tokio::test]
async fn calendar_merge_fields_fall_back_when_the_calendar_is_down() {
    let c = ckit().await;
    *c.k.cs.down.lock().unwrap() = true;
    let mut camp = c.live("missed-call-text-back").await;
    for n in &mut camp.flow.nodes {
        if n.id == "text" {
            n.kind = flow::NodeKind::SendSms {
                text: "We can fit you in {next_open_date} at {next_open_time}.".into(),
                media_url: None,
            };
        }
    }
    c.cs.store.save_campaign(&camp).await.unwrap();
    c.default_to(&camp).await;
    events::on_missed_call(&c.cs, "t1", CALLER).await.unwrap();
    let t = c.texts();
    assert!(
        t[0].contains("We can fit you in the next open day at an open time."),
        "{t:?}"
    );
    assert!(!t[0].contains('{'), "no raw merge token in the text: {t:?}");
}

#[tokio::test]
async fn inbound_text_keyword_filter_controls_the_start() {
    let c = ckit().await;
    let mut camp = c.live("inbound-text").await;
    camp.flow.trigger_keywords = vec!["GUIDE".into(), "price list".into()];
    c.cs.store.save_campaign(&camp).await.unwrap();
    c.default_to(&camp).await;

    // A first text that is not a keyword does not start the campaign.
    c.text("hello there").await;
    assert!(
        c.cs.store.active_run("t1", CALLER).await.unwrap().is_none(),
        "non-matching text must not start the campaign"
    );
    assert_eq!(c.count(kinds::REPLIED).await, 0);
    assert!(
        !c.texts().iter().any(|t| t.contains("Thanks for texting")),
        "no campaign text on a non-match: {:?}",
        c.texts()
    );

    // A matching first text (case and punctuation ignored) starts the campaign.
    assert_eq!(c.text("  guide! ").await, Handled::Yes);
    assert!(
        c.cs.store.active_run("t1", CALLER).await.unwrap().is_some(),
        "matching keyword starts a run"
    );
    let t = c.texts();
    assert!(t.last().unwrap().contains("Thanks for texting"), "{t:?}");
    assert_eq!(c.count(kinds::REPLIED).await, 1);

    // STOP still goes to consent first, never the keyword path: it opts the caller out and
    // ends the run the keyword started.
    assert_eq!(c.text("STOP").await, Handled::Yes);
    assert_eq!(c.count(kinds::OPTED_OUT).await, 1);
    assert!(c.cs.store.active_run("t1", CALLER).await.unwrap().is_none());
}

// ---------------------------------------------------------------------------------------------
// Template library: admin assign per plan + monthly template drops

/// A campaign kit whose accounts sit on the given plans (account id, plan slug).
pub async fn ckit_plans(plans: &[(&str, &str)]) -> CKit {
    let k = kit_with(Switches::all()).await;
    let store: Arc<dyn store::CampaignStore> =
        Arc::new(store::MemoryCampaignStore::with_tenant_plans(plans));
    let meter = Arc::new(TestMeter::with(10_000));
    let cs = CampaignServices::new(k.svc.clone(), store, meter.clone());
    CKit { k, cs, meter }
}

#[tokio::test]
async fn admin_assign_per_plan_unlocks_the_template_for_that_plan_only() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;
    let c = ckit_plans(&[("t1", "pro"), ("t2", "free")]).await;
    let app = routes::router(c.cs.clone());
    let key = "Bearer test-admin-key-0123456789abcdef";
    let req = |m: &str, u: &str, auth: Option<&str>, body: Option<serde_json::Value>| {
        let mut b = Request::builder().method(m).uri(u);
        if let Some(a) = auth {
            b = b.header("authorization", a);
        }
        match body {
            Some(j) => b
                .header("content-type", "application/json")
                .body(Body::from(j.to_string()))
                .unwrap(),
            None => b.body(Body::empty()).unwrap(),
        }
    };
    let tid = "call-menu-voicemail-or-text";
    // Without the admin key: refused.
    let r = app
        .clone()
        .oneshot(req(
            "PUT",
            &format!("/respondr/admin/campaign-templates/{tid}/plans"),
            None,
            Some(json!({"plan_slugs": ["pro"]})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    // Admin assigns the library template to the pro plan.
    let r = app
        .clone()
        .oneshot(req(
            "PUT",
            &format!("/respondr/admin/campaign-templates/{tid}/plans"),
            Some(key),
            Some(json!({"plan_slugs": ["pro"]})),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(
        &http_body_util::BodyExt::collect(r.into_body())
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(v["plan_slugs"], json!(["pro"]));
    // The plan resolution comes from the account's own plan (None = read the store).
    let pro = library::for_tenant(&c.cs, "t1", None).await.unwrap();
    assert!(pro.iter().any(|i| i.template.id == tid), "pro sees it");
    let free = library::for_tenant(&c.cs, "t2", None).await.unwrap();
    assert!(
        !free.iter().any(|i| i.template.id == tid),
        "a free account does not"
    );
    // An explicit plan argument still wins (the admin preview keeps working).
    let as_free = library::for_tenant(&c.cs, "t1", Some("free")).await.unwrap();
    assert!(!as_free.iter().any(|i| i.template.id == tid));
}

#[tokio::test]
async fn monthly_template_drop_delivers_once_on_release_date_to_matching_plans() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;
    let c = ckit_plans(&[("t1", "starter"), ("t2", "enterprise")]).await;
    let app = routes::router(c.cs.clone());
    let key = "Bearer test-admin-key-0123456789abcdef";
    let req = |m: &str, u: &str, auth: Option<&str>, body: Option<serde_json::Value>| {
        let mut b = Request::builder().method(m).uri(u);
        if let Some(a) = auth {
            b = b.header("authorization", a);
        }
        match body {
            Some(j) => b
                .header("content-type", "application/json")
                .body(Body::from(j.to_string()))
                .unwrap(),
            None => b.body(Body::empty()).unwrap(),
        }
    };
    let tid = "call-menu-voicemail-or-text";
    // Queue a February drop for the starter plan only.
    let r = app
        .clone()
        .oneshot(req(
            "POST",
            "/respondr/admin/template-drops",
            Some(key),
            Some(json!({
                "name": "February drop",
                "release_month": "2027-02",
                "plan_slugs": ["starter"],
                "template_ids": [tid],
            })),
        ))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_slice(
        &http_body_util::BodyExt::collect(r.into_body())
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    let drop_id = v["drop"]["id"].as_str().unwrap().to_string();
    assert_eq!(v["drop"]["status"], "queued");
    assert_eq!(v["drop"]["release_date"], "2027-02-01");
    // Held out of the library until delivered (the clock is 5 Jan 2027).
    let before = library::for_tenant(&c.cs, "t1", None).await.unwrap();
    assert!(!before.iter().any(|i| i.template.id == tid));
    // Not due yet: the worker tick delivers nothing.
    runner::tick(&c.cs).await.unwrap();
    assert!(c.cs.store.deliveries(None).await.unwrap().is_empty());
    // Release date arrives: the tick delivers to the starter account only, once.
    c.k.clock.advance(Duration::days(30));
    runner::tick(&c.cs).await.unwrap();
    let dls = c.cs.store.deliveries(None).await.unwrap();
    assert_eq!(dls.len(), 1, "{dls:?}");
    assert_eq!(dls[0].tenant_id, "t1");
    assert_eq!(dls[0].plan_slug, "starter");
    assert_eq!(dls[0].drop_id, drop_id);
    // A second tick never duplicates a delivery.
    runner::tick(&c.cs).await.unwrap();
    assert_eq!(c.cs.store.deliveries(None).await.unwrap().len(), 1);
    // The delivered account sees it marked "New this month"; the other plan does not.
    let got = library::for_tenant(&c.cs, "t1", None).await.unwrap();
    let item = got.iter().find(|i| i.template.id == tid).expect("delivered");
    assert!(item.delivered && item.new_this_month, "{item:?}");
    let other = library::for_tenant(&c.cs, "t2", None).await.unwrap();
    assert!(!other.iter().any(|i| i.template.id == tid));
    // The admin drop list reports the delivery, and release-now works on a queued drop.
    let r = app
        .clone()
        .oneshot(req("GET", "/respondr/admin/template-drops", Some(key), None))
        .await
        .unwrap();
    let list: serde_json::Value = serde_json::from_slice(
        &http_body_util::BodyExt::collect(r.into_body())
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(list[0]["delivered"], 1);
    assert_eq!(list[0]["drop"]["status"], "released");
}
