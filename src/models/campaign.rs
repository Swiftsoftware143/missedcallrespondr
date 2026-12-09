use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Campaign {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub name: String,
    pub kind: String,
    pub is_active: bool,
    pub status: String,
    pub metadata: serde_json::Value,
    /// The CoreSwift list this campaign's captures join (kanban t_b15aa058). `None` = none chosen.
    pub crm_list_id: Option<String>,
    /// This campaign pushes to CoreSwift (opt-in per campaign; the list must be set).
    pub crm_enabled: bool,
    /// The `source_app` label the pushed hub contact carries.
    pub source_app: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateCampaignRequest {
    pub name: String,
    pub kind: Option<String>,
    pub is_active: Option<bool>,
    pub status: Option<String>,
    pub metadata: Option<serde_json::Value>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UpdateCampaignRequest {
    pub name: Option<String>,
    pub kind: Option<String>,
    pub is_active: Option<bool>,
    pub status: Option<String>,
    pub metadata: Option<serde_json::Value>,
}
