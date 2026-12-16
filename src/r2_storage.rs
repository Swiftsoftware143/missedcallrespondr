//! Cloudflare R2 object storage for the per-account media library (kanban t_b143bd0c).
//!
//! The bytes of every uploaded image live in the app's own R2 bucket — never in Postgres and never
//! on local disk. This module is a deliberately small S3 client: R2 speaks the S3 API and the app
//! needs three verbs (put, delete, presigned GET) for ONE bucket, so no AWS SDK is pulled in.
//!
//! Signature: AWS SigV4, service `s3`, region `auto` (R2's fixed region). Direct calls hash the
//! body (PUT/DELETE sign `x-amz-content-sha256`); the presigned GET signs `UNSIGNED-PAYLOAD`
//! through the query string, so the browser can fetch the object straight from the bucket and the
//! app never proxies image bytes.
//!
//! Configuration comes from the environment (the compose file loads the app's R2 credential):
//!   R2_ENDPOINT (or R2_ACCOUNT_ID, from which the endpoint is derived),
//!   R2_BUCKET, R2_ACCESS_KEY_ID, R2_SECRET_ACCESS_KEY, optional R2_PUBLIC_BASE.
//! Absent configuration is NOT a boot error: [`R2::from_env`] answers `None` and the upload handler
//! refuses with 503 "cloud storage is not configured", so a misconfigured deploy is visible instead
//! of silently writing bytes somewhere they do not belong.

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

/// How long a signed media link lives. A signed link is a bearer credential, so it is short.
pub const SIGNED_URL_TTL_SECS: u64 = 300;

#[derive(Clone)]
pub struct R2 {
    endpoint: String,
    bucket: String,
    access_key: String,
    secret_key: String,
    public_base: Option<String>,
    http: reqwest::Client,
}

fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// A key is a `/`-separated path; each segment is escaped, the separators are kept.
fn encode_key(key: &str) -> String {
    key.split('/')
        .map(encode_segment)
        .collect::<Vec<_>>()
        .join("/")
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// HMAC-SHA256 with any key length. `new_from_slice` cannot fail for any key length, and a
/// zero-length answer would only surface as a refused signature, never as a panic.
fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    match HmacSha256::new_from_slice(key) {
        Ok(mut mac) => {
            mac.update(data);
            mac.finalize().into_bytes().to_vec()
        }
        Err(_) => Vec::new(),
    }
}

impl R2 {
    /// Read the configuration from the environment. `None` = this deployment has no bucket wired.
    pub fn from_env() -> Option<Self> {
        let get = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let endpoint = get("R2_ENDPOINT").or_else(|| {
            get("R2_ACCOUNT_ID").map(|acc| format!("https://{acc}.r2.cloudflarestorage.com"))
        })?;
        let bucket = get("R2_BUCKET")?;
        let access_key = get("R2_ACCESS_KEY_ID")?;
        let secret_key = get("R2_SECRET_ACCESS_KEY")?;
        let public_base = get("R2_PUBLIC_BASE");
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .build()
            .ok()?;
        Some(Self {
            endpoint: endpoint.trim_end_matches('/').to_string(),
            bucket,
            access_key,
            secret_key,
            public_base: public_base.map(|b| b.trim_end_matches('/').to_string()),
            http,
        })
    }

    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    /// The stable public address, when the deployment has a public host attached to the bucket.
    pub fn public_url(&self, key: &str) -> Option<String> {
        self.public_base
            .as_ref()
            .map(|base| format!("{}/{}", base, encode_key(key)))
    }

    fn host(&self) -> String {
        self.endpoint
            .split("//")
            .nth(1)
            .unwrap_or(&self.endpoint)
            .to_string()
    }

    fn signing_key(&self, day: &str) -> Vec<u8> {
        let k_date = hmac(
            format!("AWS4{}", self.secret_key).as_bytes(),
            day.as_bytes(),
        );
        let k_region = hmac(&k_date, b"auto");
        let k_service = hmac(&k_region, b"s3");
        hmac(&k_service, b"aws4_request")
    }

    fn signed_headers(
        &self,
        method: &str,
        key: &str,
        payload: &[u8],
    ) -> reqwest::header::HeaderMap {
        let host = self.host();
        let path = format!("/{}/{}", encode_key(&self.bucket), encode_key(key));
        let now = chrono::Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let day = now.format("%Y%m%d").to_string();
        let payload_hash = sha256_hex(payload);

        let canonical_headers =
            format!("host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n");
        let signed = "host;x-amz-content-sha256;x-amz-date";
        let canonical_request =
            format!("{method}\n{path}\n\n{canonical_headers}\n{signed}\n{payload_hash}");
        let scope = format!("{day}/auto/s3/aws4_request");
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
            sha256_hex(canonical_request.as_bytes())
        );
        let signature = hex::encode(hmac(&self.signing_key(&day), string_to_sign.as_bytes()));

