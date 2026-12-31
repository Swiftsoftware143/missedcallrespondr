//! The template library. Built-in templates are written here (so every deploy has them, and
//! edits are reviewed like code); the admin can add custom ones, edit copies, and assign
//! ("drop") templates to client accounts, the same way the Agent Hub library works.
//!
//! **Admin menu** (SwiftSoftware admin): every template, built-in and custom, with labels,
//! the add-on it needs, which plans unlock it, release date, and the client accounts it is
//! assigned to. Actions: edit, duplicate, assign to account, remove from account, download.
//!
//! **User menu** (a client): templates their plan unlocks plus any assigned to them, grouped
//! by Core, Voice receptionist and Smart texting. A template whose add-on is off shows as
//! locked with "Part of the Smart texting add-on" (no prices outside the app's billing screen).
//! Actions: preview, download (.docx, .txt, .json), "Use this template" (opens the builder
//! with the flow prefilled), and for scripts, "Use this wording".

use super::flow::{Edge, Flow, Node, NodeKind, ScheduleBranch, SplitRoute, TimeWindow, Trigger};
use super::*;
use crate::{Feature, Result};

pub const STRATEGY_LABELS: &[&str] = &[
    "Speed to Lead",
    "Yes Ladder",
    "Always Answered",
    "Give Give Ask",
    "Win Back",
];

