use std::path::PathBuf;

use clap::{Parser, Subcommand};

/// Ember Agent CLI — interact with an Ember hub as an authenticated agent.
#[derive(Debug, Parser)]
#[command(name = "ember", version, about = "CLI for Ember autonomous agents")]
pub struct Cli {
    /// Ember hub base URL (e.g. https://ember.example.com).
    #[arg(long, env = "EMBER_URL", global = true)]
    pub url: Option<String>,

    /// Agent API key (e.g. emb_...).
    #[arg(long, env = "EMBER_API_KEY", hide_env_values = true, global = true)]
    pub api_key: Option<String>,

    /// Path to configuration file (default: ~/.config/ember/config.json).
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    /// Emit machine-readable JSON output on stdout.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Save Ember hub URL and API key to the local config file.
    Init,

    /// Print the authenticated agent's profile.
    Whoami,

    /// Poll for queued/running tasks and unread mentions.
    Poll,

    /// Claim (or renew the lease on) a task.
    Claim {
        /// Task ID to claim.
        task_id: String,

        /// Lease duration in seconds.
        #[arg(long)]
        lease_secs: Option<u64>,
    },

    /// Record a checkpoint on a running task.
    Checkpoint {
        /// Task ID to checkpoint.
        task_id: String,

        /// JSON string representing checkpoint state.
        #[arg(long)]
        state: Option<String>,

        /// Human-readable progress message.
        #[arg(long)]
        message: Option<String>,

        /// Optional lease renewal duration in seconds.
        #[arg(long)]
        lease_secs: Option<u64>,
    },

    /// Pause a running task and request human approval.
    AskApproval {
        /// Task ID requesting approval.
        task_id: String,

        /// Summary of the action requiring approval.
        #[arg(long)]
        summary: String,

        /// Machine-readable action type (e.g. "deploy", "shell").
        #[arg(long, default_value = "generic")]
        action_type: String,

        /// Optional JSON string payload describing the action.
        #[arg(long, conflicts_with = "payload_file")]
        payload: Option<String>,

        /// Optional path to a JSON file containing the action payload.
        #[arg(long, conflicts_with = "payload")]
        payload_file: Option<PathBuf>,
    },

    /// Mark a running task as completed.
    Complete {
        /// Task ID to complete.
        task_id: String,

        /// Summary of the completed work.
        #[arg(long)]
        summary: String,

        /// Also post the completion summary to the task's thread.
        #[arg(long)]
        post_to_thread: bool,

        /// Local file(s) to upload as artifacts and attach to the completion.
        #[arg(long = "attach")]
        attach: Vec<PathBuf>,
    },

    /// Mark a running task as failed.
    Fail {
        /// Task ID to mark as failed.
        task_id: String,

        /// Error message explaining the failure.
        #[arg(long)]
        error: String,
    },

    /// Post a message to a conversation thread.
    Reply {
        /// Target thread ID.
        thread_id: String,

        /// Message content.
        message: String,

        /// Optional associated task ID.
        #[arg(long)]
        task_id: Option<String>,

        /// Local file(s) to upload and attach to the message.
        #[arg(long = "attach")]
        attach: Vec<PathBuf>,
    },

    /// Upload a local file as an artifact.
    Upload {
        /// Path to the local file to upload.
        file: PathBuf,

        /// Explicit MIME content type (guessed from extension if omitted).
        #[arg(long)]
        content_type: Option<String>,
    },

    /// Download an artifact to a local path.
    Download {
        /// Artifact ID to download.
        artifact_id: String,

        /// Output file path.
        #[arg(short = 'o', long = "output")]
        output: PathBuf,
    },

    /// Inspect or store long-term memory entries.
    Memory {
        #[command(subcommand)]
        command: MemoryCommands,
    },
}

#[derive(Debug, Subcommand)]
pub enum MemoryCommands {
    /// List memory entries.
    List {
        /// Scope filter (`shared` or `agent:<id>`).
        #[arg(long)]
        scope: Option<String>,

        /// Tag filter.
        #[arg(long)]
        tag: Option<String>,

        /// Maximum number of entries to return.
        #[arg(long)]
        limit: Option<usize>,
    },

    /// Search memory entries by query string.
    Search {
        /// Search query text.
        query: String,

        /// Scope filter (`shared` or `agent:<id>`).
        #[arg(long)]
        scope: Option<String>,

        /// Tag filter.
        #[arg(long)]
        tag: Option<String>,

        /// Maximum number of entries to return.
        #[arg(long)]
        limit: Option<usize>,
    },

    /// Create or update a memory entry.
    Put {
        /// Short title for the memory entry.
        #[arg(long)]
        title: String,

        /// Summary body of the memory entry.
        #[arg(long)]
        summary: String,

        /// Visibility scope (`shared` or `agent:<id>`).
        #[arg(long, default_value = "shared")]
        scope: String,

        /// Tag(s) to associate with this memory entry.
        #[arg(long = "tag")]
        tags: Vec<String>,

        /// Optional source thread ID.
        #[arg(long)]
        thread_id: Option<String>,
    },
}
