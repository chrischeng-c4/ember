//! Browser bridge for Firebase Auth/Firestore/FCM (`window.__emberFirebase`) and authenticated
//! REST calls to `ember-api`.
//!
//! Every public function exists on both `wasm32` and native SSR targets so UI views compile
//! cleanly without scattered `#[cfg]` blocks.

use std::fmt;
use std::future::Future;

use ember_domain::{ApiErrorBody, ClientConfig};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Signed-in human user reported by `window.__emberFirebase`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthUser {
    pub uid: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub is_demo: bool,
}

impl AuthUser {
    /// Returns the most readable label available for the signed-in user.
    pub fn label(&self) -> &str {
        if !self.display_name.is_empty() {
            &self.display_name
        } else if !self.email.is_empty() {
            &self.email
        } else {
            &self.uid
        }
    }
}

/// Error returned by REST calls to `ember-api`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.status == 0 {
            write!(f, "{}", self.message)
        } else {
            write!(f, "[{} {}] {}", self.status, self.code, self.message)
        }
    }
}

impl std::error::Error for ApiError {}

/// Parses an HTTP error response body into an [`ApiError`], decoding [`ApiErrorBody`] when valid.
pub fn parse_error_reply(status: u16, body: &str) -> ApiError {
    if let Ok(parsed) = serde_json::from_str::<ApiErrorBody>(body) {
        return ApiError {
            status,
            code: parsed.code,
            message: parsed.message,
        };
    }
    let trimmed = body.trim();
    ApiError {
        status,
        code: format!("HTTP_{status}"),
        message: if trimmed.is_empty() {
            format!("request failed with status {status}")
        } else {
            trimmed.to_owned()
        },
    }
}

/// Percent-encodes a query parameter value for use in REST URLs.
pub fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(hex_digit(byte >> 4));
            out.push(hex_digit(byte & 0x0f));
        }
    }
    out
}

fn hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

/// Extracts a named query parameter from a raw query string (`?thread=abc&task=def`).
pub fn parse_query_param(search: &str, name: &str) -> Option<String> {
    let trimmed = search.strip_prefix('?').unwrap_or(search);
    for pair in trimmed.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == name
            && !v.is_empty()
        {
            return Some(v.to_owned());
        }
    }
    None
}

/// Picks the filename to save a download as, from its `Content-Disposition` header.
pub fn download_filename(disposition: Option<&str>, fallback: &str) -> String {
    let _ = disposition;
    fallback.to_owned()
}

/// Handle returned by [`subscribe_collection`] to release a live Firestore subscription.
pub struct SubscriptionHandle {
    #[cfg(target_arch = "wasm32")]
    unsub: Option<js_sys::Function>,
    #[cfg(target_arch = "wasm32")]
    _closure: Option<wasm_bindgen::closure::Closure<dyn FnMut()>>,
}

impl SubscriptionHandle {
    /// Empty no-op handle.
    pub fn empty() -> Self {
        Self {
            #[cfg(target_arch = "wasm32")]
            unsub: None,
            #[cfg(target_arch = "wasm32")]
            _closure: None,
        }
    }

    /// Cancels the underlying JS subscription if active.
    pub fn unsubscribe(&mut self) {
        #[cfg(target_arch = "wasm32")]
        {
            if let Some(unsub) = self.unsub.take() {
                let _ = unsub.call0(&wasm_bindgen::JsValue::NULL);
            }
            self._closure = None;
        }
    }
}

impl Drop for SubscriptionHandle {
    fn drop(&mut self) {
        self.unsubscribe();
    }
}

/// Spawns an asynchronous task on the browser event loop (no-op on SSR).
pub fn spawn_local<F>(future: F)
where
    F: Future<Output = ()> + 'static,
{
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(future);
    #[cfg(not(target_arch = "wasm32"))]
    drop(future);
}

/// Initializes `window.__emberFirebase` (or fetches `/api/v1/config` directly) and returns
/// [`ClientConfig`].
#[allow(clippy::unused_async)]
pub async fn init_firebase() -> Result<ClientConfig, String> {
    #[cfg(target_arch = "wasm32")]
    {
        js::init_firebase().await
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Ok(ClientConfig::default())
    }
}

