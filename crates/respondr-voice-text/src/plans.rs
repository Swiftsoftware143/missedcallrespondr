//! Recurring plans (for pause, skip or cancel by text). Implement over wherever plans live
//! (CoreSwift subscriptions or Respondr's own table).

use async_trait::async_trait;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanAction {
    Pause,
    Resume,
    SkipNext,
    Cancel,
}

#[async_trait]
pub trait RecurringPlans: Send + Sync {
    /// Whether this person has an active recurring plan with the client.
    async fn has_plan(&self, tenant_id: &str, phone: &str) -> anyhow::Result<bool>;
    /// Applies the action and returns a short line for the confirmation text, e.g. "Next visit: Jan 9".
    async fn apply(
        &self,
        tenant_id: &str,
        phone: &str,
        action: PlanAction,
    ) -> anyhow::Result<String>;
}

/// For hosts with no plans: nobody has one.
pub struct NoPlans;

#[async_trait]
impl RecurringPlans for NoPlans {
    async fn has_plan(&self, _: &str, _: &str) -> anyhow::Result<bool> {
        Ok(false)
    }
    async fn apply(&self, _: &str, _: &str, _: PlanAction) -> anyhow::Result<String> {
        anyhow::bail!("no plans")
    }
}
