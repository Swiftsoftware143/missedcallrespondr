//! Split tests: two or more campaigns (or two routes inside one flow) on the same number. Each
//! person is placed by weight and always stays in the same arm (a hash of the test and their
//! number), so a caller who calls twice gets the same campaign.
//!
//! Results count people, not messages. A winner is only called when every arm has at least
//! `min_sample` people and the difference is unlikely to be chance (two-proportion z-test,
//! 95%). Until then the dashboard says "not enough data yet" with the counts.

use super::*;

fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Places a person by weight. Same test + same number always gives the same answer.
pub fn bucket(key: &str, phone: &str, weights: &[u32]) -> usize {
    let total: u64 = weights.iter().map(|w| *w as u64).sum::<u64>().max(1);
    let mut x = fnv1a(&format!("{key}|{phone}")) % total;
    for (i, w) in weights.iter().enumerate() {
        if x < *w as u64 {
            return i;
        }
        x -= *w as u64;
    }
    weights.len().saturating_sub(1)
}

pub fn assign<'a>(t: &'a SplitTest, phone: &str) -> &'a Arm {
    let w: Vec<u32> = t.arms.iter().map(|a| a.weight).collect();
    &t.arms[bucket(&t.id, phone, &w)]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArmResult {
    pub key: String,
    /// Campaign for a number-level test; route name for a test inside a flow.
    pub campaign_id: Option<String>,
    pub people: u32,
    pub replied: u32,
    pub yes: u32,
    pub booked: u32,
    pub conversions: u32,
    /// conversions / people, 0 to 1.
    pub rate: f64,
    pub credits: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SplitResult {
    pub test_id: String,
    pub name: String,
    pub goal: Goal,
    pub arms: Vec<ArmResult>,
    pub winner: Option<String>,
    /// How sure, 0 to 1 (1 - p-value), when there are two or more arms with people.
    pub confidence: Option<f64>,
    pub min_sample: u32,
    /// Plain words for the dashboard.
    pub verdict: String,
}

/// Results from events. Works for number-level tests (arm = campaign) and in-flow tests
/// (`split_test_id` = the node's test_key, arm = route).
pub fn results(
    test_id: &str,
    name: &str,
    goal: Goal,
    min_sample: u32,
    arm_keys: &[(String, Option<String>)],
    events: &[Event],
) -> SplitResult {
    use std::collections::{HashMap, HashSet};
    type Sets<'a> = (
        HashSet<&'a str>,
        HashSet<&'a str>,
        HashSet<&'a str>,
        HashSet<&'a str>,
        u32,
    );
    let mut by: HashMap<&str, Sets> = HashMap::new();
    for e in events
        .iter()
        .filter(|e| e.split_test_id.as_deref() == Some(test_id))
    {
        let Some(arm) = e.arm.as_deref() else {
            continue;
        };
        let x = by.entry(arm).or_default();
        let who = e.run_id.as_deref().unwrap_or(&e.phone);
        match e.kind.as_str() {
            kinds::ENTERED => {
                x.0.insert(who);
            }
            kinds::REPLIED => {
                x.1.insert(who);
            }
            kinds::YES => {
                x.2.insert(who);
            }
            kinds::BOOKED => {
                x.3.insert(who);
            }
            _ => {}
        }
        x.4 += e.credits;
    }
    let arms: Vec<ArmResult> = arm_keys
        .iter()
        .map(|(k, cid)| {
            let (p, r, y, b, c) = by
                .get(k.as_str())
                .map(|x| {
                    (
                        x.0.len() as u32,
                        x.1.len() as u32,
                        x.2.len() as u32,
                        x.3.len() as u32,
                        x.4,
                    )
                })
                .unwrap_or_default();
            let conv = match goal {
                Goal::Replied => r,
                Goal::Yes => y,
                Goal::Booked => b,
            };
            ArmResult {
                key: k.clone(),
                campaign_id: cid.clone(),
                people: p,
                replied: r,
                yes: y,
                booked: b,
                conversions: conv,
                rate: if p == 0 { 0.0 } else { conv as f64 / p as f64 },
                credits: c,
            }
        })
        .collect();
    let mut sorted: Vec<&ArmResult> = arms.iter().collect();
    sorted.sort_by(|a, b| {
        b.rate
            .partial_cmp(&a.rate)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let (mut winner, mut confidence) = (None, None);
    let verdict;
    if sorted.len() >= 2 && sorted[0].people > 0 && sorted[1].people > 0 {
        let (a, b) = (sorted[0], sorted[1]);
        let p = z_test_p(a.conversions, a.people, b.conversions, b.people);
        confidence = Some(1.0 - p);
        let enough = arms.iter().all(|x| x.people >= min_sample);
        if !enough {
            let need = arms
                .iter()
                .map(|x| min_sample.saturating_sub(x.people))
                .max()
                .unwrap_or(0);
            verdict = format!("Not enough data yet: about {need} more people per arm before a winner can be called.");
        } else if p < 0.05 {
            winner = Some(a.key.clone());
            verdict = format!(
                "{} wins: {:.0}% vs {:.0}%, {:.0}% sure.",
                a.key.to_uppercase(),
                a.rate * 100.0,
                b.rate * 100.0,
                (1.0 - p) * 100.0
            );
        } else {
            verdict = format!(
                "No clear winner yet: {:.0}% vs {:.0}% could still be chance.",
                a.rate * 100.0,
                b.rate * 100.0
            );
        }
    } else {
        verdict = "Not enough data yet: no people in at least one arm.".into();
    }
    SplitResult {
        test_id: test_id.into(),
        name: name.into(),
        goal,
        arms,
        winner,
        confidence,
        min_sample,
        verdict,
    }
}

/// Two-sided p-value for a difference between two rates.
pub fn z_test_p(x1: u32, n1: u32, x2: u32, n2: u32) -> f64 {
    if n1 == 0 || n2 == 0 {
        return 1.0;
    }
    let (p1, p2) = (x1 as f64 / n1 as f64, x2 as f64 / n2 as f64);
    let p = (x1 + x2) as f64 / (n1 + n2) as f64;
    let se = (p * (1.0 - p) * (1.0 / n1 as f64 + 1.0 / n2 as f64)).sqrt();
    if se == 0.0 {
        return if p1 == p2 { 1.0 } else { 0.0 };
    }
    let z = ((p1 - p2) / se).abs();
    2.0 * (1.0 - normal_cdf(z))
}

fn normal_cdf(z: f64) -> f64 {
    // Abramowitz and Stegun 7.1.26
    let t = 1.0 / (1.0 + 0.2316419 * z);
    let d = 0.3989423 * (-z * z / 2.0).exp();
    1.0 - d * t * (0.3193815 + t * (-0.3565638 + t * (1.781478 + t * (-1.821256 + t * 1.330274))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticky_and_weighted() {
        let t = SplitTest {
            id: "split-1".into(),
            tenant_id: "t1".into(),
            name: "Menu vs text-back".into(),
            arms: vec![
                Arm {
                    key: "a".into(),
                    campaign_id: "c1".into(),
                    weight: 80,
                },
                Arm {
                    key: "b".into(),
                    campaign_id: "c2".into(),
                    weight: 20,
                },
            ],
            goal: Goal::Booked,
            min_sample: 50,
            status: SplitStatus::Running,
            started_at: Utc::now(),
            ended_at: None,
        };
        assert_eq!(
            assign(&t, "+18135550123").key,
            assign(&t, "+18135550123").key
        );
        let a = (0..2000)
            .filter(|i| assign(&t, &format!("+1813555{i:04}")).key == "a")
            .count();
        assert!((1450..1750).contains(&a), "{a}");
    }

    #[test]
    fn winner_needs_sample_and_significance() {
        let ev = |run: String, arm: &str, kind: &str| Event {
            id: new_id(),
            tenant_id: "t1".into(),
            campaign_id: None,
            run_id: Some(run),
            phone: "x".into(),
            kind: kind.into(),
            detail: None,
            split_test_id: Some("s".into()),
            arm: Some(arm.into()),
            schedule_slot: None,
            credits: 2,
            units: 1,
            at: Utc::now(),
        };
        let mut evs = vec![];
        for i in 0..100 {
            evs.push(ev(format!("a{i}"), "a", kinds::ENTERED));
            evs.push(ev(format!("b{i}"), "b", kinds::ENTERED));
            if i < 40 {
                evs.push(ev(format!("a{i}"), "a", kinds::BOOKED));
            }
            if i < 15 {
                evs.push(ev(format!("b{i}"), "b", kinds::BOOKED));
            }
        }
        let keys = vec![("a".to_string(), None), ("b".to_string(), None)];
        let r = results("s", "t", Goal::Booked, 50, &keys, &evs);
        assert_eq!(r.winner.as_deref(), Some("a"), "{}", r.verdict);
        assert_eq!(r.arms[0].people, 100);
        let r = results("s", "t", Goal::Booked, 200, &keys, &evs);
        assert!(r.winner.is_none() && r.verdict.starts_with("Not enough data"));
        assert!(z_test_p(10, 100, 11, 100) > 0.5);
    }
}
