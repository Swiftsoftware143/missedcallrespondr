//! Book inside the text thread: when someone in a Respondr thread asks to book, they get the next
//! three open CoreSwift times as a numbered list plus a booking link; replying 1, 2 or 3 books it.

use super::keyword;
use crate::brain::Intent;
use crate::config::Feature;
use crate::gate::Messenger;
use crate::services::Services;
use crate::types::*;
use crate::Result;
use chrono::Duration;
use serde_json::json;

const KIND: &str = "booking_offer";

/// Returns true when the text was about booking and has been answered.
pub async fn on_inbound(svc: &Services, tenant: &Tenant, from: &str, text: &str) -> Result<bool> {
    if !svc.on(Feature::ThreadBooking, &tenant.id).await? {
        return Ok(false);
    }
    let now = svc.clock.now();
    let brand = super::white_label::brand_for(svc, tenant).await?;
    let m = Messenger::new(svc);
    if let Some(st) = svc
        .store
        .get_thread(&tenant.id, from)
        .await?
        .filter(|s| s.kind == KIND && s.expires_at > now)
    {
        let slots: Vec<crate::coreswift::Slot> =
            serde_json::from_value(st.data["slots"].clone()).unwrap_or_default();
        let w = keyword(text);
        if let Some(i) = w
            .parse::<usize>()
            .ok()
            .filter(|i| *i >= 1 && *i <= slots.len())
        {
            let slot = &slots[i - 1];
            svc.store.clear_thread(&tenant.id, from).await?;
            match svc
                .coreswift
                .book(
                    &tenant.id,
                    &slot.id,
                    from,
                    None,
                    "Booked by text in MissedCall Respondr",
                )
                .await
            {
                Ok(_) => {
                    m.send(
                        tenant,
                        from,
                        &format!(
                            "{}: you're booked for {}. Reply here if you need to change it.",
                            brand.sender_name, slot.label
                        ),
                        SendKind::Reply,
                    )
                    .await?;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "text booking failed");
                    m.send(
                        tenant,
                        from,
                        &format!(
                            "{}: sorry, that time just filled. Reply BOOK to see new times.",
                            brand.sender_name
                        ),
                        SendKind::Reply,
                    )
                    .await?;
                }
            }
            return Ok(true);
        }
        // Not a pick: drop the offer and let the rest of the thread handle it.
        svc.store.clear_thread(&tenant.id, from).await?;
        if w != "book" {
            return Ok(false);
        }
    }
    let wants = keyword(text) == "book"
        || svc.brain.understand(&tenant.knowledge, text).await?.intent == Intent::Book;
    if !wants {
        return Ok(false);
    }
    let slots = svc
        .coreswift
        .open_slots(&tenant.id, 3)
        .await
        .unwrap_or_default();
    let link = svc
        .coreswift
        .booking_link(&tenant.id, from)
        .await
        .ok()
        .flatten();
    if slots.is_empty() && link.is_none() {
        m.send(tenant, from, &format!("{}: I don't see open times right now. Someone from the team will text you to set one up.", brand.sender_name), SendKind::Reply).await?;
        return Ok(true);
    }
    let mut msg = format!("{}: here are the next open times:", brand.sender_name);
    for (i, s) in slots.iter().enumerate() {
        msg.push_str(&format!("\n{}) {}", i + 1, s.label));
    }
    if !slots.is_empty() {
        msg.push_str(&format!(
            "\nReply {} to book.",
            (1..=slots.len())
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(l) = link {
        msg.push_str(&format!("\nOr pick any time here: {l}"));
    }
    svc.store
        .set_thread(&ThreadState {
            tenant_id: tenant.id.clone(),
            phone: from.into(),
            kind: KIND.into(),
            data: json!({"slots": slots}),
            expires_at: now + Duration::minutes(30),
        })
        .await?;
    m.send(tenant, from, &msg, SendKind::Reply).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    #[tokio::test]
    async fn offer_then_book() {
        let k = kit().await;
        assert!(on_inbound(
            &k.svc,
            &k.tenant,
            CALLER,
            "Can I schedule an appointment for tomorrow?"
        )
        .await
        .unwrap());
        let t = k.telnyx.texts_to(CALLER);
        assert!(
            t[0].contains("1) ")
                && t[0].contains("Reply 1, 2, 3 to book.")
                && t[0].contains("https://book.example.com/acme")
        );
        assert!(on_inbound(&k.svc, &k.tenant, CALLER, "2").await.unwrap());
        assert_eq!(k.cs.booked.lock().unwrap()[0].0, "slot-2");
        assert!(k.telnyx.texts_to(CALLER)[1].contains("you're booked"));
        assert!(
            !on_inbound(&k.svc, &k.tenant, CALLER, "2").await.unwrap(),
            "offer used up"
        );
    }

    #[tokio::test]
    async fn offer_expires() {
        let k = kit().await;
        on_inbound(&k.svc, &k.tenant, CALLER, "book").await.unwrap();
        k.clock.advance(Duration::minutes(31));
        assert!(!on_inbound(&k.svc, &k.tenant, CALLER, "1").await.unwrap());
        assert!(k.cs.booked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn other_texts_pass_through() {
        let k = kit().await;
        assert!(
            !on_inbound(&k.svc, &k.tenant, CALLER, "My water heater is making noise")
                .await
                .unwrap()
        );
    }
}
