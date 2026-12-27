//! What the receptionist and texting modules use to understand people. [`RuleBrain`] works
//! offline with plain keyword rules; swap in an adapter over the AI Router for real answers.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    Book,
    Question,
    LeaveMessage,
    Human,
    Goodbye,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Understood {
    pub intent: Intent,
    /// What to say back, when the intent is a question.
    pub answer: Option<String>,
}

#[async_trait]
pub trait Brain: Send + Sync {
    /// Reads one thing the caller or texter said, with the business's info.
    async fn understand(&self, knowledge: &Value, said: &str) -> anyhow::Result<Understood>;
    /// 0 to 100: how urgent and how likely to buy, from the whole transcript.
    async fn urgency(&self, transcript: &str) -> anyhow::Result<u8>;
}

pub struct RuleBrain;

const BOOK: &[&str] = &[
    "book",
    "appointment",
    "schedule",
    "estimate",
    "quote",
    "come out",
    "available",
    "availability",
    "opening",
];
const HUMAN: &[&str] = &[
    "human",
    "real person",
    "speak to someone",
    "representative",
    "manager",
    "operator",
    "talk to",
];
const MESSAGE: &[&str] = &["message", "call me back", "callback", "call back"];
const BYE: &[&str] = &[
    "bye",
    "that's all",
    "thats all",
    "no thanks",
    "nothing else",
    "hang up",
];
const URGENT: &[(&str, u8)] = &[
    ("emergency", 40),
    ("flood", 35),
    ("leak", 25),
    ("burst", 35),
    ("no heat", 30),
    ("no ac", 30),
    ("not working", 15),
    ("broken", 15),
    ("today", 15),
    ("right now", 20),
    ("asap", 20),
    ("urgent", 30),
    ("tonight", 15),
    ("smoke", 35),
    ("sparks", 35),
    ("gas", 35),
];
const BUYING: &[(&str, u8)] = &[
    ("price", 10),
    ("how much", 10),
    ("quote", 15),
    ("estimate", 15),
    ("book", 15),
    ("schedule", 15),
    ("hire", 15),
];

fn has(text: &str, words: &[&str]) -> bool {
    words.iter().any(|w| text.contains(w))
}

#[async_trait]
impl Brain for RuleBrain {
    async fn understand(&self, knowledge: &Value, said: &str) -> anyhow::Result<Understood> {
        let t = said.to_lowercase();
        let intent = if has(&t, HUMAN) {
            Intent::Human
        } else if has(&t, BOOK) {
            Intent::Book
        } else if has(&t, MESSAGE) {
            Intent::LeaveMessage
        } else if has(&t, BYE) {
            Intent::Goodbye
        } else {
            Intent::Question
        };
        let mut answer = None;
        if intent == Intent::Question {
            // knowledge: {"faq": [{"q": "hours", "a": "We're open 8 to 5 Monday to Friday."}]}
            if let Some(faq) = knowledge["faq"].as_array() {
                answer = faq
                    .iter()
                    .find(|e| {
                        e["q"]
                            .as_str()
                            .map(|q| {
                                q.to_lowercase()
                                    .split_whitespace()
                                    .any(|w| w.len() > 3 && t.contains(w))
                            })
                            .unwrap_or(false)
                    })
                    .and_then(|e| e["a"].as_str().map(String::from));
            }
        }
        let intent = if intent == Intent::Question && answer.is_none() {
            Intent::Unknown
        } else {
            intent
        };
        Ok(Understood { intent, answer })
    }

    async fn urgency(&self, transcript: &str) -> anyhow::Result<u8> {
        let t = transcript.to_lowercase();
        let mut score: u32 = 0;
        for (w, s) in URGENT.iter().chain(BUYING.iter()) {
            if t.contains(w) {
                score += *s as u32;
            }
        }
        Ok(score.min(100) as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn rules() {
        let b = RuleBrain;
        let k = json!({"faq": [{"q": "business hours", "a": "We're open 8 to 5."}]});
        assert_eq!(
            b.understand(&k, "Can I book an appointment?")
                .await
                .unwrap()
                .intent,
            Intent::Book
        );
        let u = b.understand(&k, "What are your hours?").await.unwrap();
        assert_eq!(u.intent, Intent::Question);
        assert_eq!(u.answer.as_deref(), Some("We're open 8 to 5."));
        assert_eq!(
            b.understand(&k, "I'd like to talk to a real person")
                .await
                .unwrap()
                .intent,
            Intent::Human
        );
        assert_eq!(
            b.understand(&k, "purple elephants").await.unwrap().intent,
            Intent::Unknown
        );
        assert!(
            b.urgency("Water is flooding the kitchen, it's an emergency, can you come today?")
                .await
                .unwrap()
                >= 70
        );
        assert!(b.urgency("Just wondering about your hours").await.unwrap() < 30);
    }
}
