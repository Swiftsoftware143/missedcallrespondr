//! The campaign flow graph: the same thing the visual builder draws. Nodes are the boxes on the
//! canvas, edges are the lines between them. Each node has named output ports (the little labels
//! under a box, like `1`, `timeout`, `yes`, `no`, `no_match`); an edge leaves one port and goes into
//! one node. Positions (`x`, `y`) are only for the canvas.
//!
//! [`validate`] runs on every save (API and builder) and before a flow can go live, so a broken
//! flow never reaches a caller.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

/// What starts a run of this flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    /// Someone calls the number and Respondr answers (usually forwarded on no answer). Voice steps allowed.
    InboundCall,
    /// The business missed a call (Respondr didn't answer it). Texts only.
    MissedCall,
    /// Someone texts the number first. Texts only.
    InboundText,
    /// Not a flow that runs: a script used by an add-on (receptionist, callback, voicemail drop).
    Script,
}

impl Trigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Trigger::InboundCall => "inbound_call",
            Trigger::MissedCall => "missed_call",
            Trigger::InboundText => "inbound_text",
            Trigger::Script => "script",
        }
    }
    pub fn voice_allowed(self) -> bool {
        self == Trigger::InboundCall
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SplitRoute {
    /// Port name, e.g. "a" / "b".
    pub port: String,
    /// Relative weight, e.g. 50 / 50 or 80 / 20.
    pub weight: u32,
}

/// A time window used by the Schedule node and by number schedules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimeWindow {
    /// 0 = Monday ... 6 = Sunday. Empty means every day.
    #[serde(default)]
    pub days: Vec<u8>,
    /// Minutes after local midnight, e.g. 480 = 8:00 am.
    pub start_min: u32,
    /// Exclusive. A window that ends before it starts runs past midnight (e.g. 18:00 to 08:00).
    pub end_min: u32,
}

