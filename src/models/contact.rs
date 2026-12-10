use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Contact {
    pub id: Uuid,
    pub name: String,
    pub phone: String,
    pub email: Option<String>,
    pub company: Option<String>,
    pub notes: Option<String>,
    pub tags: Option<Vec<String>>,
    pub tenant_id: Uuid,
    /// Arbitrary form answers carried on the capture (kanban t_19e2157f), kept verbatim.
    #[serde(default)]
    pub custom_fields: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    // SMS consent record (card t_6f1e1587): the door that collected it, when, and whether the
    // first-message footer has already gone out. `#[serde(default)]` keeps every older SELECT
    // decodable if a column is ever missing from a projection.
    #[serde(default)]
    pub sms_opt_in: bool,
    #[serde(default)]
    pub sms_opt_in_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default)]
    pub sms_opt_in_source: Option<String>,
    #[serde(default)]
    pub has_received_first_sms: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateContactRequest {
    pub name: String,
    pub phone: String,
    pub email: Option<String>,
    pub company: Option<String>,
    pub notes: Option<String>,
    pub tags: Option<Vec<String>>,
    /// Arbitrary form answers (a JSON object, or absent). Anything else is a 400.
    #[serde(default)]
    pub custom_fields: Option<Value>,
    /// Recorded SMS consent (card t_6f1e1587). Absent means "not captured here" — the record keeps
    /// whatever it already had; `true`/`false` writes the consent with its provenance.
    #[serde(default)]
    pub sms_opt_in: Option<bool>,
    /// `form` | `checkout` | `import` | `manual`
    #[serde(default)]
    pub sms_opt_in_source: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UpdateContactRequest {
    pub name: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub company: Option<String>,
    pub notes: Option<String>,
    pub tags: Option<Vec<String>>,
    /// Arbitrary form answers (a JSON object, or absent). Anything else is a 400.
    #[serde(default)]
    pub custom_fields: Option<Value>,
    /// Recorded SMS consent (card t_6f1e1587) — same meaning as on create.
    #[serde(default)]
    pub sms_opt_in: Option<bool>,
    #[serde(default)]
    pub sms_opt_in_source: Option<String>,
}

/// Validate a consent write. A consent without its door is not a record a carrier accepts, so the
/// source is required whenever `sms_opt_in` is present.
pub fn validate_consent(
    sms_opt_in: Option<bool>,
    sms_opt_in_source: Option<&str>,
) -> Result<(), String> {
    if sms_opt_in.is_none() {
        return Ok(());
    }
    match sms_opt_in_source.map(str::trim).filter(|s| !s.is_empty()) {
        Some("form" | "checkout" | "import" | "manual") => Ok(()),
        Some(_) => Err(
            "sms_opt_in_source must name the door that collected consent: form, checkout, import or \
             manual."
                .to_string(),
        ),
        None => Err(
            "sms_opt_in_source is required when sms_opt_in is sent — consent without a recorded \
             source is not a record a carrier accepts."
                .to_string(),
        ),
    }
}