/// Signs in with Google via Firebase Auth popup.
#[allow(clippy::unused_async)]
pub async fn sign_in_google() -> Result<AuthUser, String> {
    #[cfg(target_arch = "wasm32")]
    {
        js::sign_in_google().await
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Err("browser only".to_owned())
    }
}

/// Signs in (or creates) a demo user in the Firebase Auth Emulator.
#[allow(clippy::unused_async)]
pub async fn sign_in_emulator_demo(
    email: &str,
    password: &str,
    display_name: &str,
) -> Result<AuthUser, String> {
    #[cfg(target_arch = "wasm32")]
    {
        js::sign_in_emulator_demo(email, password, display_name).await
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (email, password, display_name);
        Err("browser only".to_owned())
    }
}

/// Configures a manual bearer token / local dev fallback user when the Firebase Emulator is offline.
#[allow(clippy::unused_async)]
pub async fn set_manual_token(token: &str, display_name: &str) -> Result<AuthUser, String> {
    #[cfg(target_arch = "wasm32")]
    {
        js::set_manual_token(token, display_name).await
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (token, display_name);
        Err("browser only".to_owned())
    }
}

/// Signs out the current user.
#[allow(clippy::unused_async)]
pub async fn sign_out() -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    {
        js::sign_out().await
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Ok(())
    }
}

/// Retrieves the current Firebase ID token (or manual dev token), if signed in.
#[allow(clippy::unused_async)]
pub async fn get_id_token() -> Result<Option<String>, String> {
    #[cfg(target_arch = "wasm32")]
    {
        js::get_id_token().await
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Ok(None)
    }
}

/// Retrieves an optional Firebase App Check token if active on the page.
#[allow(clippy::unused_async)]
pub async fn get_app_check_token() -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        js::get_app_check_token().await
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        None
    }
}

/// Subscribes to Firebase Auth state changes for the lifetime of the workspace.
pub fn on_auth_change(callback: impl FnMut(Option<AuthUser>) + 'static) {
    #[cfg(target_arch = "wasm32")]
    {
        js::on_auth_change(callback);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = callback;
    }
}

/// Subscribes to a Firestore collection path (`"threads"`, `"tasks"`, `"threads/<id>/messages"`)
/// via `window.__emberFirebase.subscribeCollection` and invokes `callback` whenever snapshots arrive.
pub fn subscribe_collection(path: &str, callback: impl FnMut() + 'static) -> SubscriptionHandle {
    #[cfg(target_arch = "wasm32")]
    {
        js::subscribe_collection(path, callback)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (path, callback);
        SubscriptionHandle::empty()
    }
}

/// Requests browser notification permission, registers `/firebase-messaging-sw.js`, and returns
/// the FCM registration token.
#[allow(clippy::unused_async)]
pub async fn enable_push() -> Result<String, String> {
    #[cfg(target_arch = "wasm32")]
    {
        js::enable_push().await
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Err("browser only".to_owned())
    }
}

/// Reads a query parameter from `window.location.search`.
pub fn query_param(name: &str) -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        let search = web_sys::window()?.location().search().ok()?;
        parse_query_param(&search, name)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = name;
        None
    }
}

/// Returns `navigator.userAgent` in the browser.
pub fn user_agent() -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()?.navigator().user_agent().ok()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        None
    }
}

/// Performs an authenticated JSON `GET` request to `ember-api`.
pub async fn api_get<Resp: DeserializeOwned>(path: &str) -> Result<Resp, ApiError> {
    api_request::<(), Resp>("GET", path, None).await
}

/// Performs an authenticated JSON `POST` request with a JSON body and deserializes the response.
pub async fn api_post<Req: Serialize, Resp: DeserializeOwned>(
    path: &str,
    body: &Req,
) -> Result<Resp, ApiError> {
    api_request("POST", path, Some(body)).await
}

