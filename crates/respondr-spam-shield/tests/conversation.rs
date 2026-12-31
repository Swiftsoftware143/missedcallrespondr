//! Simulated calls against the pure state machine. No phone network, no database.

use chrono::{DateTime, Duration, TimeZone, Utc};
use respondr_spam_shield::machine::{
    Action, Call, Finish, Input, ModelOpinion, Outcome, Phase, Script, Timing,
};
use respondr_spam_shield::policy::Strictness;

struct Sim {
    call: Call,
    now: DateTime<Utc>,
    t: Timing,
    log: Vec<Action>,
    finish: Option<Finish>,
}

impl Sim {
    fn new(f: impl FnOnce(&mut Call)) -> Self {
        let now = Utc.with_ymd_and_hms(2027, 1, 4, 15, 0, 0).unwrap();
        let t = Timing::default();
        let script = Script {
            business: "Gulf Coast Air".into(),
            greeting: None,
            strictness: Strictness::Standard,
            emergency_words: vec![],
            trusted_words: vec![],
            owner_ring_secs: 20,
            has_model: false,
        };
        let mut call = Call::new(script, false, true, Some("+17278880142".into()), now, &t);
        f(&mut call);
        Self {
            call,
            now,
            t,
            log: vec![],
            finish: None,
        }
    }
    fn send(&mut self, i: Input) -> &mut Self {
        let s = self.call.step(i, self.now, &self.t);
        self.log.extend(s.actions);
        self.finish = self.finish.or(s.finish);
        self
    }
    fn after(&mut self, secs: i64, i: Input) -> &mut Self {
        self.now += Duration::seconds(secs);
        self.send(i)
    }
    fn expire(&mut self) -> &mut Self {
        self.now = self.call.deadline.expect("a timer must be set");
        self.send(Input::Timeout)
    }
    fn greeted(&mut self) -> &mut Self {
        self.after(1, Input::CallerAnswered)
            .after(6, Input::SpeakEnded)
            .after(7, Input::SpeakEnded)
    }
    fn says(&mut self, text: &str) -> &mut Self {
        self.after(2, Input::Heard(text.into()));
        if self.call.phase == Phase::Listening {
            self.expire();
        }
        self
    }
    fn rang_owner(&self) -> bool {
        self.log.contains(&Action::DialOwner)
    }
    fn seconds(&self) -> i64 {
        (self.now - self.call.answered_at.unwrap()).num_seconds()
    }
    fn whisper(&self) -> &str {
        self.log
            .iter()
            .find_map(|a| match a {
                Action::Whisper(w) => Some(w.as_str()),
                _ => None,
            })
            .expect("no whisper")
    }
}

#[test]
fn robocall_that_plays_a_recording() {
    let mut s = Sim::new(|_| {});
    // It starts talking over our question.
    s.after(1, Input::CallerAnswered)
        .after(6, Input::SpeakEnded);
    s.after(
        2,
        Input::Heard("To lower your interest rate, press 1 now".into()),
    );
    assert_eq!(s.call.outcome, Some(Outcome::SpamEnded));
    assert_eq!(
        s.finish,
        Some(Finish::default()),
        "no text, no lead, no owner alert"
    );
    assert!(!s.rang_owner());
    assert!(s.seconds() <= 10, "took {}s", s.seconds());
}

#[test]
fn robocall_that_stays_silent() {
    let mut s = Sim::new(|c| c.low_risk = false);
    s.greeted().expire();
    assert_eq!(s.call.outcome, Some(Outcome::SilentDropped));
    assert!(!s.rang_owner());
    assert!(s.seconds() <= 20, "took {}s", s.seconds());
}

#[test]
fn silent_caller_with_nothing_suspicious_still_gets_a_text() {
    let mut s = Sim::new(|_| {});
    s.greeted().expire().after(5, Input::SpeakEnded).expire();
    assert_eq!(s.call.outcome, Some(Outcome::SilentTexted));
    assert!(s.finish.unwrap().text_back);
}

#[test]
fn telemarketer() {
    let mut s = Sim::new(|_| {});
    s.greeted()
        .says("Hi this is Kevin, can I speak with the business owner about working capital");
    assert_eq!(s.call.phase, Phase::SayingGoodbye);
    s.after(5, Input::SpeakEnded);
    assert_eq!(s.call.outcome, Some(Outcome::SpamEnded));
    assert!(!s.rang_owner());
}

#[test]
fn real_customer_is_whispered_and_connected() {
    let mut s = Sim::new(|_| {});
    s.greeted()
        .says("Hi, this is Maria. My AC stopped working, I need a repair today");
    s.send(Input::OwnerLegCreated("own".into()))
        .after(6, Input::OwnerAnswered("own".into()));
    assert!(
        s.whisper().starts_with("It's Maria. They said: "),
        "{}",
        s.whisper()
    );
    s.after(4, Input::OwnerPressed("1".into()))
        .after(1, Input::Bridged);
    assert_eq!(s.call.phase, Phase::Connected);
    let stop = s
        .log
        .iter()
        .position(|a| *a == Action::StopTranscription)
        .unwrap();
    let bridge = s.log.iter().position(|a| *a == Action::Bridge).unwrap();
    assert!(
        stop < bridge,
        "we never transcribe the owner's conversation"
    );
    s.after(300, Input::CallerHungUp);
    assert_eq!(s.call.outcome, Some(Outcome::Connected));
    assert_eq!(
        s.finish,
        Some(Finish {
            text_back: false,
            lead: true,
            notify: false
        })
    );
}

