//! Texting registration (10DLC) collected in onboarding, checked before it's saved, with a
//! status the send gate reads. Submitting to Telnyx stays with Agent Hub's Texting Registrar or a
//! person in the portal; this module records the fields and the result.

use crate::services::Services;
use crate::types::*;
use crate::{Error, Result};

/// Problems a carrier reviewer would reject the campaign for. Empty means ready to submit.
pub fn check(i: &TendlcIntake) -> Vec<String> {
    let mut p = Vec::new();
    let req = [
        ("legal_name", &i.legal_name),
        ("entity_type", &i.entity_type),
        ("website", &i.website),
        ("street", &i.street),
        ("city", &i.city),
        ("state", &i.state),
        ("postal_code", &i.postal_code),
        ("contact_name", &i.contact_name),
        ("contact_email", &i.contact_email),
        ("contact_phone", &i.contact_phone),
        ("vertical", &i.vertical),
        ("use_case", &i.use_case),
        ("description", &i.description),
        ("opt_in_description", &i.opt_in_description),
        ("help_message", &i.help_message),
        ("stop_message", &i.stop_message),
    ];
    for (name, v) in req {
        if v.trim().is_empty() {
            p.push(format!("{name} is required"));
        }
    }
    const TYPES: &[&str] = &[
        "private_profit",
        "public_profit",
        "non_profit",
        "sole_proprietor",
        "government",
    ];
    if !i.entity_type.is_empty() && !TYPES.contains(&i.entity_type.as_str()) {
        p.push("entity_type must be one of private_profit, public_profit, non_profit, sole_proprietor, government".into());
    }
    if i.entity_type != "sole_proprietor"
        && i.tax_id.as_deref().map(str::trim).unwrap_or("").is_empty()
    {
        p.push("tax_id is required unless the business is a sole proprietor".into());
    }
    if !i.website.is_empty() && !i.website.starts_with("https://") {
        p.push("website must start with https://".into());
    }
    if !i.contact_email.is_empty() && !i.contact_email.contains('@') {
        p.push("contact_email looks wrong".into());
    }
    if i.sample_messages.len() < 2 {
        p.push("at least 2 sample messages are required".into());
    }
    let brand = i.legal_name.to_lowercase();
    for (n, m) in i.sample_messages.iter().enumerate() {
        let lm = m.to_lowercase();
        if !brand.is_empty() && !lm.contains(brand.split_whitespace().next().unwrap_or("")) {
            p.push(format!("sample message {} should name the business", n + 1));
        }
        if n == 0 && !lm.contains("stop") {
            p.push("sample message 1 should say how to opt out (Reply STOP)".into());
        }
    }
    if !i.stop_message.to_lowercase().contains("unsubscribed")
        && !i.stop_message.to_lowercase().contains("opted out")
    {
        p.push("stop_message should confirm they are unsubscribed".into());
    }
    if i.opt_in_description.len() < 40 {
        p.push("opt_in_description should explain where and how people agree to texts".into());
    }
    p
}

/// Saves the intake as a draft (or replaces the draft). Refuses to change an approved one.
pub async fn save_intake(
    svc: &Services,
    tenant_id: &str,
    intake: TendlcIntake,
) -> Result<(TendlcRegistration, Vec<String>)> {
    svc.tenant(tenant_id).await?;
    if let Some(r) = svc.store.get_registration(tenant_id).await? {
        if r.status == TendlcStatus::Approved || r.status == TendlcStatus::Submitted {
            return Err(Error::Invalid(format!(
                "registration is {}; change it in the Telnyx portal",
                r.status.as_str()
            )));
        }
    }
    let problems = check(&intake);
    let r = TendlcRegistration {
        tenant_id: tenant_id.into(),
        intake,
        status: TendlcStatus::Draft,
        campaign_id: None,
        updated_at: svc.clock.now(),
    };
    svc.store.save_registration(&r).await?;
    Ok((r, problems))
}