fn good_for_local() -> Vec<String> {
    [
        "Home services",
        "Plumbing",
        "HVAC",
        "Handyman",
        "Auto detailing",
        "Junk removal",
        "Moving",
        "Pool service",
        "Trash can cleaning",
        "Pet services",
        "Courier and delivery",
        "Law offices",
        "Real estate teams",
        "Restaurants",
        "Marketing agencies",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn labels(strategy: &str, t: Temperature, we_use: &[&str]) -> Labels {
    Labels {
        strategy: strategy.into(),
        temperature: t,
        good_for: good_for_local(),
        we_use_it_for: we_use.iter().map(|s| s.to_string()).collect(),
    }
}

fn part(key: &str, title: &str, spoken: bool, text: &str, note: Option<&str>) -> ScriptPart {
    ScriptPart {
        key: key.into(),
        title: title.into(),
        text: text.into(),
        spoken,
        note: note.map(String::from),
    }
}

/// Small helper to lay out a flow on the canvas: (id, column, row, kind, label).
struct Fb {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}
impl Fb {
    fn new() -> Self {
        Self {
            nodes: vec![],
            edges: vec![],
        }
    }
    fn n(mut self, id: &str, col: f32, row: f32, label: &str, kind: NodeKind) -> Self {
        self.nodes.push(Node {
            id: id.into(),
            kind,
            label: Some(label.into()),
            x: 80.0 + col * 230.0,
            y: 40.0 + row * 120.0,
        });
        self
    }
    fn e(mut self, from: &str, port: &str, to: &str) -> Self {
        self.edges.push(Edge {
            from: from.into(),
            port: port.into(),
            to: to.into(),
        });
        self
    }
    fn flow(self, trigger: Trigger) -> Flow {
        Flow {
            trigger,
            trigger_keywords: vec![],
            nodes: self.nodes,
            edges: self.edges,
        }
    }
}

fn sms(t: &str) -> NodeKind {
    NodeKind::SendSms {
        text: t.into(),
        media_url: None,
    }
}
fn say(t: &str) -> NodeKind {
    NodeKind::PlayRecording {
        text: t.into(),
        audio_url: None,
    }
}
fn wait_reply(h: u32) -> NodeKind {
    NodeKind::WaitForReply {
        yes_words: super::flow::default_yes(),
        no_words: super::flow::default_no(),
        wait_hours: h,
    }
}

/// David's choice (Dec 27): a NO gets one friendly closing text, the lead is closed as not
/// interested (kept on record, reopens if they text back), automatic texts stop, and the owner
/// sees it in the daily summary instead of an instant alert. STOP is separate (consent module).
pub const NO_TEXT: &str =
    "No problem, thanks for letting us know. If anything changes, just reply here.";

/// The YES / NO / no-match branch shared by the call menu, the YES/NO text-back and inbound texts.
fn yes_no_branch(b: Fb, from: &str, col: f32, row: f32) -> Fb {
    b.n("wait", col, row, "Wait for YES or NO", wait_reply(48))
        .e(from, "next", "wait")
        .n(
            "yes_thanks",
            col - 1.0,
            row + 1.0,
            "YES: thank them",
            sms("Great, thanks! {owner_name} will call you back as soon as they can."),
        )
        .n(
            "yes_times",
            col - 1.0,
            row + 2.0,
            "YES: offer open times",
            NodeKind::OfferTimes {
                intro: "Or pick a time that works for you:".into(),
            },
        )
        .n(
            "yes_owner",
            col - 1.0,
            row + 3.0,
            "YES: alert the owner",
            NodeKind::NotifyOwner {
                text: "Hot lead: replied YES about {service}. Please call them back.".into(),
            },
        )
        .n(
            "no_thanks",
            col,
            row + 1.0,
            "NO: one friendly closing text",
            sms(NO_TEXT),
        )
        .n(
            "no_summary",
            col,
            row + 2.0,
            "NO: add to the daily summary",
            NodeKind::OwnerSummary {
                text: "Replied NO to \"{service}\". Closed as not interested.".into(),
            },
        )
        .n(
            "no_close",
            col,
            row + 3.0,
            "NO: close the lead",
            NodeKind::CloseLead {
                reason: "not interested".into(),
            },
        )
        .n(
            "nm_again",
            col + 1.0,
            row + 1.0,
            "No match: ask again",
            sms("Sorry, I didn't catch that. Reply YES or NO, or just tell us what you need."),
        )
        .n("wait2", col + 1.0, row + 2.0, "Wait again", wait_reply(24))
        .n(
            "nm_owner",
            col + 1.0,
            row + 3.0,
            "Still unclear: alert the owner",
            NodeKind::NotifyOwner {
                text: "A lead texted back and needs a person. Check their texts.".into(),
            },
        )
        .n("end", col, row + 4.0, "End", NodeKind::End)
        .e("wait", "yes", "yes_thanks")
        .e("yes_thanks", "next", "yes_times")
        .e("yes_times", "next", "yes_owner")
        .e("yes_owner", "next", "end")
        .e("wait", "no", "no_thanks")
        .e("no_thanks", "next", "no_summary")
        .e("no_summary", "next", "no_close")
        .e("no_close", "next", "end")
        .e("wait", "no_match", "nm_again")
        .e("nm_again", "next", "wait2")
        .e("wait2", "yes", "yes_thanks")
        .e("wait2", "no", "no_thanks")
        .e("wait2", "no_match", "nm_owner")
        .e("wait2", "timeout", "end")
        .e("nm_owner", "next", "end")
        .e("wait", "timeout", "end")
}

#[allow(clippy::too_many_arguments)]
fn base(
    id: &str,
    name: &str,
    summary: &str,
    category: Category,
    add_on: Option<&str>,
    trigger: Trigger,
    labels: Labels,
    requires: Vec<Feature>,
    script: Vec<ScriptPart>,
    flow: Option<Flow>,
) -> Template {
    Template {
        id: id.into(),
        name: name.into(),
        summary: summary.into(),
        category,
        add_on: add_on.map(String::from),
        trigger,
        labels,
        requires,
        script,
        flow,
        plan_slugs: vec![],
        released_on: None,
        built_in: true,
        version: 1,
        to_confirm: vec![],
        defaults: HashMap::new(),
    }
}

/// Every built-in template.
pub fn builtins() -> Vec<Template> {
    let core = vec![Feature::CampaignFlows];
    let smart = Some("Smart texting");
    let voice = Some("Voice receptionist");

    // 1. David's "SMS Campaign Flow" (call menu, voicemail, text, YES/NO).
    let b = Fb::new()
        .n("start", 1.0, 0.0, "Start", NodeKind::Start)
        .n("greeting", 1.0, 1.0, "Play greeting", say("Thanks for calling {business}. Sorry we couldn't get to the phone."))
        .n("menu", 1.0, 2.0, "Menu: press 1 for voicemail", NodeKind::Menu { prompt: "To leave a voicemail, press 1. Or stay on the line and we'll text you right now so we can help faster.".into(), digits: vec!["1".into()], timeout_secs: 6 })
        .n("voicemail", 0.0, 3.0, "Take a voicemail", NodeKind::CaptureVoicemail { prompt: "Please leave your name and what you need after the beep. Your message will be recorded.".into(), max_secs: 120 })
        .n("vm_hangup", 0.0, 4.0, "Hang up", NodeKind::Hangup)
        .n("vm_text", 0.0, 5.0, "Text after voicemail", sms("Thanks for your message! This is {business}. We got your voicemail and {owner_name} will call you back as soon as they can."))
        .n("vm_end", 0.0, 6.0, "End", NodeKind::End)
        .n("no_key", 2.0, 3.0, "Play: we'll text you", say("No problem. We're sending you a text now. Goodbye."))
        .n("hangup", 2.0, 4.0, "Hang up", NodeKind::Hangup)
        .n("ask", 2.0, 5.0, "Text: is this about...?", sms("Sorry I missed your call. Is this about {service}? Reply YES or NO."))
        .e("start", "next", "greeting")
        .e("greeting", "next", "menu")
        .e("menu", "1", "voicemail")
        .e("menu", "timeout", "no_key")
        .e("menu", "invalid", "no_key")
        .e("voicemail", "next", "vm_hangup")
        .e("vm_hangup", "next", "vm_text")
        .e("vm_text", "next", "vm_end")
        .e("no_key", "next", "hangup")
        .e("hangup", "next", "ask");
    let flow = yes_no_branch(b, "ask", 2.0, 6.0).flow(Trigger::InboundCall);
    let mut t1 = base(
        "call-menu-voicemail-or-text",
        "Call menu: voicemail or text (SMS Campaign Flow)",
        "Answers the call, plays a greeting and a menu. Press 1 leaves a voicemail and gets a thank-you text. No key, or a wrong key, gets a text asking if the call is about your main service, with YES and NO handled.",
        Category::Core,
        None,
        Trigger::InboundCall,
        labels("Speed to Lead", Temperature::Warm, &["SwiftImpact Solutions: ADA website compliance line"]),
        core.clone(),
        vec![
            part("greeting", "Greeting", true, "Thanks for calling {business}. Sorry we couldn't get to the phone.", Some("Friendly, under 6 seconds.")),
            part("menu", "Menu prompt", true, "To leave a voicemail, press 1. Or stay on the line and we'll text you right now so we can help faster.", Some("Pause briefly after \"press 1\".")),
            part("voicemail_prompt", "Voicemail prompt", true, "Please leave your name and what you need after the beep. Your message will be recorded.", Some("Keep \"will be recorded\": Florida needs everyone on a call to agree to a recording.")),
            part("no_key", "No key pressed", true, "No problem. We're sending you a text now. Goodbye.", None),
            part("vm_text", "Text after a voicemail", false, "Thanks for your message! This is {business}. We got your voicemail and {owner_name} will call you back as soon as they can.", None),
            part("ask", "Text when no key was pressed", false, "Sorry I missed your call. Is this about {service}? Reply YES or NO.", None),
            part("yes", "Reply to YES", false, "Great, thanks! {owner_name} will call you back as soon as they can. Or pick a time that works for you: (open times from the calendar)", None),
            part("no", "Reply to NO (then the lead closes)", false, NO_TEXT, Some("Closes the lead as not interested and stops automatic texts. It shows in your daily summary, and the lead reopens if they text back.")),
            part("no_match", "Reply to anything else", false, "Sorry, I didn't catch that. Reply YES or NO, or just tell us what you need.", None),
        ],
        Some(flow),
    );
    t1.defaults.insert(
        "service".into(),
        "getting your website ADA compliant".into(),
    );

    // 2. Basic missed-call text-back.
    let t2 = base(
        "missed-call-text-back",
        "Missed-call text-back",
        "Texts the caller within seconds of a missed call and alerts the owner when they answer.",
        Category::Core,
        None,
        Trigger::MissedCall,
        labels("Speed to Lead", Temperature::Warm, &[]),
        core.clone(),
        vec![part("text_back", "Text-back", false, "Hi, this is {business}. Sorry we missed your call! How can we help? Reply here and we'll get right back to you.", None)],
        Some(
            Fb::new()
                .n("start", 0.0, 0.0, "Start", NodeKind::Start)
                .n("text", 0.0, 1.0, "Text-back", sms("Hi, this is {business}. Sorry we missed your call! How can we help? Reply here and we'll get right back to you."))
                .n("wait", 0.0, 2.0, "Wait for a reply", wait_reply(48))
                .n("owner", 0.0, 3.0, "Alert the owner", NodeKind::NotifyOwner { text: "A missed caller texted back. Check their texts.".into() })
                .n("end", 1.0, 3.0, "End", NodeKind::End)
                .e("start", "next", "text")
                .e("text", "next", "wait")
                .e("wait", "yes", "owner")
                .e("wait", "no", "owner")
                .e("wait", "no_match", "owner")
                .e("wait", "timeout", "end")
                .e("owner", "next", "end")
                .flow(Trigger::MissedCall),
        ),
    );

    // 3. Text-back with YES / NO.
    let b = Fb::new().n("start", 1.0, 0.0, "Start", NodeKind::Start).n("ask", 1.0, 1.0, "Text: is this about...?", sms("Hi, this is {business}. Sorry we missed your call! Is this about {service}? Reply YES or NO.")).e("start", "next", "ask");
    let t3 = base(
        "missed-call-yes-no",
        "Missed-call text-back with YES / NO",
        "Texts the missed caller a yes-or-no question about your main service, then offers open times on YES.",
        Category::Core,
        None,
        Trigger::MissedCall,
        labels("Yes Ladder", Temperature::Warm, &[]),
        core.clone(),
        vec![
            part("ask", "First text", false, "Hi, this is {business}. Sorry we missed your call! Is this about {service}? Reply YES or NO.", None),
            part("yes", "Reply to YES", false, "Great, thanks! {owner_name} will call you back as soon as they can. Or pick a time that works for you: (open times from the calendar)", None),
            part("no", "Reply to NO (then the lead closes)", false, NO_TEXT, Some("Closes the lead as not interested and stops automatic texts. It shows in your daily summary, and the lead reopens if they text back.")),
        ],
        Some(yes_no_branch(b, "ask", 1.0, 2.0).flow(Trigger::MissedCall)),
    );

    // 4. Inbound text.
    let b = Fb::new().n("start", 1.0, 0.0, "Start", NodeKind::Start).n("ask", 1.0, 1.0, "Text: thanks for texting", sms("Thanks for texting {business}! Is this about {service}? Reply YES or NO, or tell us what you need.")).e("start", "next", "ask");
    let t4 = base(
        "inbound-text",
        "Inbound text: answer people who text first",
        "Answers anyone who texts the number first, asks one yes-or-no question and offers open times on YES.",
        Category::Core,
        None,
        Trigger::InboundText,
        labels("Speed to Lead", Temperature::Hot, &[]),
        core.clone(),
        vec![part("ask", "First reply", false, "Thanks for texting {business}! Is this about {service}? Reply YES or NO, or tell us what you need.", None)],
        Some(yes_no_branch(b, "ask", 1.0, 2.0).flow(Trigger::InboundText)),
    );

    // 5. Open hours: transfer; after hours: call menu.
    let t5 = base(
        "open-hours-transfer-after-hours-menu",
        "Open hours: transfer to the owner. After hours: voicemail or text",
        "During business hours the call goes to the owner's phone. After hours it gets the voicemail-or-text menu.",
        Category::Core,
        None,
        Trigger::InboundCall,
        labels("Always Answered", Temperature::Warm, &[]),
        vec![Feature::CampaignFlows, Feature::CampaignSwitching],
        vec![
            part("transfer", "Before the transfer", true, "Thanks for calling {business}. Connecting you now.", None),
            part("after_hours", "After hours", true, "Thanks for calling {business}. We're closed right now. To leave a voicemail, press 1. Or stay on the line and we'll text you.", None),
        ],
        Some(
            Fb::new()
                .n("start", 1.0, 0.0, "Start", NodeKind::Start)
                .n("hours", 1.0, 1.0, "Open hours?", NodeKind::Schedule { branches: vec![ScheduleBranch { port: "open".into(), window: TimeWindow { days: vec![0, 1, 2, 3, 4], start_min: 8 * 60, end_min: 17 * 60 } }] })
                .n("transfer", 0.0, 2.0, "Transfer to the owner", NodeKind::Transfer { announce: "Thanks for calling {business}. Connecting you now.".into() })
                .n("menu", 2.0, 2.0, "After-hours menu", NodeKind::Menu { prompt: "Thanks for calling {business}. We're closed right now. To leave a voicemail, press 1. Or stay on the line and we'll text you.".into(), digits: vec!["1".into()], timeout_secs: 6 })
                .n("vm", 1.5, 3.0, "Take a voicemail", NodeKind::CaptureVoicemail { prompt: "Please leave your name and what you need after the beep. Your message will be recorded.".into(), max_secs: 120 })
                .n("bye", 2.5, 3.0, "Play: we'll text you", say("We're sending you a text now. Goodbye."))
                .n("hangup", 2.0, 4.0, "Hang up", NodeKind::Hangup)
                .n("text", 2.0, 5.0, "Text after the call", sms("Thanks for calling {business}! We're closed now, but {owner_name} will get back to you first thing. Reply here with anything we should know."))
                .n("end", 2.0, 6.0, "End", NodeKind::End)
                .e("start", "next", "hours")
                .e("hours", "open", "transfer")
                .e("hours", "otherwise", "menu")
                .e("menu", "1", "vm")
                .e("menu", "timeout", "bye")
                .e("menu", "invalid", "bye")
                .e("vm", "next", "hangup")
                .e("bye", "next", "hangup")
                .e("hangup", "next", "text")
                .e("text", "next", "end")
                .flow(Trigger::InboundCall),
        ),
    );

    // 6. Split test inside a flow.
    let b = Fb::new()
        .n("start", 1.0, 0.0, "Start", NodeKind::Start)
        .n("split", 1.0, 1.0, "Split test: which first text?", NodeKind::SplitTest { test_key: "first-text".into(), routes: vec![SplitRoute { port: "a".into(), weight: 50 }, SplitRoute { port: "b".into(), weight: 50 }] })
        .n("text_a", 0.0, 2.0, "A: open question", sms("Hi, this is {business}. Sorry we missed your call! How can we help? Reply here and we'll get right back to you."))
        .n("ask", 2.0, 2.0, "B: yes-or-no question", sms("Hi, this is {business}. Sorry we missed your call! Is this about {service}? Reply YES or NO."))
        .n("wait_a", 0.0, 3.0, "Wait for a reply", wait_reply(48))
        .n("owner_a", 0.0, 4.0, "Alert the owner", NodeKind::NotifyOwner { text: "A missed caller texted back. Check their texts.".into() })
        .e("start", "next", "split")
        .e("split", "a", "text_a")
        .e("split", "b", "ask")
        .e("text_a", "next", "wait_a")
        .e("wait_a", "yes", "owner_a")
        .e("wait_a", "no", "owner_a")
        .e("wait_a", "no_match", "owner_a")
        .e("wait_a", "timeout", "end")
        .e("owner_a", "next", "end");
    let t6 = base(
        "split-test-first-text",
        "Split test: open question vs YES / NO",
        "Half of missed callers get an open question, half get a yes-or-no question. The dashboard shows which gets more replies and bookings.",
        Category::Core,
        None,
        Trigger::MissedCall,
        labels("Yes Ladder", Temperature::Warm, &[]),
        vec![Feature::CampaignFlows, Feature::SplitTesting],
        vec![
            part("a", "Version A", false, "Hi, this is {business}. Sorry we missed your call! How can we help? Reply here and we'll get right back to you.", None),
            part("b", "Version B", false, "Hi, this is {business}. Sorry we missed your call! Is this about {service}? Reply YES or NO.", None),
        ],
        Some(yes_no_branch(b, "ask", 2.0, 3.0).flow(Trigger::MissedCall)),
    );

    // 7 to 13. Add-on scripts.
    let t7 = base(
        "voice-receptionist",
        "Voice receptionist",
        "Answers every call with an AI receptionist that answers questions from your business info, books from the CoreSwift calendar, transfers or takes a message.",
        Category::AddOn,
        voice,
        Trigger::InboundCall,
        labels("Always Answered", Temperature::Warm, &[]),
        vec![Feature::CampaignFlows, Feature::VoiceReceptionist],
        vec![
            part("greeting", "Greeting", true, "Thanks for calling {business}. You've reached the automated assistant.", Some("Says up front that it's automated.")),
            part("recording_notice", "Recording notice", true, "This call may be recorded so we can follow up.", Some("Spoken before recording starts. Wording to be checked by a lawyer.")),
            part("ask", "Open question", true, "How can I help you today?", None),
            part("offer_times", "Offering times", true, "I have Wednesday at 2, Wednesday at 4, or Thursday at 9. Which works best?", Some("Times are read from the CoreSwift calendar on every call.")),
            part("booked", "After booking", true, "You're booked for Wednesday at 2. I'll text you a confirmation. Is there anything else?", None),
            part("time_taken", "When a time just filled", true, "Sorry, that time was just taken. I have Wednesday at 4 or Thursday at 9. Which works best?", None),
            part("transfer", "Transfer", true, "Sure, connecting you now.", None),
            part("message", "Taking a message", true, "Let me take a message so the team can call you back. What would you like them to know?", None),
            part("goodbye", "Goodbye", true, "Got it. I've passed that to the team, and they'll get back to you. Thanks for calling. Goodbye.", None),
        ],
        Some(Fb::new().n("start", 0.0, 0.0, "Start", NodeKind::Start).n("ai", 0.0, 1.0, "Voice receptionist", NodeKind::Receptionist).e("start", "next", "ai").flow(Trigger::InboundCall)),
    );
    let t8 = base(
        "outbound-callback",
        "Callback within two minutes",
        "Calls a missed caller back within about a minute (only with their consent on file), and hands them to the receptionist when a person answers.",
        Category::AddOn,
        voice,
        Trigger::Script,
        labels("Speed to Lead", Temperature::Warm, &[]),
        vec![Feature::OutboundCaller],
        vec![
            part("opener", "When a person answers", true, "Hi, this is the automated assistant for {business}, calling you back about the call we just missed. How can we help?", Some("Says it's automated in the first sentence.")),
            part("voicemail", "When voicemail answers", true, "Hi, this is {business} returning your call. Reply to our text or call us back any time. Thanks!", Some("Under 15 seconds.")),
        ],
        None,
    );
    let t9 = base(
        "voicemail-drop",
        "Voicemail drop",
        "Leaves a short recorded message on voicemail for leads who agreed to calls. Hangs up politely if a person answers.",
        Category::AddOn,
        voice,
        Trigger::Script,
        labels("Win Back", Temperature::Cold, &[]),
        vec![Feature::VoicemailDrop],
        vec![
            part("message", "Recorded message", true, "Hi, it's {owner_name} from {business}. I'm following up on your request about {service}. Text or call this number back when it's good for you. Thanks!", Some("Record it in your own voice, 20 to 30 seconds, as an mp3.")),
            part("person_answered", "If a person answers", true, "Sorry to bother you, we'll try you another time. Goodbye.", None),
        ],
        None,
    );
    let t10 = base(
        "book-by-text",
        "Book by text",
        "When someone asks to book, texts the next three open times from the CoreSwift calendar. Replying 1, 2 or 3 books it, after checking the time is still free.",
        Category::AddOn,
        smart,
        Trigger::Script,
        labels("Speed to Lead", Temperature::Hot, &[]),
        vec![Feature::ThreadBooking],
        vec![
            part("offer", "Open times", false, "{business}: here are the next open times:\n1) Wed 2 PM\n2) Wed 4 PM\n3) Thu 9 AM\nReply 1, 2, 3 to book.\nOr pick any time here: {booking_link}", Some("Times come from the CoreSwift calendar when the text goes out.")),
            part("booked", "Booked", false, "{business}: you're booked for Wed 2 PM. Reply here if you need to change it.", None),
            part("filled", "Time just filled", false, "{business}: sorry, that time just filled. Here are the next open times:", None),
            part("calendar_down", "Calendar can't be read", false, "{business}: you can pick a time that works for you here: {booking_link}", None),
        ],
        None,
    );
    let t11 = base(
        "lead-questions",
        "Text-back that finds leads",
        "After the text-back, asks two or three short questions (what they need, where, how soon), scores the lead and saves it in CoreSwift.",
        Category::AddOn,
        smart,
        Trigger::Script,
        labels("Give Give Ask", Temperature::Warm, &[]),
        vec![Feature::LeadFinder],
        vec![
            part("q1", "Question 1", false, "What can we help you with?", None),
            part("q2", "Question 2", false, "Thanks! What's your ZIP code?", None),
            part("q3", "Question 3", false, "Got it. How soon do you need this: today, this week, or just planning?", None),
            part("done", "Done", false, "Thanks! {owner_name} will reach out shortly.", None),
        ],
        None,
    );
    let t12 = base(
        "two-minute-alarm",
        "Two-minute alarm",
        "If a missed call hasn't been texted back within two minutes, pages the VA or owner.",
        Category::AddOn,
        smart,
        Trigger::Script,
        labels("Speed to Lead", Temperature::Warm, &[]),
        vec![Feature::TwoMinuteAlarm],
        vec![part(
            "page",
            "Page to staff",
            false,
            "Missed call for {business} has had no text-back for 2 minutes. Please follow up now.",
            Some("Sent from the alert number, never the client's own."),
        )],
        None,
    );
    let t13 = base(
        "pause-by-text",
        "Pause or cancel by text",
        "Customers on a repeat plan can reply PAUSE or CANCEL PLAN. A cancel is confirmed with one more reply first.",
        Category::AddOn,
        smart,
        Trigger::Script,
        labels("Win Back", Temperature::Hot, &[]),
        vec![Feature::PauseByText],
        vec![
            part("paused", "Paused", false, "{business}: your plan is paused. Reply RESUME any time.", None),
            part("confirm_cancel", "Confirm a cancel", false, "{business}: reply CONFIRM to cancel your plan, or ignore this to keep it.", Some("CANCEL on its own is a carrier opt-out word and stops all texts; plans use CANCEL PLAN.")),
            part("cancelled", "Cancelled", false, "{business}: your plan is cancelled. We'd love to have you back any time.", None),
        ],
        None,
    );
    vec![t1, t2, t3, t4, t5, t6, t7, t8, t9, t10, t11, t12, t13]
}

/// Built-ins plus custom templates (a custom template with a built-in's id replaces it).
pub async fn all(cs: &CampaignServices) -> Result<Vec<Template>> {
    let custom = cs.store.custom_templates().await?;
    let mut out: Vec<Template> = builtins()
        .into_iter()
        .filter(|b| !custom.iter().any(|c| c.id == b.id))
        .collect();
    out.extend(custom);
    Ok(out)
}

pub async fn get(cs: &CampaignServices, id: &str) -> Result<Option<Template>> {
    Ok(all(cs).await?.into_iter().find(|t| t.id == id))
}

/// How a template shows in a client's library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryItem {
    pub template: Template,
    /// Its add-on or switch isn't on for this client.
    pub locked: bool,
    /// "Part of the Smart texting add-on" and the like.
    pub lock_reason: Option<String>,
    pub assigned: bool,
    /// Delivered by a monthly template drop to this account.
    #[serde(default)]
    pub delivered: bool,
    /// Delivered this calendar month — shown as "New this month".
    #[serde(default)]
    pub new_this_month: bool,
}

/// The plan slug a client account sits on (the host's default plan when it has none).
pub async fn plan_for(cs: &CampaignServices, tenant_id: &str) -> Result<String> {
    Ok(cs
        .store
        .tenant_plan_slugs()
        .await?
        .into_iter()
        .find(|(t, _)| t == tenant_id)
        .map(|(_, p)| p)
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "free".to_string()))
}