        let mut headers = reqwest::header::HeaderMap::new();
        let auth = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}",
            self.access_key
        );
        if let Ok(v) = reqwest::header::HeaderValue::from_str(&auth) {
            headers.insert(reqwest::header::AUTHORIZATION, v);
        }
        if let Ok(v) = reqwest::header::HeaderValue::from_str(&payload_hash) {
            headers.insert("x-amz-content-sha256", v);
        }
        if let Ok(v) = reqwest::header::HeaderValue::from_str(&amz_date) {
            headers.insert("x-amz-date", v);
        }
        if let Ok(v) = reqwest::header::HeaderValue::from_str(&host) {
            headers.insert(reqwest::header::HOST, v);
        }
        headers
    }

    fn url(&self, key: &str) -> String {
        format!(
            "{}/{}",
            self.endpoint,
            encode_key(&format!("{}/{}", self.bucket, key))
        )
    }

    /// Store one image object. `content_type` was sniffed from the bytes by the caller, never the
    /// caller's label; the cache header is short because an asset's key is replaced only with a new
    /// asset row (a key is never overwritten with different bytes).
    pub async fn put(&self, key: &str, bytes: Vec<u8>, content_type: &str) -> Result<(), String> {
        let mut headers = self.signed_headers("PUT", key, &bytes);
        let ct = reqwest::header::HeaderValue::from_str(content_type)
            .map_err(|_| "invalid content type".to_string())?;
        headers.insert(reqwest::header::CONTENT_TYPE, ct);
        headers.insert(
            reqwest::header::CACHE_CONTROL,
            reqwest::header::HeaderValue::from_static("private, max-age=300"),
        );
        let resp = self
            .http
            .put(self.url(key))
            .headers(headers)
            .body(bytes)
            .send()
            .await
            .map_err(|e| format!("bucket unreachable: {e}"))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            Err(format!(
                "bucket refused the upload ({status}): {}",
                body.chars().take(300).collect::<String>()
            ))
        }
    }

    /// Remove one object. S3 answers 204 whether or not the key existed; 404 is fine too.
    pub async fn delete(&self, key: &str) -> Result<(), String> {
        let headers = self.signed_headers("DELETE", key, b"");
        let resp = self
            .http
            .delete(self.url(key))
            .headers(headers)
            .send()
            .await
            .map_err(|e| format!("bucket unreachable: {e}"))?;
        if resp.status().is_success() || resp.status() == reqwest::StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(format!("bucket answered {}", resp.status()))
        }
    }

    /// A short-lived GET URL, signed entirely in the query string (SigV4 query authentication).
    /// The browser fetches the object from the bucket directly; no bytes pass through the app.
    pub fn presigned_get(&self, key: &str, ttl_secs: u64) -> Result<String, String> {
        let host = self.host();
        let path = format!("/{}/{}", encode_key(&self.bucket), encode_key(key));
        let now = chrono::Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let day = now.format("%Y%m%d").to_string();
        let scope = format!("{day}/auto/s3/aws4_request");
        let credential = format!("{}/{}", self.access_key, scope);
        let query = format!(
            "X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential={}&X-Amz-Date={}&X-Amz-Expires={}&X-Amz-SignedHeaders=host",
            encode_segment(&credential),
            amz_date,
            ttl_secs
        );
        let canonical_headers = format!("host:{host}\n");
        let canonical_request =
            format!("GET\n{path}\n{query}\n{canonical_headers}\nhost\nUNSIGNED-PAYLOAD");
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
            sha256_hex(canonical_request.as_bytes())
        );
        let signature = hex::encode(hmac(&self.signing_key(&day), string_to_sign.as_bytes()));
        Ok(format!(
            "{}{}?{}&X-Amz-Signature={}",
            self.endpoint, path, query, signature
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_segments_are_escaped_and_separators_kept() {
        assert_eq!(
            encode_key("missedcallrespondr/abc/def.png"),
            "missedcallrespondr/abc/def.png"
        );
        assert_eq!(encode_segment("a/b c"), "a%2Fb%20c");
        assert_eq!(
            encode_key("x y/z.png"),
            "x%20y/z.png",
            "only the path separator survives unescaped"
        );
    }
}
