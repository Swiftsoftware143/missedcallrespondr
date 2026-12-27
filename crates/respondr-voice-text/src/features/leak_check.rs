//! Leak Check text intake: a business owner texts LEAK to start the free missed-call check.
//! Texting the keyword is their request, so it's recorded as consent with their exact words.

use super::keyword;
use crate::config::Feature;
use crate::gate::Messenger;
use crate::services::Services;
use crate::types::*;
use crate::Result;

pub async fn on_inbound(svc: &Services, tenant: &Tenant, from: &str, text: &str) -> Result<bool> {
    if !svc.on(Feature::LeakCheck, &tenant.id).await? {
        return Ok(false);
    }
    let brand = super::white_label::brand_for(svc, tenant).await?;
    let m = Messenger::new(svc);
    let now = svc.clock.now();
    if keyword(text) == "leak" {
        super::consent::record(
            svc,
            &tenant.id,
            from,
            Channel::Sms,
            ConsentStatus::Granted,
            "keyword LEAK",
            text,
        )
        .await?;
        let lc = LeakCheck {
            id: uuid::Uuid::new_v4().to_string(),
            tenant_id: tenant.id.clone(),
            phone: from.into(),
            business_name: None,
            business_phone: None,
            step: "asked_name".into(),
            created_at: now,
        };
        svc.store.save_leak_check(&lc).await?;
        m.send(tenant, from, &format!("{}: thanks for asking for a free Leak Check! What's your business name? Msg frequency varies. Msg & data rates may apply. Reply HELP for help, STOP to opt out.", brand.sender_name), SendKind::Reply).await?;
        return Ok(true);
    }
    let Some(mut lc) = svc.store.open_leak_check(&tenant.id, from).await? else {
        return Ok(false);
    };
    if now - lc.created_at > chrono::Duration::days(2) {
        return Ok(false);
    }
    match lc.step.as_str() {
        "asked_name" => {
            lc.business_name = Some(text.trim().chars().take(120).collect());
            lc.step = "asked_phone".into();
            svc.store.save_leak_check(&lc).await?;
            m.send(
                tenant,
                from,
                &format!(
                    "{}: got it. What's the main phone number your customers call?",
                    brand.sender_name
                ),
                SendKind::Reply,
            )
            .await?;
        }
        "asked_phone" => {
            let Some(p) = crate::phone::normalize(text) else {
                m.send(
                    tenant,
                    from,
                    &format!(
                        "{}: I couldn't read that number. Please send it like 813-555-0100.",
                        brand.sender_name
                    ),
                    SendKind::Reply,
                )
                .await?;
                return Ok(true);
            };
            lc.business_phone = Some(p.clone());
            lc.step = "ready".into();
            svc.store.save_leak_check(&lc).await?;
            m.send(
                tenant,
                from,
                &format!(
                    "{}: thanks! We'll check missed calls on {p} and text you the results.",
                    brand.sender_name
                ),
                SendKind::Reply,
            )
            .await?;
            if let Some(va) = tenant.va_phone.clone().or(svc.cfg.default_va_phone.clone()) {
                let _ = m
                    .send(
                        tenant,
                        &va,
                        &format!(
                            "New Leak Check: {} ({p}), owner's cell {from}.",
                            lc.business_name.clone().unwrap_or_default()
                        ),
                        SendKind::StaffAlert,
                    )
                    .await;
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    #[tokio::test]
    async fn keyword_to_ready() {
        let k = kit().await;
        let owner = "+18135550177";
        assert!(on_inbound(&k.svc, &k.tenant, owner, "LEAK").await.unwrap());
        assert_eq!(
            k.store
                .latest_consent("t1", owner, Channel::Sms)
                .await
                .unwrap()
                .unwrap()
                .source,
            "keyword LEAK"
        );
        assert!(on_inbound(&k.svc, &k.tenant, owner, "Bay Pools")
            .await
            .unwrap());
        assert!(on_inbound(&k.svc, &k.tenant, owner, "not a number")
            .await
            .unwrap());
        assert!(on_inbound(&k.svc, &k.tenant, owner, "(727) 555-0109")
            .await
            .unwrap());
        let texts = k.telnyx.texts_to(owner);
        assert_eq!(texts.len(), 4);
        assert!(texts[3].contains("+17275550109"));
        assert!(k.telnyx.texts_to(VA)[0].contains("Bay Pools"));
        assert!(
            !on_inbound(&k.svc, &k.tenant, owner, "thanks")
                .await
                .unwrap(),
            "done"
        );
    }
}
