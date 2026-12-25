use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::DomainError;
use crate::project::{ProjectSummary, default_project_id, stored_project_id};

/// Lifecycle status of a registered agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Active,
    Revoked,
}

/// Publicly visible agent metadata. Never includes `key_hash`.
///
/// `remote`: the derived code is a function that the two implementations below
/// call, so that a read can look at more than one field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct AgentProfile {
    pub id: String,
    /// Empty only for a registered agent whose record has none: such a missing
    /// project never means General (projects.md, section 8.1).
    #[serde(default, deserialize_with = "nullable_string")]
    pub project_id: String,
    pub name: String,
    pub slug: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub status: AgentStatus,
    pub key_prefix: String,
    #[serde(default)]
    pub last_polled_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub revoked_at: Option<DateTime<Utc>>,
    /// The newest mention that a poll has returned (connector protocol 7.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mentions_read_at: Option<DateTime<Utc>>,
    /// Set only for a registered agent (agent enrollment, section 8.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    /// The person who created the agent or approved its machine. The server
    /// sets it once. Agents from before have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    /// Counts the keys of the agent. Missing means the first one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_version: Option<u64>,
    /// What only registration and E4 set. An older document has none of it.
    #[serde(flatten)]
    pub registration: Registration,
}

/// The fields of an agent that came with registration (agent enrollment,
/// section 14.1).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    /// Missing means yes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepts_tasks: Option<bool>,
    /// It counts towards the places of its machine.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub holds_place: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dormant_at: Option<DateTime<Utc>>,
    /// Set when its owner made a key: the machine cannot replace it then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_set_by: Option<KeySetBy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_by: Option<RevokedBy>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeySetBy {
    Owner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevokedBy {
    Agent,
    Machine,
    Person,
    Unknown,
}

impl Serialize for AgentProfile {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Self::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for AgentProfile {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut agent = Self::deserialize(deserializer)?;
        if agent.project_id.is_empty() && agent.machine_id.is_none() {
            agent.project_id = default_project_id();
        }
        Ok(agent)
    }
}

fn nullable_string<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

/// Private server-side credential record stored separately from `AgentProfile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSecret {
    pub agent_id: String,
    pub key_hash: String,
    pub key_prefix: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub revoked_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateAgentRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateAgentResponse {
    pub agent: AgentProfile,
    pub api_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotateKeyResponse {
    pub agent: AgentProfile,
    pub api_key: String,
}

/// Status of a conversation thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadStatus {
    Open,
    Archived,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    #[serde(default = "default_project_id", deserialize_with = "stored_project_id")]
    pub project_id: String,
    pub title: String,
    #[serde(default)]
    pub participants: Vec<String>,
    #[serde(default)]
    pub active_agent_id: Option<String>,
    pub status: ThreadStatus,
    #[serde(default)]
    pub last_message_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_message_preview: Option<String>,
    #[serde(default)]
    pub unread_by: BTreeMap<String, bool>,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateThreadRequest {
    pub title: String,
    #[serde(default)]
    pub participants: Vec<String>,
    #[serde(default)]
    pub active_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateThreadRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub status: Option<ThreadStatus>,
    #[serde(default)]
    pub active_agent_id: Option<String>,
    #[serde(default)]
    pub participants: Option<Vec<String>>,
    /// Never accepted. `Some` whenever the request has the field, also `null`.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub project_id: Option<Option<String>>,
}

fn present<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(Some(value.as_str().map(str::to_owned)))
}

