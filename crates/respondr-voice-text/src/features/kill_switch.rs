//! Per-client kill switch: one call stops every text and call for that client (checked in
//! [`crate::gate::Gate`]). Telnyx expects a way to stop a client's traffic at once.

use crate::services::Services;
use crate::types::KillSwitch;
use crate::Result;

pub async fn set(
    svc: &Services,
    tenant_id: &str,
    on: bool,
    reason: &str,
    set_by: &str,
) -> Result<KillSwitch> {
    svc.tenant(tenant_id).await?;
    let k = KillSwitch {
        tenant_id: tenant_id.into(),
        on,
        reason: reason.chars().take(300).collect(),
        set_by: set_by.chars().take(100).collect(),
        at: svc.clock.now(),
    };
    svc.store.set_kill(&k).await?;
    tracing::warn!(tenant = tenant_id, on, "kill switch changed");
    Ok(k)
}

pub async fn is_on(svc: &Services, tenant_id: &str) -> Result<bool> {
    Ok(svc
        .store
        .get_kill(tenant_id)
        .await?
        .map(|k| k.on)
        .unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::{BlockReason, Messenger};
    use crate::testkit::*;
    use crate::types::*;

    #[tokio::test]
    async fn stops_everything_but_staff_alerts() {
        let k = kit().await;
        k.grant(CALLER, Channel::Sms, "web form").await;
        set(&k.svc, "t1", true, "carrier complaint", "david")
            .await
            .unwrap();
        for kind in [SendKind::Reply, SendKind::TextBack, SendKind::Unprompted] {
            let e = Messenger::new(&k.svc)
                .send(&k.tenant, CALLER, "Hi", kind)
                .await
                .unwrap_err();
            assert!(matches!(e, crate::Error::Blocked(BlockReason::KillSwitch)));
        }
        Messenger::new(&k.svc)
            .send(&k.tenant, VA, "Alarm", SendKind::StaffAlert)
            .await
            .unwrap();
        set(&k.svc, "t1", false, "resolved", "david").await.unwrap();
        Messenger::new(&k.svc)
            .send(&k.tenant, CALLER, "Hi", SendKind::Reply)
            .await
            .unwrap();
    }
}
