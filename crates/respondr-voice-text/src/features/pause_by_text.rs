//! Pause, skip or cancel a recurring plan by text. "CANCEL" on its own is a carrier opt-out word,
//! so it is handled as STOP (see [`super::consent`]); a plan is cancelled with "CANCEL PLAN" and
//! then "CONFIRM", so a stray reply can't end someone's service.

use super::keyword;
use crate::config::Feature;
use crate::gate::Messenger;
use crate::plans::PlanAction;
use crate::services::Services;
use crate::types::*;
use crate::Result;
use chrono::Duration;
use serde_json::json;

const CONFIRM_KIND: &str = "confirm_cancel";

pub async fn on_inbound(svc: &Services, tenant: &Tenant, from: &str, text: &str) -> Result<bool> {
    if !svc.on(Feature::PauseByText, &tenant.id).await? {
        return Ok(false);
    }
    let w = keyword(text);
    let now = svc.clock.now();
    let pending = svc
        .store
        .get_thread(&tenant.id, from)
        .await?
        .filter(|s| s.kind == CONFIRM_KIND && s.expires_at > now);
    let action = match w.as_str() {
        "pause" | "pause plan" => Some(PlanAction::Pause),
        "resume" | "resume plan" | "unpause" => Some(PlanAction::Resume),
        "skip" | "skip next" | "skip plan" => Some(PlanAction::SkipNext),
        "cancel plan" | "end plan" => None,
        "confirm" | "confirm cancel" if pending.is_some() => Some(PlanAction::Cancel),
        _ => return Ok(false),
    };
    if !svc.plans.has_plan(&tenant.id, from).await? {
        return Ok(false);
    }
    let brand = super::white_label::brand_for(svc, tenant).await?;
    let m = Messenger::new(svc);
    let Some(action) = action else {
        svc.store
            .set_thread(&ThreadState {
                tenant_id: tenant.id.clone(),
                phone: from.into(),
                kind: CONFIRM_KIND.into(),
                data: json!({}),
                expires_at: now + Duration::minutes(15),
            })
            .await?;
        m.send(tenant, from, &format!("{}: to cancel your plan, reply CONFIRM within 15 minutes. To pause instead, reply PAUSE.", brand.sender_name), SendKind::Reply).await?;
        return Ok(true);
    };
    if action == PlanAction::Cancel {
        svc.store.clear_thread(&tenant.id, from).await?;
    }
    let detail = match svc.plans.apply(&tenant.id, from, action).await {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!(error = %e, "plan change failed");
            m.send(
                tenant,
                from,
                &format!(
                    "{}: sorry, I couldn't change your plan. Someone from the team will text you.",
                    brand.sender_name
                ),
                SendKind::Reply,
            )
            .await?;
            return Ok(true);
        }
    };
    let what = match action {
        PlanAction::Pause => "Your plan is paused. Reply RESUME to start it again.",
        PlanAction::Resume => "Your plan is back on.",
        PlanAction::SkipNext => "Your next visit is skipped.",
        PlanAction::Cancel => "Your plan is cancelled.",
    };
    m.send(
        tenant,
        from,
        format!("{}: {what} {detail}", brand.sender_name)
            .trim()
            .to_string()
            .as_str(),
        SendKind::Reply,
    )
    .await?;
    if let Some(owner) = &tenant.owner_phone {
        let _ = m
            .send(
                tenant,
                owner,
                &format!("{} changed their plan by text: {:?}.", from, action),
                SendKind::StaffAlert,
            )
            .await;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    #[tokio::test]
    async fn pause_and_two_step_cancel() {
        let k = kit().await;
        assert!(on_inbound(&k.svc, &k.tenant, CALLER, "Pause")
            .await
            .unwrap());
        assert!(on_inbound(&k.svc, &k.tenant, CALLER, "cancel plan")
            .await
            .unwrap());
        assert_eq!(
            *k.plans.applied.lock().unwrap(),
            vec![PlanAction::Pause],
            "cancel waits for CONFIRM"
        );
        assert!(on_inbound(&k.svc, &k.tenant, CALLER, "CONFIRM")
            .await
            .unwrap());
        assert_eq!(
            *k.plans.applied.lock().unwrap(),
            vec![PlanAction::Pause, PlanAction::Cancel]
        );
        assert!(
            !on_inbound(&k.svc, &k.tenant, CALLER, "confirm")
                .await
                .unwrap(),
            "no pending cancel"
        );
    }

    #[tokio::test]
    async fn ignored_without_a_plan() {
        let k = kit().await;
        assert!(!on_inbound(&k.svc, &k.tenant, "+18135550142", "pause")
            .await
            .unwrap());
    }
}