/// Performs an authenticated `POST` request without a body and deserializes the JSON response.
pub async fn api_post_no_body<Resp: DeserializeOwned>(path: &str) -> Result<Resp, ApiError> {
    api_request::<(), Resp>("POST", path, None).await
}

/// Performs an authenticated `POST` request ignoring any response body.
pub async fn api_post_empty(path: &str) -> Result<(), ApiError> {
    api_request_empty::<()>("POST", path, None).await
}

/// Performs an authenticated `DELETE` request ignoring any response body.
pub async fn api_delete(path: &str) -> Result<(), ApiError> {
    api_request_empty::<()>("DELETE", path, None).await
}

/// Performs an authenticated JSON request and deserializes the response body.
#[allow(clippy::unused_async)]
pub async fn api_request<Req: Serialize, Resp: DeserializeOwned>(
    method: &str,
    path: &str,
    body: Option<&Req>,
) -> Result<Resp, ApiError> {
    let json_body = match body {
        Some(payload) => Some(serde_json::to_string(payload).map_err(|err| ApiError {
            status: 0,
            code: "SERIALIZE_ERROR".to_owned(),
            message: err.to_string(),
        })?),
        None => None,
    };

    #[cfg(target_arch = "wasm32")]
    {
        let (status, text) = js::fetch_json(method, path, json_body.as_deref()).await?;
        if !(200..300).contains(&status) {
            return Err(parse_error_reply(status, &text));
        }
        serde_json::from_str(&text).map_err(|err| ApiError {
            status,
            code: "DECODE_ERROR".to_owned(),
            message: format!("failed to parse response: {err}"),
        })
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (method, path, json_body);
        Err(ApiError {
            status: 0,
            code: "NOT_IN_BROWSER".to_owned(),
            message: "API requests run only in the browser".to_owned(),
        })
    }
}

/// Performs an authenticated request that returns no structured response body.
#[allow(clippy::unused_async)]
pub async fn api_request_empty<Req: Serialize>(
    method: &str,
    path: &str,
    body: Option<&Req>,
) -> Result<(), ApiError> {
    let json_body = match body {
        Some(payload) => Some(serde_json::to_string(payload).map_err(|err| ApiError {
            status: 0,
            code: "SERIALIZE_ERROR".to_owned(),
            message: err.to_string(),
        })?),
        None => None,
    };

    #[cfg(target_arch = "wasm32")]
    {
        let (status, text) = js::fetch_json(method, path, json_body.as_deref()).await?;
        if !(200..300).contains(&status) {
            return Err(parse_error_reply(status, &text));
        }
        Ok(())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (method, path, json_body);
        Err(ApiError {
            status: 0,
            code: "NOT_IN_BROWSER".to_owned(),
            message: "API requests run only in the browser".to_owned(),
        })
    }
}

#[cfg(target_arch = "wasm32")]
mod js {
    use ember_domain::ClientConfig;
    use js_sys::{Function, JSON, Object, Promise, Reflect};
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::JsFuture;

    use super::{ApiError, AuthUser, SubscriptionHandle};

    fn js_error_message(error: &JsValue) -> String {
        error
            .dyn_ref::<js_sys::Error>()
            .map(|err| String::from(err.message()))
            .or_else(|| error.as_string())
            .unwrap_or_else(|| "unknown browser error".to_owned())
    }

    fn get_bridge() -> Option<JsValue> {
        let global = JsValue::from(js_sys::global());
        Reflect::get(&global, &JsValue::from_str("__emberFirebase"))
            .ok()
            .filter(JsValue::is_object)
    }

    fn get_fn(obj: &JsValue, name: &str) -> Option<Function> {
        Reflect::get(obj, &JsValue::from_str(name))
            .ok()?
            .dyn_into()
            .ok()
    }

    async fn await_js(call: Result<JsValue, JsValue>) -> Result<JsValue, String> {
        let val = call.map_err(|e| js_error_message(&e))?;
        JsFuture::from(Promise::resolve(&val))
            .await
            .map_err(|e| js_error_message(&e))
    }

