//! Telnyx Call Control v2 client.

use crate::ports::{CallControl, Host};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

pub struct Telnyx {
    http: reqwest::Client,
    base: String,
    host: Arc<dyn Host>,
    key_pointer: String,
}

impl Telnyx {
    /// `key_pointer` names a vault entry. It is not the key.
    pub fn new(host: Arc<dyn Host>, key_pointer: String) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(4))
                .build()?,
            base: "https://api.telnyx.com/v2".into(),
            host,
            key_pointer,
        })
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value> {
        let key = self
            .host
            .secret(&self.key_pointer)
            .await
            .context("telnyx key pointer")?;
        let res = self
            .http
            .post(format!("{}{path}", self.base))
            .bearer_auth(key.expose())
            .json(&body)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("telnyx unreachable: {}", e.without_url()))?;
        let status = res.status();
        let v: Value = res.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            // Code only: the detail text can contain phone numbers.
            bail!(
                "telnyx {status} code={}",
                v["errors"][0]["code"].as_str().unwrap_or("?")
            );
        }
        Ok(v)
    }
}

#[async_trait]
impl CallControl for Telnyx {
    async fn command(&self, leg: &str, action: &str, body: Value) -> Result<()> {
        self.post(&format!("/calls/{leg}/actions/{action}"), body)
            .await
            .map(drop)
    }

    async fn dial(&self, body: Value) -> Result<String> {
        let v = self.post("/calls", body).await?;
        v["data"]["call_control_id"]
            .as_str()
            .map(str::to_owned)
            .context("dial returned no leg id")
    }
}
