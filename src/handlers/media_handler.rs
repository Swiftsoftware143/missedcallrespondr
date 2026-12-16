//! The per-account MEDIA LIBRARY (kanban t_b143bd0c, David 2026-12-16) — the MEDIA tab of the
//! Library, storing images in Cloudflare R2.
//!
//! ONE account-level store (`media_assets`): the logo, an image sent beside a text response, or
//! any other image the product shows. The bytes live in the app's own R2 bucket at
//! `missedcallrespondr/<tenant_id>/<asset_id>.<ext>` — never in Postgres, never on local disk —
//! and the row carries the bucket key (`r2_key`), the sniffed content type and the byte size.
//!
//! Serving is a SIGNED R2 URL minted from `r2_key` on each read (or the bucket's public host when
//! the deployment sets `R2_PUBLIC_BASE`): the browser fetches the object from the bucket directly
//! and the app never proxies image bytes. The signed link is short-lived (300 s) because a signed
//! link is a bearer credential.
//!
//! Routes (all under the normally gated router, so an `mcr_` API key reaches them like a session):
//!   * `GET    /api/v1/media`          — list this account's assets, each with a fresh `url`
//!   * `POST   /api/v1/media`          — multipart upload (`name`, `purpose`, `file`) → R2 object
//!   * `GET    /api/v1/media/:id/url`  — mint a fresh signed link for one asset
//!   * `DELETE /api/v1/media/:id`      — delete the R2 object, then the row (no local file exists)
//!
//! Upload/delete refuse with 503 when the deployment has no bucket wired, so a misconfigured
//! deploy is visible instead of silently writing the bytes somewhere they do not belong.

use axum::{
    extract::{Extension, FromRequest, Multipart, Path, Request, State},
    http::header,
    Json,
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    config::Claims,
    error::AppError,
    image_store::{sniff, MAX_IMAGE_BYTES, OVERSIZE_MESSAGE},
    r2_storage::{R2, SIGNED_URL_TTL_SECS},
    state::AppState,
};

/// The object-key prefix rule (card): `<app>/<account_id>/<asset_id>.<ext>`.
pub const KEY_PREFIX: &str = "missedcallrespondr";