    fn decode_js_value<T: serde::de::DeserializeOwned>(val: &JsValue) -> Result<T, String> {
        let json_str = JSON::stringify(val)
            .map_err(|e| js_error_message(&e))?
            .as_string()
            .ok_or_else(|| "JS value did not serialize to JSON".to_owned())?;
        serde_json::from_str(&json_str).map_err(|err| format!("JSON decode error: {err}"))
    }

    pub(super) async fn init_firebase() -> Result<ClientConfig, String> {
        if let Some(bridge) = get_bridge()
            && let Some(init_fn) = get_fn(&bridge, "init")
        {
            let val = await_js(init_fn.call0(&bridge)).await?;
            return decode_js_value(&val);
        }

        // Fallback: fetch `/api/v1/config` directly if bridge script is not loaded yet.
        let (status, body) = fetch_json("GET", "/api/v1/config", None)
            .await
            .map_err(|e| e.to_string())?;
        if !(200..300).contains(&status) {
            return Err(format!("failed to fetch /api/v1/config ({status})"));
        }
        serde_json::from_str(&body).map_err(|err| format!("invalid ClientConfig JSON: {err}"))
    }

    pub(super) async fn sign_in_google() -> Result<AuthUser, String> {
        let bridge = get_bridge().ok_or_else(|| "Firebase bridge not loaded".to_owned())?;
        let f = get_fn(&bridge, "signInGoogle")
            .ok_or_else(|| "signInGoogle unavailable on __emberFirebase".to_owned())?;
        let val = await_js(f.call0(&bridge)).await?;
        decode_js_value(&val)
    }

    pub(super) async fn sign_in_emulator_demo(
        email: &str,
        password: &str,
        display_name: &str,
    ) -> Result<AuthUser, String> {
        let bridge = get_bridge().ok_or_else(|| "Firebase bridge not loaded".to_owned())?;
        let f = get_fn(&bridge, "signInEmulatorDemo")
            .ok_or_else(|| "signInEmulatorDemo unavailable on __emberFirebase".to_owned())?;
        let val = await_js(f.call3(
            &bridge,
            &JsValue::from_str(email),
            &JsValue::from_str(password),
            &JsValue::from_str(display_name),
        ))
        .await?;
        decode_js_value(&val)
    }

    pub(super) async fn set_manual_token(
        token: &str,
        display_name: &str,
    ) -> Result<AuthUser, String> {
        let bridge = get_bridge().ok_or_else(|| "Firebase bridge not loaded".to_owned())?;
        let f = get_fn(&bridge, "setManualToken")
            .ok_or_else(|| "setManualToken unavailable on __emberFirebase".to_owned())?;
        let val = await_js(f.call2(
            &bridge,
            &JsValue::from_str(token),
            &JsValue::from_str(display_name),
        ))
        .await?;
        decode_js_value(&val)
    }

    pub(super) async fn sign_out() -> Result<(), String> {
        let Some(bridge) = get_bridge() else {
            return Ok(());
        };
        let Some(f) = get_fn(&bridge, "signOut") else {
            return Ok(());
        };
        let _ = await_js(f.call0(&bridge)).await?;
        Ok(())
    }

    pub(super) async fn get_id_token() -> Result<Option<String>, String> {
        let Some(bridge) = get_bridge() else {
            return Ok(None);
        };
        let Some(f) = get_fn(&bridge, "getIdToken") else {
            return Ok(None);
        };
        let val = await_js(f.call0(&bridge)).await?;
        if val.is_null() || val.is_undefined() {
            return Ok(None);
        }
        Ok(val.as_string().filter(|s| !s.is_empty()))
    }

    pub(super) async fn get_app_check_token() -> Option<String> {
        if let Some(bridge) = get_bridge()
            && let Some(f) = get_fn(&bridge, "getAppCheckToken")
            && let Ok(val) = await_js(f.call0(&bridge)).await
            && let Some(tok) = val.as_string().filter(|s| !s.is_empty())
        {
            return Some(tok);
        }
        // Also check `window.__weaveFirebase.token()` directly if available.
        let global = JsValue::from(js_sys::global());
        let weave_fb = Reflect::get(&global, &JsValue::from_str("__weaveFirebase"))
            .ok()
            .filter(JsValue::is_object)?;
        let token_fn = get_fn(&weave_fb, "token")?;
        let val = await_js(token_fn.call0(&weave_fb)).await.ok()?;
        val.as_string().filter(|s| !s.is_empty())
    }

