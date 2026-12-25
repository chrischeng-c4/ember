pub mod agent_key;
pub mod api_key;
pub mod enrollment;
pub mod error;
pub mod machine;
pub mod model;
pub mod project;
pub mod registration;
pub mod rules;
pub mod run;
pub mod work;

pub use agent_key::{
    AgentKey, KeyCheck, KeyState, MAX_AGENT_SLUG_CHARS, check_agent_key, is_registered_agent,
    is_registered_id, person_agent_slug, registered_agent_slugs,
};
pub use api_key::{
    API_KEY_PREFIX, device_id_for_token, extract_prefix, generate_api_key, hash_api_key,
    verify_hash_ct,
};
pub use enrollment::EnrollmentError;
pub use error::{ApiErrorBody, DomainError};
pub use machine::{
    ClientIpFromRight, Enrollment, HandMadeAgents, MACHINE_CREDENTIAL_PREFIX, USER_CODE_ALPHABET,
    machine_credential_id, normalize_user_code, show_user_code,
};
pub use model::*;
pub use project::{
    AgentScope, DEFAULT_PROJECT_ID, MAX_TASK_ARTIFACTS, NewProject, Project, ProjectCounter,
    ProjectStatus, ProjectSummary, RESERVED_AGENT_SLUGS, can_be_document_id, clean_name,
    ensure_assignable, in_project, mention_candidates, mentioned_in_project,
    project_slug_candidates, same_project, task_artifact_ids,
};
pub use project::{
    CANCEL_REASON_PROJECT_ARCHIVED, MAX_ACTIVE_PROJECTS, MAX_PROJECTS, OPEN_TASK_STATUSES,
    cancel_for_archive, choose_project, ensure_project_open, ensure_same_archive,
    is_new_project_id, start_archive, unarchive,
};
pub use registration::{
    KeySlot, RegisterRequest, Registered, Registering, Step, agent_id_of, register, slugs_of,
};
pub use rules::{
    DEFAULT_LEASE_SECS, DEFAULT_MAX_STEPS, FCM_PAYLOAD_LIMIT_BYTES, INLINE_CONTENT_LIMIT_BYTES,
    MAX_ALLOWED_STEPS, MAX_LEASE_SECS, MemoryActor, authorize_memory_delete, authorize_memory_put,
    authorize_memory_update, can_claim_task, clamp_lease_secs, clamp_max_steps, ensure_running_by,
    parse_mentions, should_offload_content, slugify_agent_name, truncate_fcm_text,
    validate_next_step,
};
pub use run::{AgentPresence, PollState, TaskRun, may_take, run_of};
pub use work::{Refusal, Work, WorkRules, may_act, may_work, must_read_agent};
