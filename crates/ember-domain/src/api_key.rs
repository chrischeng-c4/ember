use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Prefix for all Ember agent API keys (`emb_<8hex>_<32hex>`).
pub const API_KEY_PREFIX: &str = "emb_";

const PREFIX_HEX_LEN: usize = 8;
const SECRET_HEX_LEN: usize = 32;

/// Generates a new API key in the format `emb_<8hex>_<32hex>`.
///
/// Returns `(raw_key, key_prefix, key_hash)` where:
/// - `raw_key` is returned once to the caller,
/// - `key_prefix` is `emb_<8hex>` for display and indexed lookup,
/// - `key_hash` is the lowercase hex SHA-256 digest of `raw_key`.
pub fn generate_api_key() -> (String, String, String) {
    let id_uuid = Uuid::new_v4();
    let secret_uuid = Uuid::new_v4();

    let id_hex = encode_hex_lower(&id_uuid.as_bytes()[..4]);
    let secret_hex = encode_hex_lower(secret_uuid.as_bytes());

    let key_prefix = format!("{API_KEY_PREFIX}{id_hex}");
    let raw_key = format!("{key_prefix}_{secret_hex}");
    let key_hash = hash_api_key(&raw_key);

    (raw_key, key_prefix, key_hash)
}

/// Computes the lowercase hex SHA-256 hash of a raw API key.
pub fn hash_api_key(raw: &str) -> String {
    let digest = Sha256::digest(raw.as_bytes());
    encode_hex_lower(&digest)
}

/// The id of the registration of an FCM token: one token, one id.
pub fn device_id_for_token(fcm_token: &str) -> String {
    encode_hex_lower(&Sha256::digest(fcm_token.as_bytes()))
}

/// Validates the `emb_<8hex>_<32hex>` format and extracts the `emb_<8hex>` prefix.
pub fn extract_prefix(raw: &str) -> Option<String> {
    let rest = raw.strip_prefix(API_KEY_PREFIX)?;
    let (id_part, secret_part) = rest.split_once('_')?;

    if id_part.len() != PREFIX_HEX_LEN || secret_part.len() != SECRET_HEX_LEN {
        return None;
    }

    if !id_part.bytes().all(|b| b.is_ascii_hexdigit())
        || !secret_part.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }

    Some(format!("{API_KEY_PREFIX}{}", id_part.to_ascii_lowercase()))
}

/// Compares two hash strings in constant time with respect to their contents.
pub fn verify_hash_ct(a: &str, b: &str) -> bool {
    let a_bytes = a.as_bytes();
    let b_bytes = b.as_bytes();
    if a_bytes.len() != b_bytes.len() {
        return false;
    }

    let mut diff: u8 = 0;
    for (&x, &y) in a_bytes.iter().zip(b_bytes.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_api_key_matches_expected_format_and_hash() {
        let (raw, prefix, hash) = generate_api_key();

        assert!(raw.starts_with(API_KEY_PREFIX));
        assert_eq!(prefix.len(), API_KEY_PREFIX.len() + PREFIX_HEX_LEN);
        assert_eq!(
            raw.len(),
            API_KEY_PREFIX.len() + PREFIX_HEX_LEN + 1 + SECRET_HEX_LEN
        );
        assert_eq!(extract_prefix(&raw), Some(prefix.clone()));
        assert_eq!(hash.len(), 64);
        assert_eq!(hash, hash_api_key(&raw));
        assert!(verify_hash_ct(&hash, &hash_api_key(&raw)));
    }

    #[test]
    fn generated_keys_are_unique() {
        let (raw1, _, hash1) = generate_api_key();
        let (raw2, _, hash2) = generate_api_key();
        assert_ne!(raw1, raw2);
        assert_ne!(hash1, hash2);
    }

    #[test]
    fn extract_prefix_rejects_malformed_keys() {
        assert_eq!(extract_prefix(""), None);
        assert_eq!(
            extract_prefix("wrong_12345678_0123456789abcdef0123456789abcdef"),
            None
        );
        assert_eq!(
            extract_prefix("emb_1234567_0123456789abcdef0123456789abcdef"),
            None
        );
        assert_eq!(extract_prefix("emb_12345678_0123456789abcdef"), None);
        assert_eq!(
            extract_prefix("emb_1234567g_0123456789abcdef0123456789abcdef"),
            None
        );
        assert_eq!(
            extract_prefix("emb_12345678_0123456789abcdef0123456789abcdef_extra"),
            None
        );
        assert_eq!(
            extract_prefix("emb_ABCD1234_0123456789abcdef0123456789abcdef"),
            Some("emb_abcd1234".to_owned())
        );
    }

    #[test]
    fn verify_hash_ct_checks_exact_equality() {
        assert!(verify_hash_ct("abcdef", "abcdef"));
        assert!(!verify_hash_ct("abcdef", "abcdee"));
        assert!(!verify_hash_ct("abcdef", "abcde"));
        assert!(!verify_hash_ct("", "a"));
        assert!(verify_hash_ct("", ""));
    }
}
