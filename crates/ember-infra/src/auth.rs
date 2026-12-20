use ember_domain::{
    API_KEY_PREFIX, AgentProfile, AgentStatus, DomainError, extract_prefix, hash_api_key,
    verify_hash_ct,
};
use tracing::warn;
use weave_firebase::{AuthError, FirebaseAuth, FirebaseAuthClaims};

use crate::repo::Repository;

/// Extracts the token from an `Authorization: Bearer <token>` header value.
fn extract_bearer(auth_header: Option<&str>) -> Result<&str, DomainError> {
    let raw = auth_header
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::Unauthorized("missing Authorization header".into()))?;
    let (scheme, token) = raw
        .split_once(' ')
        .ok_or_else(|| DomainError::Unauthorized("malformed Authorization header".into()))?;
    let token = token.trim();
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return Err(DomainError::Unauthorized(
            "Authorization header must use Bearer scheme".into(),
        ));
    }
    Ok(token)
}

/// Human authentication verifier wrapping [`weave_firebase::FirebaseAuth`].
#[derive(Clone)]
pub struct HumanAuth {
    inner: FirebaseAuth,
}

impl HumanAuth {
    /// Builds a [`HumanAuth`] verifier for `project_id`.
    ///
    /// Only the UIDs in `allowed_uids` are permitted (`403 Forbidden` otherwise). An empty list
    /// permits nobody, except in emulator mode, where it permits every user.
    /// When `emulator` is `true`, unsigned Firebase Auth Emulator JWTs are accepted.
    /// Emulator mode needs a `demo-` project ID and is refused on Cloud Run and App Engine,
    /// so this returns an error (and the server does not start) when that is not the case.
    pub fn new(
        project_id: impl Into<String>,
        allowed_uids: &[String],
        emulator: bool,
    ) -> Result<Self, DomainError> {
        let auth = FirebaseAuth::new(project_id)
            .map_err(|e| DomainError::InvalidInput(format!("invalid firebase project id: {e}")))?
            .emulator(emulator)
            .map_err(|e| {
                DomainError::InvalidInput(format!("firebase auth emulator mode refused: {e}"))
            })?;
        Ok(Self::with_allowlist(auth, allowed_uids, emulator))
    }

    /// Applies the allowlist rule of [`Self::new`] to `auth`.
    fn with_allowlist(mut auth: FirebaseAuth, allowed_uids: &[String], emulator: bool) -> Self {
        if let Some(warning) = allowlist_warning(allowed_uids, emulator) {
            warn!("{warning}");
        }
        if !emulator || !allowed_uids.is_empty() {
            auth = auth.allow_uids(allowed_uids.iter().cloned());
        }
        Self { inner: auth }
    }

    /// Wraps a preconfigured [`FirebaseAuth`] instance (useful in tests).
    pub fn from_firebase_auth(inner: FirebaseAuth) -> Self {
        Self { inner }
    }

    /// Returns a reference to the underlying [`FirebaseAuth`].
    pub fn inner(&self) -> &FirebaseAuth {
        &self.inner
    }

    /// Verifies an `Authorization: Bearer <id_token>` header value.
    ///
    /// Maps [`AuthError::ForbiddenUid`] to [`DomainError::NotAllowlisted`] (HTTP 403),
    /// and missing or invalid tokens to [`DomainError::Unauthorized`] (HTTP 401).
    pub async fn verify_bearer(
        &self,
        auth_header: Option<&str>,
    ) -> Result<FirebaseAuthClaims, DomainError> {
        let token = extract_bearer(auth_header)?;
        self.inner.verify(token).await.map_err(|err| match err {
            AuthError::ForbiddenUid => {
                DomainError::NotAllowlisted("user UID is not in the allowlist".into())
            }
            other => DomainError::Unauthorized(other.to_string()),
        })
    }
}

/// The startup warning for this allowlist setup, if it needs one.
fn allowlist_warning(allowed_uids: &[String], emulator: bool) -> Option<&'static str> {
    (!emulator && allowed_uids.is_empty()).then_some(
        "no allowed UIDs are configured, so every signed-in user gets 403 Forbidden; \
         set EMBER_ALLOWED_UIDS or `allowed_uids` in the config file",
    )
}

/// Machine-to-machine agent API key verifier.
#[derive(Debug, Clone, Default)]
pub struct AgentAuth;

impl AgentAuth {
    pub fn new() -> Self {
        Self
    }