/// The user menu: what this client sees. `plan_slug` is the client's payment plan; `None` reads
/// the plan the account is actually on (so a plan-limited template unlocks for that plan alone).
pub async fn for_tenant(
    cs: &CampaignServices,
    tenant_id: &str,
    plan_slug: Option<&str>,
) -> Result<Vec<LibraryItem>> {
    let now = cs.svc.clock.now();
    let today = now.date_naive();
    let month = today.format("%Y-%m").to_string();
    let owned_plan;
    let plan: &str = match plan_slug {
        Some(p) => p,
        None => {
            owned_plan = plan_for(cs, tenant_id).await?;
            &owned_plan
        }
    };
    let assigned: Vec<String> = cs
        .store
        .assignments(None, Some(tenant_id))
        .await?
        .into_iter()
        .map(|a| a.template_id)
        .collect();
    let delivered: Vec<Delivery> = cs.store.deliveries(Some(tenant_id)).await?;
    let in_drop = drops::active_drop_template_ids(cs).await?;
    let mut out = vec![];
    for t in all(cs).await? {
        let is_assigned = assigned.contains(&t.id);
        let drops_for: Vec<&Delivery> = delivered.iter().filter(|d| d.template_id == t.id).collect();
        let is_delivered = !drops_for.is_empty();
        let fresh = drops_for
            .iter()
            .any(|d| d.delivered_at.date_naive().format("%Y-%m").to_string() == month);
        let released = t.released_on.map(|d| d <= today).unwrap_or(true);
        let plan_ok = t.plan_slugs.is_empty() || t.plan_slugs.iter().any(|x| x == plan);
        let visible = is_assigned
            || is_delivered
            || (released
                && plan_ok
                && !in_drop.contains(&t.id)
                && (t.built_in || t.category != Category::Custom));
        if !visible {
            continue;
        }
        let mut missing = vec![];
        for f in &t.requires {
            if !cs.on(*f, tenant_id).await? {
                missing.push(*f);
            }
        }
        let lock_reason = if missing.is_empty() {
            None
        } else {
            Some(match &t.add_on {
                Some(a) => format!("Part of the {a} add-on"),
                None => format!(
                    "Turn on {} to use this",
                    missing
                        .iter()
                        .map(|f| f.as_str().replace('_', " "))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            })
        };
        out.push(LibraryItem {
            locked: lock_reason.is_some(),
            lock_reason,
            template: t,
            assigned: is_assigned,
            delivered: is_delivered,
            new_this_month: fresh,
        });
    }
    Ok(out)
}

/// A client's own copy of a template, as a draft campaign.
pub async fn use_template(
    cs: &CampaignServices,
    tenant_id: &str,
    template_id: &str,
    name: Option<&str>,
) -> Result<Campaign> {
    let t = get(cs, template_id)
        .await?
        .ok_or_else(|| crate::Error::NotFound(format!("template {template_id}")))?;
    let flow = t.flow.clone().ok_or_else(|| crate::Error::Invalid("this template is wording for an add-on, not a flow; use its wording in the add-on's settings".into()))?;
    let c = Campaign {
        id: new_id(),
        tenant_id: tenant_id.into(),
        name: name.map(String::from).unwrap_or_else(|| t.name.clone()),
        template_id: Some(t.id.clone()),
        flow,
        vars: t.defaults.clone(),
        status: CampaignStatus::Draft,
        updated_at: cs.svc.clock.now(),
    };
    cs.store.save_campaign(&c).await?;
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_flow_is_valid() {
        for t in builtins() {
            if let Some(f) = &t.flow {
                let p = super::super::flow::validate(f);
                assert!(
                    !super::super::flow::has_errors(&p),
                    "{}: {:?}",
                    t.id,
                    p.iter().filter(|x| x.error).collect::<Vec<_>>()
                );
                assert_eq!(f.trigger, t.trigger, "{}", t.id);
            }
            assert!(
                STRATEGY_LABELS.contains(&t.labels.strategy.as_str()),
                "{}",
                t.id
            );
            assert!(!t.script.is_empty(), "{}", t.id);
            for p in &t.script {
                for ph in super::super::flow::placeholders_in(&p.text) {
                    assert!(
                        super::super::flow::PLACEHOLDERS.contains(&ph.as_str()),
                        "{} {ph}",
                        t.id
                    );
                }
            }
        }
    }

    #[test]
    fn sms_campaign_flow_matches_the_doc() {
        let t = builtins()
            .into_iter()
            .find(|t| t.id == "call-menu-voicemail-or-text")
            .unwrap();
        let f = t.flow.unwrap();
        let kinds: Vec<&str> = f.nodes.iter().map(|n| n.kind.type_name()).collect();
        for k in [
            "start",
            "play_recording",
            "menu",
            "capture_voicemail",
            "send_sms",
            "wait_for_reply",
            "hangup",
        ] {
            assert!(kinds.contains(&k), "{k}");
        }
        assert_eq!(f.next("menu", "1").unwrap().id, "voicemail");
        assert_eq!(f.next("menu", "timeout").unwrap().id, "no_key");
        assert_eq!(f.next("menu", "invalid").unwrap().id, "no_key");
        assert!(t.to_confirm.is_empty(), "YES and NO are confirmed");
        assert_eq!(f.next("wait", "no").unwrap().id, "no_thanks");
        assert_eq!(f.next("no_thanks", "next").unwrap().id, "no_summary");
        assert_eq!(f.next("no_summary", "next").unwrap().id, "no_close");
    }
}
