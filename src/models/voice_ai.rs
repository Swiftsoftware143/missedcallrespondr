use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

/// The workspace's voice-AI answering configuration (one row per tenant).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct VoiceAiConfig {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub enabled: bool,
    pub greeting: String,
    pub voice: String,
    pub questions: serde_json::Value,
    pub appointment_duration_mins: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A client write to the config. `questions` is an array of strings; anything not an array of
/// strings is rejected by the handler, so a caller cannot store an object and then have the
/// answer flow fail to index it.
#[derive(Debug, Deserialize)]
pub struct UpsertVoiceAiConfigRequest {
    pub enabled: bool,
    pub greeting: Option<String>,
    pub voice: Option<String>,
    pub questions: Option<Vec<String>>,
    pub appointment_duration_mins: Option<i32>,
}

/// The conversation state of one live voice-AI call.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct VoiceAiSession {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub call_id: Option<Uuid>,
    pub call_control_id: String,
    pub caller_number: String,
    pub state: String,
    pub question_index: i32,
    pub collected: serde_json::Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}
