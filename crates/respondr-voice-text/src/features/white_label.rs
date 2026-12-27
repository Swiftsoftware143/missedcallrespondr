//! White label: agencies resell Respondr under their own name. A client's brand comes from its
//! own brand row, else its agency's, else the default. Texts always start with the client's
//! business name, so callers know who is texting.

use crate::config::Feature;
use crate::services::Services;
use crate::types::*;
use crate::{Error, Result};

/// The brand that shows to this client and its customers.
pub async fn brand_for(svc: &Services, tenant: &Tenant) -> Result<Brand> {
    let default = Brand {
        owner_id: tenant.id.clone(),
        display_name: svc.cfg.default_brand_name.clone(),
        sender_name: tenant.business_name.clone(),
        support_phone: tenant.owner_phone.clone(),
        ..Brand::default()
    };
    if !svc.on(Feature::WhiteLabel, &tenant.id).await? {
        return Ok(default);
    }
    let own = svc.store.get_brand(&tenant.id).await?;
    let agency = match &tenant.agency_id {
        Some(a) => svc.store.get_brand(a).await?,
        None => None,
    };
    let mut b = match (own, agency) {
        (Some(mut o), Some(a)) => {
            // Client fields win; empty ones fall back to the agency's.
            if o.display_name.is_empty() {
                o.display_name = a.display_name.clone();
            }
            o.logo_url = o.logo_url.or(a.logo_url.clone());
            o.domain = o.domain.or(a.domain.clone());
            o.support_url = o.support_url.or(a.support_url.clone());
            o.hide_product_name |= a.hide_product_name;
            o
        }
        (Some(o), None) => o,
        (None, Some(a)) => Brand {
            owner_id: tenant.id.clone(),
            sender_name: tenant.business_name.clone(),
            support_phone: tenant.owner_phone.clone(),
            ..a
        },
        (None, None) => return Ok(default),
    };
    if b.sender_name.trim().is_empty() {
        b.sender_name = tenant.business_name.clone();
    }
    if b.display_name.trim().is_empty() {
        b.display_name = svc.cfg.default_brand_name.clone();
    }
    Ok(b)
}

/// Fills `{business}`, `{product}` and `{support_phone}` in a template.
pub fn fill(template: &str, b: &Brand) -> String {
    template
        .replace("{business}", &b.sender_name)
        .replace("{product}", &b.display_name)
        .replace("{support_phone}", b.support_phone.as_deref().unwrap_or(""))
}

pub async fn save_brand(svc: &Services, b: Brand) -> Result<Brand> {
    if b.display_name.chars().count() > 60 || b.sender_name.chars().count() > 40 {
        return Err(Error::Invalid("brand names are too long".into()));
    }
    for u in [&b.logo_url, &b.support_url].into_iter().flatten() {
        if !u.starts_with("https://") {
            return Err(Error::Invalid(
                "brand links must start with https://".into(),
            ));
        }
    }
    svc.store.save_brand(&b).await?;
    Ok(b)
}

/// Creates an agency and its brand.
pub async fn create_agency(
    svc: &Services,
    name: &str,
    owner_email: &str,
    brand: Brand,
) -> Result<Agency> {
    let a = Agency {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.into(),
        owner_email: owner_email.into(),
    };
    svc.store.save_agency(&a).await?;
    save_brand(
        svc,
        Brand {
            owner_id: a.id.clone(),
            ..brand
        },
    )
    .await?;
    Ok(a)
}

/// Puts an existing client under an agency.
pub async fn assign_client(svc: &Services, agency_id: &str, tenant_id: &str) -> Result<Tenant> {
    svc.store
        .get_agency(agency_id)
        .await?
        .ok_or_else(|| Error::NotFound(format!("agency {agency_id}")))?;
    let mut t = svc.tenant(tenant_id).await?;
    t.agency_id = Some(agency_id.into());
    svc.store.save_tenant(&t).await?;
    Ok(t)
}

pub async fn clients(svc: &Services, agency_id: &str) -> Result<Vec<Tenant>> {
    svc.store.tenants_for_agency(agency_id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;

    #[tokio::test]
    async fn agency_brand_flows_to_clients() {
        let k = kit().await;
        let a = create_agency(
            &k.svc,
            "Bay Growth Co",
            "owner@example.com",
            Brand {
                display_name: "Bay Call Saver".into(),
                hide_product_name: true,
                logo_url: Some("https://cdn.example.com/l.png".into()),
                ..Brand::default()
            },
        )
        .await
        .unwrap();
        assign_client(&k.svc, &a.id, "t1").await.unwrap();
        let t = k.store.get_tenant("t1").await.unwrap().unwrap();
        let b = brand_for(&k.svc, &t).await.unwrap();
        assert_eq!(b.display_name, "Bay Call Saver");
        assert_eq!(b.sender_name, "Acme Plumbing");
        assert!(b.hide_product_name);
        assert_eq!(
            fill("{business} via {product}", &b),
            "Acme Plumbing via Bay Call Saver"
        );
        assert_eq!(clients(&k.svc, &a.id).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn off_means_default_brand() {
        let k = kit().await;
        k.store
            .set_tenant_feature("t1", Feature::WhiteLabel, false)
            .await
            .unwrap();
        k.store
            .save_brand(&Brand {
                owner_id: "t1".into(),
                display_name: "Hidden".into(),
                ..Brand::default()
            })
            .await
            .unwrap();
        assert_eq!(
            brand_for(&k.svc, &k.tenant).await.unwrap().display_name,
            "MissedCall Respondr"
        );
    }

    #[tokio::test]
    async fn refuses_non_https_links() {
        let k = kit().await;
        assert!(save_brand(
            &k.svc,
            Brand {
                owner_id: "t1".into(),
                display_name: "X".into(),
                logo_url: Some("http://x".into()),
                ..Brand::default()
            }
        )
        .await
        .is_err());
    }
}
