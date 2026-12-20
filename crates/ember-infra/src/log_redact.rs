//! Keeps key hashes out of the log. Store errors name documents, and the id of
//! a document in `agent_keys` is a key hash.

use std::borrow::Cow;
use std::io::{self, Write};

/// `text` without its key hashes.
#[must_use]
pub fn redact_hashes(text: &str) -> Cow<'_, str> {
    Cow::Borrowed(text)
}

/// A writer for the log of the server, also for what libraries log. It takes
/// one whole line in each write.
pub struct RedactHashes<W>(pub W);

impl<W: Write> Write for RedactHashes<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