#[test]
fn owner_voicemail_never_swallows_the_customer() {
    let mut s = Sim::new(|_| {});
    s.greeted()
        .says("I need to book an appointment, my name is Al");
    s.send(Input::OwnerLegCreated("own".into()))
        .after(18, Input::OwnerAnswered("own".into()));
    s.after(12, Input::OwnerPressed(String::new())); // voicemail cannot press 1
    assert_eq!(s.call.phase, Phase::MessagePrompt);
    assert!(s.log.contains(&Action::HangupOwner));
    // Cutting off the hold line makes Telnyx report "finished speaking" straight away.
    s.send(Input::SpeakEnded);
    assert_eq!(
        s.call.phase,
        Phase::MessagePrompt,
        "stale event must not cut the prompt short"
    );
    s.after(6, Input::SpeakEnded)
        .says("Tuesday works best")
        .expire()
        .after(3, Input::SpeakEnded);
    assert_eq!(s.call.outcome, Some(Outcome::MessageTaken));
    assert_eq!(
        s.finish,
        Some(Finish {
            text_back: true,
            lead: true,
            notify: true
        })
    );
    assert!(s.call.reason.as_ref().unwrap().contains("Tuesday"));
}

#[test]
fn owner_does_not_answer() {
    let mut s = Sim::new(|_| {});
    s.greeted().says("I need a quote for a new unit");
    s.send(Input::OwnerLegCreated("own".into()))
        .after(20, Input::OwnerHungUp);
    assert_eq!(s.call.phase, Phase::MessagePrompt);
    s.after(2, Input::CallerHungUp);
    assert!(s.finish.unwrap().text_back && s.finish.unwrap().lead);
}

#[test]
fn emergency_rings_and_alerts_at_once() {
    let mut s = Sim::new(|c| c.hard = true);
    // Mid-question, before our line even finished.
    s.after(1, Input::CallerAnswered)
        .after(6, Input::SpeakEnded);
    s.after(1, Input::Heard("I smell gas in the house".into()));
    assert!(s.rang_owner());
    assert!(s
        .log
        .iter()
        .any(|a| matches!(a, Action::AlertOwner(m) if m.starts_with("URGENT"))));
    s.send(Input::OwnerLegCreated("own".into()))
        .after(3, Input::OwnerAnswered("own".into()));
    assert!(s.whisper().starts_with("Urgent call."));
}

#[test]
fn escape_hatch_works_by_voice_and_keypad_even_when_risky() {
    for hatch in [
        Input::Heard("person".into()),
        Input::CallerPressed("0".into()),
    ] {
        for strictness in [Strictness::Gentle, Strictness::Standard, Strictness::Strict] {
            let mut s = Sim::new(|c| {
                c.hard = true;
                c.low_risk = false;
                c.script.strictness = strictness;
            });
            s.after(1, Input::CallerAnswered)
                .after(6, Input::SpeakEnded)
                .after(1, hatch.clone());
            assert!(s.rang_owner());
        }
    }
}

#[test]
fn escape_hatch_reverses_a_wrong_spam_call() {
    let mut s = Sim::new(|_| {});
    s.greeted()
        .says("I got a letter about a business loan and a line of credit from you");
    assert_eq!(s.call.phase, Phase::SayingGoodbye);
    s.after(1, Input::Heard("wait, let me talk to a person".into()));
    assert!(s.rang_owner());
    s.after(20, Input::OwnerHungUp)
        .after(2, Input::CallerHungUp);
    assert!(s.finish.unwrap().text_back);
}

#[test]
fn unsure_is_never_a_block() {
    for strictness in [Strictness::Gentle, Strictness::Standard, Strictness::Strict] {
        let mut s = Sim::new(|c| c.script.strictness = strictness);
        s.greeted()
            .says("uh yeah hello")
            .after(6, Input::SpeakEnded)
            .says("it's about the thing");
        if strictness == Strictness::Gentle {
            assert!(s.rang_owner());
        } else {
            assert_eq!(s.call.phase, Phase::MessagePrompt);
        }
        s.after(1, Input::CallerHungUp);
        assert!(
            s.finish.unwrap().text_back && s.finish.unwrap().lead,
            "{strictness:?}"
        );
    }
}

#[test]
fn spoofed_local_number_must_give_name_and_reason() {
    let mut s = Sim::new(|c| {
        c.hard = true;
        c.low_risk = false;
    });
    s.greeted().says("I need a quote please");
    assert!(!s.rang_owner(), "hard screen: a reason alone is not enough");
    s.after(6, Input::SpeakEnded).says("my name is Dana");
    assert!(s.rang_owner());
}

