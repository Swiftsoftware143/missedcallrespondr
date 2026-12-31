//! What Spam Shield needs from the outside. The host implements `Host`; everything else
//! has a ready-made implementation in this crate.

use crate::machine::ModelOpinion;
use anyhow::Result;
use async_trait::async_trait;
use uuid::Uuid;

/// A business line that Spam Shield might guard.
#[derive(Debug, Clone)]
pub struct Line {
    pub tenant_id: String,
    pub business_name: String,
    pub business_number: String,
    /// The owner's phone. `None` means there is nobody to ring, so the shield stays out.
    pub forward_number: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Lead {
    pub call_id: Uuid,
    pub tenant_id: String,
    pub phone: Option<String>,
    pub name: Option<String>,
    pub reason: Option<String>,
    pub emergency: bool,
    /// Provenance for the Lead Bank.
    pub arrival_channel: &'static str,
    pub arrival_detail: String,
}

/// A credential. `Debug` never prints it.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

#[async_trait]
pub trait Host: Send + Sync + 'static {
    /// Global switch. Must be false until go-live.
    fn shield_enabled(&self) -> bool;
    /// Integration points not connected yet. Live mode refuses to start while this is non-empty.
    fn not_wired(&self) -> Vec<&'static str>;
    async fn line_for(&self, business_number: &str) -> Result<Option<Line>>;
    /// Is this number in the tenant's CoreSwift contacts?
    async fn is_contact(&self, tenant_id: &str, number: &str) -> Result<bool>;
    /// The EXISTING missed-call text-back. `key` is stable per call: send at most once per key.
    async fn send_text_back(&self, key: Uuid, line: &Line, to: &str) -> Result<()>;
    async fn text_owner(&self, key: Uuid, line: &Line, body: &str) -> Result<()>;
    async fn save_lead(&self, lead: Lead) -> Result<()>;
    /// Look a credential up in the vault by its pointer.
    async fn secret(&self, pointer: &str) -> Result<Secret>;
}

/// Telnyx commands. A trait so the tests can run without a phone network.
#[async_trait]
pub trait CallControl: Send + Sync + 'static {
    async fn command(&self, leg: &str, action: &str, body: serde_json::Value) -> Result<()>;
    /// Returns the new leg's call_control_id.
    async fn dial(&self, body: serde_json::Value) -> Result<String>;
}

#[async_trait]
pub trait Model: Send + Sync + 'static {
    async fn judge(&self, business: &str, transcript: &str) -> Result<ModelOpinion>;
}