/// The purpose vocabulary the console offers. `general` is any other image.
pub const PURPOSES: [&str; 4] = ["logo", "email_image", "avatar", "general"];

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct MediaAsset {
    pub id: Uuid,
    pub name: String,
    pub purpose: String,
    pub content_type: String,
    pub byte_size: i32,
    pub r2_key: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The file extension a sniffed content type is stored under (the key carries it so the bucket
/// serves the object with the right type even when a host ignores the stored header).
fn ext_of(content_type: &str) -> &'static str {
    match content_type {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        _ => "webp",
    }
}

/// Where one asset's object lives in the bucket.
pub fn object_key(tenant_id: Uuid, asset_id: Uuid, content_type: &str) -> String {
    format!(
        "{KEY_PREFIX}/{tenant_id}/{asset_id}.{}",
        ext_of(content_type)
    )
}

/// The URL a browser fetches the image from: the bucket's public host when the deployment has
/// one, otherwise a freshly signed 300 s GET URL. `None` only when the bucket is unreachable.
fn serve_url(r2: Option<&R2>, key: &str) -> Option<String> {
    let r2 = r2?;
    match r2.public_url(key) {
        Some(url) => Some(url),
        None => r2.presigned_get(key, SIGNED_URL_TTL_SECS).ok(),
    }
}

/// A row as the console sees it — the row plus a fresh `url`.
fn with_url(asset: MediaAsset, r2: Option<&R2>) -> Value {
    let url = serve_url(r2, &asset.r2_key);
    json!({
        "id": asset.id,
        "name": asset.name,
        "purpose": asset.purpose,
        "content_type": asset.content_type,
        "byte_size": asset.byte_size,
        "r2_key": asset.r2_key,
        "url": url,
        "url_expires_in": url.as_ref().map(|_| SIGNED_URL_TTL_SECS),
        "created_at": asset.created_at,
        "updated_at": asset.updated_at,
    })
}

/// `GET /api/v1/media` — this account's images, newest first, each carrying a fresh `url`.
pub async fn list(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query_as::<_, MediaAsset>(
        "SELECT id, name, purpose, content_type, byte_size, r2_key, created_at, updated_at \
         FROM media_assets WHERE tenant_id = $1 ORDER BY created_at DESC LIMIT 500",
    )
    .bind(claims.aid)
    .fetch_all(&state.pool)
    .await?;

    let assets: Vec<Value> = rows
        .into_iter()
        .map(|a| with_url(a, state.r2.as_ref()))
        .collect();
    Ok(Json(json!({
        "assets": assets,
        "storage": state
            .r2
            .as_ref()
            .map(|r| format!("r2:{}", r.bucket())),
        "max_bytes": MAX_IMAGE_BYTES,
        "signed_url_ttl_secs": SIGNED_URL_TTL_SECS,
    })))
}

/// `POST /api/v1/media` — upload one image. `multipart/form-data` with the file part (any part
/// carrying a filename) plus optional text parts `name` and `purpose`. The type is decided by the
/// bytes (the shared `image_store::sniff`), the size cap is the fleet's 2 MB envelope.
pub async fn upload(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    request: Request,
) -> Result<Json<Value>, AppError> {
    let r2 = state.r2.as_ref().ok_or_else(|| {
        AppError::ServiceUnavailable(
            "Cloud media storage is not configured on this deployment".into(),
        )
    })?;

    let content_type_header = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !content_type_header.starts_with("multipart/form-data") {
        return Err(AppError::BadRequest(
            "Upload the image as multipart/form-data with the file part".into(),
        ));
    }

    let mut multipart = Multipart::from_request(request, &state)
        .await
        .map_err(|_| AppError::BadRequest("Invalid multipart body".into()))?;

    let mut name = String::new();
    let mut purpose = String::from("general");
    let mut file_name = String::new();
    let mut image: Option<(String, Vec<u8>)> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::BadRequest(format!("Multipart error: {e}")))?
    {
        let field_name = field.name().unwrap_or("").to_string();
        match field_name.as_str() {
            "name" => {
                name = field
                    .text()
                    .await
                    .map_err(|e| AppError::BadRequest(format!("Could not read name: {e}")))?
                    .trim()
                    .to_string();
            }
            "purpose" => {
                purpose = field
                    .text()
                    .await
                    .map_err(|e| AppError::BadRequest(format!("Could not read purpose: {e}")))?
                    .trim()
                    .to_lowercase();
            }
            _ => {
                // The image is the part that carries a filename; a text part without one is ignored.
                if field.file_name().is_none() {
                    continue;
                }
                file_name = field.file_name().unwrap_or("").to_string();
                let data = field.bytes().await.map_err(|e| {
                    let msg = e.to_string();
                    if msg.contains("length limit") || msg.contains("body too large") {
                        AppError::PayloadTooLarge(OVERSIZE_MESSAGE.to_string())
                    } else {
                        AppError::BadRequest(format!("Could not read the image: {e}"))
                    }
                })?;
                if data.is_empty() {
                    return Err(AppError::BadRequest("The image file is empty".into()));
                }
                if data.len() > MAX_IMAGE_BYTES {
                    return Err(AppError::PayloadTooLarge(OVERSIZE_MESSAGE.to_string()));
                }
                let sniffed = sniff(&data).ok_or_else(|| {
                    AppError::BadRequest("Upload a PNG, JPEG, GIF or WebP image".into())
                })?;
                image = Some((sniffed.to_string(), data.to_vec()));
            }
        }
    }

    let (content_type, bytes) =
        image.ok_or_else(|| AppError::BadRequest("No image was uploaded".into()))?;

    if name.is_empty() {
        name = file_name
            .rsplit('/')
            .next()
            .unwrap_or("")
            .rsplit_once('.')
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_default();
    }
    if name.trim().is_empty() {
        name = "Image".to_string();
    }
    let char_count = name.chars().count();
    if char_count > 120 {
        return Err(AppError::BadRequest(
            "name: keep the image name to 120 characters or fewer".into(),
        ));
    }
    if !PURPOSES.contains(&purpose.as_str()) {
        return Err(AppError::BadRequest(
            "purpose: use logo, email_image, avatar or general".into(),
        ));
    }

    let id = Uuid::new_v4();
    let key = object_key(claims.aid, id, &content_type);
    let byte_size = bytes.len() as i32;

    r2.put(&key, bytes, &content_type)
        .await
        .map_err(|e| AppError::UpstreamRefused(format!("Media storage refused the upload: {e}")))?;

    let inserted = sqlx::query_as::<_, MediaAsset>(
        "INSERT INTO media_assets (id, tenant_id, name, purpose, content_type, byte_size, r2_key) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) \
         RETURNING id, name, purpose, content_type, byte_size, r2_key, created_at, updated_at",
    )
    .bind(id)
    .bind(claims.aid)
    .bind(&name)
    .bind(&purpose)
    .bind(&content_type)
    .bind(byte_size)
    .bind(&key)
    .fetch_one(&state.pool)
    .await;

    match inserted {
        Ok(row) => Ok(Json(with_url(row, Some(r2)))),
        Err(sqlx::Error::Database(db)) if db.code().as_deref() == Some("23505") => {
            // The object was stored under a fresh uuid; remove it so a duplicate name leaves no
            // orphan object in the bucket.
            let _ = r2.delete(&key).await;
            Err(AppError::Conflict(
                "An image with that name already exists on this account".into(),
            ))
        }
        Err(e) => {
            let _ = r2.delete(&key).await;
            Err(e.into())
        }
    }
}