impl TimeWindow {
    pub fn all_day(days: Vec<u8>) -> Self {
        Self {
            days,
            start_min: 0,
            end_min: 24 * 60,
        }
    }
    /// Is this local weekday (0 = Monday) and minute inside the window?
    pub fn contains(&self, weekday: u8, minute: u32) -> bool {
        let day_ok = |d: u8| self.days.is_empty() || self.days.contains(&d);
        if self.start_min <= self.end_min {
            day_ok(weekday) && minute >= self.start_min && minute < self.end_min
        } else {
            // Overnight: the evening part belongs to the start day, the morning part to the day before.
            (day_ok(weekday) && minute >= self.start_min)
                || (day_ok((weekday + 6) % 7) && minute < self.end_min)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleBranch {
    pub port: String,
    pub window: TimeWindow,
}

/// The box types on the canvas. Text fields can use placeholders such as `{business}`,
/// `{owner_name}`, `{service}`, `{booking_link}`, `{caller_first_name}` and the calendar fields
/// `{next_open_date}` / `{next_open_time}` (the first open time on the CoreSwift calendar).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NodeKind {
    /// Where the run starts. Port: `next`.
    Start,
    /// Plays a recorded file, or reads `text` aloud when there is no recording. Port: `next`.
    PlayRecording {
        #[serde(default)]
        text: String,
        #[serde(default)]
        audio_url: Option<String>,
    },
    /// "IVR - Multiple Choice": press a key. Ports: one per digit, plus `timeout` and `invalid`.
    Menu {
        prompt: String,
        digits: Vec<String>,
        #[serde(default = "default_menu_timeout")]
        timeout_secs: u32,
    },
    /// "Capture Message/Voicemail": prompt, beep, record. Port: `next` (with or without a message).
    CaptureVoicemail {
        prompt: String,
        #[serde(default = "default_vm_secs")]
        max_secs: u32,
    },
    /// "Send SMS/MMS". Port: `next`.
    SendSms {
        text: String,
        #[serde(default)]
        media_url: Option<String>,
    },
    /// Waits for a text back and routes it. Ports: `yes`, `no`, `no_match`, `timeout`.
    WaitForReply {
        #[serde(default = "default_yes")]
        yes_words: Vec<String>,
        #[serde(default = "default_no")]
        no_words: Vec<String>,
        #[serde(default = "default_wait_hours")]
        wait_hours: u32,
    },
    /// "Random Route / Split Test": sends each person down one route by weight. The same person
    /// always gets the same route. Ports: one per route.
    SplitTest {
        test_key: String,
        routes: Vec<SplitRoute>,
    },
    /// Routes by day and time (business's time zone). Ports: one per branch, plus `otherwise`.
    Schedule { branches: Vec<ScheduleBranch> },
    /// Texts the next open times read from the CoreSwift calendar ("Reply 1, 2 or 3 to book"),
    /// with the booking link; only the link when the calendar can't be read. Port: `next`.
    OfferTimes {
        #[serde(default = "default_offer_intro")]
        intro: String,
    },
    /// Texts a booking link (CoreSwift). Port: `next`.
    SendBookingLink { text: String },
    /// Asks staff to call back, and books an automatic callback when the Outbound Caller add-on is on. Port: `next`.
    OfferCallback {
        #[serde(default)]
        text: String,
    },
    /// Texts the owner (from the alert number). Port: `next`.
    NotifyOwner { text: String },
    /// Adds a line to the owner's daily summary instead of texting them now. Port: `next`.
    OwnerSummary { text: String },
    /// Marks the lead closed and stops campaign texts to them (not an opt-out; STOP is separate). Port: `next` (optional).
    CloseLead {
        #[serde(default)]
        reason: String,
    },
    /// Hands the live call to the Voice Receptionist add-on. Ends the flow.
    Receptionist,
    /// Transfers the live call to the owner. Ends the flow.
    Transfer {
        #[serde(default)]
        announce: String,
    },
    /// Waits before the next step. Port: `next`.
    Wait { minutes: u32 },
    /// Hangs up the call. Port: `next` (optional, for texts after the call).
    Hangup,
    /// Ends the run.
    End,
}

fn default_offer_intro() -> String {
    "Here are the next open times:".into()
}
fn default_menu_timeout() -> u32 {
    8
}
fn default_vm_secs() -> u32 {
    120
}
fn default_wait_hours() -> u32 {
    48
}
pub fn default_yes() -> Vec<String> {
    [
        "yes",
        "y",
        "yeah",
        "yep",
        "yes please",
        "sure",
        "ok",
        "okay",
        "correct",
        "si",
        "sí",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}
pub fn default_no() -> Vec<String> {
    [
        "no",
        "n",
        "nope",
        "no thanks",
        "no thank you",
        "not interested",
        "wrong number",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

impl NodeKind {
    pub fn type_name(&self) -> &'static str {
        match self {
            NodeKind::Start => "start",
            NodeKind::PlayRecording { .. } => "play_recording",
            NodeKind::Menu { .. } => "menu",
            NodeKind::CaptureVoicemail { .. } => "capture_voicemail",
            NodeKind::SendSms { .. } => "send_sms",
            NodeKind::WaitForReply { .. } => "wait_for_reply",
            NodeKind::SplitTest { .. } => "split_test",
            NodeKind::Schedule { .. } => "schedule",
            NodeKind::OfferTimes { .. } => "offer_times",
            NodeKind::SendBookingLink { .. } => "send_booking_link",
            NodeKind::OfferCallback { .. } => "offer_callback",
            NodeKind::NotifyOwner { .. } => "notify_owner",
            NodeKind::OwnerSummary { .. } => "owner_summary",
            NodeKind::CloseLead { .. } => "close_lead",
            NodeKind::Receptionist => "receptionist",
            NodeKind::Transfer { .. } => "transfer",
            NodeKind::Wait { .. } => "wait",
            NodeKind::Hangup => "hangup",
            NodeKind::End => "end",
        }
    }

    /// Output ports, in the order the canvas draws them.
    pub fn ports(&self) -> Vec<String> {
        let one = || vec!["next".to_string()];
        match self {
            NodeKind::Menu { digits, .. } => digits
                .iter()
                .cloned()
                .chain(["timeout".into(), "invalid".into()])
                .collect(),
            NodeKind::WaitForReply { .. } => ["yes", "no", "no_match", "timeout"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            NodeKind::SplitTest { routes, .. } => routes.iter().map(|r| r.port.clone()).collect(),
            NodeKind::Schedule { branches } => branches
                .iter()
                .map(|b| b.port.clone())
                .chain(["otherwise".into()])
                .collect(),
            NodeKind::Receptionist | NodeKind::Transfer { .. } | NodeKind::End => vec![],
            _ => one(),
        }
    }

    /// Ports that may be left unconnected (the run just ends there).
    pub fn optional_port(&self, port: &str) -> bool {
        matches!(self, NodeKind::Hangup | NodeKind::CloseLead { .. }) && port == "next"
    }

    /// Needs a live call.
    pub fn is_voice(&self) -> bool {
        matches!(
            self,
            NodeKind::PlayRecording { .. }
                | NodeKind::Menu { .. }
                | NodeKind::CaptureVoicemail { .. }
                | NodeKind::Receptionist
                | NodeKind::Transfer { .. }
                | NodeKind::Hangup
        )
    }

    /// The add-on switch this node needs on, if any.
    pub fn needs_feature(&self) -> Option<crate::Feature> {
        use crate::Feature as F;
        match self {
            NodeKind::Receptionist => Some(F::VoiceReceptionist),
            NodeKind::SendBookingLink { .. } | NodeKind::OfferTimes { .. } => {
                Some(F::ThreadBooking)
            }
            NodeKind::SplitTest { .. } => Some(F::SplitTesting),
            NodeKind::Schedule { .. } => Some(F::CampaignSwitching),
            _ => None,
        }
    }

    /// All text the caller or lead will see or hear, for placeholder checks and downloads.
    pub fn texts(&self) -> Vec<&str> {
        match self {
            NodeKind::PlayRecording { text, .. } => vec![text],
            NodeKind::Menu { prompt, .. } => vec![prompt],
            NodeKind::CaptureVoicemail { prompt, .. } => vec![prompt],
            NodeKind::SendSms { text, .. }
            | NodeKind::SendBookingLink { text }
            | NodeKind::NotifyOwner { text }
            | NodeKind::OwnerSummary { text } => vec![text],
            NodeKind::OfferCallback { text } => vec![text],
            NodeKind::OfferTimes { intro } => vec![intro],
            NodeKind::Transfer { announce } => vec![announce],
            _ => vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    #[serde(flatten)]
    pub kind: NodeKind,
    /// Optional label shown on the canvas in place of the type name.
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Edge {
    pub from: String,
    pub port: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Flow {
    pub trigger: Trigger,
    /// Inbound-text campaigns only: a first text starts this campaign only when the whole
    /// message matches one of these words or phrases (case-insensitive, punctuation trimmed).
    /// Empty = any first text starts it. STOP / START / HELP always go to consent first.
    #[serde(default)]
    pub trigger_keywords: Vec<String>,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

/// Most keywords one campaign may filter on, and the longest a single keyword may be.
pub const MAX_KEYWORDS: usize = 20;
pub const MAX_KEYWORD_LEN: usize = 40;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Problem {
    /// Node the problem is on (the builder outlines it in red), if any.
    pub node: Option<String>,
    pub message: String,
    /// Warnings save; errors block saving and going live.
    pub error: bool,
}

/// Placeholders a flow may use.
pub const PLACEHOLDERS: &[&str] = &[
    "business",
    "owner_name",
    "service",
    "booking_link",
    "caller_first_name",
    "hours",
    "website",
    "next_open_date",
    "next_open_time",
];

impl Flow {
    /// Does an inbound text match this campaign's keyword filter? Empty list = any text matches
    /// (today's behaviour). One keyword = the whole message, case-insensitive, punctuation
    /// trimmed (`crate::features::keyword`) must equal it.
    pub fn keyword_match(&self, text: &str) -> bool {
        if self.trigger_keywords.is_empty() {
            return true;
        }
        let w = crate::features::keyword(text);
        self.trigger_keywords
            .iter()
            .any(|k| crate::features::keyword(k) == w)
    }

    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }
    pub fn start(&self) -> Option<&Node> {
        self.nodes.iter().find(|n| n.kind == NodeKind::Start)
    }
    /// Where a port leads.
    pub fn next(&self, from: &str, port: &str) -> Option<&Node> {
        self.edges
            .iter()
            .find(|e| e.from == from && e.port == port)
            .and_then(|e| self.node(&e.to))
    }
}

/// Checks a flow. Errors block saving; warnings are shown in the builder.
pub fn validate(flow: &Flow) -> Vec<Problem> {
    let mut out = vec![];
    let err = |out: &mut Vec<Problem>, node: Option<&str>, m: String| {
        out.push(Problem {
            node: node.map(String::from),
            message: m,
            error: true,
        })
    };
    let warn = |out: &mut Vec<Problem>, node: Option<&str>, m: String| {
        out.push(Problem {
            node: node.map(String::from),
            message: m,
            error: false,
        })
    };

    let mut ids = HashSet::new();
    for n in &flow.nodes {
        if n.id.trim().is_empty() {
            err(&mut out, None, "a step has no id".into());
        }
        if !ids.insert(n.id.as_str()) {
            err(
                &mut out,
                Some(&n.id),
                format!("two steps share the id {}", n.id),
            );
        }
    }
    let starts: Vec<_> = flow
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Start)
        .collect();
    match starts.len() {
        0 => err(&mut out, None, "the flow needs a Start step".into()),
        1 => {}
        _ => err(
            &mut out,
            Some(&starts[1].id),
            "the flow can have only one Start step".into(),
        ),
    }
    if flow.trigger == Trigger::Script {
        return out; // scripts don't run as flows
    }

    // Keyword filter: inbound-text campaigns only, whole-message match.
    if !flow.trigger_keywords.is_empty() {
        if flow.trigger != Trigger::InboundText {
            err(
                &mut out,
                None,
                "a keyword filter is only for campaigns that start when someone texts first".into(),
            );
        }
        if flow.trigger_keywords.len() > MAX_KEYWORDS {
            err(
                &mut out,
                None,
                format!("a keyword filter can have at most {MAX_KEYWORDS} keywords"),
            );
        }
        let consent = [
            crate::features::consent::STOP_WORDS,
            crate::features::consent::START_WORDS,
            crate::features::consent::HELP_WORDS,
        ];
        let mut seen = HashSet::new();
        for k in &flow.trigger_keywords {
            let w = crate::features::keyword(k);
            if w.is_empty() {
                err(&mut out, None, "a keyword is empty".into());
            } else if w.chars().count() > MAX_KEYWORD_LEN {
                err(
                    &mut out,
                    None,
                    format!(
                        "\"{k}\" is too long: keep keywords to {MAX_KEYWORD_LEN} characters or fewer"
                    ),
                );
            } else if consent.iter().any(|l| l.contains(&w.as_str())) {
                err(
                    &mut out,
                    None,
                    format!("{k} is a STOP/START/HELP word and always goes to consent, so it can't be a campaign keyword"),
                );
            } else if !seen.insert(w.clone()) {
                err(&mut out, None, format!("keyword {k} is listed twice"));
            }
        }
    }

    // Edges
    let mut used: HashSet<(&str, &str)> = HashSet::new();
    for e in &flow.edges {
        let Some(from) = flow.node(&e.from) else {
            err(
                &mut out,
                None,
                format!("a line starts at a missing step {}", e.from),
            );
            continue;
        };
        if flow.node(&e.to).is_none() {
            err(
                &mut out,
                Some(&e.from),
                format!("a line goes to a missing step {}", e.to),
            );
        }
        if !from.kind.ports().contains(&e.port) {
            err(
                &mut out,
                Some(&e.from),
                format!("{} has no output named {}", label(from), e.port),
            );
        }
        if !used.insert((e.from.as_str(), e.port.as_str())) {
            err(
                &mut out,
                Some(&e.from),
                format!(
                    "output {} on {} has two lines; it can have one",
                    e.port,
                    label(from)
                ),
            );
        }
        if e.to == e.from {
            err(
                &mut out,
                Some(&e.from),
                format!("{} connects to itself", label(from)),
            );
        }
        if flow
            .node(&e.to)
            .map(|n| n.kind == NodeKind::Start)
            .unwrap_or(false)
        {
            err(
                &mut out,
                Some(&e.from),
                "nothing can connect into Start".into(),
            );
        }
    }

    // Each node's settings and unconnected outputs
    for n in &flow.nodes {
        for p in n.kind.ports() {
            if !used.contains(&(n.id.as_str(), p.as_str())) && !n.kind.optional_port(&p) {
                err(
                    &mut out,
                    Some(&n.id),
                    format!("output {p} on {} isn't connected", label(n)),
                );
            }
        }
        if n.kind.is_voice() && !flow.trigger.voice_allowed() {
            err(
                &mut out,
                Some(&n.id),
                format!(
                    "{} needs a live call, but this campaign starts from a {}",
                    label(n),
                    flow.trigger.as_str().replace('_', " ")
                ),
            );
        }
        match &n.kind {
            NodeKind::Menu {
                digits,
                timeout_secs,
                prompt,
            } => {
                if digits.is_empty() {
                    err(
                        &mut out,
                        Some(&n.id),
                        "the menu needs at least one key".into(),
                    );
                }
                let mut seen = HashSet::new();
                for d in digits {
                    if !(d.len() == 1 && "0123456789*#".contains(d.as_str())) {
                        err(
                            &mut out,
                            Some(&n.id),
                            format!("menu key {d} must be one of 0-9, * or #"),
                        );
                    }
                    if !seen.insert(d) {
                        err(
                            &mut out,
                            Some(&n.id),
                            format!("menu key {d} is listed twice"),
                        );
                    }
                }
                if !(3..=30).contains(timeout_secs) {
                    err(
                        &mut out,
                        Some(&n.id),
                        "menu wait must be 3 to 30 seconds".into(),
                    );
                }
                if prompt.trim().is_empty() {
                    err(&mut out, Some(&n.id), "the menu needs a prompt".into());
                }
            }
            NodeKind::PlayRecording { text, audio_url } => {
                if text.trim().is_empty() && audio_url.as_deref().unwrap_or("").is_empty() {
                    err(
                        &mut out,
                        Some(&n.id),
                        "add a recording or the words to read".into(),
                    );
                }
                if let Some(u) = audio_url {
                    if !u.is_empty() && !u.starts_with("https://") {
                        err(
                            &mut out,
                            Some(&n.id),
                            "recordings must be an https:// link".into(),
                        );
                    }
                }
            }
            NodeKind::CaptureVoicemail { prompt, max_secs } => {
                if !(10..=300).contains(max_secs) {
                    err(
                        &mut out,
                        Some(&n.id),
                        "voicemail length must be 10 to 300 seconds".into(),
                    );
                }
                if !prompt.to_lowercase().contains("record") {
                    warn(&mut out, Some(&n.id), "say that the message is recorded (Florida needs every party to agree to a recording)".into());
                }
            }
            NodeKind::SendSms { text, media_url } => {
                if text.trim().is_empty() && media_url_is_empty(media_url) {
                    err(&mut out, Some(&n.id), "the text is empty".into());
                }
                if text.chars().count() > 640 {
                    err(
                        &mut out,
                        Some(&n.id),
                        "texts are capped at 640 characters (4 segments)".into(),
                    );
                }
            }
            NodeKind::SendBookingLink { text } if !text.contains("{booking_link}") => {
                err(
                    &mut out,
                    Some(&n.id),
                    "the booking text needs {booking_link} in it".into(),
                );
            }
            NodeKind::NotifyOwner { text } if text.trim().is_empty() => {
                err(&mut out, Some(&n.id), "the owner alert is empty".into())
            }
            NodeKind::OwnerSummary { text } if text.trim().is_empty() => err(
                &mut out,
                Some(&n.id),
                "the daily summary line is empty".into(),
            ),
            NodeKind::WaitForReply {
                yes_words,
                no_words,
                wait_hours,
            } => {
                if yes_words.is_empty() || no_words.is_empty() {
                    err(
                        &mut out,
                        Some(&n.id),
                        "list at least one YES word and one NO word".into(),
                    );
                }
                let stops: Vec<&String> = yes_words
                    .iter()
                    .chain(no_words)
                    .filter(|w| {
                        crate::features::consent::STOP_WORDS
                            .contains(&crate::features::keyword(w).as_str())
                    })
                    .collect();
                if !stops.is_empty() {
                    err(
                        &mut out,
                        Some(&n.id),
                        format!("{} is an opt-out word and always means STOP", stops[0]),
                    );
                }
                if !(1..=336).contains(wait_hours) {
                    err(
                        &mut out,
                        Some(&n.id),
                        "wait for a reply 1 to 336 hours (14 days)".into(),
                    );
                }
            }
            NodeKind::SplitTest { test_key, routes } => {
                if test_key.trim().is_empty() {
                    err(&mut out, Some(&n.id), "name the split test".into());
                }
                if routes.len() < 2 {
                    err(
                        &mut out,
                        Some(&n.id),
                        "a split test needs at least two routes".into(),
                    );
                }
                if routes.iter().any(|r| r.weight == 0) {
                    err(
                        &mut out,
                        Some(&n.id),
                        "every route needs a weight above 0".into(),
                    );
                }
                let mut seen = HashSet::new();
                if routes.iter().any(|r| !seen.insert(&r.port)) {
                    err(&mut out, Some(&n.id), "two routes share a name".into());
                }
            }
            NodeKind::Schedule { branches } => {
                if branches.is_empty() {
                    err(&mut out, Some(&n.id), "add at least one time window".into());
                }
                for b in branches {
                    if b.window.start_min > 24 * 60
                        || b.window.end_min > 24 * 60
                        || b.window.days.iter().any(|d| *d > 6)
                    {
                        err(
                            &mut out,
                            Some(&n.id),
                            format!("time window {} is out of range", b.port),
                        );
                    }
                }
            }
            NodeKind::Wait { minutes } if *minutes == 0 || *minutes > 20160 => {
                err(&mut out, Some(&n.id), "wait 1 minute to 14 days".into())
            }
            _ => {}
        }
        for t in n.kind.texts() {
            for ph in placeholders_in(t) {
                if !PLACEHOLDERS.contains(&ph.as_str()) {
                    err(
                        &mut out,
                        Some(&n.id),
                        format!("unknown placeholder {{{ph}}}"),
                    );
                }
            }
        }
    }

    // Reachability and voice-after-hangup
    if let Some(start) = flow.start() {
        let mut seen: HashSet<&str> = HashSet::new();
        // (node, call still live?)
        let mut q = VecDeque::from([(start.id.as_str(), true)]);
        let mut live_at: HashMap<&str, bool> = HashMap::new();
        while let Some((id, live)) = q.pop_front() {
            let prev = live_at.get(id).copied();
            if prev == Some(false) || prev == Some(live) {
                continue; // already seen in a state at least as strict
            }
            live_at.insert(id, live && prev.unwrap_or(true));
            seen.insert(id);
            let Some(n) = flow.node(id) else { continue };
            if n.kind.is_voice()
                && !matches!(n.kind, NodeKind::Hangup)
                && !live
                && flow.trigger.voice_allowed()
            {
                err(
                    &mut out,
                    Some(id),
                    format!("{} comes after the call has ended", label(n)),
                );
            }
            let still_live = live
                && !matches!(
                    n.kind,
                    NodeKind::Hangup | NodeKind::WaitForReply { .. } | NodeKind::Wait { .. }
                );
            for e in flow.edges.iter().filter(|e| e.from == id) {
                q.push_back((e.to.as_str(), still_live));
            }
        }
        for n in &flow.nodes {
            if !seen.contains(n.id.as_str()) {
                warn(
                    &mut out,
                    Some(&n.id),
                    format!("{} can't be reached from Start", label(n)),
                );
            }
        }
        if !flow.nodes.iter().any(|n| {
            matches!(
                n.kind,
                NodeKind::SendSms { .. }
                    | NodeKind::SendBookingLink { .. }
                    | NodeKind::OfferTimes { .. }
                    | NodeKind::OfferCallback { .. }
                    | NodeKind::Receptionist
                    | NodeKind::Transfer { .. }
                    | NodeKind::CaptureVoicemail { .. }
            )
        }) {
            warn(
                &mut out,
                None,
                "this flow never texts, takes a message or connects the caller".into(),
            );
        }
    }
    out
}

fn media_url_is_empty(m: &Option<String>) -> bool {
    m.as_deref().unwrap_or("").is_empty()
}

pub fn has_errors(p: &[Problem]) -> bool {
    p.iter().any(|x| x.error)
}

fn label(n: &Node) -> String {
    n.label
        .clone()
        .unwrap_or_else(|| n.kind.type_name().replace('_', " "))
}

/// Placeholder names used in a text, e.g. `{business}` gives "business".
pub fn placeholders_in(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = text;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        match after.find('}') {
            Some(j)
                if j > 0
                    && after[..j]
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c == '_') =>
            {
                out.push(after[..j].to_string());
                rest = &after[j + 1..];
            }
            _ => rest = after,
        }
    }
    out
}

/// Fills placeholders. Unknown or empty values become a neutral word so a text never shows `{x}`.
pub fn render(text: &str, vars: &HashMap<String, String>) -> String {
    let mut s = text.to_string();
    for ph in placeholders_in(text) {
        let v = vars
            .get(&ph)
            .filter(|v| !v.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| fallback(&ph).to_string());
        s = s.replace(&format!("{{{ph}}}"), &v);
    }
    s
}

fn fallback(ph: &str) -> &'static str {
    match ph {
        "owner_name" => "our team",
        "caller_first_name" => "there",
        "service" => "your request",
        "business" => "us",
        "booking_link" => "(we'll text you a time)",
        "next_open_date" => "the next open day",
        "next_open_time" => "an open time",
        _ => "",
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn n(id: &str, kind: NodeKind) -> Node {
        Node {
            id: id.into(),
            kind,
            label: None,
            x: 0.0,
            y: 0.0,
        }
    }
    pub fn e(from: &str, port: &str, to: &str) -> Edge {
        Edge {
            from: from.into(),
            port: port.into(),
            to: to.into(),
        }
    }

    #[test]
    fn window_overnight() {
        let w = TimeWindow {
            days: vec![4],
            start_min: 18 * 60,
            end_min: 8 * 60,
        }; // Fri 6pm to Sat 8am
        assert!(w.contains(4, 19 * 60));
        assert!(w.contains(5, 7 * 60));
        assert!(!w.contains(5, 9 * 60));
        assert!(!w.contains(4, 7 * 60));
    }

    #[test]
    fn catches_broken_flows() {
        let f = Flow {
            trigger: Trigger::MissedCall,
            trigger_keywords: vec![],
            nodes: vec![
                n("s", NodeKind::Start),
                n(
                    "m",
                    NodeKind::Menu {
                        prompt: "Press 1".into(),
                        digits: vec!["1".into(), "1".into()],
                        timeout_secs: 8,
                    },
                ),
                n(
                    "w",
                    NodeKind::WaitForReply {
                        yes_words: vec!["yes".into()],
                        no_words: vec!["stop".into()],
                        wait_hours: 24,
                    },
                ),
                n(
                    "t",
                    NodeKind::SendSms {
                        text: "Hi {nme}".into(),
                        media_url: None,
                    },
                ),
            ],
            edges: vec![e("s", "next", "m"), e("t", "next", "s")],
        };
        let p = validate(&f);
        let msgs: Vec<_> = p
            .iter()
            .filter(|x| x.error)
            .map(|x| x.message.clone())
            .collect();
        assert!(
            msgs.iter().any(|m| m.contains("needs a live call")),
            "{msgs:?}"
        );
        assert!(msgs.iter().any(|m| m.contains("listed twice")));
        assert!(msgs.iter().any(|m| m.contains("opt-out word")));
        assert!(msgs.iter().any(|m| m.contains("unknown placeholder")));
        assert!(msgs.iter().any(|m| m.contains("into Start")));
        assert!(msgs.iter().any(|m| m.contains("isn't connected")));
    }

    #[test]
    fn voice_after_hangup_is_an_error() {
        let f = Flow {
            trigger: Trigger::InboundCall,
            trigger_keywords: vec![],
            nodes: vec![
                n("s", NodeKind::Start),
                n("h", NodeKind::Hangup),
                n(
                    "p",
                    NodeKind::PlayRecording {
                        text: "Hello".into(),
                        audio_url: None,
                    },
                ),
                n("x", NodeKind::End),
            ],
            edges: vec![
                e("s", "next", "h"),
                e("h", "next", "p"),
                e("p", "next", "x"),
            ],
        };
        assert!(validate(&f)
            .iter()
            .any(|p| p.error && p.message.contains("after the call has ended")));
    }

    #[test]
    fn keyword_filter_validates_and_matches() {
        let base = |trigger: Trigger, kws: Vec<&str>| Flow {
            trigger,
            trigger_keywords: kws.into_iter().map(String::from).collect(),
            nodes: vec![n("s", NodeKind::Start), n("x", NodeKind::End)],
            edges: vec![e("s", "next", "x")],
        };
        let errs = |f: &Flow| -> Vec<String> {
            validate(f)
                .into_iter()
                .filter(|p| p.error)
                .map(|p| p.message)
                .collect()
        };
        let ok = base(Trigger::InboundText, vec!["guide", "Price List"]);
        assert!(errs(&ok).is_empty(), "{:?}", errs(&ok));
        assert!(ok.keyword_match("GUIDE"));
        assert!(ok.keyword_match("  price   list! "));
        assert!(!ok.keyword_match("guide me please"));
        assert!(!ok.keyword_match("hi"));
        // Empty list = any first text starts the campaign (today's behaviour).
        assert!(base(Trigger::InboundText, vec![]).keyword_match("anything at all"));
        // Consent words are refused, as are long, empty, duplicate and misplaced keywords.
        let consent = errs(&base(Trigger::InboundText, vec!["stop"]));
        assert!(
            consent.iter().any(|m| m.contains("STOP/START/HELP")),
            "{consent:?}"
        );
        let long = "x".repeat(MAX_KEYWORD_LEN + 1);
        assert!(errs(&base(Trigger::InboundText, vec![&long]))
            .iter()
            .any(|m| m.contains("too long")));
        assert!(errs(&base(Trigger::InboundText, vec!["  "]))
            .iter()
            .any(|m| m.contains("empty")));
        assert!(errs(&base(Trigger::InboundText, vec!["guide", "Guide"]))
            .iter()
            .any(|m| m.contains("listed twice")));
        assert!(errs(&base(Trigger::MissedCall, vec!["guide"]))
            .iter()
            .any(|m| m.contains("texts first")));
    }

    #[test]
    fn render_fills_and_falls_back() {
        let mut v = HashMap::new();
        v.insert("business".to_string(), "Acme Plumbing".to_string());
        assert_eq!(
            render("Hi {caller_first_name}, this is {business}.", &v),
            "Hi there, this is Acme Plumbing."
        );
        assert_eq!(placeholders_in("{a} {b_c} {Bad} {}"), vec!["a", "b_c"]);
    }
}
