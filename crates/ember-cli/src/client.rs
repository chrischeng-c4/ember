use std::path::Path;

use ember_domain::{
    AgentProfile, ApiErrorBody, ArtifactMeta, AskApprovalRequest, CheckpointTaskRequest,
    ClaimTaskRequest, CompleteTaskRequest, FailTaskRequest, MemoryEntry, MemoryQuery, Message,
    PollResponse, PostMessageRequest, PutMemoryRequest, Task,
};
use reqwest::Url;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderName, HeaderValue};
use reqwest::redirect;
use serde::de::DeserializeOwned;

use crate::config::is_loopback;
use crate::error::CliError;

const HEADER_X_FILENAME: HeaderName = HeaderName::from_static("x-filename");
const MAX_REDIRECTS: usize = 10;

/// HTTP client for the Ember Agent REST API.
#[derive(Debug, Clone)]
pub struct EmberClient {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
}

impl EmberClient {
    /// Creates a new client targeting `base_url` (no trailing slash) with the given Bearer `api_key`.
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Result<Self, CliError> {
        let base_url = base_url.into().trim_end_matches('/').to_owned();
        let mut builder = reqwest::Client::builder().redirect(same_origin_redirects());
        // A proxy would receive a plain-text loopback request, key included.
        if Url::parse(&base_url).is_ok_and(|url| url.scheme() == "http" && is_loopback(&url)) {
            builder = builder.no_proxy();
        }
        Ok(Self {
            http: builder.build()?,
            base_url,
            api_key: api_key.into(),
        })
    }

