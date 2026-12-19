//! Composer rules with no DOM: staged attachments, the `@` list and the send gate.

use ember_domain::{AgentProfile, AttachmentRef};

/// The API's upload limit (`MAX_ARTIFACT_BODY_BYTES`).
pub(super) const MAX_UPLOAD_BYTES: u64 = 25 * 1024 * 1024;

/// One file waiting to be sent with the next message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Staged {
    pub(super) key: u64,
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
pub(super) fn initial_status(_size_bytes: u64) -> UploadStatus {
    UploadStatus::Uploading(0)
}

/// Whether a failed file is worth sending again.
pub(super) fn can_retry(_item: &Staged) -> bool {
    false
}

/// The `x-filename` value: a header carries bytes, so each UTF-8 byte becomes one char.
pub(super) fn filename_header(name: &str) -> String {
    name.to_owned()
}

/// Why the message cannot be sent yet.
pub(super) fn send_blocker(
    _text: &str,
    _staged: &[Staged],
    _as_task: bool,
) -> Option<&'static str> {
    None
}

/// The attachments the message carries.
pub(super) fn attachments_of(_staged: &[Staged]) -> Vec<AttachmentRef> {
    Vec::new()
}

/// The text to keep after `sent` was posted while the field stayed editable.
pub(super) fn text_after_send(current: &str, _sent: &str) -> String {
    current.to_owned()
}

/// A task title from the first line, at most 80 characters.
pub(super) fn task_title(content: &str) -> Option<String> {
    content.lines().next().map(|l| l.trim().to_owned())
}

/// Byte offset of a UTF-16 offset, as `selectionStart` reports it.
pub(super) fn byte_offset(_text: &str, _utf16: usize) -> usize {
    0
}

/// The `@word` that ends at the caret, if there is one.
pub(super) fn mention_query(_text: &str, _caret: usize) -> Option<MentionQuery> {
    None
}

/// Active agents whose slug or name matches.
pub(super) fn mention_matches(_agents: &[AgentProfile], _query: &str) -> Vec<AgentProfile> {
    Vec::new()
}

/// Replaces the query with `@slug `; returns the text and the new caret byte offset.
pub(super) fn insert_mention(text: &str, _query: &MentionQuery, _slug: &str) -> (String, usize) {
    (text.to_owned(), 0)
}

/// What a key does while the `@` list shows `count` agents.
pub(super) fn mention_key(
    _key: &str,
    _composing: bool,
    _key_code: u32,
    _count: usize,
    _active: usize,
) -> MentionKey {
    MentionKey::Ignore
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use ember_domain::AgentStatus;

    use super::*;

    fn agent(slug: &str, name: &str, status: AgentStatus) -> AgentProfile {
        AgentProfile {
            id: format!("id-{slug}"),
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
        assert_eq!(send_blocker("  ", &[done.clone()], false), None);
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