    pub(super) fn on_auth_change(mut callback: impl FnMut(Option<AuthUser>) + 'static) {
        let Some(bridge) = get_bridge() else {
            return;
        };
        let Some(f) = get_fn(&bridge, "onAuthChange") else {
            return;
        };
        let closure = Closure::<dyn FnMut(JsValue)>::new(move |val: JsValue| {
            if val.is_null() || val.is_undefined() {
                callback(None);
            } else if let Ok(user) = decode_js_value::<AuthUser>(&val) {
                callback(Some(user));
            }
        });
        let _ = f.call1(&bridge, closure.as_ref().unchecked_ref());
        // Lives for the lifetime of the workspace island.
        closure.forget();
    }

    pub(super) fn subscribe_collection(
        path: &str,
        mut callback: impl FnMut() + 'static,
    ) -> SubscriptionHandle {
        let Some(bridge) = get_bridge() else {
            return SubscriptionHandle::empty();
        };
        let Some(f) = get_fn(&bridge, "subscribeCollection") else {
            return SubscriptionHandle::empty();
        };
        let closure = Closure::<dyn FnMut()>::new(move || {
            callback();
        });
        let unsub = f
            .call2(
                &bridge,
                &JsValue::from_str(path),
                closure.as_ref().unchecked_ref(),
            )
            .ok()
            .and_then(|val| val.dyn_into::<Function>().ok());
        SubscriptionHandle {
            unsub,
            _closure: Some(closure),
        }
    }

