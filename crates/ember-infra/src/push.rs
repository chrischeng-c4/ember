use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ember_domain::{DomainError, FCM_PAYLOAD_LIMIT_BYTES, truncate_fcm_text};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::warn;

use crate::repo::Repository;

const METADATA_TOKEN_URL: &str =
    "http://metadata.google.internal/computeMetadata/v1/instance/service-accounts/default/token";
const MAX_TITLE_BYTES: usize = 256;
const PAYLOAD_OVERHEAD_BYTES: usize = 512;

/// Push notification payload delivered to user devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushEvent {
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    pub event_type: String,
}

/// Push notification delivery boundary.
#[async_trait]
pub trait PushNotifier: Send + Sync {
    async fn notify_users(&self, uids: &[String], event: PushEvent) -> Result<usize, DomainError>;
}

#[derive(Clone)]
struct CachedToken {
    token: String,
    expires_at: Instant,
}

#[derive(Deserialize)]
struct MetadataTokenResponse {
    access_token: String,
    expires_in: u64,
}

/// Firebase Cloud Messaging HTTP v1 notifier backed by GCP Metadata Server OAuth2 tokens.
#[derive(Clone)]
pub struct FcmNotifier {
    project_id: String,
    repo: Arc<dyn Repository>,
    http: reqwest::Client,
    token_cache: Arc<RwLock<Option<CachedToken>>>,
}

impl FcmNotifier {
    pub fn new(project_id: impl Into<String>, repo: Arc<dyn Repository>) -> Self {
        Self {
            project_id: project_id.into(),
            repo,
            http: reqwest::Client::new(),
            token_cache: Arc::new(RwLock::new(None)),
        }
    }

    async fn access_token(&self) -> Result<String, DomainError> {
        if let Ok(explicit) = std::env::var("EMBER_FCM_ACCESS_TOKEN")
            && !explicit.trim().is_empty()
        {
            return Ok(explicit);
        }

        {
            let guard = self.token_cache.read().await;
            if let Some(cached) = guard.as_ref()
                && cached.expires_at > Instant::now() + Duration::from_secs(30)
            {
                return Ok(cached.token.clone());
            }
        }

        let resp = self
            .http
            .get(METADATA_TOKEN_URL)
            .header("Metadata-Flavor", "Google")
            .send()
            .await
            .map_err(|e| DomainError::Internal(format!("fcm metadata token request: {e}")))?;

        if !resp.status().is_success() {
            return Err(DomainError::Internal(format!(
                "fcm metadata token HTTP {}",
                resp.status()
            )));
        }

        let body: MetadataTokenResponse = resp
            .json()
            .await
            .map_err(|e| DomainError::Internal(format!("fcm metadata token parse: {e}")))?;

        let cached = CachedToken {
            token: body.access_token.clone(),
            expires_at: Instant::now() + Duration::from_secs(body.expires_in),
        };
        *self.token_cache.write().await = Some(cached);
        Ok(body.access_token)
    }
}

/// Builds an FCM HTTP v1 payload enforcing the [`FCM_PAYLOAD_LIMIT_BYTES`] (4,096 B) cap.
pub(crate) fn build_fcm_payload(token: &str, event: &PushEvent) -> serde_json::Value {
    let title = truncate_fcm_text(&event.title, MAX_TITLE_BYTES);
    let body_budget = FCM_PAYLOAD_LIMIT_BYTES
        .saturating_sub(PAYLOAD_OVERHEAD_BYTES)
        .saturating_sub(title.len())
        .saturating_sub(event.event_type.len())
        .saturating_sub(event.thread_id.as_deref().map_or(0, str::len))
        .saturating_sub(event.task_id.as_deref().map_or(0, str::len))
        .saturating_sub(event.project_id.as_deref().map_or(0, str::len));
    let body = truncate_fcm_text(&event.body, body_budget);

    let mut data = BTreeMap::new();
    data.insert("event_type", event.event_type.as_str());
    if let Some(project_id) = event.project_id.as_deref() {
        data.insert("project_id", project_id);
    }
    if let Some(thread_id) = event.thread_id.as_deref() {
        data.insert("thread_id", thread_id);
    }
    if let Some(task_id) = event.task_id.as_deref() {
        data.insert("task_id", task_id);
    }

    serde_json::json!({
        "message": {
            "token": token,
            "notification": {
                "title": title,
                "body": body,
            },
            "data": data,
        }
    })
}

