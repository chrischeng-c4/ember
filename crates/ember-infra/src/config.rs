use ember_domain::{ClientIpFromRight, Enrollment, HandMadeAgents};
use std::path::PathBuf;
use std::sync::Arc;

use ember_domain::{ClientConfig, DEFAULT_FIRESTORE_DATABASE, DemoUser, DomainError};
use serde::Deserialize;
use tracing::info;

use crate::artifacts::{ArtifactStore, FileBackfill, GcsArtifactStore, LocalArtifactStore};
use crate::auth::{AgentAuth, HumanAuth};
use crate::firestore_repo::FirestoreRepository;
use crate::memory_repo::InMemoryRepository;
use crate::projects::ProjectStore;
use crate::push::{FcmNotifier, PushNotifier, RecordingNotifier};
use crate::repo::Repository;

const DEFAULT_PROJECT_ID: &str = "demo-ember";
const DEFAULT_REGION: &str = "asia-east1";
const DEFAULT_LOCAL_DATA_DIR: &str = ".ember-data";
const DEFAULT_PORT: u16 = 8080;

/// Optional JSON file mounted at `EMBER_CONFIG_PATH` (e.g. `/etc/ember/config.json`).
#[derive(Debug, Default, Deserialize)]
struct FileConfigOverlay {
    enrollment: Option<String>,
    hand_made_agents: Option<String>,
    /// A number or `"off"`.
    #[serde(default)]
    client_ip_from_right: Option<serde_json::Value>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    firebase_project_id: Option<String>,
    #[serde(default)]
    firebase_api_key: Option<String>,
    #[serde(default)]
    firebase_auth_domain: Option<String>,
    #[serde(default)]
    firebase_storage_bucket: Option<String>,
    #[serde(default)]
    firebase_messaging_sender_id: Option<String>,
    #[serde(default)]
    firebase_app_id: Option<String>,
    #[serde(default)]
    vapid_key: Option<String>,
    #[serde(default)]
    app_check_project_number: Option<String>,
    #[serde(default)]
    app_check_site_key: Option<String>,
    #[serde(default)]
    artifact_bucket: Option<String>,
    #[serde(default)]
    firestore_database: Option<String>,
    #[serde(default)]
    allowed_uids: Option<Vec<String>>,
    #[serde(default)]
    demo_users: Option<Vec<DemoUser>>,
}

/// Runtime configuration loaded from environment variables and optional JSON config file.
#[derive(Debug, Clone)]
pub struct EmberRuntimeConfig {
    pub project_id: String,
    pub region: String,
    pub allowed_uids: Vec<String>,
    pub artifact_bucket: Option<String>,
    pub local_data_dir: PathBuf,
    pub config_path: Option<PathBuf>,
    pub app_check_project_number: Option<String>,
    pub app_check_site_key: Option<String>,
    pub firestore_emulator_host: Option<String>,
    /// Firestore database ID, [`DEFAULT_FIRESTORE_DATABASE`] unless configured.
    pub firestore_database: String,
    pub firebase_auth_emulator_host: Option<String>,
    pub port: u16,
    pub firebase_api_key: String,
    pub firebase_auth_domain: String,
    pub firebase_storage_bucket: String,
    pub firebase_messaging_sender_id: String,
    pub firebase_app_id: String,
    pub vapid_key: Option<String>,
    pub demo_users: Vec<DemoUser>,
    pub use_in_memory_repo: bool,
    /// `EMBER_PROJECTS=on`: people may create a second project.
    pub projects_enabled: bool,
    /// Whether machines can register agents. `off` unless configured.
    pub enrollment: Enrollment,
    /// Where the address of a caller is in `X-Forwarded-For`
    /// (`EMBER_CLIENT_IP_FROM_RIGHT`). Needed with enrollment `on`.
    pub client_ip_from_right: Option<ClientIpFromRight>,
    /// Whether agents without a machine work (`EMBER_HAND_MADE_AGENTS`).
    /// `None`: not set, which means `on`.
    pub hand_made_agents: Option<HandMadeAgents>,
}

/// Assembled infrastructure dependencies ready to inject into the HTTP API layer.
pub struct EmberInfra {
    pub config: EmberRuntimeConfig,
    pub repo: Arc<dyn Repository>,
    pub artifacts: Arc<dyn ArtifactStore>,
    pub push: Arc<dyn PushNotifier>,
    pub human_auth: HumanAuth,
    pub agent_auth: AgentAuth,
    pub client_config: ClientConfig,
}

