//! The conversation. Pure: (call, input, now) -> new call + actions to run.
//!
//! Safety property (tested): whatever Telnyx, the database or the caller does, a call that
//! is not judged spam ends with the owner connected, or with a text-back and a saved lead.

use crate::classify::{self, Reading, Rules};
use crate::copy;
use crate::policy::Strictness;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Answer sent, waiting for Telnyx to confirm.
    Answering,
    /// Greeting + disclosure playing. Not listening yet.
    Opening,
    Asking,
    Listening,
    AskingModel,
    RingingOwner,
    Whispering,
    Bridging,
    Connected,
    MessagePrompt,
    MessageListening,
    SayingGoodbye,
    /// Something broke: plain transfer to the owner, as if Spam Shield were off.
    FailedOver,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Judgement {
    Spam,
    Robot,
    Real,
    Emergency,
    AskedForPerson,
    Unsure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Connected,
    MessageTaken,
    SpamEnded,
    /// Never spoke, and the number already looked risky.
    SilentDropped,
    /// Never spoke, nothing suspicious: may be a real person, so they get the text-back.
    SilentTexted,
    /// Hung up while talking to us, not judged spam.
    Abandoned,
    FailedOver,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::MessageTaken => "message_taken",
            Self::SpamEnded => "spam_ended",
            Self::SilentDropped => "silent_dropped",
            Self::SilentTexted => "silent_texted",
            Self::Abandoned => "abandoned",
            Self::FailedOver => "failed_over",
        }
    }
}

