//! Text-back that finds leads: before the text-back, looks up the caller's name and line type
//! (no text to landlines, which can't receive them); after it, asks the client's qualifying
//! questions one at a time, scores the answers and sends the lead to CoreSwift with tags.
//! It only talks to people who called the business. It never texts cold lists.
//!
//! Questions come from `tenant.knowledge["qualifying_questions"]` (the text-back greeting should
//! ask the first one), default: what they need, their ZIP code, and when.

use crate::config::Feature;
use crate::gate::{self, Messenger};
use crate::services::Services;
use crate::telnyx::LineInfo;
use crate::types::*;
use crate::Result;
use chrono::Duration;
use serde_json::json;

const KIND: &str = "qualifying";

fn questions(t: &Tenant) -> Vec<String> {
    t.knowledge["qualifying_questions"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|q| q.as_str().map(String::from))
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| {
            vec![
                "What do you need help with?".into(),
                "What's your ZIP code?".into(),
                "When do you need it done?".into(),
            ]
        })
}

/// Before the text-back. `Ok(None)` when the feature is off or the lookup failed.
pub async fn look_up(svc: &Services, tenant: &Tenant, caller: &str) -> Result<Option<LineInfo>> {
    if !svc.on(Feature::LeadFinder, &tenant.id).await? {
        return Ok(None);
    }
    match gate::lookup(svc, caller).await {
        Ok(l) => Ok(Some(l)),
        Err(e) => {
            tracing::warn!(error = %e, "number lookup failed");
            Ok(None)
        }
    }
}

pub fn is_landline(l: &LineInfo) -> bool {
    l.line_type
        .as_deref()
        .map(|t| t.eq_ignore_ascii_case("landline") || t.eq_ignore_ascii_case("fixed line"))
        .unwrap_or(false)
}

/// After the text-back went out: start asking questions.
pub async fn start(
    svc: &Services,
    tenant: &Tenant,
    caller: &str,
    line: Option<&LineInfo>,
) -> Result<()> {
    if !svc.on(Feature::LeadFinder, &tenant.id).await? {
        return Ok(());
    }
    let data = json!({"idx": 0, "answers": [], "caller_name": line.and_then(|l| l.caller_name.clone()), "line_type": line.and_then(|l| l.line_type.clone())});
    svc.store
        .set_thread(&ThreadState {
            tenant_id: tenant.id.clone(),
            phone: caller.into(),
            kind: KIND.into(),
            data,
            expires_at: svc.clock.now() + Duration::hours(24),
        })
        .await
}

pub async fn on_inbound(svc: &Services, tenant: &Tenant, from: &str, text: &str) -> Result<bool> {
    if !svc.on(Feature::LeadFinder, &tenant.id).await? {
        return Ok(false);
    }
    let now = svc.clock.now();
    let Some(mut st) = svc
        .store
        .get_thread(&tenant.id, from)
        .await?
        .filter(|s| s.kind == KIND && s.expires_at > now)
    else {
        return Ok(false);
    };
    let qs = questions(tenant);
    let idx = st.data["idx"].as_u64().unwrap_or(0) as usize;
    let mut answers: Vec<(String, String)> =
        serde_json::from_value(st.data["answers"].clone()).unwrap_or_default();
    if let Some(q) = qs.get(idx) {
        answers.push((q.clone(), text.trim().chars().take(500).collect()));
    }
    let brand = super::white_label::brand_for(svc, tenant).await?;
    let m = Messenger::new(svc);
    if let Some(next) = qs.get(idx + 1) {
        st.data["idx"] = json!(idx + 1);
        st.data["answers"] = json!(answers);
        svc.store.set_thread(&st).await?;
        m.send(
            tenant,
            from,
            &format!("{}: thanks! {next}", brand.sender_name),
            SendKind::Reply,
        )
        .await?;
        return Ok(true);
    }
    // All answered: score and hand to CoreSwift.
    let all: String = answers
        .iter()
        .map(|(_, a)| a.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let mut score = svc.brain.urgency(&all).await? as u32;
    score += (answers.iter().filter(|(_, a)| a.len() > 2).count() as u32) * 10;
    let line_type = st.data["line_type"].as_str().map(String::from);
    if line_type.as_deref() == Some("mobile") {
        score += 5;
    }
    let score = score.min(100) as u8;
    let mut tags = vec!["missedcall-respondr".to_string(), "missed-call".to_string()];
    if score >= svc.cfg.hot_lead_threshold {
        tags.push("hot".into());
    }
    let lead = QualifiedLead {
        tenant_id: tenant.id.clone(),
        phone: from.into(),
        name: None,
        caller_name_lookup: st.data["caller_name"].as_str().map(String::from),
        line_type,
        answers,
        score,
        tags,
        campaign_id: None,
        campaign_name: None,
        arrived_via: Some("sms_reply".into()),
    };
    svc.store.save_lead(&lead).await?;
    if let Err(e) = svc.coreswift.upsert_lead(&lead).await {
        tracing::warn!(error = %e, "CoreSwift lead push failed; lead kept locally");
    }
    svc.store.clear_thread(&tenant.id, from).await?;
    m.send(
        tenant,
        from,
        &format!(
            "{}: thanks, that's everything we need. Someone from the team will reach out shortly.",
            brand.sender_name
        ),
        SendKind::Reply,
    )
    .await?;
    if score >= svc.cfg.hot_lead_threshold {
        if let Some(owner) = &tenant.owner_phone {
            let _ = m
                .send(
                    tenant,
                    owner,
                    &format!(
                        "Hot lead for {}: {from}, score {score}/100. {}",
                        tenant.business_name,
                        lead.answers
                            .iter()
                            .map(|(q, a)| format!("{q} {a}"))
                            .collect::<Vec<_>>()
                            .join(" | ")
                    ),
                    SendKind::StaffAlert,
                )
                .await;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    #[tokio::test]
    async fn qualifies_and_pushes() {
        let k = kit().await;
        let line = look_up(&k.svc, &k.tenant, CALLER).await.unwrap().unwrap();
        assert!(!is_landline(&line));
        start(&k.svc, &k.tenant, CALLER, Some(&line)).await.unwrap();
        assert!(on_inbound(
            &k.svc,
            &k.tenant,
            CALLER,
            "Burst pipe, water everywhere, it's an emergency"
        )
        .await
        .unwrap());
        assert!(on_inbound(&k.svc, &k.tenant, CALLER, "33602")
            .await
            .unwrap());
        assert!(on_inbound(&k.svc, &k.tenant, CALLER, "today asap")
            .await
            .unwrap());
        let leads = k.store.leads_for_tenant("t1").await.unwrap();
        assert_eq!(leads[0].answers.len(), 3);
        assert_eq!(leads[0].caller_name_lookup.as_deref(), Some("JANE DOE"));
        assert!(leads[0].tags.contains(&"hot".to_string()));
        assert_eq!(k.cs.leads.lock().unwrap().len(), 1);
        assert!(k.telnyx.texts_to(OWNER)[0].starts_with("Hot lead"));
        assert!(
            !on_inbound(&k.svc, &k.tenant, CALLER, "hello?")
                .await
                .unwrap(),
            "done"
        );
    }

    #[test]
    fn landline() {
        assert!(is_landline(&LineInfo {
            line_type: Some("landline".into()),
            ..Default::default()
        }));
        assert!(!is_landline(&LineInfo::default()));
    }
}