/// Author role for a thread message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    Human,
    Agent,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentRef {
    pub artifact_id: String,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub gcs_uri: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub thread_id: String,
    pub role: MessageRole,
    pub author_id: String,
    pub author_name: String,
    #[serde(default)]
    pub mentions: Vec<String>,
    pub content: String,
    #[serde(default)]
    pub content_offloaded: bool,
    #[serde(default)]
    pub attachments: Vec<AttachmentRef>,
    #[serde(default)]
    pub task_id: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchTaskOptions {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub assigned_agent_id: Option<String>,
    #[serde(default)]
    pub max_steps: Option<u32>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostMessageRequest {
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<AttachmentRef>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub dispatch_task: Option<DispatchTaskOptions>,
}

/// Execution state of a durable task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Queued,
    Running,
    WaitingApproval,
    Completed,
    Failed,
    Cancelled,
}

impl TaskStatus {
    /// Returns `true` if no further execution transitions are permitted.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub summary: String,
    pub action_type: String,
    #[serde(default)]
    pub payload: Option<serde_json::Value>,
    pub requested_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalDecision {
    pub approved: bool,
    pub decided_by: String,
    #[serde(default)]
    pub comment: Option<String>,
    pub decided_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    #[serde(default = "default_project_id", deserialize_with = "stored_project_id")]
    pub project_id: String,
    pub thread_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub assigned_agent_id: Option<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    pub status: TaskStatus,
    #[serde(default)]
    pub step_count: u32,
    pub max_steps: u32,
    #[serde(default)]
    pub checkpoint_state: Option<serde_json::Value>,
    #[serde(default)]
    pub approval_request: Option<ApprovalRequest>,
    #[serde(default)]
    pub approval_decision: Option<ApprovalDecision>,
    #[serde(default)]
    pub claimed_by_agent_id: Option<String>,
    #[serde(default)]
    pub lease_expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub result_summary: Option<String>,
    #[serde(default)]
    pub artifact_ids: Vec<String>,
    #[serde(default)]
    pub error_msg: Option<String>,
    /// Why it was cancelled, if not by a person: `project_archived`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_reason: Option<String>,
    /// It was running when it was cancelled, so the work may have continued.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancelled_while_running: bool,
    /// The person who last assigned, approved or retried it. A registered
    /// agent works only on what its owner started (section 8.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_by_uid: Option<String>,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTaskRequest {
    pub thread_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub assigned_agent_id: Option<String>,
    #[serde(default)]
    pub max_steps: Option<u32>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimTaskRequest {
    #[serde(default)]
    pub lease_secs: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CheckpointTaskRequest {
    #[serde(default)]
    pub checkpoint_state: Option<serde_json::Value>,
    #[serde(default)]
    pub progress_message: Option<String>,
    #[serde(default)]
    pub lease_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AskApprovalRequest {
    pub summary: String,
    pub action_type: String,
    #[serde(default)]
    pub payload: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecideApprovalRequest {
    pub approved: bool,
    #[serde(default)]
    pub comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompleteTaskRequest {
    pub result_summary: String,
    #[serde(default)]
    pub artifact_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailTaskRequest {
    pub error_msg: String,
}

/// Visibility scope of a long-term memory entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    Shared,
    Agent(String),
}

impl MemoryScope {
    /// Serializes the scope to a canonical index key (`"shared"` or `"agent:<id>"`).
    pub fn as_scope_key(&self) -> String {
        match self {
            Self::Shared => "shared".to_owned(),
            Self::Agent(id) => format!("agent:{id}"),
        }
    }

    /// Parses a canonical index key produced by [`Self::as_scope_key`].
    pub fn from_scope_key(key: &str) -> Result<Self, DomainError> {
        if key == "shared" {
            return Ok(Self::Shared);
        }
        if let Some(agent_id) = key.strip_prefix("agent:")
            && !agent_id.is_empty()
        {
            return Ok(Self::Agent(agent_id.to_owned()));
        }
        Err(DomainError::InvalidInput(format!(
            "invalid memory scope key: {key}"
        )))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub id: String,
    #[serde(default = "default_project_id", deserialize_with = "stored_project_id")]
    pub project_id: String,
    pub scope: MemoryScope,
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub source_thread_id: Option<String>,
    #[serde(default)]
    pub embedding: Option<Vec<f32>>,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PutMemoryRequest {
    #[serde(default)]
    pub id: Option<String>,
    /// For people. An agent's memory gets the project of the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub scope: MemoryScope,
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub source_thread_id: Option<String>,
    #[serde(default)]
    pub embedding: Option<Vec<f32>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryQuery {
    #[serde(default)]
    pub scope: Option<MemoryScope>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Push notification client platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevicePlatform {
    WebPwa,
    Ios,
    Android,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRegistration {
    pub id: String,
    pub uid: String,
    pub fcm_token: String,
    pub platform: DevicePlatform,
    #[serde(default)]
    pub user_agent: Option<String>,
    pub last_seen_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterDeviceRequest {
    pub fcm_token: String,
    pub platform: DevicePlatform,
    #[serde(default)]
    pub user_agent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PollResponse {
    pub agent: AgentProfile,
    #[serde(default)]
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub unread_mentions: Vec<Message>,
    pub server_time: DateTime<Utc>,
    /// The project of the agent. An older hub does not send it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectSummary>,
}

/// Reply of `GET /agent/me`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMe {
    #[serde(flatten)]
    pub agent: AgentProfile,
    /// `None` from a hub without projects, or for a project that is gone.
    #[serde(default)]
    pub project: Option<ProjectSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemoUser {
    pub uid: String,
    pub email: String,
    pub display_name: String,
}

/// Name Firestore gives the database used when no other one is configured.
pub const DEFAULT_FIRESTORE_DATABASE: &str = "(default)";

fn default_firestore_database() -> String {
    DEFAULT_FIRESTORE_DATABASE.to_owned()
}

/// Reply of `GET /api/v1/me`: the signed-in human, if the allowlist lets them in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeResponse {
    pub uid: String,
    #[serde(default)]
    pub email: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientConfig {
    pub firebase_api_key: String,
    pub firebase_auth_domain: String,
    pub firebase_project_id: String,
    pub firebase_storage_bucket: String,
    pub firebase_messaging_sender_id: String,
    pub firebase_app_id: String,
    #[serde(default)]
    pub vapid_key: Option<String>,
    #[serde(default)]
    pub app_check_site_key: Option<String>,
    #[serde(default)]
    pub auth_emulator_url: Option<String>,
    #[serde(default)]
    pub firestore_emulator_host: Option<String>,
    #[serde(default = "default_firestore_database")]
    pub firestore_database: String,
    #[serde(default)]
    pub demo_users: Vec<DemoUser>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactMeta {
    pub id: String,
    #[serde(default = "default_project_id", deserialize_with = "stored_project_id")]
    pub project_id: String,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub gcs_uri: Option<String>,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_profile_serialization_never_contains_key_hash() {
        let now = Utc::now();
        let profile = AgentProfile {
            id: "agent-1".into(),
            project_id: "default".into(),
            name: "Research Bot".into(),
            slug: "research-bot".into(),
            description: "Finds papers".into(),
            capabilities: vec!["search".into()],
            status: AgentStatus::Active,
            key_prefix: "emb_12345678".into(),
            last_polled_at: None,
            created_at: now,
            updated_at: now,
            revoked_at: None,
            mentions_read_at: None,
            machine_id: None,
            created_by: None,
            key_version: None,
            registration: Default::default(),
        };

        let json = serde_json::to_string(&profile).expect("serialize AgentProfile");
        assert!(!json.contains("key_hash"));

        let roundtrip: AgentProfile =
            serde_json::from_str(&json).expect("deserialize AgentProfile");
        assert_eq!(roundtrip, profile);
    }

    #[test]
    fn memory_scope_key_roundtrip() {
        assert_eq!(MemoryScope::Shared.as_scope_key(), "shared");
        assert_eq!(
            MemoryScope::from_scope_key("shared").unwrap(),
            MemoryScope::Shared
        );

        let agent_scope = MemoryScope::Agent("agent-42".into());
        assert_eq!(agent_scope.as_scope_key(), "agent:agent-42");
        assert_eq!(
            MemoryScope::from_scope_key("agent:agent-42").unwrap(),
            agent_scope
        );

        assert!(MemoryScope::from_scope_key("agent:").is_err());
        assert!(MemoryScope::from_scope_key("unknown").is_err());
    }

    #[test]
    fn task_status_terminal_flags() {
        assert!(!TaskStatus::Queued.is_terminal());
        assert!(!TaskStatus::Running.is_terminal());
        assert!(!TaskStatus::WaitingApproval.is_terminal());
        assert!(TaskStatus::Completed.is_terminal());
        assert!(TaskStatus::Failed.is_terminal());
        assert!(TaskStatus::Cancelled.is_terminal());
    }

    #[test]
    fn client_config_and_poll_response_serde_roundtrip() {
        let cfg = ClientConfig {
            firebase_api_key: "key".into(),
            firebase_auth_domain: "proj.firebaseapp.com".into(),
            firebase_project_id: "proj".into(),
            firebase_storage_bucket: "proj.appspot.com".into(),
            firebase_messaging_sender_id: "123".into(),
            firebase_app_id: "1:123:web:abc".into(),
            vapid_key: Some("vapid".into()),
            app_check_site_key: None,
            auth_emulator_url: Some("http://127.0.0.1:9099".into()),
            firestore_emulator_host: Some("127.0.0.1:8080".into()),
            firestore_database: "named-db".into(),
            demo_users: vec![DemoUser {
                uid: "uid-1".into(),
                email: "alice@example.com".into(),
                display_name: "Alice".into(),
            }],
        };

        let json = serde_json::to_string(&cfg).expect("serialize ClientConfig");
        let parsed: ClientConfig = serde_json::from_str(&json).expect("deserialize ClientConfig");
        assert_eq!(parsed, cfg);
    }

    #[test]
    fn client_config_without_a_database_means_the_default_database() {
        let mut json = serde_json::to_value(ClientConfig::default()).expect("serialize");
        json.as_object_mut().unwrap().remove("firestore_database");
        let parsed: ClientConfig = serde_json::from_value(json).expect("deserialize");
        assert_eq!(parsed.firestore_database, DEFAULT_FIRESTORE_DATABASE);
    }
}
