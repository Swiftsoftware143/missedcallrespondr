//! CoreSwift booking and CRM. The exact CoreSwift API paths were not confirmed when this was
//! written, so [`HttpCoreSwift`] takes them from env (see INSTALL.md) with guessed defaults.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Slot {
    pub id: String,
    pub starts_at: DateTime<Utc>,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Booking {
    pub id: String,
    pub slot: Slot,
}

#[async_trait]
pub trait CoreSwiftApi: Send + Sync {
    async fn open_slots(&self, tenant_id: &str, limit: usize) -> anyhow::Result<Vec<Slot>>;
    async fn book(
        &self,
        tenant_id: &str,
        slot_id: &str,
        phone: &str,
        name: Option<&str>,
        note: &str,
    ) -> anyhow::Result<Booking>;
    /// A link the person can open to pick a time themselves.
    async fn booking_link(&self, tenant_id: &str, phone: &str) -> anyhow::Result<Option<String>>;
    /// Creates or updates the contact and returns its CoreSwift id.
    async fn upsert_lead(&self, lead: &crate::types::QualifiedLead) -> anyhow::Result<String>;
    /// Saves a message taken by the receptionist (shows on the contact's timeline).
    async fn add_note(&self, tenant_id: &str, phone: &str, note: &str) -> anyhow::Result<()>;
    /// Reports a marketing text this app just sent to the person's CoreSwift message cap
    /// (`POST /api/v1/message-cap/report`), so the next automated text to them is held there
    /// (kanban t_21811405). Best-effort: a failure is logged and never stops the text.
    /// Default: nothing — an implementation that never touches CoreSwift counts nothing.
    async fn report_marketing_text(
        &self,
        tenant_id: &str,
        phone: &str,
        sent_at: Option<DateTime<Utc>>,
        detail: Value,
    ) -> anyhow::Result<()> {
        let _ = (tenant_id, phone, sent_at, detail);
        Ok(())
    }
}

#[cfg(feature = "http-clients")]
pub struct HttpCoreSwift {
    pub http: reqwest::Client,
    pub base: String,
    pub api_key: String,
    pub paths: CoreSwiftPaths,
}

/// Path templates; `{tenant}` is replaced with the client's CoreSwift account id.
#[derive(Debug, Clone)]
pub struct CoreSwiftPaths {
    pub slots: String,
    pub book: String,
    pub booking_link: String,
    pub contacts: String,
    pub notes: String,
}

impl Default for CoreSwiftPaths {
    fn default() -> Self {
        Self {
            slots: "/api/v1/{tenant}/calendar/slots".into(),
            book: "/api/v1/{tenant}/calendar/bookings".into(),
            booking_link: "/api/v1/{tenant}/calendar/link".into(),
            contacts: "/api/v1/{tenant}/contacts".into(),
            notes: "/api/v1/{tenant}/contacts/notes".into(),
        }
    }
}

impl CoreSwiftPaths {
    pub fn from_env() -> Self {
        let d = Self::default();
        let e = |k: &str, v: String| std::env::var(k).unwrap_or(v);
        Self {
            slots: e("CORESWIFT_PATH_SLOTS", d.slots),
            book: e("CORESWIFT_PATH_BOOK", d.book),
            booking_link: e("CORESWIFT_PATH_BOOKING_LINK", d.booking_link),
            contacts: e("CORESWIFT_PATH_CONTACTS", d.contacts),
            notes: e("CORESWIFT_PATH_NOTES", d.notes),
        }
    }
}

#[cfg(feature = "http-clients")]
impl HttpCoreSwift {
    fn url(&self, tpl: &str, tenant: &str) -> String {
        format!(
            "{}{}",
            self.base.trim_end_matches('/'),
            tpl.replace("{tenant}", tenant)
        )
    }
    async fn send(&self, rb: reqwest::RequestBuilder) -> anyhow::Result<Value> {
        let r = rb.bearer_auth(&self.api_key).send().await?;
        let s = r.status();
        let v: Value = r.json().await.unwrap_or(Value::Null);
        if !s.is_success() {
            anyhow::bail!("CoreSwift returned {s}");
        }
        Ok(v)
    }
}

#[cfg(feature = "http-clients")]
#[async_trait]
impl CoreSwiftApi for HttpCoreSwift {
    async fn open_slots(&self, tenant: &str, limit: usize) -> anyhow::Result<Vec<Slot>> {
        let v = self
            .send(
                self.http
                    .get(self.url(&self.paths.slots, tenant))
                    .query(&[("limit", limit.to_string())]),
            )
            .await?;
        let arr = v["data"]
            .as_array()
            .or(v.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(arr
            .into_iter()
            .filter_map(|s| serde_json::from_value(s).ok())
            .take(limit)
            .collect())
    }
    async fn book(
        &self,
        tenant: &str,
        slot_id: &str,
        phone: &str,
        name: Option<&str>,
        note: &str,
    ) -> anyhow::Result<Booking> {
        let v = self.send(self.http.post(self.url(&self.paths.book, tenant)).json(&json!({"slot_id": slot_id, "phone": phone, "name": name, "note": note, "source": "missedcall_respondr"}))).await?;
        Ok(serde_json::from_value(v["data"].clone()).or_else(|_| serde_json::from_value(v))?)
    }
    async fn booking_link(&self, tenant: &str, phone: &str) -> anyhow::Result<Option<String>> {
        let v = self
            .send(
                self.http
                    .get(self.url(&self.paths.booking_link, tenant))
                    .query(&[("phone", phone)]),
            )
            .await?;
        Ok(v["url"]
            .as_str()
            .or(v["data"]["url"].as_str())
            .map(String::from))
    }
    async fn upsert_lead(&self, lead: &crate::types::QualifiedLead) -> anyhow::Result<String> {
        let v = self
            .send(
                self.http
                    .post(self.url(&self.paths.contacts, &lead.tenant_id))
                    .json(lead),
            )
            .await?;
        Ok(v["id"]
            .as_str()
            .or(v["data"]["id"].as_str())
            .unwrap_or_default()
            .to_string())
    }
    async fn add_note(&self, tenant: &str, phone: &str, note: &str) -> anyhow::Result<()> {
        self.send(
            self.http
                .post(self.url(&self.paths.notes, tenant))
                .json(&json!({"phone": phone, "note": note})),
        )
        .await?;
        Ok(())
    }
}
