//! Keeps key hashes out of the log. Store errors name documents, and the id of
//! a document in `agent_keys` is a key hash.

use std::borrow::Cow;
use std::io::{self, Write};

/// What comes before a short code in the name of a document.
const CODE_DOCUMENTS: &str = "machine_codes/";

/// `text` without its key hashes, short codes and machine credentials.
#[must_use]
pub fn redact_hashes(text: &str) -> Cow<'_, str> {
    match redact_after(text) {
        Cow::Borrowed(text) => redact_hex(text),
        Cow::Owned(text) => Cow::Owned(redact_hex(&text).into_owned()),
    }
}

/// Masks the short code in the name of its document.
fn redact_after(text: &str) -> Cow<'_, str> {
    if !text.contains(CODE_DOCUMENTS) {
        return Cow::Borrowed(text);
    }
    let mut parts = text.split(CODE_DOCUMENTS);
    let mut masked = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let code = part.len()
            - part
                .trim_start_matches(|c: char| c.is_ascii_uppercase())
                .len();
        masked.push_str(CODE_DOCUMENTS);
        if code > 0 {
            masked.push_str("<code>");
        }
        masked.push_str(&part[code..]);
    }
    Cow::Owned(masked)
}

fn redact_hex(text: &str) -> Cow<'_, str> {
    let is_hex = |c: char| matches!(c, '0'..='9' | 'a'..='f');
    let mut masked = String::new();
    let (mut copied, mut run) = (0, 0);
    // The space ends a run at the end of the text.
    for (at, c) in text.char_indices().chain([(text.len(), ' ')]) {
        if is_hex(c) {
            run += 1;
            continue;
        }
        if run == 64 {
            masked.push_str(&text[copied..at - run]);
            masked.push_str("<hash>");
            copied = at;
        }
        run = 0;
    }
    if copied == 0 && masked.is_empty() {
        return Cow::Borrowed(text);
    }
    masked.push_str(&text[copied..]);
    Cow::Owned(masked)
}

/// A writer for the log of the server, also for what libraries log. It takes
/// one whole line in each write.
pub struct RedactHashes<W>(pub W);

impl<W: Write> Write for RedactHashes<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .write_all(redact_hashes(&String::from_utf8_lossy(bytes)).as_bytes())?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_of_enrollment_documents_show_no_code_or_hash() {
        let hash = "0123456789abcdef".repeat(4);
        let text = format!(
            "documents/machine_codes/WDJBMJHT exists, machine_requests/{hash}, \
             machine_codes/BBBBBBBB, enrollment_limits/{hash}, emm_{}_{hash}",
            &hash[..32]
        );
        assert_eq!(
            redact_hashes(&text),
            format!(
                "documents/machine_codes/<code> exists, machine_requests/<hash>, \
                 machine_codes/<code>, enrollment_limits/<hash>, emm_{}_<hash>",
                &hash[..32]
            )
        );
    }

    #[test]
    fn every_64_hex_run_is_masked_and_nothing_else() {
        let hash = "0123456789abcdef".repeat(4);
        let text = format!("documents/agent_keys/{hash}: exists, key_hash={hash}");
        assert_eq!(
            redact_hashes(&text),
            "documents/agent_keys/<hash>: exists, key_hash=<hash>"
        );
        for kept in [
            "a".repeat(63),
            "a".repeat(65),
            "Z".repeat(64),
            "中文".into(),
        ] {
            assert_eq!(redact_hashes(&kept), kept);
        }
        let mut written = Vec::new();
        RedactHashes(&mut written)
            .write_all(text.as_bytes())
            .unwrap();
        assert!(!String::from_utf8(written).unwrap().contains(&hash));
    }
}
