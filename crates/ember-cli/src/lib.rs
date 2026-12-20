pub mod cli;
pub mod client;
pub mod config;
pub mod error;
pub mod output;

use std::fs;
use std::path::Path;

use ember_domain::{
    ArtifactMeta, AskApprovalRequest, AttachmentRef, CheckpointTaskRequest, ClaimTaskRequest,
    CompleteTaskRequest, FailTaskRequest, MemoryQuery, MemoryScope, PostMessageRequest,
    PutMemoryRequest,
};

use crate::cli::{Cli, Commands, MemoryCommands};
use crate::client::{EmberClient, guess_content_type};
use crate::config::{
    EmberConfig, normalize_url, resolve_config_path, resolve_credentials, save_config,
};
use crate::error::CliError;

/// Executes a parsed [`Cli`] command and returns the formatted stdout string.
pub async fn run(cli: Cli) -> Result<String, CliError> {
    if let Commands::Init = cli.command {
        let url = cli.url.ok_or_else(|| {
            CliError::InvalidInput("--url (or EMBER_URL) is required for `ember init`".into())
        })?;
        let api_key = cli.api_key.ok_or_else(|| {
            CliError::InvalidInput(
                "--api-key (or EMBER_API_KEY) is required for `ember init`".into(),
            )
        })?;
        let normalized_url = normalize_url(&url)?;
        let config_path = resolve_config_path(cli.config.as_deref())?;
        save_config(
            &config_path,
            &EmberConfig {
                url: normalized_url.clone(),
                api_key,
            },
        )?;
        return output::format_init(&config_path, &normalized_url, cli.json);
    }

    let creds = resolve_credentials(
        cli.url.as_deref(),
        cli.api_key.as_deref(),
        cli.config.as_deref(),
    )?;
    let client = EmberClient::new(creds.url, creds.api_key)?;
    let json = cli.json;

    match cli.command {
        Commands::Init => unreachable!("handled above"),
        Commands::Whoami => {
            let profile = client.whoami().await?;
            output::format_agent_profile(&profile, json)
        }
        Commands::Poll => {
            let poll = client.poll().await?;
            output::format_poll(&poll, json)
        }
        Commands::Claim {
            task_id,
            lease_secs,
        } => {
            let task = client
                .claim(&task_id, &ClaimTaskRequest { lease_secs })
                .await?;
            output::format_task(&task, json)
        }
        Commands::Checkpoint {
            task_id,
            state,
            message,
            lease_secs,
        } => {
            let checkpoint_state = match state {
                Some(raw) => Some(parse_json_value(&raw, "--state")?),
                None => None,
            };
            let task = client
                .checkpoint(
                    &task_id,
                    &CheckpointTaskRequest {
                        checkpoint_state,
                        progress_message: message,
                        lease_secs,
                    },
                )
                .await?;
            output::format_task(&task, json)
        }
        Commands::AskApproval {
            task_id,
            summary,
            action_type,
            payload,
            payload_file,
        } => {
            let parsed_payload = match (payload, payload_file) {
                (Some(raw), None) => Some(parse_json_value(&raw, "--payload")?),
                (None, Some(path)) => {
                    let raw = fs::read_to_string(&path)?;
                    Some(parse_json_value(&raw, "--payload-file")?)
                }
                (None, None) => None,
                (Some(_), Some(_)) => {
                    return Err(CliError::InvalidInput(
                        "--payload and --payload-file are mutually exclusive".into(),
                    ));
                }
            };
            let task = client
                .ask_approval(
                    &task_id,
                    &AskApprovalRequest {
                        summary,
                        action_type,
                        payload: parsed_payload,
                    },
                )
                .await?;
            output::format_task(&task, json)
        }
        Commands::Complete {
            task_id,
            summary,
            post_to_thread,
            attach,
        } => {
            let mut artifact_ids = Vec::with_capacity(attach.len());
            for path in &attach {
                let meta = upload_local_file(&client, path, None).await?;
                artifact_ids.push(meta.id);
            }
            let task = client
                .complete(
                    &task_id,
                    &CompleteTaskRequest {
                        result_summary: summary,
                        artifact_ids,
                    },
                    post_to_thread,
                )
                .await?;
            output::format_task(&task, json)
        }
        Commands::Fail { task_id, error } => {
            let task = client
                .fail(&task_id, &FailTaskRequest { error_msg: error })
                .await?;
            output::format_task(&task, json)
        }
        Commands::Reply {
            thread_id,
            message,
            task_id,
            attach,
        } => {
            let mut attachments = Vec::with_capacity(attach.len());
            for path in &attach {
                let meta = upload_local_file(&client, path, None).await?;
                attachments.push(AttachmentRef {
                    artifact_id: meta.id,
                    filename: meta.filename,
                    content_type: meta.content_type,
                    size_bytes: meta.size_bytes,
                    gcs_uri: meta.gcs_uri,
                });
            }
            let posted = client
                .post_message(
                    &thread_id,
                    &PostMessageRequest {
                        content: message,
                        attachments,
                        task_id,
                        dispatch_task: None,
                    },
                )
                .await?;
            output::format_message(&posted, json)
        }
        Commands::Upload { file, content_type } => {
            let meta = upload_local_file(&client, &file, content_type.as_deref()).await?;
            output::format_artifact(&meta, json)
        }
        Commands::Download {
            artifact_id,
            output: out_path,
        } => {
            let bytes = client.download_artifact(&artifact_id).await?;
            if let Some(parent) = out_path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            fs::write(&out_path, &bytes)?;
            output::format_download(&artifact_id, &out_path, bytes.len(), json)
        }
        Commands::Memory { command } => match command {
            MemoryCommands::List { scope, tag, limit } => {
                let scope = parse_optional_scope(scope.as_deref())?;
                let entries = client
                    .list_memories(&MemoryQuery {
                        scope,
                        q: None,
                        tag,
                        limit,
                    })
                    .await?;
                output::format_memories(&entries, json)
            }
            MemoryCommands::Search {
                query,
                scope,
                tag,
                limit,
            } => {
                let scope = parse_optional_scope(scope.as_deref())?;
                let entries = client
                    .list_memories(&MemoryQuery {
                        scope,
                        q: Some(query),
                        tag,
                        limit,
                    })
                    .await?;
                output::format_memories(&entries, json)
            }
            MemoryCommands::Put {
                title,
                summary,
                scope,
                tags,
                thread_id,
            } => {
                let parsed_scope = parse_scope(&scope)?;
                let entry = client
                    .put_memory(&PutMemoryRequest {
                        project_id: None,
                        id: None,
                        scope: parsed_scope,
                        title,
                        summary,
                        tags,
                        source_thread_id: thread_id,
                        embedding: None,
                    })
                    .await?;
                output::format_memory(&entry, json)
            }
        },
    }
}

async fn upload_local_file(
    client: &EmberClient,
    path: &Path,
    explicit_content_type: Option<&str>,
) -> Result<ArtifactMeta, CliError> {
    let bytes = fs::read(path)?;
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| {
            CliError::InvalidInput(format!("cannot extract filename from {}", path.display()))
        })?;
    let content_type = explicit_content_type.unwrap_or_else(|| guess_content_type(path));
    client.upload_artifact(filename, content_type, bytes).await
}

fn parse_json_value(raw: &str, flag_name: &str) -> Result<serde_json::Value, CliError> {
    serde_json::from_str(raw)
        .map_err(|err| CliError::InvalidInput(format!("invalid JSON for {flag_name}: {err}")))
}

fn parse_scope(raw: &str) -> Result<MemoryScope, CliError> {
    MemoryScope::from_scope_key(raw)
        .map_err(|err| CliError::InvalidInput(format!("invalid --scope '{raw}': {err}")))
}

fn parse_optional_scope(raw: Option<&str>) -> Result<Option<MemoryScope>, CliError> {
    raw.map(parse_scope).transpose()
}
