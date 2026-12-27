use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Lead {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub name: String,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub source: String,
    pub status: String,
    pub notes: Option<String>,
    pub tags: Option<Vec<String>>,
    pub call_id: Option<Uuid>,
    /// Arbitrary form answers carried on the capture (kanban t_19e2157f), kept verbatim.
    #[serde(default)]
    pub custom_fields: Value,
    /// Provenance pair stamped AT CAPTURE by the module that captured the lead (migration 000124,
    /// kanban t_79a51143): the campaign it came from and the way it arrived. NULL = unknown.
    #[serde(default)]
    pub campaign_id: Option<Uuid>,
    #[serde(default)]
    pub campaign_name: Option<String>,
    #[serde(default)]
    pub arrival_channel: Option<String>,
    #[serde(default)]
    pub arrival_detail: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateLeadRequest {
    /// The person's name. Optional on the wire because the fleet contract auto-maps a standard
    /// "Name" / "First name" label out of `custom_fields` when no explicit name is sent (David
    /// 2026-12-07, ARCHITECTURE.md 3.5); a capture with no name in either place is refused 422.
    #[serde(default)]
    pub name: String,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub source: Option<String>,
    pub status: Option<String>,
    pub notes: Option<String>,
    pub tags: Option<Vec<String>>,
    pub call_id: Option<Uuid>,
    /// Arbitrary form answers (a JSON object, or absent). Anything else is a 400.
    #[serde(default)]
    pub custom_fields: Option<Value>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UpdateLeadRequest {
    pub name: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub source: Option<String>,
    pub status: Option<String>,
    pub notes: Option<String>,
    pub tags: Option<Vec<String>>,
    pub call_id: Option<Uuid>,
    /// Arbitrary form answers (a JSON object, or absent). Anything else is a 400.
    #[serde(default)]
    pub custom_fields: Option<Value>,
}