/// Records what Telnyx decided (from the admin route, or from Telnyx's campaign webhook).
pub async fn set_status(
    svc: &Services,
    tenant_id: &str,
    status: TendlcStatus,
    campaign_id: Option<String>,
) -> Result<TendlcRegistration> {
    let mut r = match svc.store.get_registration(tenant_id).await? {
        Some(r) => r,
        // Clients already registered elsewhere (e.g. through Agent Hub) can be imported as approved.
        None => TendlcRegistration {
            tenant_id: tenant_id.into(),
            intake: TendlcIntake::default(),
            status,
            campaign_id: None,
            updated_at: svc.clock.now(),
        },
    };
    if status == TendlcStatus::Submitted && !check(&r.intake).is_empty() {
        return Err(Error::Invalid(
            "intake still has problems; fix them before submitting".into(),
        ));
    }
    r.status = status;
    if campaign_id.is_some() {
        r.campaign_id = campaign_id;
    }
    r.updated_at = svc.clock.now();
    svc.store.save_registration(&r).await?;
    Ok(r)
}

#[cfg(test)]
pub fn good_intake() -> TendlcIntake {
    TendlcIntake {
        legal_name: "Acme Plumbing LLC".into(),
        entity_type: "private_profit".into(),
        tax_id: Some("00-0000000".into()),
        website: "https://acme.example.com".into(),
        street: "1 Main St".into(),
        city: "Tampa".into(),
        state: "FL".into(),
        postal_code: "33602".into(),
        contact_name: "Pat Example".into(),
        contact_email: "pat@example.com".into(),
        contact_phone: "+18135550199".into(),
        vertical: "HOME_SERVICES".into(),
        use_case: "CUSTOMER_CARE".into(),
        description: "Replies to callers who missed us and books service visits.".into(),
        opt_in_description: "Callers who call our business line get one text back; web form at https://acme.example.com/contact has an unchecked consent box.".into(),
        sample_messages: vec![
            "Acme Plumbing: sorry we missed your call! How can we help? Reply STOP to opt out.".into(),
            "Acme Plumbing: you're booked for Wed 2 PM. Reply C to change.".into(),
        ],
        help_message: "Acme Plumbing: call 813-555-0199 for help. Reply STOP to opt out.".into(),
        stop_message: "Acme Plumbing: you're unsubscribed and won't get more texts.".into(),
        expected_monthly_volume: 500,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::{BlockReason, Messenger};
    use crate::testkit::*;

    #[test]
    fn checks_intake() {
        assert!(
            check(&good_intake()).is_empty(),
            "{:?}",
            check(&good_intake())
        );
        let mut bad = good_intake();
        bad.tax_id = None;
        bad.website = "http://acme".into();
        bad.sample_messages.truncate(1);
        let p = check(&bad);
        assert!(p.iter().any(|x| x.contains("tax_id")));
        assert!(p.iter().any(|x| x.contains("https")));
        assert!(p.iter().any(|x| x.contains("2 sample")));
    }

    #[tokio::test]
    async fn gate_blocks_until_approved() {
        let k = kit().await;
        k.store
            .save_registration(&TendlcRegistration {
                tenant_id: "t1".into(),
                intake: TendlcIntake::default(),
                status: TendlcStatus::Draft,
                campaign_id: None,
                updated_at: k.svc.clock.now(),
            })
            .await
            .unwrap();
        let (_, problems) = save_intake(&k.svc, "t1", good_intake()).await.unwrap();
        assert!(problems.is_empty());
        let e = Messenger::new(&k.svc)
            .send(&k.tenant, CALLER, "Hi", SendKind::Reply)
            .await
            .unwrap_err();
        assert!(matches!(
            e,
            crate::Error::Blocked(BlockReason::NotRegistered)
        ));
        set_status(&k.svc, "t1", TendlcStatus::Submitted, None)
            .await
            .unwrap();
        set_status(&k.svc, "t1", TendlcStatus::Approved, Some("CXYZ".into()))
            .await
            .unwrap();
        Messenger::new(&k.svc)
            .send(&k.tenant, CALLER, "Hi", SendKind::Reply)
            .await
            .unwrap();
        assert!(
            save_intake(&k.svc, "t1", good_intake()).await.is_err(),
            "approved registrations aren't overwritten"
        );
    }
}
