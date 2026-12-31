//! Monthly template drops. An admin queues library templates for a release month, linked to
//! payment plan slugs (empty = every plan). On (or after) the release date each matching client
//! account gets one delivery row per template — once, thanks to the store's
//! `(drop_id, template_id, tenant_id)` key — and the template shows in that account's library
//! marked "New this month". The HTTP routes live in `routes.rs`.

use super::*;
use crate::Result;

/// Plan slugs normalized: trimmed, lowercase, empty dropped, duplicates removed, order kept.
pub fn normalize_plans(slugs: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for s in slugs {
        let v = s.trim().to_lowercase();
        if !v.is_empty() && !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

/// Whether a drop is due at `today`.
pub fn due(d: &TemplateDrop, today: NaiveDate) -> bool {
    d.status == DropStatus::Queued && d.release_date <= today
}

/// Deliver one drop to every matching account, once per (drop, template, tenant), then mark it
/// released. Returns how many delivery rows were new.
pub async fn deliver_drop(cs: &CampaignServices, d: &mut TemplateDrop) -> Result<usize> {
    let now = cs.svc.clock.now();
    let known: Vec<String> = library::all(cs).await?.into_iter().map(|t| t.id).collect();
    let mut n = 0;
    for (tenant, plan) in cs.store.tenant_plan_slugs().await? {
        if !d.plan_slugs.is_empty() && !d.plan_slugs.iter().any(|p| p == &plan) {
            continue;
        }
        for tid in &d.template_ids {
            if !known.contains(tid) {
                continue;
            }
            let fresh = cs
                .store
                .deliver(&Delivery {
                    drop_id: d.id.clone(),
                    template_id: tid.clone(),
                    tenant_id: tenant.clone(),
                    plan_slug: plan.clone(),
                    delivered_at: now,
                    seen_at: None,
                })
                .await?;
            if fresh {
                n += 1;
            }
        }
    }
    d.status = DropStatus::Released;
    d.released_at = Some(now);
    d.updated_at = now;
    cs.store.save_template_drop(d).await?;
    Ok(n)
}

/// Deliver every queued drop whose release date has arrived. Called from the campaign worker tick.
pub async fn deliver_due(cs: &CampaignServices) -> Result<usize> {
    let today = cs.svc.clock.now().date_naive();
    let mut n = 0;
    for mut d in cs.store.template_drops().await? {
        if !due(&d, today) {
            continue;
        }
        n += deliver_drop(cs, &mut d).await?;
    }
    Ok(n)
}

/// Admin "release now": deliver a queued drop immediately, whatever its release date.
pub async fn release_now(cs: &CampaignServices, id: &str) -> Result<(TemplateDrop, usize)> {
    let mut d = cs
        .store
        .template_drops()
        .await?
        .into_iter()
        .find(|d| d.id == id)
        .ok_or_else(|| crate::Error::NotFound(format!("drop {id}")))?;
    if d.status == DropStatus::Cancelled {
        return Err(crate::Error::Invalid(
            "a cancelled drop cannot be released".into(),
        ));
    }
    let n = deliver_drop(cs, &mut d).await?;
    Ok((d, n))
}

/// Template ids sitting in any non-cancelled drop: held out of the shared library until they are
/// delivered to an account (a released drop keeps holding them; only its deliveries unlock them).
pub async fn active_drop_template_ids(cs: &CampaignServices) -> Result<Vec<String>> {
    let mut out = vec![];
    for d in cs.store.template_drops().await? {
        if d.status != DropStatus::Cancelled {
            for t in d.template_ids {
                if !out.contains(&t) {
                    out.push(t);
                }
            }
        }
    }
    Ok(out)
}
