//! Enrollment: the flag, the machine credential and the short code
//! (`docs/design/agent-enrollment.md`, sections 3.1, 4 and 14.4).

use std::str::FromStr;

use uuid::Uuid;

use crate::error::DomainError;

/// The prefix of a machine credential: `emm_<32 hex machine id>_<64 hex secret>`.
/// It differs from that of agent keys, so no agent endpoint accepts it.
pub const MACHINE_CREDENTIAL_PREFIX: &str = "emm_";

/// The characters of a short code: no vowels and no digits.
pub const USER_CODE_ALPHABET: &str = "BCDFGHJKLMNPQRSTVWXZ";

/// The setting `EMBER_ENROLLMENT`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Enrollment {
    #[default]
    Off,
    Paused,
    On,
}

impl FromStr for Enrollment {
    type Err = DomainError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "on" => Ok(Self::On),
            "paused" => Ok(Self::Paused),
            "off" => Ok(Self::Off),
            _ => Err(DomainError::InvalidInput(
                "EMBER_ENROLLMENT must be `on`, `paused` or `off`".into(),
            )),
        }
    }
}

/// The setting `EMBER_HAND_MADE_AGENTS` (section 8.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HandMadeAgents {
    #[default]
    On,
    Off,
}

impl FromStr for HandMadeAgents {
    type Err = DomainError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "on" => Ok(Self::On),
            "off" => Ok(Self::Off),
            _ => Err(DomainError::InvalidInput(
                "EMBER_HAND_MADE_AGENTS must be `on` or `off`".into(),
            )),
        }
    }
}

/// The setting `EMBER_CLIENT_IP_FROM_RIGHT`: which entry of `X-Forwarded-For`
/// is the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientIpFromRight {
    Off,
    /// 1 is the last entry.
    Position(u32),
}

impl FromStr for ClientIpFromRight {
    type Err = DomainError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.parse::<u32>() {
            _ if value == "off" => Ok(Self::Off),
            Ok(position) if position > 0 => Ok(Self::Position(position)),
            _ => Err(DomainError::InvalidInput(
                "EMBER_CLIENT_IP_FROM_RIGHT must be a position from 1, or `off`".into(),
            )),
        }
    }
}

/// The machine id of a credential with the right form.
pub fn machine_credential_id(raw: &str) -> Option<Uuid> {
    let hex = |text: &str, length: usize| {
        text.len() == length && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    let (id, secret) = raw
        .strip_prefix(MACHINE_CREDENTIAL_PREFIX)?
        .split_once('_')?;
    if !hex(id, 32) || !hex(secret, 64) {
        return None;
    }
    Uuid::try_parse(id).ok()
}

/// The 8 characters of a typed code. Case, spaces and `-` do not count.
pub fn normalize_user_code(typed: &str) -> Option<String> {
    let code: String = typed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (code.chars().count() == 8 && code.chars().all(|c| USER_CODE_ALPHABET.contains(c)))
        .then_some(code)
}

/// A normalized code as people see it: `WDJB-MJHT`.
pub fn show_user_code(code: &str) -> String {
    let (first, last) = code.split_at(code.len() / 2);
    format!("{first}-{last}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_takes_on_paused_and_off_and_nothing_else() {
        assert_eq!(Enrollment::default(), Enrollment::Off);
        for (text, flag) in [
            ("on", Enrollment::On),
            ("paused", Enrollment::Paused),
            ("off", Enrollment::Off),
        ] {
            assert_eq!(text.parse::<Enrollment>().unwrap(), flag, "{text}");
        }
        for text in ["", "ON", "true", "1", "pause", " on"] {
            assert!(text.parse::<Enrollment>().is_err(), "{text:?}");
        }
    }

    #[test]
    fn a_machine_credential_has_the_machine_id_and_64_hex_characters() {
        let id = "0f8fad5bd9cb469fa165708600000001";
        let secret = "a1".repeat(32);
        let good = format!("emm_{id}_{secret}");
        assert_eq!(
            machine_credential_id(&good),
            Some(Uuid::parse_str(id).unwrap())
        );
        for bad in [
            format!("emb_{id}_{secret}"),
            format!("emm_{id}{secret}"),
            format!("emm_{id}_{}", "a".repeat(63)),
            format!("emm_{id}_{}", "a".repeat(65)),
            format!("emm_{}_{secret}", &id[..31]),
            format!("emm_0f8fad5b-d9cb-469f-a165-708600000001_{secret}"),
            format!("emm_{id}_{}", "g".repeat(64)),
            format!("emm_{id}_{}", "A".repeat(64)),
            format!("{good}_x"),
            String::new(),
        ] {
            assert_eq!(machine_credential_id(&bad), None, "{bad}");
        }
    }

    #[test]
    fn a_typed_code_is_read_without_case_spaces_and_dashes() {
        for typed in ["WDJBMJHT", "wdjb-mjht", " WdJb  MjHt ", "w-d-j-b m j h t"] {
            assert_eq!(
                normalize_user_code(typed).as_deref(),
                Some("WDJBMJHT"),
                "{typed:?}"
            );
        }
        // Too short, too long, a vowel, a digit, another character.
        for typed in [
            "WDJBMJH",
            "WDJBMJHTB",
            "WDJBMJHA",
            "WDJBMJH0",
            "WDJB_MJHT",
            "ＷDJBMJHT",
            "",
        ] {
            assert_eq!(normalize_user_code(typed), None, "{typed:?}");
        }
        assert_eq!(show_user_code("WDJBMJHT"), "WDJB-MJHT");
        assert_eq!(USER_CODE_ALPHABET.len(), 20);
        assert!(!USER_CODE_ALPHABET.contains(['A', 'E', 'I', 'O', 'U']));
    }
}
