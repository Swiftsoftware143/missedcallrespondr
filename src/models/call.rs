use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize, FromRow)]
pub struct InboundCall {
    pub id: Uuid,
    pub caller_number: String,
    pub caller_name: Option<String>,
    pub called_number: String,
    pub call_time: DateTime<Utc>,
    pub duration: Option<i32>,
    pub disposition: String,
    pub tenant_id: Uuid,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateInboundCallRequest {
    pub caller_number: String,
    pub caller_name: Option<String>,
    pub called_number: String,
    pub call_time: Option<DateTime<Utc>>,
    pub duration: Option<i32>,
    pub disposition: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UpdateInboundCallRequest {
    pub caller_name: Option<String>,
    pub duration: Option<i32>,
    pub disposition: Option<String>,
}