    fn auth_header(&self) -> Result<HeaderValue, CliError> {
        HeaderValue::from_str(&format!("Bearer {}", self.api_key))
            .map_err(|err| CliError::InvalidInput(format!("invalid API key header value: {err}")))
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    /// Removes the API key from text that the server sent.
    fn redact(&self, text: &str) -> String {
        if self.api_key.is_empty() {
            return text.to_owned();
        }
        text.replace(&self.api_key, "[redacted]")
    }

    async fn parse_error(&self, resp: reqwest::Response) -> CliError {
        let status = resp.status();
        let status_u16 = status.as_u16();
        if status.is_redirection() {
            return CliError::Api {
                status: status_u16,
                code: None,
                message: "the hub sent a redirect that was not followed (only redirects within \
                          the same origin are); check the hub URL"
                    .into(),
            };
        }
        let body = resp.text().await.unwrap_or_default();

        if let Ok(api_err) = serde_json::from_str::<ApiErrorBody>(&body) {
            return CliError::Api {
                status: status_u16,
                code: Some(self.redact(&api_err.code)),
                message: self.redact(&api_err.message),
            };
        }

        let trimmed = body.trim();
        let message = if trimmed.is_empty() {
            status
                .canonical_reason()
                .unwrap_or("request failed")
                .to_owned()
        } else {
            self.redact(trimmed)
        };

        CliError::Api {
            status: status_u16,
            code: None,
            message,
        }
    }

    async fn handle_json<T: DeserializeOwned>(
        &self,
        resp: reqwest::Response,
    ) -> Result<T, CliError> {
        if !resp.status().is_success() {
            return Err(self.parse_error(resp).await);
        }
        let parsed = resp.json::<T>().await?;
        Ok(parsed)
    }

    async fn handle_bytes(&self, resp: reqwest::Response) -> Result<Vec<u8>, CliError> {
        if !resp.status().is_success() {
            return Err(self.parse_error(resp).await);
        }
        let bytes = resp.bytes().await?;
        Ok(bytes.to_vec())
    }

    /// `GET /api/v1/agent/me`
    pub async fn whoami(&self) -> Result<AgentProfile, CliError> {
        let resp = self
            .http
            .get(self.url("/api/v1/agent/me"))
            .header(AUTHORIZATION, self.auth_header()?)
            .send()
            .await?;
        self.handle_json(resp).await
    }

    /// `GET /api/v1/agent/poll`
    pub async fn poll(&self) -> Result<PollResponse, CliError> {
        let resp = self
            .http
            .get(self.url("/api/v1/agent/poll"))
            .header(AUTHORIZATION, self.auth_header()?)
            .send()
            .await?;
        self.handle_json(resp).await
    }

    /// `POST /api/v1/agent/tasks/{id}/claim`
    pub async fn claim(&self, task_id: &str, req: &ClaimTaskRequest) -> Result<Task, CliError> {
        let resp = self
            .http
            .post(self.url(&format!("/api/v1/agent/tasks/{task_id}/claim")))
            .header(AUTHORIZATION, self.auth_header()?)
            .json(req)
            .send()
            .await?;
        self.handle_json(resp).await
    }

    /// `POST /api/v1/agent/tasks/{id}/checkpoint`
    pub async fn checkpoint(
        &self,
        task_id: &str,
        req: &CheckpointTaskRequest,
    ) -> Result<Task, CliError> {
        let resp = self
            .http
            .post(self.url(&format!("/api/v1/agent/tasks/{task_id}/checkpoint")))
            .header(AUTHORIZATION, self.auth_header()?)
            .json(req)
            .send()
            .await?;
        self.handle_json(resp).await
    }

    /// `POST /api/v1/agent/tasks/{id}/ask-approval`
    pub async fn ask_approval(
        &self,
        task_id: &str,
        req: &AskApprovalRequest,
    ) -> Result<Task, CliError> {
        let resp = self
            .http
            .post(self.url(&format!("/api/v1/agent/tasks/{task_id}/ask-approval")))
            .header(AUTHORIZATION, self.auth_header()?)
            .json(req)
            .send()
            .await?;
        self.handle_json(resp).await
    }

    /// `POST /api/v1/agent/tasks/{id}/complete`
    pub async fn complete(
        &self,
        task_id: &str,
        req: &CompleteTaskRequest,
        post_to_thread: bool,
    ) -> Result<Task, CliError> {
        let path = if post_to_thread {
            format!("/api/v1/agent/tasks/{task_id}/complete?post_to_thread=true")
        } else {
            format!("/api/v1/agent/tasks/{task_id}/complete")
        };
        let resp = self
            .http
            .post(self.url(&path))
            .header(AUTHORIZATION, self.auth_header()?)
            .json(req)
            .send()
            .await?;
        self.handle_json(resp).await
    }

    /// `POST /api/v1/agent/tasks/{id}/fail`
    pub async fn fail(&self, task_id: &str, req: &FailTaskRequest) -> Result<Task, CliError> {
        let resp = self
            .http
            .post(self.url(&format!("/api/v1/agent/tasks/{task_id}/fail")))
            .header(AUTHORIZATION, self.auth_header()?)
            .json(req)
            .send()
            .await?;
        self.handle_json(resp).await
    }

    /// `POST /api/v1/agent/threads/{thread_id}/messages`
    pub async fn post_message(
        &self,
        thread_id: &str,
        req: &PostMessageRequest,
    ) -> Result<Message, CliError> {
        let resp = self
            .http
            .post(self.url(&format!("/api/v1/agent/threads/{thread_id}/messages")))
            .header(AUTHORIZATION, self.auth_header()?)
            .json(req)
            .send()
            .await?;
        self.handle_json(resp).await
    }

    /// `POST /api/v1/artifacts`
    pub async fn upload_artifact(
        &self,
        filename: &str,
        content_type: &str,
        bytes: Vec<u8>,
    ) -> Result<ArtifactMeta, CliError> {
        let filename_val = HeaderValue::from_str(filename).map_err(|err| {
            CliError::InvalidInput(format!("invalid filename header '{filename}': {err}"))
        })?;
        let ct_val = HeaderValue::from_str(content_type).map_err(|err| {
            CliError::InvalidInput(format!(
                "invalid content-type header '{content_type}': {err}"
            ))
        })?;

        let resp = self
            .http
            .post(self.url("/api/v1/artifacts"))
            .header(AUTHORIZATION, self.auth_header()?)
            .header(HEADER_X_FILENAME, filename_val)
            .header(CONTENT_TYPE, ct_val)
            .body(bytes)
            .send()
            .await?;
        self.handle_json(resp).await
    }

    /// `GET /api/v1/artifacts/{id}`
    pub async fn download_artifact(&self, artifact_id: &str) -> Result<Vec<u8>, CliError> {
        let resp = self
            .http
            .get(self.url(&format!("/api/v1/artifacts/{artifact_id}")))
            .header(AUTHORIZATION, self.auth_header()?)
            .send()
            .await?;
        self.handle_bytes(resp).await
    }

    /// `GET /api/v1/memories`
    pub async fn list_memories(&self, query: &MemoryQuery) -> Result<Vec<MemoryEntry>, CliError> {
        let mut params: Vec<String> = Vec::new();
        if let Some(scope) = &query.scope {
            params.push(format!(
                "scope={}",
                encode_query_component(&scope.as_scope_key())
            ));
        }
        if let Some(q) = &query.q {
            params.push(format!("q={}", encode_query_component(q)));
        }
        if let Some(tag) = &query.tag {
            params.push(format!("tag={}", encode_query_component(tag)));
        }
        if let Some(limit) = query.limit {
            params.push(format!("limit={limit}"));
        }

        let path = if params.is_empty() {
            "/api/v1/memories".to_owned()
        } else {
            format!("/api/v1/memories?{}", params.join("&"))
        };

        let resp = self
            .http
            .get(self.url(&path))
            .header(AUTHORIZATION, self.auth_header()?)
            .send()
            .await?;
        self.handle_json(resp).await
    }

    /// `POST /api/v1/memories`
    pub async fn put_memory(&self, req: &PutMemoryRequest) -> Result<MemoryEntry, CliError> {
        let resp = self
            .http
            .post(self.url("/api/v1/memories"))
            .header(AUTHORIZATION, self.auth_header()?)
            .json(req)
            .send()
            .await?;
        self.handle_json(resp).await
    }
}

/// Follows a redirect only within the origin (scheme, host and port) of the first request,
/// so the key is sent to the configured host only.
fn same_origin_redirects() -> redirect::Policy {
    redirect::Policy::custom(|attempt| {
        if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error("too many redirects")
        } else if is_same_origin(&attempt.previous()[0], attempt.url()) {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

fn is_same_origin(first: &Url, next: &Url) -> bool {
    first.origin() == next.origin()
}

/// Percent-encodes a single URL query parameter value (RFC 3986 unreserved characters pass through).
fn encode_query_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

/// Guesses a MIME content type from a file extension, defaulting to `application/octet-stream`.
pub fn guess_content_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());

    match ext.as_deref() {
        Some("txt" | "log") => "text/plain; charset=utf-8",
        Some("md" | "markdown") => "text/markdown; charset=utf-8",
        Some("json") => "application/json",
        Some("csv") => "text/csv; charset=utf-8",
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "application/javascript",
        Some("xml") => "application/xml",
        Some("yaml" | "yml") => "application/yaml",
        Some("toml") => "application/toml",
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("zip") => "application/zip",
        Some("gz") => "application/gzip",
        Some("tar") => "application/x-tar",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_origin_means_same_scheme_host_and_port() {
        let url = |raw: &str| Url::parse(raw).expect("url");
        let first = url("https://hub.example.com/a");

        assert!(is_same_origin(
            &first,
            &url("https://hub.example.com:443/b")
        ));
        for next in [
            "http://hub.example.com/a",
            "http://hub.example.com:443/a",
            "https://hub.example.com:8443/a",
            "https://other.example.com/a",
        ] {
            assert!(!is_same_origin(&first, &url(next)), "{next}");
        }
    }
}