#[test]
fn model_opinions() {
    let opinion = |v: &str, c: f64| {
        Input::Model(Some(ModelOpinion {
            verdict: v.into(),
            confidence: c,
            name: Some("Lee".into()),
            reason: Some("gate code question".into()),
        }))
    };
    let start = || {
        let mut s = Sim::new(|c| c.script.has_model = true);
        s.greeted().says("so about the gate thing from before");
        assert_eq!(s.call.phase, Phase::AskingModel);
        s
    };
    let mut s = start();
    s.send(opinion("real", 0.9));
    assert!(s.rang_owner());
    let mut s = start();
    s.send(opinion("spam", 0.6)); // not sure enough: ask again, do not block
    assert_eq!(s.call.phase, Phase::Asking);
    let mut s = start();
    s.send(Input::Model(None)); // model down
    assert_eq!(s.call.phase, Phase::Asking);
}

#[test]
fn agent_failure_falls_back_to_ringing_the_owner() {
    for broken in ["speak", "transcription_start"] {
        let mut s = Sim::new(|_| {});
        s.after(1, Input::CallerAnswered)
            .after(6, Input::SpeakEnded)
            .send(Input::CommandFailed(broken));
        assert_eq!(s.call.phase, Phase::FailedOver);
        assert!(s.log.contains(&Action::TransferToOwner));
        s.after(20, Input::OwnerHungUp); // nobody picked up
        assert_eq!(s.call.outcome, Some(Outcome::FailedOver));
        assert!(
            s.finish.unwrap().text_back,
            "today's behaviour: missed call gets a text"
        );
    }
}

#[test]
fn owner_presses_three() {
    let mut s = Sim::new(|_| {});
    s.greeted().says("I want to schedule a service visit");
    s.send(Input::OwnerLegCreated("own".into()))
        .after(3, Input::OwnerAnswered("own".into()));
    s.after(3, Input::OwnerPressed("3".into()))
        .after(5, Input::SpeakEnded);
    assert_eq!(s.call.outcome, Some(Outcome::SpamEnded));
    assert!(s.call.owner_said_spam);
    assert_eq!(s.finish, Some(Finish::default()));
}

#[test]
fn disclosure_is_spoken_before_listening_starts() {
    let mut s = Sim::new(|_| {});
    s.after(1, Input::CallerAnswered);
    assert!(matches!(&s.log[..], [Action::Speak(l)] if l.contains("may be transcribed")));
    s.after(6, Input::SpeakEnded);
    assert_eq!(s.log[1], Action::StartTranscription);
}

/// 200,000 random calls: any event, any order, any failure. Every call must end, and
/// nobody who was not judged spam may vanish without a trace.
#[test]
fn nobody_real_gets_lost_whatever_happens() {
    let mut seed = 0x5eed_u64;
    let mut rnd = |n: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    };
    let lines = [
        "press 1 to continue",
        "person",
        "gas leak",
        "this is Ann I need a repair",
        "hello",
        "merchant services",
        "",
    ];
    let cmds = [
        "speak",
        "dial_owner",
        "whisper",
        "bridge",
        "transcription_start",
        "transcription_stop",
        "transfer",
        "hangup_owner",
        "ask_model",
    ];
    for _ in 0..200_000 {
        let (hard, low, model) = (rnd(2) == 0, rnd(2) == 0, rnd(2) == 0);
        let mut s = Sim::new(|c| {
            c.hard = hard;
            c.low_risk = low;
            c.script.has_model = model;
        });
        for _ in 0..rnd(25) {
            let i = match rnd(13) {
                0 => Input::CallerAnswered,
                1 | 2 => Input::SpeakEnded,
                3 | 4 => Input::Heard(lines[rnd(lines.len())].into()),
                5 => Input::CallerPressed("0".into()),
                6 => Input::OwnerLegCreated("own".into()),
                7 => Input::OwnerAnswered("own".into()),
                8 => Input::OwnerPressed(["1", "2", "3", ""][rnd(4)].into()),
                9 => Input::OwnerHungUp,
                10 => Input::Bridged,
                11 => Input::CommandFailed(cmds[rnd(cmds.len())]),
                _ => Input::Model(None),
            };
            s.after(rnd(4) as i64, i);
        }
        // Then silence from everyone: timers alone must bring it to an end.
        let mut n = 0;
        while s.call.phase != Phase::Done {
            s.expire();
            n += 1;
            assert!(n < 12, "stuck: {:?}", s.call);
        }
        let f = s.finish.expect("finished without a plan");
        let ok = match s.call.outcome.unwrap() {
            Outcome::SpamEnded => s.call.is_spam(),
            Outcome::Connected => f.lead,
            Outcome::SilentDropped => !low && s.call.heard.is_empty() && s.call.message.is_empty(),
            _ => f.text_back,
        };
        assert!(ok, "lost a caller: {:?}", s.call);
    }
}
