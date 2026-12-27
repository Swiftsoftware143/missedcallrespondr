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
    Ok(handle(svc, tenant, from, text).await? != Outcome::NotMine)
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    NotMine,
    Answered,
    Booked(crate::coreswift::Booking),
}

/// Like [`on_inbound`], and says whether a time was booked (campaign results count bookings).
pub async fn handle(svc: &Services, tenant: &Tenant, from: &str, text: &str) -> Result<Outcome> {
    if !svc.on(Feature::ThreadBooking, &tenant.id).await? {
        return Ok(Outcome::NotMine);
    }
    let now = svc.clock.now();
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
            match crate::booking::book(
                svc,
                tenant,
                slot,
                from,
                None,
                "Booked by text in MissedCall Respondr",
            )
            .await
            {
                crate::booking::Booked::Booked(b) => {
                    m.send(
                        tenant,
                        from,
                        &format!(
                            "{}: you're booked for {}. Reply here if you need to change it.",
                            tenant.business_name, slot.label
                        ),
                        SendKind::Reply,
                    )
                    .await?;
                    return Ok(Outcome::Booked(b));
                }
                crate::booking::Booked::Taken { fresh } if !fresh.slots.is_empty() => {
                    send_offer(
                        svc,
                        tenant,
                        from,
                        &fresh,
                        &format!(
                            "{}: sorry, that time just filled. Here are the next open times:",
                            tenant.business_name
                        ),
                    )
                    .await?;
                }
                crate::booking::Booked::Taken { fresh } => {
                    let tail = fresh
                        .link
                        .map(|l| format!(" Pick a time here: {l}"))
                        .unwrap_or_else(|| {
                            " Someone from the team will text you to set one up.".into()
                        });
                    m.send(
                        tenant,
                        from,
                        &format!(
                            "{}: sorry, that time just filled.{tail}",
                            tenant.business_name
                        ),
                        SendKind::Reply,
                    )
                    .await?;
                }
                crate::booking::Booked::Failed { link } => {
                    let tail = link
                        .map(|l| format!(" You can pick a time here: {l}"))
                        .unwrap_or_else(|| {
                            " Someone from the team will text you to confirm.".into()
                        });
                    m.send(
                        tenant,
                        from,
                        &format!(
                            "{}: sorry, I couldn't book that just now.{tail}",
                            tenant.business_name
                        ),
                        SendKind::Reply,
                    )
                    .await?;
                }
            }
            return Ok(Outcome::Answered);
        }
        // Not a pick: drop the offer and let the rest of the thread handle it.
        svc.store.clear_thread(&tenant.id, from).await?;
        if w != "book" {
            return Ok(Outcome::NotMine);
        }
    }
    let wants = keyword(text) == "book"
        || svc.brain.understand(&tenant.knowledge, text).await?.intent == Intent::Book;
    if !wants {
        return Ok(Outcome::NotMine);
    }
    let offer = crate::booking::offer(svc, tenant, from, 3).await;
    if offer.is_empty() {
        m.send(
            tenant,
            from,
            &format!(
                "{}: I don't see open times right now. Someone from the team will text you to set one up.",
                tenant.business_name
            ),
            SendKind::Reply,
        )
        .await?;
        return Ok(Outcome::Answered);
    }
    send_offer(
        svc,
        tenant,
        from,
        &offer,
        &format!("{}: here are the next open times:", tenant.business_name),
    )
    .await?;
    Ok(Outcome::Answered)
}

/// Texts open times read from the CoreSwift calendar (or the link when it can't be read) and
/// remembers them for 30 minutes so a reply of 1, 2 or 3 books. Used by the flow builder too.
/// `intro` opens the list of times; with no times the text is just the link.
pub async fn send_offer(
    svc: &Services,
    tenant: &Tenant,
    to: &str,
    offer: &crate::booking::Offer,
    intro: &str,
) -> Result<crate::gate::Sent> {
    let msg = if offer.slots.is_empty() {
        match &offer.link {
            Some(l) => format!(
                "{}: you can pick a time that works for you here: {l}",
                tenant.business_name
            ),
            None => format!(
                "{}: I don't see open times right now. Someone from the team will text you to set one up.",
                tenant.business_name
            ),
        }
    } else {
        svc.store
            .set_thread(&ThreadState {
                tenant_id: tenant.id.clone(),
                phone: to.into(),
                kind: KIND.into(),
                data: json!({"slots": offer.slots}),
                expires_at: svc.clock.now() + Duration::minutes(30),
            })
            .await?;
        offer.as_text(intro)
    };
    Messenger::new(svc)
        .send(tenant, to, &msg, SendKind::Reply)
        .await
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
    async fn filled_time_gets_new_times() {
        let k = kit().await;
        on_inbound(&k.svc, &k.tenant, CALLER, "book").await.unwrap();
        k.cs.taken.lock().unwrap().push("slot-1".into());
        assert!(on_inbound(&k.svc, &k.tenant, CALLER, "1").await.unwrap());
        assert!(k.cs.booked.lock().unwrap().is_empty());
        let t = k.telnyx.texts_to(CALLER);
        assert!(
            t[1].contains("just filled") && t[1].contains("1) Wed 4 PM"),
            "{t:?}"
        );
        assert!(on_inbound(&k.svc, &k.tenant, CALLER, "1").await.unwrap());
        assert_eq!(k.cs.booked.lock().unwrap()[0].0, "slot-2");
    }

    #[tokio::test]
    async fn calendar_down_sends_link() {
        let k = kit().await;
        *k.cs.down.lock().unwrap() = true;
        on_inbound(&k.svc, &k.tenant, CALLER, "book").await.unwrap();
        let t = k.telnyx.texts_to(CALLER);
        assert!(
            t[0].contains("https://book.example.com/acme") && !t[0].contains("1)"),
            "{t:?}"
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
