//! Composer rules with no DOM: staged attachments, the `@` list and the send gate.

use ember_domain::{AgentProfile, AgentStatus, AttachmentRef};

use super::shared::format_bytes;

/// The API's upload limit (`MAX_ARTIFACT_BODY_BYTES`).
pub(super) const MAX_UPLOAD_BYTES: u64 = 25 * 1024 * 1024;

/// One file waiting to be sent with the next message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Staged {
    pub(super) key: u64,
    /// The thread whose draft holds the file.
    pub(super) thread_id: String,
    /// The project of that thread, which the upload is stored in.
    pub(super) project_id: Option<String>,
    pub(super) name: String,
    pub(super) size_bytes: u64,
    pub(super) status: UploadStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum UploadStatus {
    /// Percent sent.
    Uploading(u8),
    Done(AttachmentRef),
    Failed(String),
}

/// An `@word` being typed: `start` and `end` are byte offsets, `@` included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MentionQuery {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) query: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MentionKey {
    /// Leave the key to the browser.
    Ignore,
    Move(usize),
    Select(usize),
    Close,
}

/// The status a file starts with. Too large a file never starts.
pub(super) fn initial_status(size_bytes: u64) -> UploadStatus {
    if size_bytes > MAX_UPLOAD_BYTES {
        let limit = format_bytes(MAX_UPLOAD_BYTES);
        UploadStatus::Failed(format!("Larger than the {limit} limit."))
    } else {
        UploadStatus::Uploading(0)
    }
}

/// Whether a failed file is worth sending again.
pub(super) fn can_retry(item: &Staged) -> bool {
    matches!(item.status, UploadStatus::Failed(_)) && item.size_bytes <= MAX_UPLOAD_BYTES
}

/// The `x-filename` value: a header carries bytes, so each UTF-8 byte becomes one char.
pub(super) fn filename_header(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .bytes()
        .map(char::from)
        .collect()
}

/// Why the message cannot be sent yet.
pub(super) fn send_blocker(text: &str, staged: &[Staged], as_task: bool) -> Option<&'static str> {
    let has = |wanted: fn(&UploadStatus) -> bool| staged.iter().any(|s| wanted(&s.status));
    if has(|s| matches!(s, UploadStatus::Uploading(_))) {
        return Some("Waiting for the upload to finish.");
    }
    if has(|s| matches!(s, UploadStatus::Failed(_))) {
        return Some("Retry or remove the file that failed.");
    }
    if !text.trim().is_empty() {
        None
    } else if staged.is_empty() {
        Some("Message cannot be empty.")
    } else if as_task {
        Some("Write what the task should do.")
    } else {
        None
    }
}

/// The attachments the message carries.
pub(super) fn attachments_of(staged: &[Staged]) -> Vec<AttachmentRef> {
    staged
        .iter()
        .filter_map(|s| match &s.status {
            UploadStatus::Done(att) => Some(att.clone()),
            _ => None,
        })
        .collect()
}

/// The text to keep after `sent` was posted while the field stayed editable.
pub(super) fn text_after_send(current: &str, sent: &str) -> String {
    current.strip_prefix(sent).unwrap_or(current).to_owned()
}

/// A task title from the first line, at most 80 characters.
pub(super) fn task_title(content: &str) -> Option<String> {
    let line = content.lines().next()?.trim();
    Some(if line.chars().count() > 80 {
        let head: String = line.chars().take(77).collect();
        format!("{head}...")
    } else {
        line.to_owned()
    })
}

/// Byte offset of a UTF-16 offset, as `selectionStart` reports it.
pub(super) fn byte_offset(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        if units >= utf16 {
            return byte;
        }
        units += c.len_utf16();
    }
    text.len()
}

/// The `@word` that ends at the caret, if there is one.
pub(super) fn mention_query(text: &str, caret: usize) -> Option<MentionQuery> {
    let head = text.get(..caret)?;
    let start = head.rfind('@')?;
    let query = &head[start + 1..];
    // The same characters the server treats as part of an email address.
    let in_email = head[..start]
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_alphanumeric() || "_-.+".contains(c));
    if in_email || query.chars().any(char::is_whitespace) || query.chars().count() > 32 {
        return None;
    }
    Some(MentionQuery {
        start,
        end: caret,
        query: query.to_owned(),
    })
}