/// Trims the entries and drops the blank ones.
fn non_blank<'a>(entries: impl Iterator<Item = &'a str>) -> Vec<String> {
    entries
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Accepts `(default)` and the IDs Firestore allows for a named database:
/// <https://firebase.google.com/docs/firestore/manage-databases#database_id>.
fn validate_database_id(id: &str) -> Result<(), DomainError> {
    let bytes = id.as_bytes();
    let allowed = (4..=63).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && !id.ends_with('-')
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        && !looks_like_uuid(id);
    if allowed || id == DEFAULT_FIRESTORE_DATABASE {
        return Ok(());
    }
    Err(DomainError::InvalidInput(format!(
        "invalid Firestore database ID {id:?}: use {DEFAULT_FIRESTORE_DATABASE}, or 4-63 \
         lowercase letters, digits and hyphens that start with a letter, do not end with a \
         hyphen and are not shaped like a UUID"
    )))
}

fn looks_like_uuid(id: &str) -> bool {
    id.split('-').map(str::len).eq([8, 4, 4, 4, 12])
        && id.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit())
}

fn format_emulator_url(host: &str) -> String {
    if host.starts_with("http://") || host.starts_with("https://") {
        host.to_owned()
    } else {
        format!("http://{host}")
    }
}

/// With enrollment `on`, the server does not start until somebody decided
/// where the address of a caller is, so that it never guesses.
fn check_client_ip(
    flag: Enrollment,
    setting: Option<ClientIpFromRight>,
) -> Result<(), DomainError> {
    if flag == Enrollment::On && setting.is_none() {
        return Err(DomainError::InvalidInput(
            "EMBER_ENROLLMENT is `on`: set EMBER_CLIENT_IP_FROM_RIGHT to a position or to `off`"
                .into(),
        ));
    }
    Ok(())
}

/// Somebody has to be able to connect an agent, and from `paused` on somebody
/// has to have decided about hand-made ones (section 14.4).
fn check_hand_made(flag: Enrollment, setting: Option<HandMadeAgents>) -> Result<(), DomainError> {
    let why = match (flag, setting) {
        (Enrollment::Off, Some(HandMadeAgents::Off)) => {
            "EMBER_HAND_MADE_AGENTS is `off` and enrollment is off: no agent could be connected"
        }
        (Enrollment::Paused | Enrollment::On, None) => {
            "EMBER_ENROLLMENT is `on` or `paused`: set EMBER_HAND_MADE_AGENTS to `on` or `off`"
        }
        _ => return Ok(()),
    };
    Err(DomainError::InvalidInput(why.into()))
}

/// With enrollment `on`, the server does not start while an existing agent may
/// have no key document.
async fn check_agent_keys(flag: Enrollment, repo: &dyn Repository) -> Result<(), DomainError> {
    if flag == Enrollment::On && !repo.agent_keys_complete().await? {
        return Err(DomainError::InvalidInput(
            "EMBER_ENROLLMENT is `on`, but not every agent has a key document: \
             run `ember-hub agents backfill-keys` first"
                .into(),
        ));
    }
    Ok(())
}

impl EmberRuntimeConfig {
    /// Loads configuration from environment variables, merging an optional JSON file
    /// at `EMBER_CONFIG_PATH`. When that variable is set, the file must exist.
    pub fn from_env() -> Result<Self, DomainError> {
        Self::from_vars(|key| std::env::var(key).ok())
    }

