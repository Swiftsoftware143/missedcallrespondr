use crate::brain::Brain;
use crate::clock::Clock;
use crate::config::{Config, Feature, Switches};
use crate::coreswift::CoreSwiftApi;
use crate::hub::HubClient;
use crate::plans::RecurringPlans;
use crate::store::Store;
use crate::telnyx::TelnyxApi;
use crate::types::Tenant;
use crate::{Error, Result};
use std::sync::Arc;

/// Everything a module needs. Cheap to clone. Build it once at startup.
#[derive(Clone)]
pub struct Services {
    pub store: Arc<dyn Store>,
    /// Private on purpose: modules send through `gate::Messenger` / `gate::Dialer`, which check first.
    pub(crate) telnyx: Arc<dyn TelnyxApi>,
    pub coreswift: Arc<dyn CoreSwiftApi>,
    pub brain: Arc<dyn Brain>,
    pub plans: Arc<dyn RecurringPlans>,
    pub hub: Arc<dyn HubClient>,
    pub clock: Arc<dyn Clock>,
    pub switches: Switches,
    pub cfg: Config,
    /// Bearer key for the admin routes (`RESPONDR_ADMIN_KEY`). Admin routes refuse everything when unset.
    pub admin_key: Option<String>,
    /// Telnyx webhook public key, for the optional webhook route.
    pub telnyx_public_key: Option<String>,
}

pub struct ServicesBuilder {
    pub store: Arc<dyn Store>,
    pub telnyx: Arc<dyn TelnyxApi>,
    pub coreswift: Arc<dyn CoreSwiftApi>,
    pub brain: Arc<dyn Brain>,
    pub plans: Arc<dyn RecurringPlans>,
    pub hub: Arc<dyn HubClient>,
    pub clock: Arc<dyn Clock>,
    pub switches: Switches,
    pub cfg: Config,
    pub admin_key: Option<String>,
    pub telnyx_public_key: Option<String>,
}

impl ServicesBuilder {
    pub fn build(self) -> Services {
        Services {
            store: self.store,
            telnyx: self.telnyx,
            coreswift: self.coreswift,
            brain: self.brain,
            plans: self.plans,
            hub: self.hub,
            clock: self.clock,
            switches: self.switches,
            cfg: self.cfg,
            admin_key: self.admin_key.filter(|k| k.len() >= 24),
            telnyx_public_key: self.telnyx_public_key,
        }
    }
}

impl Services {
    /// On only when switched on for the whole app *and* for this client.
    pub async fn on(&self, f: Feature, tenant_id: &str) -> Result<bool> {
        Ok(self.switches.is_on(f) && self.store.tenant_feature(tenant_id, f).await?)
    }

    pub async fn require(&self, f: Feature, tenant_id: &str) -> Result<()> {
        if self.on(f, tenant_id).await? {
            Ok(())
        } else {
            Err(Error::FeatureOff(f.as_str()))
        }
    }

    pub async fn tenant(&self, id: &str) -> Result<Tenant> {
        self.store
            .get_tenant(id)
            .await?
            .ok_or_else(|| Error::NotFound(format!("tenant {id}")))
    }

    /// Production wiring from env, with the real HTTP clients. Secrets come only from env:
    /// `TELNYX_API_KEY`, `TELNYX_PUBLIC_KEY`, `CORESWIFT_BASE_URL`, `CORESWIFT_API_KEY`, `RESPONDR_ADMIN_KEY`.
    #[cfg(feature = "http-clients")]
    pub fn from_env(
        store: Arc<dyn Store>,
        brain: Arc<dyn Brain>,
        plans: Arc<dyn RecurringPlans>,
    ) -> anyhow::Result<Services> {
        let need = |k: &str| std::env::var(k).map_err(|_| anyhow::anyhow!("{k} is not set"));
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()?;
        let telnyx = crate::telnyx::HttpTelnyx {
            http: http.clone(),
            api_key: need("TELNYX_API_KEY")?,
            base: "https://api.telnyx.com/v2".into(),
        };
        let coreswift = crate::coreswift::HttpCoreSwift {
            http: http.clone(),
            base: need("CORESWIFT_BASE_URL")?,
            api_key: need("CORESWIFT_API_KEY")?,
            paths: crate::coreswift::CoreSwiftPaths::from_env(),
        };
        Ok(ServicesBuilder {
            store,
            telnyx: Arc::new(telnyx),
            coreswift: Arc::new(coreswift),
            brain,
            plans,
            hub: Arc::new(crate::hub::HttpHub { http }),
            clock: Arc::new(crate::clock::SystemClock),
            switches: Switches::from_env(),
            cfg: Config::from_env(),
            admin_key: std::env::var("RESPONDR_ADMIN_KEY").ok(),
            telnyx_public_key: std::env::var("TELNYX_PUBLIC_KEY").ok(),
        }
        .build())
    }
}
