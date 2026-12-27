//! Consent records: every grant and revocation is appended and kept (at least 4 years; this crate
//! never deletes them), exportable as CSV in one call. STOP is honored across the client's whole
//! account, for texts and calls.

use super::keyword;
use crate::gate::Messenger;
use crate::services::Services;
use crate::types::*;
use crate::Result;

/// Carrier opt-out words (CTIA). "cancel" is one of them, so plan cancel uses "cancel plan".
pub const STOP_WORDS: &[&str] = &[
    "stop",
    "stopall",
    "unsubscribe",
    "cancel",
    "end",
    "quit",
    "revoke",
    "optout",
    "opt out",
];
pub const START_WORDS: &[&str] = &["start", "unstop"];
pub const HELP_WORDS: &[&str] = &["help", "info"];

pub async fn record(
    svc: &Services,
    tenant_id: &str,
    phone: &str,
    ch: Channel,
    status: ConsentStatus,
    source: &str,
    evidence: &str,
) -> Result<ConsentRecord> {
    let r = ConsentRecord {
        id: uuid::Uuid::new_v4().to_string(),
        tenant_id: tenant_id.into(),
        phone: phone.into(),
        channel: ch,
        status,
        source: source.into(),
        evidence: evidence.chars().take(1000).collect(),
        captured_at: svc.clock.now(),
    };
    svc.store.add_consent(&r).await?;
    Ok(r)
}

/// What an inbound keyword did.
#[derive(Debug, PartialEq)]
pub enum Keyword {
    OptedOut,
    OptedIn,
    Helped,
    None,
}

/// Handles STOP / START / HELP. Always runs first on inbound texts: an opt-out must never be
/// missed, whatever switches are on.
pub async fn handle_keywords(
    svc: &Services,
    tenant: &Tenant,
    from: &str,
    text: &str,
) -> Result<Keyword> {
    let w = keyword(text);
    if STOP_WORDS.contains(&w.as_str()) {
        let now = svc.clock.now();
        for ch in [Channel::Sms, Channel::Voice] {
            svc.store
                .suppress(&tenant.id, from, ch, "STOP reply", now)
                .await?;
            record(
                svc,
                &tenant.id,
                from,
                ch,
                ConsentStatus::Revoked,
                "STOP reply",
                text,
            )
            .await?;
        }
        // Carriers send the opt-out confirmation on 10DLC numbers, so none is sent here.
        return Ok(Keyword::OptedOut);
    }
    if START_WORDS.contains(&w.as_str()) {
        if svc
            .store
            .is_suppressed(&tenant.id, from, Channel::Sms)
            .await?
        {
            svc.store.unsuppress(&tenant.id, from, Channel::Sms).await?;
            record(
                svc,
                &tenant.id,
                from,
                Channel::Sms,
                ConsentStatus::Granted,
                "START reply",
                text,
            )
            .await?;
        }
        return Ok(Keyword::OptedIn);
    }
    if HELP_WORDS.contains(&w.as_str()) {
        let brand = super::white_label::brand_for(svc, tenant).await?;
        let phone = brand
            .support_phone
            .clone()
            .or(tenant.owner_phone.clone())
            .unwrap_or_default();
        let msg = format!(
            "{}: for help call {phone}. Msg & data rates may apply. Reply STOP to opt out.",
            brand.sender_name
        );
        let _ = Messenger::new(svc)
            .send(tenant, from, &msg, SendKind::Reply)
            .await;
        return Ok(Keyword::Helped);
    }
    Ok(Keyword::None)
}

fn csv_field(s: &str) -> String {
    // Quote every field; neutralize spreadsheet formulas.
    let s = if s.starts_with(['=', '+', '-', '@']) {
        format!("'{s}")
    } else {
        s.to_string()
    };
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// One-click export: every consent event for the client, oldest first.
pub async fn export_csv(svc: &Services, tenant_id: &str) -> Result<String> {
    let mut out = String::from("captured_at,phone,channel,status,source,evidence\n");
    for r in svc.store.consents_for_tenant(tenant_id).await? {
        let status = match r.status {
            ConsentStatus::Granted => "granted",
            ConsentStatus::Revoked => "revoked",
        };
        out.push_str(
            &[
                r.captured_at.to_rfc3339(),
                r.phone,
                r.channel.as_str().into(),
                status.into(),
                r.source,
                r.evidence,
            ]
            .iter()
            .map(|f| csv_field(f))
            .collect::<Vec<_>>()
            .join(","),
        );
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    #[tokio::test]
    async fn stop_blocks_texts_and_calls_across_the_account() {
        let k = kit().await;
        k.grant(CALLER, Channel::Sms, "web form").await;
        assert_eq!(
            handle_keywords(&k.svc, &k.tenant, CALLER, " Stop. ")
                .await
                .unwrap(),
            Keyword::OptedOut
        );
        let err = Messenger::new(&k.svc)
            .send(&k.tenant, CALLER, "Hi", SendKind::Unprompted)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            crate::Error::Blocked(crate::gate::BlockReason::OptedOut)
        ));
        let err = Messenger::new(&k.svc)
            .send(&k.tenant, CALLER, "Hi", SendKind::Reply)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            crate::Error::Blocked(crate::gate::BlockReason::OptedOut)
        ));
        assert!(k
            .store
            .is_suppressed("t1", CALLER, Channel::Voice)
            .await
            .unwrap());
        assert!(k.telnyx.texts_to(CALLER).is_empty());
    }

    #[tokio::test]
    async fn cancel_alone_is_an_opt_out() {
        let k = kit().await;
        assert_eq!(
            handle_keywords(&k.svc, &k.tenant, CALLER, "CANCEL")
                .await
                .unwrap(),
            Keyword::OptedOut
        );
    }

    #[tokio::test]
    async fn start_and_export() {
        let k = kit().await;
        handle_keywords(&k.svc, &k.tenant, CALLER, "stop")
            .await
            .unwrap();
        handle_keywords(&k.svc, &k.tenant, CALLER, "START")
            .await
            .unwrap();
        assert!(!k
            .store
            .is_suppressed("t1", CALLER, Channel::Sms)
            .await
            .unwrap());
        let csv = export_csv(&k.svc, "t1").await.unwrap();
        assert_eq!(
            csv.lines().count(),
            4,
            "header + 2 revocations + 1 grant:\n{csv}"
        );
        assert!(csv.contains("\"START reply\""));
    }

    #[tokio::test]
    async fn help_reply() {
        let k = kit().await;
        handle_keywords(&k.svc, &k.tenant, CALLER, "help")
            .await
            .unwrap();
        let t = k.telnyx.texts_to(CALLER);
        assert!(t[0].starts_with("Acme Plumbing: for help call"));
    }

    #[test]
    fn csv_escapes_formulas() {
        assert_eq!(csv_field("=HYPERLINK(\"x\")"), "\"'=HYPERLINK(\"\"x\"\")\"");
    }
}
