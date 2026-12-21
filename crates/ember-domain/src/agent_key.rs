//! One key, one agent: the documents `agent_keys/{key hash}` and the slugs of
//! agents (`docs/design/agent-enrollment.md`, sections 5.2 and 5.3).

use serde::{Deserialize, Serialize};

use crate::api_key::verify_hash_ct;
use crate::model::{AgentProfile, AgentSecret, AgentStatus};
use crate::rules::slugify_agent_name;

/// No slug of an agent is longer.
pub const MAX_AGENT_SLUG_CHARS: usize = 40;

/// A document is never deleted and never becomes `Active` again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyState {
    Active,
    Replaced,
    Revoked,
}

/// The document `agent_keys/{key hash}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentKey {
    pub agent_id: String,
    /// Only for a registered agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    pub key_version: u64,
    pub state: KeyState,
}

/// What a key that has a document is worth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCheck {
    Accepted,
    Unknown,
    Revoked,
    /// Refused, and the document still says `active`: it has to become this.
    Stale(KeyState),
}

/// Whether the agent was registered by a machine. The form of the id still
/// tells it when a field of the record was lost.
/// Whether `id` has the form of the id of a registered agent.
pub fn is_registered_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn is_registered_agent(agent: &AgentProfile) -> bool {
    agent.machine_id.is_some()
        || (agent.id.len() == 32
            && agent
                .id
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// Whether the key with `key_hash`, whose document is `key`, is the current one
/// of its agent. `secret` is `agent_secrets` of that agent.
pub fn check_agent_key(
    key_hash: &str,
    key: &AgentKey,
    agent: Option<&AgentProfile>,
    secret: Option<&AgentSecret>,
) -> KeyCheck {
    match key.state {
        KeyState::Active => {}
        KeyState::Replaced => return KeyCheck::Unknown,
        KeyState::Revoked => return KeyCheck::Revoked,
    }
    let Some(agent) = agent else {
        return KeyCheck::Unknown;
    };
    let revoked = agent.status == AgentStatus::Revoked;
    if is_registered_agent(agent) {
        // Without them an older server wrote the record again.
        if revoked || agent.machine_id.is_none() || agent.key_version.is_none() {
            KeyCheck::Revoked
        } else if key.machine_id == agent.machine_id && Some(key.key_version) == agent.key_version {
            KeyCheck::Accepted
        } else {
            KeyCheck::Unknown
        }
    } else if revoked || secret.is_some_and(|secret| secret.revoked_at.is_some()) {
        KeyCheck::Stale(KeyState::Revoked)
    } else {
        match secret {
            None => KeyCheck::Unknown,
            Some(secret) if verify_hash_ct(&secret.key_hash, key_hash) => KeyCheck::Accepted,
            Some(_) => KeyCheck::Stale(KeyState::Replaced),
        }
    }
}

/// The slug of an agent that a person creates. `id` is used if the name has no
/// ASCII letter or digit.
pub fn person_agent_slug(name: &str, id: &str) -> String {
    let slug = cut_slug(name, MAX_AGENT_SLUG_CHARS);
    if slug.is_empty() {
        format!("agent-{}", start(id, 8))
    } else {
        slug
    }
}

/// The slugs to try for a registered agent, the best one first.
pub fn registered_agent_slugs(name: &str, agent_id: &str) -> Vec<String> {
    // 31, `-` and 8 are 40.
    let base = cut_slug(name, 31);
    let mut slugs = if base.is_empty() {
        vec![format!("agent-{}", start(agent_id, 8))]
    } else {
        [4, 8]
            .map(|count| format!("{base}-{}", start(agent_id, count)))
            .into()
    };
    slugs.push(format!("agent-{agent_id}"));
    slugs
}

fn cut_slug(name: &str, longest: usize) -> String {
    let mut slug: String = slugify_agent_name(name).chars().take(longest).collect();
    slug.truncate(slug.trim_end_matches('-').len());
    slug
}

fn start(id: &str, count: usize) -> String {
    id.chars().take(count).collect()
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use serde_json::json;

    use super::*;

    const ID: &str = "7b213f9a9c04d1ee51aa000000000000";

    #[test]
    fn a_slug_of_a_registered_agent_ends_with_a_part_of_its_id() {
        assert_eq!(
            registered_agent_slugs("Coder", ID),
            ["coder-7b21", "coder-7b213f9a", &format!("agent-{ID}")]
        );
        assert_eq!(registered_agent_slugs("小幫手 2", ID)[0], "2-7b21");
        assert_eq!(
            registered_agent_slugs("小幫手", ID),
            ["agent-7b213f9a", &format!("agent-{ID}")]
        );
        assert_eq!(registered_agent_slugs("", ID)[0], "agent-7b213f9a");
    }

    #[test]
    fn a_person_gets_the_plain_slug_or_the_fallback() {
        let id = "9c04d1ee-0000-4000-8000-000000000000";
        assert_eq!(person_agent_slug("Research Bot", id), "research-bot");
        assert_eq!(person_agent_slug("小幫手", id), "agent-9c04d1ee");
        assert_eq!(person_agent_slug("---", id), "agent-9c04d1ee");
        assert_eq!(person_agent_slug("小幫手 2", id), "2");
    }

    #[test]
    fn no_slug_is_longer_than_40_characters() {
        // The 40th and the 31st character are spaces, which would leave a `-`
        // at the end.
        let name = format!("{} {} tail", "a".repeat(30), "b".repeat(8));
        let slug = person_agent_slug(&name, ID);
        assert_eq!(slug, format!("{}-{}", "a".repeat(30), "b".repeat(8)));
        assert!(person_agent_slug(&"x".repeat(64), ID).len() == 40);
        assert_eq!(
            person_agent_slug(&format!("{} b", "a".repeat(39)), ID),
            "a".repeat(39)
        );
        let slugs = registered_agent_slugs(&name, ID);
        assert_eq!(slugs[0], format!("{}-7b21", "a".repeat(30)));
        for name in [name.as_str(), &"x".repeat(64), "小", "Coder"] {
            for slug in registered_agent_slugs(name, ID) {
                assert!(slug.len() <= MAX_AGENT_SLUG_CHARS, "{slug}");
            }
        }
    }

    fn agent(id: &str, extra: serde_json::Value) -> AgentProfile {
        let mut record = json!({
            "id": id, "name": "n", "slug": "n", "status": "active", "key_prefix": "emb_",
            "created_at": Utc::now(), "updated_at": Utc::now(),
        });
        for (field, value) in extra.as_object().unwrap() {
            record[field] = value.clone();
        }
        serde_json::from_value(record).unwrap()
    }

    fn secret(hash: &str, revoked: bool) -> AgentSecret {
        AgentSecret {
            agent_id: "a".into(),
            key_hash: hash.into(),
            key_prefix: "emb_".into(),
            created_at: Utc::now(),
            revoked_at: revoked.then(Utc::now),
        }
    }

    fn key(state: KeyState, machine: Option<&str>, version: u64) -> AgentKey {
        AgentKey {
            agent_id: "a".into(),
            machine_id: machine.map(str::to_owned),
            key_version: version,
            state,
        }
    }

    #[test]
    fn the_id_of_a_registered_agent_has_no_dashes() {
        assert!(is_registered_agent(&agent(ID, json!({}))));
        assert!(is_registered_agent(&agent("a", json!({"machine_id": "m"}))));
        for id in ["9c04d1ee-0000-4000-8000-000000000000", "agent-1", "bot"] {
            assert!(!is_registered_agent(&agent(id, json!({}))), "{id}");
        }
    }

    #[test]
    fn a_key_of_a_hand_made_agent_needs_the_same_hash_in_agent_secrets() {
        use KeyCheck::{Accepted, Revoked, Stale, Unknown};
        let active = agent("a", json!({}));
        let revoked = agent("a", json!({"status": "revoked"}));
        let good = key(KeyState::Active, None, 1);
        let check = |key: &AgentKey, agent: Option<&AgentProfile>, secret: Option<AgentSecret>| {
            check_agent_key("h", key, agent, secret.as_ref())
        };
        assert_eq!(
            check(&good, Some(&active), Some(secret("h", false))),
            Accepted
        );
        assert_eq!(
            check(&good, Some(&active), Some(secret("other", false))),
            Stale(KeyState::Replaced)
        );
        assert_eq!(
            check(&good, Some(&active), Some(secret("h", true))),
            Stale(KeyState::Revoked)
        );
        assert_eq!(
            check(&good, Some(&revoked), Some(secret("h", false))),
            Stale(KeyState::Revoked)
        );
        assert_eq!(check(&good, Some(&active), None), Unknown);
        assert_eq!(check(&good, None, Some(secret("h", false))), Unknown);
        let replaced = key(KeyState::Replaced, None, 1);
        assert_eq!(
            check(&replaced, Some(&active), Some(secret("h", false))),
            Unknown
        );
        let ended = key(KeyState::Revoked, None, 1);
        assert_eq!(
            check(&ended, Some(&active), Some(secret("h", false))),
            Revoked
        );
    }

    #[test]
    fn a_key_of_a_registered_agent_needs_the_version_and_the_machine() {
        use KeyCheck::{Accepted, Revoked, Unknown};
        let of = |extra| agent(ID, extra);
        let registered = of(json!({"machine_id": "m", "key_version": 2}));
        // `agent_secrets`, which an older server can create, counts for nothing.
        let check = |key: AgentKey, agent: &AgentProfile| {
            check_agent_key("h", &key, Some(agent), Some(&secret("other", true)))
        };
        let active = |machine, version| key(KeyState::Active, machine, version);
        assert_eq!(check(active(Some("m"), 2), &registered), Accepted);
        assert_eq!(check(active(Some("m"), 1), &registered), Unknown);
        assert_eq!(check(active(Some("other"), 2), &registered), Unknown);
        assert_eq!(check(active(None, 2), &registered), Unknown);
        // A record that an older server wrote again.
        assert_eq!(check(active(Some("m"), 2), &of(json!({}))), Revoked);
        assert_eq!(
            check(
                active(Some("m"), 2),
                &of(json!({"machine_id": "m", "key_version": 2, "status": "revoked"}))
            ),
            Revoked
        );
    }
}
