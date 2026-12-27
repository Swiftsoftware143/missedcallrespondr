//! Telnyx REST surface the modules need. Respondr already talks to Telnyx; implement
//! [`TelnyxApi`] over the existing client, or use [`HttpTelnyx`].
//!
//! Endpoints used (Telnyx API v2): `POST /messages`, `POST /calls`,
//! `POST /calls/{call_control_id}/actions/{answer|speak|playback_start|record_start|
//! transcription_start|transfer|hangup}`, `GET /number_lookup/{phone}`.
//! Check field names against the live webhook log before switching a module on.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DialOptions {
    /// Ask Telnyx to tell a person from a machine ("detect" or "premium").
    pub answering_machine_detection: Option<String>,
    /// Passed back on every webhook for this call (base64 by Telnyx); we put our call id here.
    pub client_state: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct LineInfo {
    pub caller_name: Option<String>,
    /// "mobile", "landline", "voip", "toll free" or unknown.
    pub line_type: Option<String>,
    pub carrier: Option<String>,
}

#[async_trait]
pub trait TelnyxApi: Send + Sync {
    /// Sends one SMS. Returns the Telnyx message id. Only [`crate::gate::Messenger`] calls this.
    async fn send_message(
        &self,
        from: &str,
        to: &str,
        text: &str,
        messaging_profile_id: Option<&str>,
    ) -> anyhow::Result<String>;
    /// Starts an outbound call. Returns the call_control_id. Only [`crate::gate::Dialer`] calls this.
    async fn dial(
        &self,
        connection_id: &str,
        from: &str,
        to: &str,
        opts: &DialOptions,
    ) -> anyhow::Result<String>;
    /// Any call-control action: answer, speak, playback_start, record_start, transcription_start,
    /// transfer, hangup.
    async fn call_action(
        &self,
        call_control_id: &str,
        action: &str,
        body: Value,
    ) -> anyhow::Result<()>;
    /// Caller name and line type for a number.
    async fn number_lookup(&self, phone: &str) -> anyhow::Result<LineInfo>;
}

/// Telnyx text-to-speech body for `speak`.
pub fn speak_body(text: &str) -> Value {
    json!({"payload": text, "voice": "female", "language": "en-US"})
}

#[cfg(feature = "http-clients")]
pub struct HttpTelnyx {
    pub http: reqwest::Client,
    pub api_key: String,
    pub base: String,
}

#[cfg(feature = "http-clients")]
impl HttpTelnyx {
    pub fn new(api_key: String) -> Self {
        Self {
            http: reqwest::Client::new(),
            api_key,
            base: "https://api.telnyx.com/v2".into(),
        }
    }
    async fn post(&self, path: &str, body: Value) -> anyhow::Result<Value> {
        let r = self
            .http
            .post(format!("{}{path}", self.base))
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await?;
        let status = r.status();
        let v: Value = r.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            anyhow::bail!("Telnyx {path} returned {status}: {}", v["errors"]);
        }
        Ok(v)
    }
}

#[cfg(feature = "http-clients")]
#[async_trait]
impl TelnyxApi for HttpTelnyx {
    async fn send_message(
        &self,
        from: &str,
        to: &str,
        text: &str,
        profile: Option<&str>,
    ) -> anyhow::Result<String> {
        let mut body = json!({"from": from, "to": to, "text": text});
        if let Some(p) = profile {
            body["messaging_profile_id"] = json!(p);
        }
        let v = self.post("/messages", body).await?;
        Ok(v["data"]["id"].as_str().unwrap_or_default().to_string())
    }
    async fn dial(
        &self,
        connection_id: &str,
        from: &str,
        to: &str,
        opts: &DialOptions,
    ) -> anyhow::Result<String> {
        let mut body = json!({"connection_id": connection_id, "from": from, "to": to});
        if let Some(a) = &opts.answering_machine_detection {
            body["answering_machine_detection"] = json!(a);
        }
        if let Some(s) = &opts.client_state {
            use base64::Engine;
            body["client_state"] = json!(base64::engine::general_purpose::STANDARD.encode(s));
        }
        let v = self.post("/calls", body).await?;
        Ok(v["data"]["call_control_id"]
            .as_str()
            .unwrap_or_default()
            .to_string())
    }
    async fn call_action(&self, id: &str, action: &str, body: Value) -> anyhow::Result<()> {
        self.post(&format!("/calls/{id}/actions/{action}"), body)
            .await?;
        Ok(())
    }
    async fn number_lookup(&self, phone: &str) -> anyhow::Result<LineInfo> {
        let url = format!(
            "{}/number_lookup/{}?type=caller-name&type=carrier",
            self.base,
            phone.replace('+', "%2B")
        );
        let v: Value = self
            .http
            .get(url)
            .bearer_auth(&self.api_key)
            .send()
            .await?
            .json()
            .await?;
        let d = &v["data"];
        Ok(LineInfo {
            caller_name: d["caller_name"]["caller_name"].as_str().map(String::from),
            line_type: d["carrier"]["type"].as_str().map(String::from),
            carrier: d["carrier"]["name"].as_str().map(String::from),
        })
    }
}

/// Checks a Telnyx webhook signature: Ed25519 over `"{timestamp}|{raw body}"`, with the
/// base64 public key from the Telnyx portal and the `telnyx-signature-ed25519` header.
/// Also refuses timestamps more than 5 minutes off.
pub fn verify_webhook(
    public_key_b64: &str,
    timestamp: &str,
    body: &[u8],
    signature_b64: &str,
    now_unix: i64,
) -> bool {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;
    let Ok(ts) = timestamp.parse::<i64>() else {
        return false;
    };
    if (now_unix - ts).abs() > 300 {
        return false;
    }
    let (Ok(pk), Ok(sig)) = (b64.decode(public_key_b64), b64.decode(signature_b64)) else {
        return false;
    };
    let mut msg = Vec::with_capacity(timestamp.len() + 1 + body.len());
    msg.extend_from_slice(timestamp.as_bytes());
    msg.push(b'|');
    msg.extend_from_slice(body);
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, pk)
        .verify(&msg, &sig)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    #[test]
    fn signature_check() {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD;
        let pk = b64.encode(kp.public_key().as_ref());
        let body = br#"{"data":{"event_type":"call.initiated"}}"#;
        let ts = "1767000000";
        let mut msg = ts.as_bytes().to_vec();
        msg.push(b'|');
        msg.extend_from_slice(body);
        let sig = b64.encode(kp.sign(&msg).as_ref());
        assert!(verify_webhook(&pk, ts, body, &sig, 1767000010));
        assert!(!verify_webhook(&pk, ts, b"tampered", &sig, 1767000010));
        assert!(
            !verify_webhook(&pk, ts, body, &sig, 1767009999),
            "stale timestamp refused"
        );
    }
}
