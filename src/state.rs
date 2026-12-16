use crate::config::AppConfig;
use sqlx::PgPool;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: AppConfig,
    pub workflowswift_url: String,
    pub coreswift_url: String,
    pub funnelswift_url: String,
    /// Failed-sign-in counter, keyed by client address (`crate::login_throttle`).
    pub login_throttle: crate::login_throttle::LoginThrottle,
    /// Cloudflare R2 bucket for the per-account Media Library (kanban t_b143bd0c). `None` when the
    /// deployment has no R2 credential wired — uploads then refuse 503 instead of writing bytes
    /// anywhere they do not belong.
    pub r2: Option<crate::r2_storage::R2>,
}
