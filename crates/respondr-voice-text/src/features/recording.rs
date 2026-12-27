//! Call recording, transcripts and urgency scoring. Florida is an all-party-consent state for
//! recording, so the announcement is spoken before recording starts, on every call.

use crate::config::Feature;
use crate::gate::{self, Messenger};
use crate::services::Services;
use crate::types::*;
use crate::Result;
use serde_json::json;

pub const ANNOUNCEMENT: &str = "This call may be recorded and transcribed.";

/// Text to put in the greeting, or "" when recording is off for the client.
pub async fn announcement(svc: &Services, tenant_id: &str) -> Result<&'static str> {
    Ok(if svc.on(Feature::CallRecording, tenant_id).await? {
        ANNOUNCEMENT
    } else {
        ""
    })
}

/// Starts recording. Call only after the announcement has been spoken.
pub async fn start(svc: &Services, call: &CallRecord) -> Result<()> {
    if svc.on(Feature::CallRecording, &call.tenant_id).await? {
        gate::call_action(
            svc,
            &call.call_control_id,
            "record_start",
            json!({"format": "mp3", "channels": "single"}),
        )
        .await?;
    }
    Ok(())
}

/// `call.recording.saved`: keeps the recording link.
pub async fn on_saved(
    svc: &Services,
    call: &mut CallRecord,
    payload: &serde_json::Value,
) -> Result<()> {
    if let Some(u) = payload["recording_urls"]["mp3"]
        .as_str()
        .or(payload["public_recording_urls"]["mp3"].as_str())
    {
        call.recording_url = Some(u.to_string());
        svc.store.save_call(call).await?;
    }
    Ok(())
}

pub fn transcript_text(call: &CallRecord) -> String {
    call.transcript
        .iter()
        .map(|l| format!("{}: {}", l.who, l.text))
        .collect::<Vec<_>>()
        .join("\n")
}

/// At hangup: scores the call, saves the transcript to CoreSwift and texts the owner about a hot lead.
pub async fn score(svc: &Services, tenant: &Tenant, call: &mut CallRecord) -> Result<()> {
    if !svc.on(Feature::CallRecording, &tenant.id).await? || call.transcript.is_empty() {
        return Ok(());
    }
    let caller_words: String = call
        .transcript
        .iter()
        .filter(|l| l.who == "caller")
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let u = svc.brain.urgency(&caller_words).await?;
    call.urgency = Some(u);
    svc.store.save_call(call).await?;
    let mut note = format!(
        "Call {} ({}), urgency {u}/100\n{}",
        call.started_at.format("%b %-d %-I:%M %p UTC"),
        call.purpose,
        transcript_text(call)
    );
    if let Some(r) = &call.recording_url {
        note.push_str(&format!("\nRecording: {r}"));
    }
    if let Err(e) = svc
        .coreswift
        .add_note(&tenant.id, &call.caller, &note)
        .await
    {
        tracing::warn!(error = %e, "couldn't save call note to CoreSwift");
    }
    if u >= svc.cfg.hot_lead_threshold {
        if let Some(owner) = &tenant.owner_phone {
            let first: String = caller_words.chars().take(140).collect();
            let msg = format!(
                "Hot lead for {}: {} called, urgency {u}/100. They said: \"{first}\"",
                tenant.business_name, call.caller
            );
            let _ = Messenger::new(svc)
                .send(tenant, owner, &msg, SendKind::StaffAlert)
                .await;
        }
    }
    Ok(())
}