    /// Verifies an `Authorization: Bearer emb_<8hex>_<32hex>` agent API key against `repo`.
    pub async fn verify_bearer(
        &self,
        repo: &dyn Repository,
        auth_header: Option<&str>,
    ) -> Result<AgentProfile, DomainError> {
        let token = extract_bearer(auth_header)?;
        if !token.starts_with(API_KEY_PREFIX) || extract_prefix(token).is_none() {
            return Err(DomainError::Unauthorized(
                "invalid agent API key format".into(),
            ));
        }

        let key_hash = hash_api_key(token);
        let Some((profile, secret)) = repo.find_agent_by_key_hash(&key_hash).await? else {
            return Err(DomainError::Unauthorized("unknown agent API key".into()));
        };

        if !verify_hash_ct(&secret.key_hash, &key_hash) {
            return Err(DomainError::Unauthorized("invalid agent API key".into()));
        }
        if profile.status != AgentStatus::Active || secret.revoked_at.is_some() {
            return Err(DomainError::Unauthorized("agent API key is revoked".into()));
        }

        Ok(profile)
    }
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::rsa::{KeyPair, KeySize};
    use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use chrono::Utc;
    use ember_domain::{AgentSecret, generate_api_key};
    use serde_json::json;

    use super::*;
    use crate::memory_repo::InMemoryRepository;

    fn unsigned_emulator_jwt(project_id: &str, uid: &str) -> String {
        let now = Utc::now().timestamp() as u64;
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(
            json!({
                "iss": format!("https://securetoken.google.com/{project_id}"),
                "aud": project_id,
                "sub": uid,
                "iat": now,
                "auth_time": now,
                "exp": now + 3600,
                "email": format!("{uid}@example.com"),
                "email_verified": true,
            })
            .to_string(),
        );
        format!("{header}.{payload}.")
    }

    /// Like [`unsigned_emulator_jwt`], but without the `auth_time` claim that Firebase sends.
    fn unsigned_emulator_jwt_without_auth_time(project_id: &str, uid: &str) -> String {
        let now = Utc::now().timestamp() as u64;
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(
            json!({
                "iss": format!("https://securetoken.google.com/{project_id}"),
                "aud": project_id,
                "sub": uid,
                "iat": now,
                "exp": now + 3600,
            })
            .to_string(),
        );
        format!("{header}.{payload}.")
    }

    #[test]
    fn emulator_is_refused_for_a_project_without_demo_prefix() {
        let err = HumanAuth::new("ember-prod", &[], true)
            .err()
            .expect("emulator mode must not start for a non-demo project");
        assert!(err.to_string().contains("demo-"), "unclear error: {err}");

        assert!(
            HumanAuth::new("ember-prod", &[], false).is_ok(),
            "without emulator mode a non-demo project must start"
        );
    }

    #[tokio::test]
    async fn token_without_auth_time_is_unauthorized() {
        let auth = HumanAuth::new("demo-ember", &[], true).unwrap();
        let tok = unsigned_emulator_jwt_without_auth_time("demo-ember", "uid-alice");
        assert!(matches!(
            auth.verify_bearer(Some(&format!("Bearer {tok}"))).await,
            Err(DomainError::Unauthorized(_))
        ));
    }

    #[tokio::test]
    async fn human_auth_maps_forbidden_uid_to_403_and_invalid_to_401() {
        let auth = HumanAuth::new("demo-ember", &["uid-alice".into()], true).unwrap();

        // Missing header -> Unauthorized (401)
        assert!(matches!(
            auth.verify_bearer(None).await,
            Err(DomainError::Unauthorized(_))
        ));

        // Valid allowlisted emulator token -> Ok
        let alice_tok = unsigned_emulator_jwt("demo-ember", "uid-alice");
        let claims = auth
            .verify_bearer(Some(&format!("Bearer {alice_tok}")))
            .await
            .expect("alice accepted");
        assert_eq!(claims.uid, "uid-alice");

        // Valid token for non-allowlisted UID -> Forbidden (403)
        let bob_tok = unsigned_emulator_jwt("demo-ember", "uid-bob");
        assert!(matches!(
            auth.verify_bearer(Some(&format!("Bearer {bob_tok}"))).await,
            Err(DomainError::NotAllowlisted(_))
        ));
    }