/// Follow-ups to run once the call is over.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Finish {
    pub text_back: bool,
    pub lead: bool,
    pub notify: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    StartTranscription,
    StopTranscription,
    Speak(String),
    /// Cut off whatever is playing, then speak.
    SpeakNow(String),
    HangupCaller,
    HangupOwner,
    DialOwner,
    Whisper(String),
    Bridge,
    TransferToOwner,
    AskModel(String),
    /// Text the owner right away, while their phone is ringing.
    AlertOwner(String),
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Self::StartTranscription => "transcription_start",
            Self::StopTranscription => "transcription_stop",
            Self::Speak(_) | Self::SpeakNow(_) => "speak",
            Self::HangupCaller => "hangup_caller",
            Self::HangupOwner => "hangup_owner",
            Self::DialOwner => "dial_owner",
            Self::Whisper(_) => "whisper",
            Self::Bridge => "bridge",
            Self::TransferToOwner => "transfer",
            Self::AskModel(_) => "ask_model",
            Self::AlertOwner(_) => "alert_owner",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    CallerAnswered,
    SpeakEnded,
    Heard(String),
    CallerPressed(String),
    OwnerLegCreated(String),
    /// Carries the leg id: this can arrive before the dial request returns it.
    OwnerAnswered(String),
    OwnerPressed(String),
    OwnerHungUp,
    Bridged,
    CallerHungUp,
    Model(Option<ModelOpinion>),
    CommandFailed(&'static str),
    Timeout,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ModelOpinion {
    /// "real" | "spam" | "unsure"
    pub verdict: String,
    pub confidence: f64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Timing {
    pub answer: Duration,
    /// Upper bound on how long a line takes to say, if the "finished speaking" event is lost.
    pub speak_base: Duration,
    pub speak_per_char: Duration,
    /// No line can finish faster than this. See `Call::speak_floor`.
    pub floor_per_char: Duration,
    pub silence: Duration,
    pub end_of_turn: Duration,
    pub max_turn: Duration,
    pub model: Duration,
    pub key_press: Duration,
    pub message_silence: Duration,
    pub message_pause: Duration,
    pub message_max: Duration,
    pub hangup_grace: Duration,
    pub call_max: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        let ms = Duration::milliseconds;
        Self {
            answer: ms(8_000),
            speak_base: ms(3_000),
            speak_per_char: ms(100),
            floor_per_char: ms(25),
            silence: ms(5_000),
            end_of_turn: ms(1_300),
            max_turn: ms(12_000),
            model: ms(3_000),
            key_press: ms(8_000),
            message_silence: ms(7_000),
            message_pause: ms(3_500),
            message_max: ms(45_000),
            hangup_grace: ms(8_000),
            call_max: ms(4 * 3600 * 1000),
        }
    }
}

/// Everything about the tenant the conversation needs. Frozen onto the call at the start.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Script {
    pub business: String,
    pub greeting: Option<String>,
    pub strictness: Strictness,
    pub emergency_words: Vec<String>,
    pub trusted_words: Vec<String>,
    pub owner_ring_secs: i64,
    pub has_model: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Call {
    pub script: Script,
    pub phase: Phase,
    pub hard: bool,
    /// Nothing suspicious before answering. Decides whether silence earns a text-back.
    pub low_risk: bool,
    /// Caller ID present, so a text is possible.
    pub caller: Option<String>,
    pub asks: u8,
    pub silences: u8,
    pub heard: String,
    pub message: String,
    pub name: Option<String>,
    pub reason: Option<String>,
    pub judgement: Option<Judgement>,
    pub why: Vec<String>,
    pub owner_said_spam: bool,
    /// The owner's phone has been rung for this call.
    pub rang: bool,
    pub owner_leg: Option<String>,
    pub listening: bool,
    pub turn_started: Option<DateTime<Utc>>,
    pub answered_at: Option<DateTime<Utc>>,
    pub connected_at: Option<DateTime<Utc>>,
    pub message_prompted: bool,
    /// Cutting off a line makes Telnyx report THAT line as finished. Until this moment a
    /// "finished speaking" event cannot be about the new line, so it is ignored.
    pub speak_floor: Option<DateTime<Utc>>,
    pub deadline: Option<DateTime<Utc>>,
    pub outcome: Option<Outcome>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Step {
    pub actions: Vec<Action>,
    pub finish: Option<Finish>,
}

impl Step {
    fn none() -> Self {
        Self::default()
    }
    fn act(actions: Vec<Action>) -> Self {
        Self {
            actions,
            finish: None,
        }
    }
}

impl Call {
    pub fn new(
        script: Script,
        hard: bool,
        low_risk: bool,
        caller: Option<String>,
        now: DateTime<Utc>,
        t: &Timing,
    ) -> Self {
        Self {
            script,
            phase: Phase::Answering,
            hard,
            low_risk,
            caller,
            asks: 0,
            silences: 0,
            heard: String::new(),
            message: String::new(),
            name: None,
            reason: None,
            judgement: None,
            why: vec![],
            owner_said_spam: false,
            rang: false,
            owner_leg: None,
            listening: false,
            turn_started: None,
            answered_at: None,
            connected_at: None,
            message_prompted: false,
            speak_floor: None,
            deadline: Some(now + t.answer),
            outcome: None,
        }
    }

    pub fn is_emergency(&self) -> bool {
        self.judgement == Some(Judgement::Emergency)
    }

    pub fn is_spam(&self) -> bool {
        self.owner_said_spam || matches!(self.judgement, Some(Judgement::Spam | Judgement::Robot))
    }

    pub fn transcript(&self) -> Option<String> {
        classify::clean(&format!("{} {}", self.heard, self.message), 2_000)
    }

    pub fn step(&mut self, input: Input, now: DateTime<Utc>, t: &Timing) -> Step {
        use Phase::*;
        if self.phase == Done {
            return Step::none();
        }
        // These mean the same thing in every phase.
        match &input {
            Input::CallerHungUp => return self.finish(),
            Input::OwnerLegCreated(id) => {
                self.owner_leg = Some(id.clone());
                // The caller moved on while the dial request was in flight.
                return match self.phase {
                    RingingOwner | Whispering | Bridging | Connected => Step::none(),
                    _ => Step::act(vec![Action::HangupOwner]),
                };
            }
            Input::SpeakEnded if self.speak_floor.is_some_and(|f| now < f) => return Step::none(),
            Input::CommandFailed(what) => return self.command_failed(what, now, t),
            _ => {}
        }

        match (self.phase, input) {
            (Answering, Input::CallerAnswered) => {
                self.answered_at = Some(now);
                let hello = copy::opening(&self.script.business, self.script.greeting.as_deref());
                Step::act(vec![self.say(Opening, &hello, now, t)])
            }
            (Answering, Input::Timeout) => self.fail_over(now, t),

            // Disclosure finished (or its webhook got lost): now it is fair to listen.
            (Opening, Input::SpeakEnded | Input::Timeout) => {
                self.listening = true;
                let ask = self.say(Asking, copy::QUESTION, now, t);
                Step::act(vec![Action::StartTranscription, ask])
            }

            // 0 on the keypad does the same as saying "person".
            (
                Opening | Asking | Listening | AskingModel | MessagePrompt | MessageListening
                | SayingGoodbye,
                Input::CallerPressed(d),
            ) if d == "0" && self.may_still_ring() => {
                self.judge(Judgement::AskedForPerson, "pressed_zero");
                self.ring_owner(now, t)
            }

            (Asking, Input::SpeakEnded | Input::Timeout) => {
                let wait = if self.turn_started.is_some() {
                    t.end_of_turn
                } else {
                    t.silence
                };
                self.goto(Listening, now + wait);
                Step::none()
            }
            (Asking | Listening | AskingModel, Input::Heard(text)) => self.heard(&text, now, t),
            (Listening, Input::Timeout) => {
                if self.turn_started.is_some() {
                    self.turn_over(now, t)
                } else {
                    self.silent(now, t)
                }
            }
            (AskingModel, Input::Model(opinion)) => self.model_said(opinion, now, t),
            (AskingModel, Input::Timeout) => self.model_said(None, now, t),

            (RingingOwner, Input::OwnerAnswered(leg)) => {
                self.owner_leg = Some(leg);
                let line = copy::whisper(
                    self.name.as_deref(),
                    self.reason.as_deref(),
                    self.is_emergency(),
                    self.judgement == Some(Judgement::Unsure),
                );
                self.say(Whispering, &line, now, t);
                self.deadline = self.deadline.map(|d| d + t.key_press);
                Step::act(vec![Action::Whisper(line)])
            }
            (Whispering, Input::OwnerPressed(d)) => match d.as_str() {
                "1" => {
                    self.goto(Bridging, now + t.answer);
                    Step::act(vec![Action::Bridge])
                }
                "3" => {
                    self.owner_said_spam = true;
                    self.why.push("owner_pressed_3".into());
                    self.goodbye(copy::NOT_INTERESTED, true, now, t)
                }
                // 2, nothing, or a voicemail box that cannot press keys.
                _ => self.take_message(true, now, t),
            },
            (RingingOwner | Whispering | Bridging, Input::Timeout) => {
                self.take_message(true, now, t)
            }
            (RingingOwner | Whispering | Bridging, Input::OwnerHungUp) => {
                self.owner_leg = None;
                self.take_message(false, now, t)
            }
            (Bridging, Input::Bridged) => {
                self.connected_at = Some(now);
                self.goto(Connected, now + t.call_max);
                Step::none()
            }
            (FailedOver, Input::Bridged) => {
                self.connected_at = Some(now);
                self.goto(FailedOver, now + t.call_max);
                Step::none()
            }
            (Connected, Input::OwnerHungUp | Input::Timeout) => self.hang_up_and_finish(),

            (MessagePrompt, Input::SpeakEnded | Input::Timeout) => {
                self.turn_started = Some(now);
                self.goto(MessageListening, now + t.message_silence);
                Step::none()
            }
            // The escape hatch stays open to the end, even after we judged the call to be spam.
            (MessagePrompt | MessageListening | SayingGoodbye, Input::Heard(text))
                if self.may_still_ring()
                    && matches!(
                        classify::interrupts(&text, &self.rules()),
                        Some(Reading::WantsPerson | Reading::Emergency)
                    ) =>
            {
                push(&mut self.heard, &text);
                let urgent = classify::interrupts(&text, &self.rules()) == Some(Reading::Emergency);
                self.reason = classify::clean(&text, 120);
                if urgent {
                    self.judge(Judgement::Emergency, "emergency_words");
                } else {
                    self.judge(Judgement::AskedForPerson, "asked_for_a_person");
                }
                self.ring_owner(now, t)
            }
            (MessagePrompt | MessageListening, Input::Heard(text)) => {
                push(&mut self.message, &text);
                if self.phase == MessageListening {
                    let cap = self.turn_started.unwrap_or(now) + t.message_max;
                    self.deadline = Some((now + t.message_pause).min(cap));
                }
                Step::none()
            }
            (MessageListening, Input::Timeout) => self.goodbye(copy::GOODBYE, false, now, t),

            (SayingGoodbye, Input::SpeakEnded | Input::Timeout) => self.hang_up_and_finish(),

            // Transfer rang out or broke. Telnyx keeps the caller on the line; let them go and text.
            (FailedOver, Input::OwnerHungUp | Input::Timeout) => self.hang_up_and_finish(),

            _ => Step::none(),
        }
    }

    // ---- transitions -------------------------------------------------------

    fn goto(&mut self, phase: Phase, deadline: DateTime<Utc>) {
        self.phase = phase;
        self.deadline = Some(deadline);
    }

    fn say(&mut self, phase: Phase, line: &str, now: DateTime<Utc>, t: &Timing) -> Action {
        let chars = line.chars().count() as i32;
        self.speak_floor = None;
        self.goto(phase, now + t.speak_base + t.speak_per_char * chars);
        Action::Speak(line.to_string())
    }

    fn say_now(&mut self, phase: Phase, line: &str, now: DateTime<Utc>, t: &Timing) -> Action {
        self.say(phase, line, now, t);
        self.speak_floor = Some(now + t.floor_per_char * line.chars().count() as i32);
        Action::SpeakNow(line.to_string())
    }

    fn judge(&mut self, j: Judgement, why: &str) {
        self.judgement = Some(j);
        self.why.push(why.to_string());
    }

    fn may_still_ring(&self) -> bool {
        !self.rang && !self.owner_said_spam
    }

    fn rules(&self) -> Rules<'_> {
        Rules {
            strictness: self.script.strictness,
            hard: self.hard,
            emergency_words: &self.script.emergency_words,
            trusted_words: &self.script.trusted_words,
        }
    }

    fn heard(&mut self, text: &str, now: DateTime<Utc>, t: &Timing) -> Step {
        if text.trim().is_empty() {
            return Step::none();
        }
        push(&mut self.heard, text);
        let started = *self.turn_started.get_or_insert(now);
        if classify::interrupts(&self.heard, &self.rules()).is_some() {
            return self.turn_over(now, t);
        }
        if self.phase == Phase::Listening {
            self.deadline = Some((now + t.end_of_turn).min(started + t.max_turn));
        }
        Step::none()
    }

    fn turn_over(&mut self, now: DateTime<Utc>, t: &Timing) -> Step {
        let a = classify::analyze(&self.heard, &self.rules());
        self.name = a.name.or(self.name.take());
        self.reason = a.reason;
        self.why = a.why;
        self.turn_started = None;
        match a.reading {
            Reading::Robot => {
                self.judgement = Some(Judgement::Robot);
                self.hang_up_and_finish()
            }
            Reading::Spam => {
                self.judgement = Some(Judgement::Spam);
                self.goodbye(copy::NOT_INTERESTED, false, now, t)
            }
            Reading::Emergency => {
                self.judgement = Some(Judgement::Emergency);
                self.ring_owner(now, t)
            }
            Reading::WantsPerson => {
                self.judgement = Some(Judgement::AskedForPerson);
                self.ring_owner(now, t)
            }
            Reading::Real => {
                self.judgement = Some(Judgement::Real);
                self.ring_owner(now, t)
            }
            Reading::Unsure if self.script.has_model => {
                self.goto(Phase::AskingModel, now + t.model);
                Step::act(vec![Action::AskModel(self.heard.clone())])
            }
            Reading::Unsure => self.unsure(now, t),
        }
    }

    fn model_said(
        &mut self,
        opinion: Option<ModelOpinion>,
        now: DateTime<Utc>,
        t: &Timing,
    ) -> Step {
        let Some(o) = opinion else {
            return self.unsure(now, t);
        };
        self.name = self
            .name
            .take()
            .or(o.name.as_deref().and_then(|n| classify::clean(n, 40)));
        if let Some(r) = o.reason.as_deref().and_then(|r| classify::clean(r, 120)) {
            self.reason = Some(r);
        }
        let sure_spam = match self.script.strictness {
            Strictness::Gentle => 0.95,
            Strictness::Standard => 0.85,
            Strictness::Strict => 0.75,
        };
        if o.verdict == "spam" && o.confidence >= sure_spam {
            self.judge(Judgement::Spam, "model_says_spam");
            self.goodbye(copy::NOT_INTERESTED, false, now, t)
        } else if o.verdict == "real" && o.confidence >= 0.6 && (!self.hard || self.name.is_some())
        {
            self.judge(Judgement::Real, "model_says_real");
            self.ring_owner(now, t)
        } else {
            self.unsure(now, t)
        }
    }

    /// Never a block. One more question, then the owner (gentle) or a message.
    fn unsure(&mut self, now: DateTime<Utc>, t: &Timing) -> Step {
        self.judge(Judgement::Unsure, "not_sure");
        self.turn_started = None;
        if self.asks == 0 {
            self.asks = 1;
            return Step::act(vec![self.say(Phase::Asking, copy::FOLLOW_UP, now, t)]);
        }
        if self.script.strictness == Strictness::Gentle {
            self.ring_owner(now, t)
        } else {
            self.take_message(false, now, t)
        }
    }

    fn silent(&mut self, now: DateTime<Utc>, t: &Timing) -> Step {
        self.silences += 1;
        if !self.heard.is_empty() {
            // Spoke earlier, went quiet on the follow-up: not a robot, so keep what we have.
            return self.take_message(false, now, t);
        }
        if self.silences == 1 && self.low_risk {
            return Step::act(vec![self.say(Phase::Asking, copy::REPROMPT, now, t)]);
        }
        self.why.push("silent".into());
        self.hang_up_and_finish()
    }

    fn ring_owner(&mut self, now: DateTime<Utc>, t: &Timing) -> Step {
        // Give the dialer's own no-answer event a chance to arrive first.
        self.goto(
            Phase::RingingOwner,
            now + Duration::seconds(self.script.owner_ring_secs) + t.hangup_grace,
        );
        self.rang = true;
        let mut actions = Vec::new();
        if self.listening {
            self.listening = false;
            actions.push(Action::StopTranscription);
        }
        let hold = if self.is_emergency() {
            copy::HOLD_URGENT
        } else {
            copy::HOLD
        };
        actions.push(Action::SpeakNow(hold.into()));
        actions.push(Action::DialOwner);
        if self.is_emergency() {
            actions.push(Action::AlertOwner(copy::owner_note(
                self.name.as_deref(),
                self.caller.as_deref(),
                self.reason.as_deref(),
                true,
            )));
        }
        Step::act(actions)
    }

    fn take_message(&mut self, hang_up_owner: bool, now: DateTime<Utc>, t: &Timing) -> Step {
        self.message_prompted = true;
        let mut actions = Vec::new();
        if hang_up_owner {
            actions.push(Action::HangupOwner);
        }
        if !self.listening {
            self.listening = true;
            actions.push(Action::StartTranscription);
        }
        let known = self.reason.is_some() && self.name.is_some();
        let prompt = if known {
            copy::TAKE_MORE
        } else {
            copy::TAKE_MESSAGE
        };
        actions.push(self.say_now(Phase::MessagePrompt, prompt, now, t));
        Step::act(actions)
    }

    fn goodbye(&mut self, line: &str, hang_up_owner: bool, now: DateTime<Utc>, t: &Timing) -> Step {
        let mut actions = Vec::new();
        if hang_up_owner {
            actions.push(Action::HangupOwner);
        }
        actions.push(self.say_now(Phase::SayingGoodbye, line, now, t));
        Step::act(actions)
    }

    fn fail_over(&mut self, now: DateTime<Utc>, t: &Timing) -> Step {
        self.goto(
            Phase::FailedOver,
            now + Duration::seconds(self.script.owner_ring_secs) + t.hangup_grace,
        );
        self.why.push("failed_over".into());
        let mut actions = Vec::new();
        if self.listening {
            self.listening = false;
            actions.push(Action::StopTranscription);
        }
        actions.push(Action::TransferToOwner);
        Step::act(actions)
    }

    fn command_failed(&mut self, what: &str, now: DateTime<Utc>, t: &Timing) -> Step {
        use Phase::*;
        self.why.push(format!("command_failed:{what}"));
        match (self.phase, what) {
            // Failing to hang up or to stop listening changes nothing for the caller.
            // Speech that arrives in the wrong phase is dropped, never stored.
            (_, "hangup_owner" | "hangup_caller" | "transcription_stop" | "alert_owner") => {
                Step::none()
            }
            (AskingModel, "ask_model") => self.model_said(None, now, t),
            (RingingOwner, "speak") => Step::none(), // hold line failed; the dial still matters
            (RingingOwner | Whispering | Bridging, _) => self.take_message(true, now, t),
            // Deaf, mute or never answered: get out of the way and ring the owner.
            (Answering | Opening | Asking | Listening, _) => self.fail_over(now, t),
            (MessagePrompt | MessageListening | SayingGoodbye | FailedOver, _) => {
                self.hang_up_and_finish()
            }
            _ => Step::none(),
        }
    }

    fn hang_up_and_finish(&mut self) -> Step {
        let mut s = self.finish();
        s.actions.insert(0, Action::HangupCaller);
        s
    }

    fn finish(&mut self) -> Step {
        let was = self.phase;
        self.phase = Phase::Done;
        self.deadline = None;
        let mut actions = Vec::new();
        if matches!(
            was,
            Phase::RingingOwner | Phase::Whispering | Phase::Bridging
        ) {
            actions.push(Action::HangupOwner);
        }
        let can_text = self.caller.is_some();
        let spoke = !self.heard.is_empty() || !self.message.is_empty();
        let (outcome, finish) = if self.connected_at.is_some() {
            (
                Outcome::Connected,
                Finish {
                    lead: true,
                    ..Default::default()
                },
            )
        } else if self.is_spam() {
            (Outcome::SpamEnded, Finish::default())
        } else if was == Phase::FailedOver {
            (
                Outcome::FailedOver,
                Finish {
                    text_back: can_text,
                    lead: can_text,
                    notify: false,
                },
            )
        } else if self.message_prompted && spoke {
            (
                Outcome::MessageTaken,
                Finish {
                    text_back: can_text,
                    lead: true,
                    notify: true,
                },
            )
        } else if spoke || matches!(self.judgement, Some(Judgement::AskedForPerson)) {
            (
                Outcome::Abandoned,
                Finish {
                    text_back: can_text,
                    lead: true,
                    notify: self.is_emergency(),
                },
            )
        } else if self.low_risk && can_text {
            (
                Outcome::SilentTexted,
                Finish {
                    text_back: true,
                    ..Default::default()
                },
            )
        } else {
            (Outcome::SilentDropped, Finish::default())
        };
        if self.message_prompted {
            if let Some(m) = classify::clean(&self.message, 400) {
                self.reason = Some(match self.reason.take() {
                    Some(r) => format!("{r} / {m}"),
                    None => m,
                });
            }
        }
        self.outcome = Some(outcome);
        Step {
            actions,
            finish: Some(finish),
        }
    }
}

fn push(buf: &mut String, text: &str) {
    if buf.len() < 4_000 {
        if !buf.is_empty() {
            buf.push(' ');
        }
        buf.push_str(text.trim());
    }
}