/// `GET /api/v1/media/:id/url` — mint a fresh signed link for one of this account's assets.
pub async fn asset_url(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, AppError> {
    let r2 = state.r2.as_ref().ok_or_else(|| {
        AppError::ServiceUnavailable(
            "Cloud media storage is not configured on this deployment".into(),
        )
    })?;
    let asset = sqlx::query_as::<_, MediaAsset>(
        "SELECT id, name, purpose, content_type, byte_size, r2_key, created_at, updated_at \
         FROM media_assets WHERE id = $1 AND tenant_id = $2",
    )
    .bind(id)
    .bind(claims.aid)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::NotFound("Image not found".into()))?;

    let url = serve_url(Some(r2), &asset.r2_key)
        .ok_or_else(|| AppError::Internal("Could not sign a media link".into()))?;
    Ok(Json(json!({
        "id": asset.id,
        "r2_key": asset.r2_key,
        "url": url,
        "expires_in": if r2.public_url(&asset.r2_key).is_some() { Value::Null } else { json!(SIGNED_URL_TTL_SECS) },
    })))
}

/// `DELETE /api/v1/media/:id` — remove the object from R2, then the row. Nothing is written to
/// local disk at any point, so after this there is no copy of the image anywhere in the app.
pub async fn delete(
    Extension(claims): Extension<Claims>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, AppError> {
    let key: Option<(String,)> =
        sqlx::query_as("SELECT r2_key FROM media_assets WHERE id = $1 AND tenant_id = $2")
            .bind(id)
            .bind(claims.aid)
            .fetch_optional(&state.pool)
            .await?;
    let key = key
        .map(|(k,)| k)
        .ok_or_else(|| AppError::NotFound("Image not found".into()))?;

    if let Some(r2) = state.r2.as_ref() {
        // Delete the object FIRST: if the bucket refuses, the row stays and the operator can retry
        // instead of an orphan object nobody can see being left behind.
        r2.delete(&key).await.map_err(|e| {
            AppError::UpstreamRefused(format!("Media storage refused the delete: {e}"))
        })?;
    }

    sqlx::query("DELETE FROM media_assets WHERE id = $1 AND tenant_id = $2")
        .bind(id)
        .bind(claims.aid)
        .execute(&state.pool)
        .await?;

    Ok(Json(json!({"deleted": true, "id": id, "r2_key": key})))
}