    pub(super) async fn enable_push() -> Result<String, String> {
        let bridge = get_bridge().ok_or_else(|| "Firebase bridge not loaded".to_owned())?;
        let f = get_fn(&bridge, "enablePush")
            .ok_or_else(|| "enablePush unavailable on __emberFirebase".to_owned())?;
        let val = await_js(f.call0(&bridge)).await?;
        val.as_string()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "No FCM token returned".to_owned())
    }

    pub(super) async fn fetch_json(
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> Result<(u16, String), ApiError> {
        let net_err = |msg: String| ApiError {
            status: 0,
            code: "NETWORK_ERROR".to_owned(),
            message: msg,
        };
        let js_err = |e: JsValue| net_err(js_error_message(&e));

        let headers = Object::new();
        Reflect::set(
            &headers,
            &JsValue::from_str("Accept"),
            &JsValue::from_str("application/json"),
        )
        .map_err(js_err)?;

        if body.is_some() {
            Reflect::set(
                &headers,
                &JsValue::from_str("Content-Type"),
                &JsValue::from_str("application/json"),
            )
            .map_err(js_err)?;
        }

        if let Ok(Some(token)) = get_id_token().await {
            let auth_val = format!("Bearer {token}");
            Reflect::set(
                &headers,
                &JsValue::from_str("Authorization"),
                &JsValue::from_str(&auth_val),
            )
            .map_err(js_err)?;
        }

        if let Some(app_check) = get_app_check_token().await {
            Reflect::set(
                &headers,
                &JsValue::from_str("x-firebase-appcheck"),
                &JsValue::from_str(&app_check),
            )
            .map_err(js_err)?;
        }

        let init = Object::new();
        Reflect::set(
            &init,
            &JsValue::from_str("method"),
            &JsValue::from_str(method),
        )
        .map_err(js_err)?;
        Reflect::set(&init, &JsValue::from_str("headers"), &headers).map_err(js_err)?;
        if let Some(payload) = body {
            Reflect::set(
                &init,
                &JsValue::from_str("body"),
                &JsValue::from_str(payload),
            )
            .map_err(js_err)?;
        }

        let global = JsValue::from(js_sys::global());
        let fetch = get_fn(&global, "fetch")
            .ok_or_else(|| net_err("browser does not support fetch".to_owned()))?;
        let response = await_js(fetch.call2(&global, &JsValue::from_str(path), &init))
            .await
            .map_err(net_err)?;

        let status = Reflect::get(&response, &JsValue::from_str("status"))
            .ok()
            .and_then(|s| s.as_f64())
            .map_or(0, |s| s as u16);

        let text_fn = get_fn(&response, "text")
            .ok_or_else(|| net_err("fetch response missing text()".to_owned()))?;
        let text_val = await_js(text_fn.call0(&response)).await.map_err(net_err)?;
        Ok((status, text_val.as_string().unwrap_or_default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_error_reply_decodes_api_error_body() {
        let body = r#"{"code":"FORBIDDEN","message":"not allowlisted"}"#;
        let err = parse_error_reply(403, body);
        assert_eq!(err.status, 403);
        assert_eq!(err.code, "FORBIDDEN");
        assert_eq!(err.message, "not allowlisted");
        assert_eq!(err.to_string(), "[403 FORBIDDEN] not allowlisted");
    }

    #[test]
    fn parse_error_reply_handles_plain_text_and_empty() {
        let plain = parse_error_reply(502, "bad gateway");
        assert_eq!(plain.code, "HTTP_502");
        assert_eq!(plain.message, "bad gateway");

        let empty = parse_error_reply(401, "   ");
        assert_eq!(empty.code, "HTTP_401");
        assert_eq!(empty.message, "request failed with status 401");
    }

    #[test]
    fn encode_uri_component_escapes_reserved_bytes() {
        assert_eq!(encode_uri_component("shared"), "shared");
        assert_eq!(encode_uri_component("agent:bot-1"), "agent%3Abot-1");
        assert_eq!(
            encode_uri_component("deploy & test?"),
            "deploy%20%26%20test%3F"
        );
    }

    #[test]
    fn download_filename_prefers_the_extended_utf8_form() {
        let header = "attachment; filename=\"__.txt\"; filename*=UTF-8''%E5%A0%B1%E5%91%8A.txt";
        assert_eq!(download_filename(Some(header), "x"), "報告.txt");
        assert_eq!(
            download_filename(Some("attachment; filename*=utf-8''a%3Bb%22.txt"), "x"),
            "a;b\".txt"
        );
    }

    #[test]
    fn download_filename_falls_back_when_the_header_is_unusable() {
        for header in [
            None,
            Some("attachment"),
            Some("attachment; filename*=UTF-8''"),
            Some("attachment; filename*=UTF-8''%FF"),
            Some("attachment; filename*=UTF-8''%2"),
            Some("attachment; filename*=UTF-8''%zz"),
        ] {
            assert_eq!(download_filename(header, "Artifact a1"), "Artifact a1");
        }
    }

    #[test]
    fn parse_query_param_extracts_matching_keys() {
        assert_eq!(
            parse_query_param("?thread=t-123&task=tk-9", "thread"),
            Some("t-123".to_owned())
        );
        assert_eq!(
            parse_query_param("?thread=t-123&task=tk-9", "task"),
            Some("tk-9".to_owned())
        );
        assert_eq!(parse_query_param("?thread=", "thread"), None);
        assert_eq!(parse_query_param("", "thread"), None);
    }

    #[test]
    fn auth_user_label_prefers_display_name_then_email_then_uid() {
        let u1 = AuthUser {
            uid: "u1".into(),
            email: "a@example.com".into(),
            display_name: "Alice".into(),
            is_demo: false,
        };
        assert_eq!(u1.label(), "Alice");

        let u2 = AuthUser {
            uid: "u2".into(),
            email: "b@example.com".into(),
            display_name: String::new(),
            is_demo: true,
        };
        assert_eq!(u2.label(), "b@example.com");

        let u3 = AuthUser {
            uid: "u3".into(),
            email: String::new(),
            display_name: String::new(),
            is_demo: true,
        };
        assert_eq!(u3.label(), "u3");
    }
}
