use std::sync::Arc;

use ember_domain::{AttachmentRef, ClientConfig, DomainError, should_offload_content};
use ember_infra::{
    AgentAuth, ArtifactStore, EmberInfra, EmberRuntimeConfig, HumanAuth, PushEvent, PushNotifier,
    Repository,
};
use tracing::warn;

const OFFLOAD_PREVIEW_BYTES: usize = 4096;

/// Shared application state injected into `ember-api` Axum handlers.
pub struct AppState {
    pub config: EmberRuntimeConfig,
    pub repo: Arc<dyn Repository>,
    pub artifacts: Arc<dyn ArtifactStore>,
    // Private, so that every push goes through `notify_best_effort`.
    push: Arc<dyn PushNotifier>,
    pub human_auth: HumanAuth,
    pub agent_auth: AgentAuth,
    pub client_config: ClientConfig,
}

impl AppState {
    /// Constructs [`AppState`] from an assembled [`EmberInfra`].
    pub fn from_infra(infra: EmberInfra) -> Self {
        Self {
            config: infra.config,
            repo: infra.repo,
            artifacts: infra.artifacts,
            push: infra.push,
            human_auth: infra.human_auth,
            agent_auth: infra.agent_auth,
            client_config: infra.client_config,
        }
    }

    /// Collects deduplicated human recipient UIDs for push notifications on a thread,
    /// combining thread participants with configured `allowed_uids`.
    pub async fn notification_uids_for_thread(
        &self,
        thread_id: &str,
        exclude_uid: Option<&str>,
    ) -> Vec<String> {
        let mut uids = Vec::new();
        if let Ok(thread) = self.repo.get_thread(thread_id).await {
            for participant in thread.participants {
                if exclude_uid != Some(participant.as_str()) && !uids.contains(&participant) {
                    uids.push(participant);
                }
            }
        }
        for allowed in &self.config.allowed_uids {
            if exclude_uid != Some(allowed.as_str()) && !uids.contains(allowed) {
                uids.push(allowed.clone());
            }
        }
        uids
    }

    /// Whether `uid` may receive push notifications. This follows the sign-in rule: only
    /// allowlisted users, except that emulator mode with an empty allowlist permits everyone.
    fn may_receive_push(&self, uid: &str) -> bool {
        if self.config.allowed_uids.is_empty() {
            return self.config.firebase_auth_emulator_host.is_some();
        }
        self.config
            .allowed_uids
            .iter()
            .any(|allowed| allowed == uid)
    }

    /// Sends a push notification best-effort, logging a warning on failure.
    /// Recipients who may not sign in are dropped here.
    pub async fn notify_best_effort(&self, uids: &[String], event: PushEvent) {
        let uids: Vec<String> = uids
            .iter()
            .filter(|uid| self.may_receive_push(uid))
            .cloned()
            .collect();
        if uids.is_empty() {
            return;
        }
        if let Err(err) = self.push.notify_users(&uids, event).await {
            warn!(%err, "failed to deliver push notification");
        }
    }

    /// Offloads message content exceeding the 200 KiB inline limit to the artifact store,
    /// returning `(inline_content, content_offloaded, attachments)`. `project_id` is
    /// the one of the thread that gets the message.
    pub async fn maybe_offload_message(
        &self,
        raw_content: &str,
        mut attachments: Vec<AttachmentRef>,
        created_by: &str,
        project_id: &str,
    ) -> Result<(String, bool, Vec<AttachmentRef>), DomainError> {
        if !should_offload_content(raw_content) {
            return Ok((raw_content.to_owned(), false, attachments));
        }

        let meta = self
            .artifacts
            .put(
                "message.txt",
                "text/plain; charset=utf-8",
                raw_content.as_bytes(),
                created_by,
                project_id,
            )
            .await?;

        let artifact_id = meta.id.clone();
        attachments.push(AttachmentRef {
            artifact_id: meta.id,
            filename: meta.filename,
            content_type: meta.content_type,
            size_bytes: meta.size_bytes,
            gcs_uri: meta.gcs_uri,
        });

        let preview = truncate_utf8_bytes(raw_content, OFFLOAD_PREVIEW_BYTES);
        let inline = format!("{preview}\n\n[Offloaded full message to artifact {artifact_id}]");
        Ok((inline, true, attachments))
    }
}

/// Truncates `input` to at most `max_bytes` without splitting a UTF-8 codepoint.
pub(crate) fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> &str {
    if input.len() <= max_bytes {
        return input;
    }
    let mut cut = 0;
    for (idx, ch) in input.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        cut = next;
    }
    &input[..cut]
}