/// Active agents whose slug or name matches.
pub(super) fn mention_matches(agents: &[AgentProfile], query: &str) -> Vec<AgentProfile> {
    let query = query.to_lowercase();
    agents
        .iter()
        .filter(|a| a.status == AgentStatus::Active)
        .filter(|a| a.slug.starts_with(&query) || a.name.to_lowercase().contains(&query))
        .cloned()
        .collect()
}

/// Replaces the query with `@slug `; returns the text and the new caret byte offset.
pub(super) fn insert_mention(text: &str, query: &MentionQuery, slug: &str) -> (String, usize) {
    let mut out = format!("{}@{slug} ", &text[..query.start]);
    let caret = out.len();
    let rest = &text[query.end..];
    out.push_str(rest.strip_prefix(' ').unwrap_or(rest));
    (out, caret)
}

/// What a key does while the `@` list shows `count` agents.
pub(super) fn mention_key(
    key: &str,
    composing: bool,
    key_code: u32,
    count: usize,
    active: usize,
) -> MentionKey {
    // 229: the key belongs to the input method (Safari ends composition first).
    if composing || key_code == 229 || count == 0 {
        return MentionKey::Ignore;
    }
    match key {
        "ArrowDown" => MentionKey::Move((active + 1) % count),
        "ArrowUp" => MentionKey::Move((active + count - 1) % count),
        "Enter" | "Tab" => MentionKey::Select(active.min(count - 1)),
        "Escape" => MentionKey::Close,
        _ => MentionKey::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn agent(slug: &str, name: &str, status: AgentStatus) -> AgentProfile {
        AgentProfile {
            id: format!("id-{slug}"),
            project_id: "default".into(),
            name: name.into(),
            slug: slug.into(),
            description: String::new(),
            capabilities: Vec::new(),
            status,
            key_prefix: String::new(),
            last_polled_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            revoked_at: None,
            mentions_read_at: None,
            machine_id: None,
            created_by: None,
            key_version: None,
            registration: Default::default(),
        }
    }

    fn attachment(name: &str) -> AttachmentRef {
        AttachmentRef {
            artifact_id: format!("art-{name}"),
            filename: name.into(),
            content_type: "text/plain".into(),
            size_bytes: 3,
            gcs_uri: None,
        }
    }

    fn staged(status: UploadStatus) -> Staged {
        Staged {
            key: 1,
            thread_id: "t1".into(),
            project_id: None,
            name: "報告.txt".into(),
            size_bytes: 3,
            status,
        }
    }

    #[test]
    fn a_file_over_the_limit_fails_without_uploading_and_cannot_retry() {
        assert_eq!(initial_status(MAX_UPLOAD_BYTES), UploadStatus::Uploading(0));
        let status = initial_status(MAX_UPLOAD_BYTES + 1);
        assert!(matches!(&status, UploadStatus::Failed(why) if why.contains("25.0 MiB")));
        let mut big = staged(status);
        big.size_bytes = MAX_UPLOAD_BYTES + 1;
        assert!(!can_retry(&big));
        assert!(can_retry(&staged(UploadStatus::Failed("x".into()))));
        assert!(!can_retry(&staged(UploadStatus::Uploading(5))));
    }

    #[test]
    fn filename_header_carries_utf8_bytes_and_drops_control_characters() {
        let header = filename_header("報告 v2.txt");
        assert!(header.chars().all(|c| u32::from(c) <= 0xff), "{header:?}");
        let bytes: Vec<u8> = header.chars().map(|c| u32::from(c) as u8).collect();
        assert_eq!(String::from_utf8(bytes).unwrap(), "報告 v2.txt");
        assert_eq!(filename_header("a\r\nb\0.txt"), "ab.txt");
    }

    #[test]
    fn send_waits_for_uploads_and_never_drops_a_failed_file() {
        let done = staged(UploadStatus::Done(attachment("a")));
        let busy = staged(UploadStatus::Uploading(60));
        let failed = staged(UploadStatus::Failed("network".into()));
        assert_eq!(send_blocker("hi", &[], false), None);
        assert_eq!(send_blocker("  ", std::slice::from_ref(&done), false), None);
        assert_eq!(
            send_blocker("  ", &[], false),
            Some("Message cannot be empty.")
        );
        assert_eq!(
            send_blocker("hi", &[done.clone(), busy], false),
            Some("Waiting for the upload to finish.")
        );
        assert_eq!(
            send_blocker("hi", &[failed], false),
            Some("Retry or remove the file that failed.")
        );
        assert_eq!(
            send_blocker("", &[done], true),
            Some("Write what the task should do.")
        );
    }

    #[test]
    fn only_finished_uploads_are_attached() {
        let items = [
            staged(UploadStatus::Done(attachment("a"))),
            staged(UploadStatus::Uploading(1)),
        ];
        assert_eq!(attachments_of(&items), vec![attachment("a")]);
    }

    #[test]
    fn text_typed_while_sending_is_kept() {
        assert_eq!(text_after_send("hello", "hello"), "");
        assert_eq!(text_after_send("hello and more", "hello"), " and more");
        assert_eq!(text_after_send("rewritten", "hello"), "rewritten");
    }

    #[test]
    fn task_title_cuts_long_chinese_lines_on_a_character() {
        assert_eq!(task_title("短標題\n內文"), Some("短標題".into()));
        let long = "部".repeat(90);
        assert_eq!(task_title(&long), Some(format!("{}...", "部".repeat(77))));
        assert_eq!(task_title(&"部".repeat(80)), Some("部".repeat(80)));
    }

    #[test]
    fn utf16_offsets_map_to_byte_offsets() {
        assert_eq!(byte_offset("a請b", 2), 4);
        assert_eq!(byte_offset("😀x", 2), 4);
        assert_eq!(byte_offset("ab", 9), 2);
    }

    #[test]
    fn mention_query_follows_the_server_mention_rules() {
        let found = |text: &str| mention_query(text, text.len()).map(|q| q.query);
        assert_eq!(found("@"), Some(String::new()));
        assert_eq!(found("hi @res"), Some("res".into()));
        assert_eq!(found("請@研究"), Some("研究".into()));
        assert_eq!(found("mail a@b"), None);
        assert_eq!(found("@done now"), None);
        assert_eq!(found("no at"), None);
        assert_eq!(
            mention_query("@ab cd", 2),
            Some(MentionQuery {
                start: 0,
                end: 2,
                query: "a".into()
            })
        );
    }

    #[test]
    fn mention_list_skips_revoked_agents_and_matches_slug_or_name() {
        let agents = [
            agent("research-bot", "研究助手", AgentStatus::Active),
            agent("old-bot", "Old", AgentStatus::Revoked),
            agent("deploy-helper", "Deploy Helper", AgentStatus::Active),
        ];
        let slugs = |q: &str| -> Vec<String> {
            mention_matches(&agents, q)
                .into_iter()
                .map(|a| a.slug)
                .collect()
        };
        assert_eq!(slugs(""), ["research-bot", "deploy-helper"]);
        assert_eq!(slugs("RES"), ["research-bot"]);
        assert_eq!(slugs("研究"), ["research-bot"]);
        assert_eq!(slugs("old"), Vec::<String>::new());
    }

    #[test]
    fn inserting_a_mention_replaces_the_query_and_places_the_caret() {
        let text = "請 @res 幫忙";
        let query = mention_query(text, "請 @res".len()).unwrap();
        let (next, caret) = insert_mention(text, &query, "research-bot");
        assert_eq!(next, "請 @research-bot 幫忙");
        assert_eq!(&next[..caret], "請 @research-bot ");
    }

    #[test]
    fn mention_keys_move_wrap_select_and_close() {
        let key = |k: &str, active| mention_key(k, false, 0, 3, active);
        assert_eq!(key("ArrowDown", 2), MentionKey::Move(0));
        assert_eq!(key("ArrowUp", 0), MentionKey::Move(2));
        assert_eq!(key("Enter", 1), MentionKey::Select(1));
        assert_eq!(key("Tab", 1), MentionKey::Select(1));
        assert_eq!(key("Escape", 1), MentionKey::Close);
        assert_eq!(key("a", 1), MentionKey::Ignore);
        assert_eq!(mention_key("Enter", false, 13, 0, 0), MentionKey::Ignore);
    }

    #[test]
    fn keys_during_input_method_composition_are_left_alone() {
        for key in ["Enter", "Escape", "ArrowDown", "Tab"] {
            assert_eq!(mention_key(key, true, 13, 3, 0), MentionKey::Ignore);
            assert_eq!(mention_key(key, false, 229, 3, 0), MentionKey::Ignore);
        }
        assert_eq!(mention_key("Enter", false, 13, 3, 0), MentionKey::Select(0));
    }
}
