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

    fn from_str(_value: &str) -> Result<Self, Self::Err> {
        todo!()
    }
}

/// The machine id of a credential with the right form.
pub fn machine_credential_id(_raw: &str) -> Option<Uuid> {
    todo!()
}

/// The 8 characters of a typed code. Case, spaces and `-` do not count.
pub fn normalize_user_code(_typed: &str) -> Option<String> {
    todo!()
}

/// A normalized code as people see it: `WDJB-MJHT`.
pub fn show_user_code(_code: &str) -> String {
    todo!()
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
