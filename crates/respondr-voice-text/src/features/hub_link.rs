//! Link an existing Respondr account to Swift Agent Hub: when linked, a missed call is handed to
//! the client's Agent Hub deployment (its existing `/hooks/missedcall/{key}`), which texts back
//! and carries the conversation, and Respondr skips its own text-back so nobody gets two texts.

use crate::config::Feature;
use crate::services::Services;
use crate::types::HubLink;
use crate::{Error, Result};

pub async fn link(
    svc: &Services,
    tenant_id: &str,
    hub_base_url: &str,
    deployment_key: &str,
    shared_secret: &str,
) -> Result<HubLink> {
    svc.require(Feature::HubLink, tenant_id).await?;
    svc.tenant(tenant_id).await?;
    if !hub_base_url.starts_with("https://") {
        return Err(Error::Invalid(
            "hub_base_url must start with https://".into(),
        ));
    }
    if deployment_key.trim().is_empty() || deployment_key.contains('/') {
        return Err(Error::Invalid("deployment_key looks wrong".into()));
    }
    if shared_secret.len() < 16 {
        return Err(Error::Invalid("shared_secret must be at least 16 characters (set the same one on the Agent Hub deployment)".into()));
    }
    let l = HubLink {
        tenant_id: tenant_id.into(),
        hub_base_url: hub_base_url.trim_end_matches('/').into(),
        deployment_key: deployment_key.into(),
        shared_secret: shared_secret.into(),
        mode: "hub_conversation".into(),
        linked_at: svc.clock.now(),
    };
    svc.store.save_hub_link(&l).await?;
    Ok(l)
}

pub async fn unlink(svc: &Services, tenant_id: &str) -> Result<()> {
    svc.store.delete_hub_link(tenant_id).await
}

/// On a missed call. `Ok(true)` means Agent Hub took it and Respondr must not text back.
/// If the hand-off fails, returns `Ok(false)` so Respondr's own text-back still goes out.
pub async fn hand_off(svc: &Services, tenant_id: &str, caller: &str, called: &str) -> Result<bool> {
    // Use gate off: no hand-off leaves for Agent Hub (no outbound call to it).
    if !svc.cfg.use_enabled {
        return Ok(false);
    }
    if !svc.on(Feature::HubLink, tenant_id).await? {
        return Ok(false);
    }
    let Some(l) = svc.store.get_hub_link(tenant_id).await? else {
        return Ok(false);
    };
    match svc
        .hub
        .missed_call(
            &l.hub_base_url,
            &l.deployment_key,
            &l.shared_secret,
            caller,
            called,
        )
        .await
    {
        Ok(()) => Ok(true),
        Err(e) => {
            tracing::warn!(error = %e, tenant = tenant_id, "Agent Hub hand-off failed; Respondr texts back instead");
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    #[tokio::test]
    async fn links_and_hands_off() {
        let k = kit().await;
        assert!(link(&k.svc, "t1", "http://hub", "k1", "0123456789abcdef")
            .await
            .is_err());
        assert!(
            link(&k.svc, "t1", "https://agents.example.com", "k1", "short")
                .await
                .is_err()
        );
        link(
            &k.svc,
            "t1",
            "https://agents.example.com/",
            "k1",
            "0123456789abcdef",
        )
        .await
        .unwrap();
        assert!(hand_off(&k.svc, "t1", CALLER, CLIENT_NUMBER).await.unwrap());
        assert_eq!(
            k.hub.calls.lock().unwrap()[0].0,
            "https://agents.example.com"
        );
        unlink(&k.svc, "t1").await.unwrap();
        assert!(!hand_off(&k.svc, "t1", CALLER, CLIENT_NUMBER).await.unwrap());
    }
}