    /// [`Self::from_env`] with the variables read through `var`.
    fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Self, DomainError> {
        let env_non_empty = |key: &str| {
            var(key)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };

        let config_path = env_non_empty("EMBER_CONFIG_PATH").map(PathBuf::from);
        let overlay = match &config_path {
            Some(path) => {
                let raw = std::fs::read_to_string(path).map_err(|e| {
                    DomainError::Internal(format!("read config {}: {e}", path.display()))
                })?;
                serde_json::from_str::<FileConfigOverlay>(&raw).map_err(|e| {
                    DomainError::InvalidInput(format!("parse config {}: {e}", path.display()))
                })?
            }
            None => FileConfigOverlay::default(),
        };

        let project_id = env_non_empty("EMBER_PROJECT_ID")
            .or_else(|| env_non_empty("FIREBASE_PROJECT_ID"))
            .or(overlay.project_id)
            .or(overlay.firebase_project_id)
            .unwrap_or_else(|| DEFAULT_PROJECT_ID.to_owned());

        let region = env_non_empty("EMBER_REGION").unwrap_or_else(|| DEFAULT_REGION.to_owned());

        // A variable with no UID in it (blank or only commas) counts as not set.
        let allowed_uids = ["EMBER_ALLOWED_UIDS", "ALLOWED_USER_UIDS"]
            .into_iter()
            .filter_map(env_non_empty)
            .map(|raw| non_blank(raw.split(',')))
            .find(|uids| !uids.is_empty())
            .unwrap_or_else(|| {
                non_blank(overlay.allowed_uids.iter().flatten().map(String::as_str))
            });

        let artifact_bucket = env_non_empty("EMBER_ARTIFACT_BUCKET").or(overlay.artifact_bucket);

        let local_data_dir = env_non_empty("EMBER_LOCAL_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_LOCAL_DATA_DIR));

        let app_check_project_number =
            env_non_empty("EMBER_APP_CHECK_PROJECT_NUMBER").or(overlay.app_check_project_number);
        let app_check_site_key =
            env_non_empty("EMBER_APP_CHECK_SITE_KEY").or(overlay.app_check_site_key);

        let firestore_emulator_host = env_non_empty("FIRESTORE_EMULATOR_HOST");
        let firebase_auth_emulator_host = env_non_empty("FIREBASE_AUTH_EMULATOR_HOST");

        let firestore_database = env_non_empty("EMBER_FIRESTORE_DATABASE")
            .or_else(|| {
                overlay
                    .firestore_database
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
            })
            .unwrap_or_else(|| DEFAULT_FIRESTORE_DATABASE.to_owned());
        validate_database_id(&firestore_database)?;

        let port = env_non_empty("EMBER_PORT")
            .or_else(|| env_non_empty("PORT"))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(DEFAULT_PORT);

        let firebase_api_key = env_non_empty("FIREBASE_API_KEY")
            .or(overlay.firebase_api_key)
            .unwrap_or_else(|| "demo-api-key".to_owned());
        let firebase_auth_domain = env_non_empty("FIREBASE_AUTH_DOMAIN")
            .or(overlay.firebase_auth_domain)
            .unwrap_or_else(|| format!("{project_id}.firebaseapp.com"));
        let firebase_storage_bucket = env_non_empty("FIREBASE_STORAGE_BUCKET")
            .or(overlay.firebase_storage_bucket)
            .unwrap_or_else(|| format!("{project_id}.appspot.com"));
        let firebase_messaging_sender_id = env_non_empty("FIREBASE_MESSAGING_SENDER_ID")
            .or(overlay.firebase_messaging_sender_id)
            .unwrap_or_else(|| "000000000000".to_owned());
        let firebase_app_id = env_non_empty("FIREBASE_APP_ID")
            .or(overlay.firebase_app_id)
            .unwrap_or_else(|| "1:000000000000:web:demo".to_owned());
        let vapid_key = env_non_empty("FIREBASE_VAPID_KEY").or(overlay.vapid_key);

        let demo_users = overlay.demo_users.unwrap_or_default();

        let enrollment = env_non_empty("EMBER_ENROLLMENT")
            .or(overlay.enrollment)
            .map(|flag| flag.parse())
            .transpose()?
            .unwrap_or_default();

        let hand_made_agents = env_non_empty("EMBER_HAND_MADE_AGENTS")
            .or(overlay.hand_made_agents)
            .map(|setting| setting.parse::<HandMadeAgents>())
            .transpose()?;

        let client_ip_from_right = env_non_empty("EMBER_CLIENT_IP_FROM_RIGHT")
            .or_else(|| {
                overlay.client_ip_from_right.map(|value| match value {
                    serde_json::Value::String(text) => text,
                    other => other.to_string(),
                })
            })
            .map(|text| text.parse::<ClientIpFromRight>())
            .transpose()?;

        let explicit_in_memory = env_non_empty("EMBER_IN_MEMORY")
            .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
        let explicit_firestore = env_non_empty("EMBER_USE_FIRESTORE")
            .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
        // A service sets `K_SERVICE`, a job `CLOUD_RUN_JOB`.
        let running_on_cloud_run =
            env_non_empty("K_SERVICE").is_some() || env_non_empty("CLOUD_RUN_JOB").is_some();

        let use_in_memory_repo = explicit_in_memory
            || (!explicit_firestore && !running_on_cloud_run && firestore_emulator_host.is_none());

        let projects_enabled = env_non_empty("EMBER_PROJECTS").is_some_and(|v| v == "on");

        Ok(Self {
            project_id,
            region,
            allowed_uids,
            artifact_bucket,
            local_data_dir,
            config_path,
            app_check_project_number,
            app_check_site_key,
            firestore_emulator_host,
            firestore_database,
            firebase_auth_emulator_host,
            port,
            firebase_api_key,
            firebase_auth_domain,
            firebase_storage_bucket,
            firebase_messaging_sender_id,
            firebase_app_id,
            vapid_key,
            demo_users,
            use_in_memory_repo,
            projects_enabled,
            enrollment,
            client_ip_from_right,
            hand_made_agents,
        })
    }

    /// Builds the browser-safe [`ClientConfig`] served by `/api/config`.
    pub fn client_config(&self) -> ClientConfig {
        ClientConfig {
            firebase_api_key: self.firebase_api_key.clone(),
            firebase_auth_domain: self.firebase_auth_domain.clone(),
            firebase_project_id: self.project_id.clone(),
            firebase_storage_bucket: self.firebase_storage_bucket.clone(),
            firebase_messaging_sender_id: self.firebase_messaging_sender_id.clone(),
            firebase_app_id: self.firebase_app_id.clone(),
            vapid_key: self.vapid_key.clone(),
            app_check_site_key: self.app_check_site_key.clone(),
            auth_emulator_url: self
                .firebase_auth_emulator_host
                .as_deref()
                .map(format_emulator_url),
            firestore_emulator_host: self.firestore_emulator_host.clone(),
            firestore_database: self.firestore_database.clone(),
            demo_users: self.demo_users.clone(),
        }
    }

    /// The database that a command of the hub binary works on: that of the
    /// server. Refuses the in-memory repository, where every check would
    /// succeed.
    pub async fn build_command_repo(&self) -> Result<FirestoreRepository, DomainError> {
        crate::install_crypto_provider();
        if self.use_in_memory_repo {
            return Err(DomainError::InvalidInput(
                "no database: run with the settings of the server, or set EMBER_USE_FIRESTORE=1"
                    .into(),
            ));
        }
        FirestoreRepository::connect(
            self.project_id.clone(),
            &self.firestore_database,
            self.firestore_emulator_host.as_deref(),
        )
        .await
    }

    /// The stores that `hub projects backfill` works on: those of the server.
    pub async fn build_backfill(
        &self,
    ) -> Result<(Arc<dyn ProjectStore>, Arc<dyn FileBackfill>), DomainError> {
        let store = self.build_command_repo().await?;
        let files: Arc<dyn FileBackfill> = match &self.artifact_bucket {
            Some(bucket) => Arc::new(GcsArtifactStore::new(bucket.clone())),
            None => Arc::new(LocalArtifactStore::new(&self.local_data_dir)),
        };
        Ok((Arc::new(store), files))
    }

    /// Assembles concrete `Repository`, `ArtifactStore`, `PushNotifier`, `HumanAuth`,
    /// `AgentAuth`, and `ClientConfig` instances for this runtime configuration.
    pub async fn build_infra(&self) -> Result<EmberInfra, DomainError> {
        crate::install_crypto_provider();
        let repo: Arc<dyn Repository> = if self.use_in_memory_repo {
            info!("Using InMemoryRepository");
            Arc::new(InMemoryRepository::new())
        } else {
            info!(
                project_id = %self.project_id,
                database = %self.firestore_database,
                emulator = ?self.firestore_emulator_host,
                "Connecting FirestoreRepository"
            );
            Arc::new(
                FirestoreRepository::connect(
                    self.project_id.clone(),
                    &self.firestore_database,
                    self.firestore_emulator_host.as_deref(),
                )
                .await?,
            )
        };

        check_hand_made(self.enrollment, self.hand_made_agents)?;
        check_client_ip(self.enrollment, self.client_ip_from_right)?;
        check_agent_keys(self.enrollment, repo.as_ref()).await?;

        let artifacts: Arc<dyn ArtifactStore> = match &self.artifact_bucket {
            Some(bucket) => {
                info!(%bucket, "Using GcsArtifactStore");
                Arc::new(GcsArtifactStore::new(bucket.clone()))
            }
            None => {
                info!(dir = %self.local_data_dir.display(), "Using LocalArtifactStore");
                Arc::new(LocalArtifactStore::new(&self.local_data_dir))
            }
        };

        let emulator_auth = self.firebase_auth_emulator_host.is_some();
        let push: Arc<dyn PushNotifier> = if self.use_in_memory_repo || emulator_auth {
            info!("Using RecordingNotifier");
            Arc::new(RecordingNotifier::new())
        } else {
            info!(project_id = %self.project_id, "Using FcmNotifier");
            Arc::new(FcmNotifier::new(self.project_id.clone(), Arc::clone(&repo)))
        };

        let human_auth =
            HumanAuth::new(self.project_id.clone(), &self.allowed_uids, emulator_auth)?;
        let agent_auth = AgentAuth::new();
        let client_config = self.client_config();

        Ok(EmberInfra {
            config: self.clone(),
            repo,
            artifacts,
            push,
            human_auth,
            agent_auth,
            client_config,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cloud_run_job_uses_firestore_like_a_service() {
        for name in ["K_SERVICE", "CLOUD_RUN_JOB"] {
            let cfg = EmberRuntimeConfig::from_vars(vars(&[(name, "hub")])).expect("config");
            assert!(!cfg.use_in_memory_repo, "{name}");
        }
    }

    #[test]
    fn default_client_config_uses_project_id() {
        let cfg = EmberRuntimeConfig {
            project_id: "demo-ember".into(),
            region: "asia-east1".into(),
            allowed_uids: vec!["uid-1".into()],
            artifact_bucket: None,
            local_data_dir: PathBuf::from(".ember-data"),
            config_path: None,
            app_check_project_number: None,
            app_check_site_key: None,
            firestore_emulator_host: Some("127.0.0.1:8080".into()),
            firestore_database: "(default)".into(),
            firebase_auth_emulator_host: Some("127.0.0.1:9099".into()),
            port: 8080,
            firebase_api_key: "key".into(),
            firebase_auth_domain: "demo-ember.firebaseapp.com".into(),
            firebase_storage_bucket: "demo-ember.appspot.com".into(),
            firebase_messaging_sender_id: "123".into(),
            firebase_app_id: "1:123:web:abc".into(),
            vapid_key: None,
            demo_users: Vec::new(),
            use_in_memory_repo: true,
            projects_enabled: false,
            enrollment: Enrollment::Off,
            client_ip_from_right: None,
            hand_made_agents: None,
        };

        let client = cfg.client_config();
        assert_eq!(client.firebase_project_id, "demo-ember");
        assert_eq!(
            client.auth_emulator_url.as_deref(),
            Some("http://127.0.0.1:9099")
        );
        assert_eq!(
            client.firestore_emulator_host.as_deref(),
            Some("127.0.0.1:8080")
        );
    }

    #[tokio::test]
    async fn build_infra_assembles_in_memory_stack() {
        let cfg = EmberRuntimeConfig {
            project_id: "demo-ember".into(),
            region: "asia-east1".into(),
            allowed_uids: vec!["uid-1".into()],
            artifact_bucket: None,
            local_data_dir: std::env::temp_dir().join("ember-cfg-test"),
            config_path: None,
            app_check_project_number: None,
            app_check_site_key: None,
            firestore_emulator_host: None,
            firestore_database: "(default)".into(),
            firebase_auth_emulator_host: Some("127.0.0.1:9099".into()),
            port: 8080,
            firebase_api_key: "key".into(),
            firebase_auth_domain: "demo-ember.firebaseapp.com".into(),
            firebase_storage_bucket: "demo-ember.appspot.com".into(),
            firebase_messaging_sender_id: "123".into(),
            firebase_app_id: "1:123:web:abc".into(),
            vapid_key: None,
            demo_users: Vec::new(),
            use_in_memory_repo: true,
            projects_enabled: false,
            enrollment: Enrollment::Off,
            client_ip_from_right: None,
            hand_made_agents: None,
        };

        let infra = cfg.build_infra().await.expect("build infra");
        assert_eq!(infra.client_config.firebase_project_id, "demo-ember");
        assert!(infra.repo.list_agents().await.unwrap().is_empty());
    }

    fn in_memory_config(project_id: &str, auth_emulator_host: Option<&str>) -> EmberRuntimeConfig {
        EmberRuntimeConfig {
            project_id: project_id.into(),
            region: "asia-east1".into(),
            allowed_uids: vec!["uid-1".into()],
            artifact_bucket: None,
            local_data_dir: std::env::temp_dir().join("ember-cfg-test"),
            config_path: None,
            app_check_project_number: None,
            app_check_site_key: None,
            firestore_emulator_host: None,
            firestore_database: "(default)".into(),
            firebase_auth_emulator_host: auth_emulator_host.map(Into::into),
            port: 8080,
            firebase_api_key: "key".into(),
            firebase_auth_domain: format!("{project_id}.firebaseapp.com"),
            firebase_storage_bucket: format!("{project_id}.appspot.com"),
            firebase_messaging_sender_id: "123".into(),
            firebase_app_id: "1:123:web:abc".into(),
            vapid_key: None,
            demo_users: Vec::new(),
            use_in_memory_repo: true,
            projects_enabled: false,
            enrollment: Enrollment::Off,
            client_ip_from_right: None,
            hand_made_agents: None,
        }
    }

    #[tokio::test]
    async fn startup_fails_when_emulator_is_set_for_a_non_demo_project() {
        let err = in_memory_config("ember-prod", Some("127.0.0.1:9099"))
            .build_infra()
            .await
            .err()
            .expect("startup must fail");
        assert!(err.to_string().contains("demo-"), "unclear error: {err}");
    }

    #[tokio::test]
    async fn startup_succeeds_for_a_non_demo_project_without_emulator() {
        in_memory_config("ember-prod", None)
            .build_infra()
            .await
            .expect("production project starts without the emulator");
    }

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |key| map.get(key).cloned()
    }

    /// Writes `contents` to a new config file and returns its path.
    fn config_file(contents: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("ember-cfg-{}.json", uuid::Uuid::new_v4()));
        std::fs::write(&path, contents).expect("write config file");
        path
    }

    #[test]
    fn config_file_values_are_read() {
        let path = config_file(r#"{"project_id":"from-file","allowed_uids":["uid-a","uid-b"]}"#);
        let cfg =
            EmberRuntimeConfig::from_vars(vars(&[("EMBER_CONFIG_PATH", path.to_str().unwrap())]))
                .expect("load config");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(cfg.project_id, "from-file");
        assert_eq!(cfg.allowed_uids, ["uid-a", "uid-b"]);
    }

    #[test]
    fn config_file_with_bad_json_is_an_error() {
        let path = config_file("{not json");
        let result =
            EmberRuntimeConfig::from_vars(vars(&[("EMBER_CONFIG_PATH", path.to_str().unwrap())]));
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(result, Err(DomainError::InvalidInput(_))));
    }

    #[test]
    fn missing_config_file_stops_startup() {
        let path = std::env::temp_dir().join(format!("ember-none-{}.json", uuid::Uuid::new_v4()));
        let err =
            EmberRuntimeConfig::from_vars(vars(&[("EMBER_CONFIG_PATH", path.to_str().unwrap())]))
                .expect_err("a configured file that does not exist must be an error");
        assert!(
            err.to_string().contains(path.to_str().unwrap()),
            "unclear error: {err}"
        );
    }

    #[test]
    fn blank_allowlist_means_no_allowlist() {
        for raw in ["", "   ", ",", " , ,"] {
            let cfg = EmberRuntimeConfig::from_vars(vars(&[("EMBER_ALLOWED_UIDS", raw)]))
                .expect("load config");
            assert!(cfg.allowed_uids.is_empty(), "{raw:?}");
        }

        let path = config_file(r#"{"allowed_uids":["", "  ", " uid-a "]}"#);
        let cfg =
            EmberRuntimeConfig::from_vars(vars(&[("EMBER_CONFIG_PATH", path.to_str().unwrap())]))
                .expect("load config");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(cfg.allowed_uids, ["uid-a"]);
    }

    #[test]
    fn blank_allowlist_variable_does_not_hide_the_next_source() {
        let path = config_file(r#"{"allowed_uids":["uid-file"]}"#);
        let file = path.to_str().unwrap();
        let cfg = EmberRuntimeConfig::from_vars(vars(&[
            ("EMBER_CONFIG_PATH", file),
            ("EMBER_ALLOWED_UIDS", " , "),
        ]))
        .expect("load config");
        assert_eq!(cfg.allowed_uids, ["uid-file"]);

        let cfg = EmberRuntimeConfig::from_vars(vars(&[
            ("EMBER_CONFIG_PATH", file),
            ("EMBER_ALLOWED_UIDS", ","),
            ("ALLOWED_USER_UIDS", "uid-legacy"),
        ]))
        .expect("load config");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(cfg.allowed_uids, ["uid-legacy"]);
    }

    #[test]
    fn client_config_does_not_carry_the_allowlist() {
        let json =
            serde_json::to_string(&in_memory_config("demo-ember", None).client_config()).unwrap();
        assert!(!json.contains("allowed_uids"), "{json}");
        assert!(!json.contains("uid-1"), "{json}");
    }

    fn database_from(pairs: &[(&str, &str)]) -> Result<String, DomainError> {
        EmberRuntimeConfig::from_vars(vars(pairs)).map(|cfg| cfg.firestore_database)
    }

    #[test]
    fn firestore_database_defaults_and_is_read_from_env_and_file() {
        assert_eq!(database_from(&[]).unwrap(), "(default)");
        assert_eq!(
            database_from(&[("EMBER_FIRESTORE_DATABASE", " named-db ")]).unwrap(),
            "named-db"
        );

        let path = config_file(r#"{"firestore_database":"file-db"}"#);
        let file = ("EMBER_CONFIG_PATH", path.to_str().unwrap());
        assert_eq!(database_from(&[file]).unwrap(), "file-db");
        for blank in ["", "   "] {
            let got = database_from(&[file, ("EMBER_FIRESTORE_DATABASE", blank)]);
            assert_eq!(got.unwrap(), "file-db", "{blank:?}");
        }
        let got = database_from(&[file, ("EMBER_FIRESTORE_DATABASE", "env-db")]);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(got.unwrap(), "env-db");

        let path = config_file(r#"{"firestore_database":"  "}"#);
        let got = database_from(&[("EMBER_CONFIG_PATH", path.to_str().unwrap())]);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(got.unwrap(), "(default)");
    }

    #[test]
    fn valid_firestore_database_ids_are_accepted() {
        let longest = "a".repeat(63);
        for id in [
            "(default)",
            "abcd",
            "named-db",
            "db-2",
            "a--1",
            longest.as_str(),
        ] {
            let got = database_from(&[("EMBER_FIRESTORE_DATABASE", id)]);
            assert_eq!(got.ok().as_deref(), Some(id));
        }
    }

    #[test]
    fn invalid_firestore_database_ids_stop_startup() {
        let too_long = "a".repeat(64);
        for id in [
            "abc",
            too_long.as_str(),
            "Named-db",
            "1abc",
            "-abc",
            "abcd-",
            "ab_cd",
            "ab/cd",
            "ab cd",
            "資料庫名稱",
            "(Default)",
            "f47ac10b-58cc-0372-8567-0e02b2c3d479",
        ] {
            let err = database_from(&[("EMBER_FIRESTORE_DATABASE", id)])
                .expect_err(&format!("{id:?} must be rejected"));
            let message = err.to_string();
            assert!(message.contains(&format!("{id:?}")), "{message}");
            assert!(message.contains("4-63"), "{message}");
        }

        let path = config_file(r#"{"firestore_database":"Bad_Name"}"#);
        let got = database_from(&[("EMBER_CONFIG_PATH", path.to_str().unwrap())]);
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(got, Err(DomainError::InvalidInput(_))), "{got:?}");
    }

    #[test]
    fn client_config_carries_the_firestore_database() {
        let mut cfg = in_memory_config("demo-ember", None);
        cfg.firestore_database = "named-db".into();
        assert_eq!(cfg.client_config().firestore_database, "named-db");
    }

    #[test]
    fn projects_are_off_unless_the_variable_says_on() {
        let flag = |value: Option<&str>| {
            let set: Vec<_> = value.map(|v| ("EMBER_PROJECTS", v)).into_iter().collect();
            EmberRuntimeConfig::from_vars(vars(&set))
                .unwrap()
                .projects_enabled
        };
        assert!(flag(Some("on")));
        for value in [None, Some("off"), Some(""), Some("yes"), Some("1")] {
            assert!(!flag(value), "{value:?}");
        }
    }
}

#[cfg(test)]
mod enrollment_tests {
    use super::*;
    use crate::repo::Repository;

    fn flag(pairs: &[(&str, &str)]) -> Result<Enrollment, DomainError> {
        EmberRuntimeConfig::from_vars(|name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        })
        .map(|config| config.enrollment)
    }

    #[test]
    fn the_flag_is_off_unless_the_variable_or_the_file_says_otherwise() {
        assert_eq!(flag(&[]).unwrap(), Enrollment::Off);
        assert_eq!(flag(&[("EMBER_ENROLLMENT", " ")]).unwrap(), Enrollment::Off);
        assert_eq!(
            flag(&[("EMBER_ENROLLMENT", "paused")]).unwrap(),
            Enrollment::Paused
        );
        let path = std::env::temp_dir().join(format!("ember-flag-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"enrollment":"on"}"#).unwrap();
        let file = ("EMBER_CONFIG_PATH", path.to_str().unwrap());
        assert_eq!(flag(&[file]).unwrap(), Enrollment::On);
        assert_eq!(
            flag(&[file, ("EMBER_ENROLLMENT", "off")]).unwrap(),
            Enrollment::Off
        );
        std::fs::write(&path, r#"{"enrollment":"yes"}"#).unwrap();
        for bad in [flag(&[file]), flag(&[("EMBER_ENROLLMENT", "enabled")])] {
            let message = bad.unwrap_err().to_string();
            assert!(message.contains("EMBER_ENROLLMENT"), "{message}");
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[tokio::test]
    async fn on_needs_the_mark_and_paused_does_not() {
        let repo = InMemoryRepository::new();
        repo.set_agent_keys_mark(None).await.unwrap();
        for enrollment in [Enrollment::Off, Enrollment::Paused] {
            check_agent_keys(enrollment, &repo).await.unwrap();
        }
        let message = check_agent_keys(Enrollment::On, &repo)
            .await
            .unwrap_err()
            .to_string();
        assert!(message.contains("backfill-keys"), "{message}");
        repo.set_agent_keys_mark(Some(chrono::Utc::now()))
            .await
            .unwrap();
        check_agent_keys(Enrollment::On, &repo).await.unwrap();
    }

    #[test]
    fn the_position_of_the_caller_is_a_number_or_off() {
        let read = |value: &str| {
            EmberRuntimeConfig::from_vars(|key| {
                (key == "EMBER_CLIENT_IP_FROM_RIGHT").then(|| value.to_owned())
            })
            .map(|config| config.client_ip_from_right)
        };
        assert_eq!(read("off").unwrap(), Some(ClientIpFromRight::Off));
        assert_eq!(read("2").unwrap(), Some(ClientIpFromRight::Position(2)));
        assert_eq!(read("").unwrap(), None);
        for value in ["0", "-1", "OFF", "1.5", "first"] {
            let error = read(value).unwrap_err().to_string();
            assert!(error.contains("EMBER_CLIENT_IP_FROM_RIGHT"), "{error}");
        }
        let path = std::env::temp_dir().join(format!("ember-ip-{}.json", std::process::id()));
        for json in [
            r#"{"client_ip_from_right":3}"#,
            r#"{"client_ip_from_right":"3"}"#,
        ] {
            std::fs::write(&path, json).unwrap();
            let config = EmberRuntimeConfig::from_vars(|key| {
                (key == "EMBER_CONFIG_PATH").then(|| path.display().to_string())
            })
            .unwrap();
            assert_eq!(
                config.client_ip_from_right,
                Some(ClientIpFromRight::Position(3))
            );
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[tokio::test]
    async fn enrollment_on_needs_the_position_of_the_caller() {
        for (flag, setting, starts) in [
            (Enrollment::On, None, false),
            (Enrollment::On, Some(ClientIpFromRight::Off), true),
            (Enrollment::On, Some(ClientIpFromRight::Position(1)), true),
            (Enrollment::Paused, None, true),
            (Enrollment::Off, None, true),
        ] {
            let config = EmberRuntimeConfig {
                enrollment: flag,
                client_ip_from_right: setting,
                hand_made_agents: Some(HandMadeAgents::On),
                ..EmberRuntimeConfig::from_vars(|_| None).unwrap()
            };
            let built = config.build_infra().await;
            assert_eq!(built.is_ok(), starts, "{flag:?} {setting:?}");
            if let Err(error) = built {
                let error = error.to_string();
                assert!(error.contains("EMBER_CLIENT_IP_FROM_RIGHT"), "{error}");
            }
        }
    }

    #[test]
    fn hand_made_agents_is_on_or_off() {
        let read = |value: &str| {
            EmberRuntimeConfig::from_vars(|key| {
                (key == "EMBER_HAND_MADE_AGENTS").then(|| value.to_owned())
            })
            .map(|config| config.hand_made_agents)
        };
        assert_eq!(read("on").unwrap(), Some(HandMadeAgents::On));
        assert_eq!(read("off").unwrap(), Some(HandMadeAgents::Off));
        assert_eq!(read("").unwrap(), None);
        for value in ["OFF", "false", "0"] {
            let error = read(value).unwrap_err().to_string();
            assert!(error.contains("EMBER_HAND_MADE_AGENTS"), "{error}");
        }
        let path = std::env::temp_dir().join(format!("ember-hand-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"hand_made_agents":"off"}"#).unwrap();
        let config = EmberRuntimeConfig::from_vars(|key| {
            (key == "EMBER_CONFIG_PATH").then(|| path.display().to_string())
        })
        .unwrap();
        assert_eq!(config.hand_made_agents, Some(HandMadeAgents::Off));
        std::fs::remove_file(&path).unwrap();
    }

    /// The start table of agent enrollment section 14.4.
    #[tokio::test]
    async fn the_server_starts_only_with_a_way_to_connect_an_agent() {
        use Enrollment::{Off as Disabled, On as Enabled, Paused};
        use HandMadeAgents::{Off, On};
        let position = Some(ClientIpFromRight::Off);
        for (flag, hand_made, position, starts) in [
            (Disabled, None, None, true),
            (Disabled, Some(On), None, true),
            (Disabled, Some(Off), None, false),
            (Disabled, Some(Off), position, false),
            (Paused, None, None, false),
            (Paused, Some(On), None, true),
            (Paused, Some(Off), None, true),
            (Enabled, None, position, false),
            (Enabled, Some(On), None, false),
            (Enabled, Some(Off), None, false),
            (Enabled, Some(On), position, true),
            (Enabled, Some(Off), position, true),
        ] {
            let config = EmberRuntimeConfig {
                enrollment: flag,
                client_ip_from_right: position,
                hand_made_agents: hand_made,
                ..EmberRuntimeConfig::from_vars(|_| None).unwrap()
            };
            let built = config.build_infra().await;
            assert_eq!(built.is_ok(), starts, "{flag:?} {hand_made:?} {position:?}");
            if let Err(error) = built {
                let error = error.to_string();
                assert!(
                    error.contains("EMBER_HAND_MADE_AGENTS")
                        || error.contains("EMBER_CLIENT_IP_FROM_RIGHT"),
                    "{error}"
                );
            }
        }
    }
}
