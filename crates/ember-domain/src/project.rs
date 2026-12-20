//! Projects. See `docs/design/projects.md`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::error::DomainError;
use crate::rules::slugify_agent_name;

/// The id of the project "General". It never changes.
pub const DEFAULT_PROJECT_ID: &str = "default";

const MAX_NAME_CHARS: usize = 64;
const MAX_SLUG_CHARS: usize = 40;
/// Never given to a new project. `general` belongs to the default one.
const RESERVED_PROJECT_SLUGS: [&str; 3] = ["all", "default", "general"];

/// The value of `project_id` for what was stored before projects. Only for
/// reading: code that creates something must name its project.
pub(crate) fn default_project_id() -> String {
    DEFAULT_PROJECT_ID.to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectStatus {
    Active,
    Archived,
}

/// The record `projects/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub status: ProjectStatus,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub archived_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub archived_by: Option<String>,
    #[serde(default)]
    pub cleanup_pending: bool,
    #[serde(default)]
    pub archive_seq: u64,
    /// Only on the default project: when a backfill run was last complete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backfilled_at: Option<DateTime<Utc>>,
    /// Only on the default project: a later run that could not finish.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backfill_failed_at: Option<DateTime<Utc>>,
}

/// What a project is stored from. The repository gives it its slug.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewProject {
    pub id: String,
    pub name: String,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
}

/// The document `project_counters/hub`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCounter {
    pub active: u64,
    pub total: u64,
}

/// Slugs that no agent gets and that call nobody in a text.
pub const RESERVED_AGENT_SLUGS: [&str; 5] = ["all", "everyone", "here", "system", "ember"];

/// The slugs to try for a new project, the best one first.
pub fn project_slug_candidates(name: &str, id: &str) -> Vec<String> {
    let part = |count: usize| id.chars().take(count).collect::<String>();
    let mut base: String = slugify_agent_name(name)
        .chars()
        .take(MAX_SLUG_CHARS)
        .collect();
    base.truncate(base.trim_end_matches('-').len());
    if base.is_empty() {
        base = format!("project-{}", part(8));
    }
    let plain = (!RESERVED_PROJECT_SLUGS.contains(&base.as_str())).then(|| base.clone());
    plain
        .into_iter()
        .chain([4, 8].map(|count| format!("{base}-{}", part(count))))
        .collect()
}

/// Characters with the Unicode property `Bidi_Control`.
fn changes_direction(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Spaces, `Default_Ignorable_Code_Point`, the interlinear annotation
/// characters and the empty Braille pattern.
fn is_invisible(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{034F}'
                | '\u{061C}'
                | '\u{115F}'..='\u{1160}'
                | '\u{17B4}'..='\u{17B5}'
                | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{FFF0}'..='\u{FFFB}'
                | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0000}'..='\u{E0FFF}'
        )
}

/// Cleans a name that people read: removes control characters and characters
/// that change the text direction, then spaces at both ends, and normalizes to
/// NFC. Then 1 to 64 Unicode scalar values must be left, one of them visible.
pub fn clean_name(raw: &str) -> Result<String, DomainError> {
    let kept: String = raw
        .chars()
        .filter(|&c| !c.is_control() && !changes_direction(c))
        .collect();
    let name: String = kept.trim().nfc().collect();
    if !(1..=MAX_NAME_CHARS).contains(&name.chars().count()) {
        return Err(DomainError::InvalidInput(format!(
            "a name must have 1 to {MAX_NAME_CHARS} characters"
        )));
    }
    if name.chars().all(is_invisible) {
        return Err(DomainError::InvalidInput(
            "a name must have a visible character".into(),
        ));
    }
    Ok(name)
}
