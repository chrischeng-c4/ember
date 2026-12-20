use std::path::Path;

use ember_domain::{
    AgentMe, ArtifactMeta, MemoryEntry, Message, PollResponse, ProjectStatus, ProjectSummary, Task,
};
use serde::Serialize;

use crate::error::CliError;

pub fn to_json<T: Serialize + ?Sized>(value: &T) -> Result<String, CliError> {
    Ok(serde_json::to_string_pretty(value)?)
}

pub fn format_init(path: &Path, url: &str, json: bool) -> Result<String, CliError> {
    if json {
        #[derive(Serialize)]
        struct InitOutput<'a> {
            config_path: String,
            url: &'a str,
            status: &'static str,
        }
        return to_json(&InitOutput {
            config_path: path.display().to_string(),
            url,
            status: "saved",
        });
    }
    Ok(format!(
        "Saved Ember config for {url} to {}",
        path.display()
    ))
}

fn project_line(project: &ProjectSummary) -> String {
    let status = match project.status {
        ProjectStatus::Active => "active",
        ProjectStatus::Archived => "archived",
    };
    format!("Project: {} ({}), {status}", project.name, project.slug)
}

pub fn format_agent_profile(me: &AgentMe, json: bool) -> Result<String, CliError> {
    if json {
        return to_json(me);
    }
    let agent = &me.agent;
    let mut lines = vec![
        format!("Agent: {} ({})", agent.name, agent.slug),
        format!("ID: {}", agent.id),
        format!("Status: {:?}", agent.status),
        format!("Key Prefix: {}", agent.key_prefix),
    ];
    if !agent.description.is_empty() {
        lines.push(format!("Description: {}", agent.description));
    }
    if !agent.capabilities.is_empty() {
        lines.push(format!("Capabilities: {}", agent.capabilities.join(", ")));
    }
    lines.extend(me.project.as_ref().map(project_line));
    Ok(lines.join("\n"))
}

pub fn format_poll(poll: &PollResponse, json: bool) -> Result<String, CliError> {
    if json {
        return to_json(poll);
    }
    let mut lines = vec![
        format!("Agent: {} ({})", poll.agent.name, poll.agent.id),
        format!("Server time: {}", poll.server_time.to_rfc3339()),
        format!("Tasks: {}", poll.tasks.len()),
    ];
    if let Some(project) = &poll.project {
        lines.insert(1, project_line(project));
    }
    for task in &poll.tasks {
        lines.push(format!(
            "  - [{}] {:?} ({}/{}) {}",
            task.id, task.status, task.step_count, task.max_steps, task.title
        ));
    }
    lines.push(format!("Unread mentions: {}", poll.unread_mentions.len()));
    for msg in &poll.unread_mentions {
        lines.push(format!(
            "  - [thread {}] {}: {}",
            msg.thread_id, msg.author_name, msg.content
        ));
    }
    Ok(lines.join("\n"))
}

pub fn format_task(task: &Task, json: bool) -> Result<String, CliError> {
    if json {
        return to_json(task);
    }
    let mut lines = vec![
        format!("Task: {} — {}", task.id, task.title),
        format!("Status: {:?}", task.status),
        format!("Steps: {}/{}", task.step_count, task.max_steps),
        format!("Thread: {}", task.thread_id),
    ];
    if let Some(summary) = &task.result_summary {
        lines.push(format!("Result: {summary}"));
    }
    if let Some(err) = &task.error_msg {
        lines.push(format!("Error: {err}"));
    }
    if let Some(approval) = &task.approval_request {
        lines.push(format!(
            "Approval requested [{}]: {}",
            approval.action_type, approval.summary
        ));
    }
    Ok(lines.join("\n"))
}

pub fn format_message(msg: &Message, json: bool) -> Result<String, CliError> {
    if json {
        return to_json(msg);
    }
    let mut lines = vec![
        format!("Message: {}", msg.id),
        format!("Thread: {}", msg.thread_id),
        format!("Author: {} ({:?})", msg.author_name, msg.role),
        format!("Content: {}", msg.content),
    ];
    if !msg.attachments.is_empty() {
        lines.push(format!("Attachments: {}", msg.attachments.len()));
    }
    Ok(lines.join("\n"))
}

pub fn format_artifact(artifact: &ArtifactMeta, json: bool) -> Result<String, CliError> {
    if json {
        return to_json(artifact);
    }
    Ok(format!(
        "Uploaded artifact {} ({}, {}, {} bytes)",
        artifact.id, artifact.filename, artifact.content_type, artifact.size_bytes
    ))
}

pub fn format_download(
    artifact_id: &str,
    output: &Path,
    bytes_written: usize,
    json: bool,
) -> Result<String, CliError> {
    if json {
        #[derive(Serialize)]
        struct DownloadOutput<'a> {
            artifact_id: &'a str,
            output: String,
            bytes: usize,
        }
        return to_json(&DownloadOutput {
            artifact_id,
            output: output.display().to_string(),
            bytes: bytes_written,
        });
    }
    Ok(format!(
        "Downloaded artifact {artifact_id} ({bytes_written} bytes) to {}",
        output.display()
    ))
}

pub fn format_memories(entries: &[MemoryEntry], json: bool) -> Result<String, CliError> {
    if json {
        return to_json(entries);
    }
    if entries.is_empty() {
        return Ok("No memories found.".into());
    }
    let mut lines = Vec::with_capacity(entries.len());
    for entry in entries {
        let tags = if entry.tags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", entry.tags.join(", "))
        };
        lines.push(format!(
            "- [{}] ({}) {}{}: {}",
            entry.id,
            entry.scope.as_scope_key(),
            entry.title,
            tags,
            entry.summary
        ));
    }
    Ok(lines.join("\n"))
}

pub fn format_memory(entry: &MemoryEntry, json: bool) -> Result<String, CliError> {
    if json {
        return to_json(entry);
    }
    Ok(format!(
        "Saved memory {} ({}): {}",
        entry.id,
        entry.scope.as_scope_key(),
        entry.title
    ))
}