fn is_stale_token_error(body: &str) -> bool {
    body.contains("UNREGISTERED") || body.contains("INVALID_ARGUMENT")
}

#[async_trait]
impl PushNotifier for FcmNotifier {
    async fn notify_users(&self, uids: &[String], event: PushEvent) -> Result<usize, DomainError> {
        if uids.is_empty() {
            return Ok(0);
        }
        let devices = self.repo.list_devices_for_users(uids).await?;
        if devices.is_empty() {
            return Ok(0);
        }

        let access_token = self.access_token().await?;
        let url = format!(
            "https://fcm.googleapis.com/v1/projects/{}/messages:send",
            self.project_id
        );

        let mut delivered = 0usize;
        for device in devices {
            let payload = build_fcm_payload(&device.fcm_token, &event);
            let resp = match self
                .http
                .post(&url)
                .bearer_auth(&access_token)
                .json(&payload)
                .send()
                .await
            {
                Ok(r) => r,
                Err(err) => {
                    warn!(device_id = %device.id, %err, "FCM send request failed");
                    continue;
                }
            };

            if resp.status().is_success() {
                delivered += 1;
            } else {
                let status = resp.status();
                let err_body = resp.text().await.unwrap_or_default();
                if is_stale_token_error(&err_body) {
                    warn!(
                        device_id = %device.id,
                        %status,
                        "Removing stale FCM device token"
                    );
                    let _ = self.repo.delete_device_by_token(&device.fcm_token).await;
                } else {
                    warn!(
                        device_id = %device.id,
                        %status,
                        body = %err_body.replace(&device.fcm_token, "[token]"),
                        "FCM send rejected"
                    );
                }
            }
        }

        Ok(delivered)
    }
}

/// In-memory [`PushNotifier`] that records notifications for local development and tests.
#[derive(Clone, Default)]
pub struct RecordingNotifier {
    events: Arc<RwLock<Vec<(String, PushEvent)>>>,
}

impl RecordingNotifier {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn recorded(&self) -> Vec<(String, PushEvent)> {
        self.events.read().await.clone()
    }

    pub async fn clear(&self) {
        self.events.write().await.clear();
    }
}

#[async_trait]
impl PushNotifier for RecordingNotifier {
    async fn notify_users(&self, uids: &[String], event: PushEvent) -> Result<usize, DomainError> {
        let mut guard = self.events.write().await;
        for uid in uids {
            guard.push((uid.clone(), event.clone()));
        }
        Ok(uids.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fcm_payload_respects_4096_byte_limit() {
        let event = PushEvent {
            title: "T".repeat(1000),
            body: "B".repeat(10_000),
            thread_id: Some("thread-1".into()),
            task_id: Some("task-1".into()),
            project_id: Some("project-1".into()),
            event_type: "task_waiting_approval".into(),
        };
        let payload = build_fcm_payload("fcm-token-123", &event);
        let serialized = serde_json::to_vec(&payload).expect("serialize payload");
        assert!(
            serialized.len() <= FCM_PAYLOAD_LIMIT_BYTES,
            "payload size {} exceeded {}",
            serialized.len(),
            FCM_PAYLOAD_LIMIT_BYTES
        );
    }

    #[test]
    fn the_data_part_names_the_project() {
        let mut event = PushEvent {
            title: "t".into(),
            body: "b".into(),
            thread_id: None,
            task_id: None,
            project_id: Some("project-1".into()),
            event_type: "e".into(),
        };
        let data = |event: &PushEvent| build_fcm_payload("x", event)["message"]["data"].clone();
        assert_eq!(data(&event)["project_id"], "project-1");
        event.project_id = None;
        assert!(data(&event).get("project_id").is_none());
    }

    #[tokio::test]
    async fn recording_notifier_captures_events() {
        let notifier = RecordingNotifier::new();
        let event = PushEvent {
            title: "Approval needed".into(),
            body: "Agent wants to deploy".into(),
            thread_id: Some("t-1".into()),
            task_id: Some("task-1".into()),
            project_id: Some("project-1".into()),
            event_type: "approval".into(),
        };
        let count = notifier
            .notify_users(&["uid-1".into(), "uid-2".into()], event.clone())
            .await
            .unwrap();
        assert_eq!(count, 2);
        let recorded = notifier.recorded().await;
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0], ("uid-1".into(), event));
    }
}