    /// A production-mode verifier with a key made for this test, and a signer of its tokens.
    fn signed_fixture(project_id: &str) -> (FirebaseAuth, impl Fn(&str) -> String) {
        let key = KeyPair::generate(KeySize::Rsa2048).expect("generate RSA key");
        let key_set = json!({ "keys": [{
            "kty": "RSA",
            "alg": "RS256",
            "kid": "test-key",
            "n": URL_SAFE_NO_PAD.encode(key.public_key().modulus().big_endian_without_leading_zero()),
            "e": URL_SAFE_NO_PAD.encode(key.public_key().exponent().big_endian_without_leading_zero()),
        }]})
        .to_string();
        let auth = FirebaseAuth::with_keys(project_id, &key_set).expect("key set");

        let project_id = project_id.to_owned();
        let sign = move |uid: &str| {
            let now = Utc::now().timestamp() as u64;
            let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","kid":"test-key","typ":"JWT"}"#);
            let payload = URL_SAFE_NO_PAD.encode(
                json!({
                    "iss": format!("https://securetoken.google.com/{project_id}"),
                    "aud": project_id,
                    "sub": uid,
                    "iat": now,
                    "auth_time": now,
                    "exp": now + 3600,
                })
                .to_string(),
            );
            let message = format!("{header}.{payload}");
            let mut signature = vec![0; key.public_modulus_len()];
            key.sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                message.as_bytes(),
                &mut signature,
            )
            .expect("sign token");
            format!("Bearer {message}.{}", URL_SAFE_NO_PAD.encode(signature))
        };
        (auth, sign)
    }

    #[tokio::test]
    async fn without_an_allowlist_a_valid_token_is_forbidden() {
        let (auth, sign) = signed_fixture("ember-prod");
        let auth = HumanAuth::with_allowlist(auth, &[], false);

        let result = auth.verify_bearer(Some(&sign("uid-alice"))).await;
        assert!(
            matches!(result, Err(DomainError::NotAllowlisted(_))),
            "expected 403, got {result:?}"
        );
    }

    #[tokio::test]
    async fn with_an_allowlist_only_listed_uids_pass() {
        let (auth, sign) = signed_fixture("ember-prod");
        let auth = HumanAuth::with_allowlist(auth, &["uid-alice".into()], false);

        let claims = auth
            .verify_bearer(Some(&sign("uid-alice")))
            .await
            .expect("listed uid");
        assert_eq!(claims.uid, "uid-alice");
        assert!(matches!(
            auth.verify_bearer(Some(&sign("uid-bob"))).await,
            Err(DomainError::NotAllowlisted(_))
        ));
    }

    #[tokio::test]
    async fn emulator_without_an_allowlist_accepts_any_user() {
        let auth = HumanAuth::new("demo-ember", &[], true).unwrap();
        let token = unsigned_emulator_jwt("demo-ember", "uid-anyone");
        auth.verify_bearer(Some(&format!("Bearer {token}")))
            .await
            .expect("emulator mode needs no allowlist");
    }

    #[test]
    fn startup_warns_only_when_nobody_can_sign_in() {
        let warning = allowlist_warning(&[], false).expect("warning");
        assert!(warning.contains("EMBER_ALLOWED_UIDS"), "unclear: {warning}");
        assert!(allowlist_warning(&[], true).is_none());
        assert!(allowlist_warning(&["uid-alice".into()], false).is_none());
    }

    #[tokio::test]
    async fn agent_auth_validates_prefix_hash_and_active_status() {
        let repo = InMemoryRepository::new();
        let auth = AgentAuth::new();
        let now = Utc::now();
        let (raw_key, prefix, key_hash) = generate_api_key();

        let profile = AgentProfile {
            id: "agent-1".into(),
            project_id: "default".into(),
            name: "Worker".into(),
            slug: "worker".into(),
            description: String::new(),
            capabilities: Vec::new(),
            status: AgentStatus::Active,
            key_prefix: prefix.clone(),
            last_polled_at: None,
            created_at: now,
            updated_at: now,
            revoked_at: None,
            mentions_read_at: None,
            machine_id: None,
            created_by: None,
            key_version: None,
        };
        let secret = AgentSecret {
            agent_id: "agent-1".into(),
            key_hash,
            key_prefix: prefix,
            created_at: now,
            revoked_at: None,
        };
        repo.create_agent(profile, secret).await.unwrap();

        // Valid key succeeds.
        let authed = auth
            .verify_bearer(&repo, Some(&format!("Bearer {raw_key}")))
            .await
            .expect("valid key");
        assert_eq!(authed.id, "agent-1");

        // Wrong prefix fails.
        assert!(matches!(
            auth.verify_bearer(&repo, Some("Bearer not-an-ember-key"))
                .await,
            Err(DomainError::Unauthorized(_))
        ));

        // Revoked agent fails.
        repo.revoke_agent("agent-1", Utc::now()).await.unwrap();
        assert!(matches!(
            auth.verify_bearer(&repo, Some(&format!("Bearer {raw_key}")))
                .await,
            Err(DomainError::Unauthorized(_))
        ));
    }
}
