//! Background loop: sends texts held for quiet hours, dials scheduled callbacks and voicemail
//! drops, and runs the two-minute alarm. Start once with [`spawn`], or call [`run_once`] from the
//! host's own scheduler.

use crate::features::{alarm, outbound_caller, voicemail_drop};
use crate::gate::{Messenger, Sent};
use crate::services::Services;
use crate::types::SendKind;
use crate::{Error, Result};
use chrono::Duration;

#[derive(Debug, Default, PartialEq)]
pub struct Tick {
    pub jobs_done: usize,
    pub jobs_dropped: usize,
    pub alarms: usize,
}

pub async fn run_once(svc: &Services) -> Result<Tick> {
    let mut tick = Tick::default();
    // Use gate off: held sends, callbacks, voicemail drops and the two-minute alarm all stay put —
    // the worker does not even read its jobs, so nothing fires and nothing is marked done
    // (Duet 01MAY9WHXG).
    if !svc.cfg.use_enabled {
        return Ok(tick);
    }
    let now = svc.clock.now();
    for j in svc.store.due_jobs(now, 50).await? {
        let Some(t) = svc.store.get_tenant(&j.tenant_id).await? else {
            svc.store.finish_job(&j.id).await?;
            continue;
        };
        let res = match j.job.as_str() {
            "sms" => {
                let kind = j.payload["kind"]
                    .as_str()
                    .and_then(SendKind::parse)
                    .unwrap_or(SendKind::Unprompted);
                Messenger::new(svc)
                    .send(&t, &j.phone, j.payload["text"].as_str().unwrap_or(""), kind)
                    .await
                    .map(|s| matches!(s, Sent::Sent(_)))
            }
            "callback" => outbound_caller::dial(svc, &t, &j.phone, j.payload.clone())
                .await
                .map(|c| c.is_some()),
            "voicemail_drop" => voicemail_drop::drop_voicemail(
                svc,
                &t,
                &j.phone,
                j.payload["audio_url"].as_str().unwrap_or(""),
            )
            .await
            .map(|s| matches!(s, Sent::Sent(_))),
            _ => Err(Error::Invalid(format!("unknown job {}", j.job))),
        };
        // Whatever happened, this job is finished: a held send that is held again was re-queued
        // as a new job by the gate, and a refusal (opt-out, kill switch) must not be retried.
        match res {
            Ok(_) => {
                svc.store.finish_job(&j.id).await?;
                tick.jobs_done += 1;
            }
            Err(Error::Upstream(e)) if j.attempts < 3 => {
                tracing::warn!(error = %e, job = %j.id, "job failed, retrying");
                svc.store
                    .reschedule_job(&j.id, now + Duration::minutes(2))
                    .await?;
            }
            Err(e) => {
                tracing::info!(error = %e, job = %j.id, "job dropped");
                svc.store.finish_job(&j.id).await?;
                tick.jobs_dropped += 1;
            }
        }
    }
    tick.alarms = alarm::tick(svc).await?;
    Ok(tick)
}

/// Runs [`run_once`] every 15 seconds on the Tokio runtime.
pub fn spawn(svc: Services) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut iv = tokio::time::interval(std::time::Duration::from_secs(15));
        loop {
            iv.tick().await;
            if let Err(e) = run_once(&svc).await {
                tracing::warn!(error = %e, "respondr worker tick failed");
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::*;
    use crate::types::*;

    #[tokio::test]
    async fn held_text_goes_out_at_8am() {
        let k = kit().await;
        k.grant(CALLER, Channel::Sms, "web form").await;
        k.clock.advance(Duration::hours(10)); // 10pm
        let s = Messenger::new(&k.svc)
            .send(
                &k.tenant,
                CALLER,
                "Acme Plumbing: following up on your quote.",
                SendKind::Unprompted,
            )
            .await
            .unwrap();
        assert!(matches!(s, Sent::Deferred { .. }));
        assert_eq!(run_once(&k.svc).await.unwrap().jobs_done, 0);
        k.clock.advance(Duration::hours(10)); // 8am
        assert_eq!(run_once(&k.svc).await.unwrap().jobs_done, 1);
        assert_eq!(k.telnyx.texts_to(CALLER).len(), 1);
    }

    #[tokio::test]
    async fn held_text_dropped_after_stop() {
        let k = kit().await;
        k.grant(CALLER, Channel::Sms, "web form").await;
        k.clock.advance(Duration::hours(10));
        Messenger::new(&k.svc)
            .send(&k.tenant, CALLER, "Acme: hi", SendKind::Unprompted)
            .await
            .unwrap();
        crate::features::consent::handle_keywords(&k.svc, &k.tenant, CALLER, "STOP")
            .await
            .unwrap();
        k.clock.advance(Duration::hours(10));
        assert_eq!(run_once(&k.svc).await.unwrap().jobs_dropped, 1);
        assert!(k.telnyx.texts_to(CALLER).is_empty());
    }

    #[tokio::test]
    async fn callback_job_dials() {
        let k = kit().await;
        k.grant(CALLER, Channel::Voice, "web form").await;
        outbound_caller::schedule(&k.svc, "t1", CALLER, "missed call")
            .await
            .unwrap();
        assert_eq!(run_once(&k.svc).await.unwrap().jobs_done, 0);
        k.clock.advance(Duration::seconds(61));
        assert_eq!(run_once(&k.svc).await.unwrap().jobs_done, 1);
        assert_eq!(k.telnyx.dials.lock().unwrap().len(), 1);
    }
}
