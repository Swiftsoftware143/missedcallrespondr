//! Swift Agent Hub hand-off. Agent Hub already has `POST /hooks/missedcall/{deployment key}`
//! taking `{"from", "to", "secret"}`, which starts its own text-back.

use async_trait::async_trait;

#[async_trait]
pub trait HubClient: Send + Sync {
    async fn missed_call(
        &self,
        base_url: &str,
        deployment_key: &str,
        secret: &str,
        from: &str,
        to: &str,
    ) -> anyhow::Result<()>;
}

#[cfg(feature = "http-clients")]
pub struct HttpHub {
    pub http: reqwest::Client,
}

#[cfg(feature = "http-clients")]
#[async_trait]
impl HubClient for HttpHub {
    async fn missed_call(
        &self,
        base: &str,
        key: &str,
        secret: &str,
        from: &str,
        to: &str,
    ) -> anyhow::Result<()> {
        let url = format!("{}/hooks/missedcall/{}", base.trim_end_matches('/'), key);
        let r = self
            .http
            .post(url)
            .json(&serde_json::json!({"from": from, "to": to, "secret": secret}))
            .send()
            .await?;
        if !r.status().is_success() {
            anyhow::bail!("Agent Hub returned {}", r.status());
        }
        Ok(())
    }
}
