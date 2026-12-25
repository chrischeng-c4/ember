//! Browser bridge for Firebase Auth/Firestore/FCM (`window.__emberFirebase`) and authenticated
//! REST calls to `ember-api`.
//!
//! Every public function exists on both `wasm32` and native SSR targets so UI views compile
//! cleanly without scattered `#[cfg]` blocks.

use std::fmt;
use std::future::Future;

use chrono::{DateTime, FixedOffset, Offset, Utc};
use ember_domain::{ApiErrorBody, ArtifactMeta, ClientConfig};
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
    /// Set for a pasted token: the token's `sub`, empty when it has none.
    #[serde(default)]
    pub token_sign_in: Option<String>,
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

impl ApiError {
    /// The server does not let this account use the workspace at all.
    pub fn is_not_allowlisted(&self) -> bool {
        self.status == 403 && self.code == "NOT_ALLOWLISTED"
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

thread_local! {
    static NOT_ALLOWLISTED: std::cell::RefCell<Option<std::rc::Rc<dyn Fn()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Sets what to do when the server says the account is not on the allowlist.
pub fn on_not_allowlisted(hook: impl Fn() + 'static) {
    NOT_ALLOWLISTED.set(Some(std::rc::Rc::new(hook)));
}

/// [`parse_error_reply`] for a reply the server has just sent.
pub fn reply_error(status: u16, body: &str) -> ApiError {
    let error = parse_error_reply(status, body);
    if error.is_not_allowlisted()
        && let Some(hook) = NOT_ALLOWLISTED.with_borrow(Clone::clone)
    {
        hook();
    }
    error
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
    disposition
        .into_iter()
        .flat_map(|value| value.split(';'))
        .filter_map(|part| part.trim().split_once('='))
        .find(|(name, _)| name.eq_ignore_ascii_case("filename*"))
        .and_then(|(_, value)| {
            let (charset, rest) = value.split_once('\'')?;
            let (_language, encoded) = rest.split_once('\'')?;
            charset
                .eq_ignore_ascii_case("utf-8")
                .then(|| percent_decode(encoded))?
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn percent_decode(input: &str) -> Option<String> {
    let mut parts = input.split('%');
    let mut out = parts.next()?.as_bytes().to_vec();
    for part in parts {
        let hex = part.get(..2)?;
        out.push(u8::from_str_radix(hex, 16).ok()?);
        out.extend_from_slice(&part.as_bytes()[2..]);
    }
    String::from_utf8(out).ok()
}

/// Handle returned by [`subscribe_collection`] to release a live Firestore subscription.
pub struct SubscriptionHandle {
    #[cfg(target_arch = "wasm32")]
    unsub: Option<js_sys::Function>,
    #[cfg(target_arch = "wasm32")]
    _closure: Option<wasm_bindgen::closure::Closure<dyn FnMut()>>,
    #[cfg(target_arch = "wasm32")]
    _documents: Option<wasm_bindgen::closure::Closure<dyn FnMut(wasm_bindgen::JsValue)>>,
}

impl SubscriptionHandle {
    /// Empty no-op handle.
    pub fn empty() -> Self {
        Self {
            #[cfg(target_arch = "wasm32")]
            unsub: None,
            #[cfg(target_arch = "wasm32")]
            _closure: None,
            #[cfg(target_arch = "wasm32")]
            _documents: None,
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

/// Like [`subscribe_collection`], but hands over the documents that were added
/// or changed, as id and fields, with times as RFC 3339 text. Nothing is loaded
/// again.
pub fn subscribe_documents(
    path: &str,
    callback: impl FnMut(Vec<(String, serde_json::Value)>) + 'static,
) -> SubscriptionHandle {
    #[cfg(target_arch = "wasm32")]
    {
        js::subscribe_documents(path, callback)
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

/// Tells the bridge the server id of this device's push registration, which sign-out deletes.
pub fn push_registered(device_id: &str) {
    #[cfg(target_arch = "wasm32")]
    js::push_registered(device_id);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = device_id;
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

/// A key press as the composer needs it.
#[derive(Debug, Clone, Default)]
pub struct KeyPress {
    pub key: String,
    pub composing: bool,
    pub code: u32,
    pub shift: bool,
}

/// Reads a `keydown` event.
pub fn key_press(event: &weave::Event) -> KeyPress {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        event
            .raw()
            .dyn_ref::<web_sys::KeyboardEvent>()
            .map(|k| KeyPress {
                key: k.key(),
                composing: k.is_composing(),
                code: k.key_code(),
                shift: k.shift_key(),
            })
            .unwrap_or_default()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = event;
        KeyPress::default()
    }
}

/// `selectionStart` of the textarea an event came from, in UTF-16 units.
pub fn caret_of(event: &weave::Event) -> Option<usize> {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        let target = event.raw().target()?;
        let area = target.dyn_ref::<web_sys::HtmlTextAreaElement>()?;
        area.selection_start().ok()?.map(|n| n as usize)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = event;
        None
    }
}

#[cfg(target_arch = "wasm32")]
fn element(id: &str) -> Option<web_sys::HtmlElement> {
    use wasm_bindgen::JsCast;
    web_sys::window()?
        .document()?
        .get_element_by_id(id)?
        .dyn_into()
        .ok()
}

/// Focuses the element with this id (no effect while it is not displayed).
pub fn focus(id: &str) {
    #[cfg(test)]
    test_dom::set_focused(id);
    #[cfg(target_arch = "wasm32")]
    if let Some(el) = element(id) {
        let _ = el.focus();
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = id;
}

/// Whether the focus is on nothing, or on one of these elements. An element
/// without an id counts as something else.
pub fn focus_is_free_or_on(ids: &[&str]) -> bool {
    #[cfg(test)]
    return test_dom::focused().is_none_or(|on| ids.contains(&on.as_str()));
    #[cfg(all(not(test), target_arch = "wasm32"))]
    {
        let active = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.active_element());
        active.is_none_or(|on| on.tag_name() == "BODY" || ids.contains(&on.id().as_str()))
    }
    #[cfg(all(not(test), not(target_arch = "wasm32")))]
    {
        let _ = ids;
        true
    }
}

/// Opens the `<dialog>` with this id as a modal, once it is on the page.
pub fn show_modal(id: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        let open = move |id: &str| {
            use wasm_bindgen::JsCast;
            if let Some(dialog) =
                element(id).and_then(|el| el.dyn_into::<web_sys::HtmlDialogElement>().ok())
                && !dialog.open()
            {
                let _ = dialog.show_modal();
            }
        };
        open(id);
        // A dialog that is being drawn now is not on the page until later.
        let id = id.to_owned();
        spawn_local(async move { open(&id) });
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = id;
}

/// Closes the `<dialog>` with this id, if it is open.
pub fn close_modal(id: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        if let Some(dialog) =
            element(id).and_then(|el| el.dyn_into::<web_sys::HtmlDialogElement>().ok())
            && dialog.open()
        {
            dialog.close();
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = id;
}

/// Focuses `id` after the page is drawn again, or `fallback` if it is gone.
pub fn focus_or(id: &str, fallback: &'static str) {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        let id = id.to_owned();
        // A timer runs after the lists are drawn again; a task may run before.
        let choose = wasm_bindgen::closure::Closure::once_into_js(move || {
            if element(&id).is_some() {
                focus(&id);
            } else {
                focus(fallback);
            }
        });
        if let Some(window) = web_sys::window() {
            let _ = window
                .set_timeout_with_callback_and_timeout_and_arguments_0(choose.unchecked_ref(), 0);
        }
    }
    #[cfg(test)]
    test_dom::record_focus(id, fallback);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (id, fallback);
}

/// Writes text to the clipboard.
#[allow(clippy::unused_async)]
pub async fn copy_text(text: &str) -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    {
        js::copy_text(text).await
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = text;
        Err("browser only".to_owned())
    }
}

/// Clicks the element with this id.
pub fn click(id: &str) {
    #[cfg(target_arch = "wasm32")]
    if let Some(el) = element(id) {
        el.click();
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = id;
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
    }
}

/// The click count of a mouse event: 0 when a key made the click.
pub fn click_count(event: &weave::Event) -> i32 {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        event
            .raw()
            .dyn_ref::<web_sys::MouseEvent>()
            .map_or(0, |mouse| mouse.detail())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = event;
        0
    }
}

/// The browser's clock.
pub fn now() -> DateTime<Utc> {
    #[cfg(target_arch = "wasm32")]
    {
        DateTime::from_timestamp_millis(js_sys::Date::now() as i64).unwrap_or_default()
    }
    #[cfg(not(target_arch = "wasm32"))]
    Utc::now()
}

/// The browser's offset from UTC at `ts`. The server never reads its own time
/// zone: what it renders would differ from what the browser renders.
pub fn utc_offset_at(ts: DateTime<Utc>) -> FixedOffset {
    #[cfg(target_arch = "wasm32")]
    {
        let date = js_sys::Date::new(&(ts.timestamp_millis() as f64).into());
        // Minutes, positive west of Greenwich.
        let west = date.get_timezone_offset() as i32;
        FixedOffset::west_opt(west * 60).unwrap_or_else(|| Utc.fix())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = ts;
        Utc.fix()
    }
}

/// Gives each `<time>` on the page the text that `text` makes from its `datetime`.
pub fn rewrite_times(text: impl Fn(&str) -> Option<String>) {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        let Some(times) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.query_selector_all("time.ember-time").ok())
        else {
            return;
        };
        for index in 0..times.length() {
            let Some(time) = times
                .get(index)
                .and_then(|n| n.dyn_into::<web_sys::Element>().ok())
            else {
                continue;
            };
            if let Some(shown) = time.get_attribute("datetime").and_then(|at| text(&at))
                && let Some(short) = time.first_element_child()
                && short.text_content().as_deref() != Some(shown.as_str())
            {
                short.set_text_content(Some(&shown));
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = text;
}

/// Tells whether the page is hidden, now and on every change.
pub fn on_visibility(changed: impl Fn(bool) + 'static) {
    #[cfg(target_arch = "wasm32")]
    if let Some(document) = web_sys::window().and_then(|w| w.document()) {
        use wasm_bindgen::JsCast;
        changed(document.hidden());
        let watched = document.clone();
        let listener =
            wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || changed(watched.hidden()));
        let added = document.add_event_listener_with_callback(
            "visibilitychange",
            listener.as_ref().unchecked_ref(),
        );
        if added.is_ok() {
            listener.forget();
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = changed;
}

/// Whether the element with this id is on the page and displayed.
pub fn is_shown(id: &str) -> bool {
    #[cfg(test)]
    return test_dom::shown(id);
    #[cfg(not(test))]
    {
        #[cfg(target_arch = "wasm32")]
        {
            element(id).is_some_and(|el| el.get_bounding_client_rect().width() > 0.0)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = id;
            false
        }
    }
}

/// Where a list has to scroll to so that the item at `top`, `height` high and
/// measured from the start of the content, shows in a view of `view` height.
pub fn scroll_to_show(top: f64, height: f64, scroll: f64, view: f64) -> f64 {
    if top < scroll {
        top
    } else if top + height > scroll + view {
        top + height - view
    } else {
        scroll
    }
}

/// Whether the pointer rests on an element that matches `selector`. Touch
/// screens, where `:hover` stays after a tap, never do.
pub fn is_hovered(selector: &str) -> bool {
    #[cfg(test)]
    return test_dom::hovered(selector);
    #[cfg(not(test))]
    {
        #[cfg(target_arch = "wasm32")]
        {
            web_sys::window().is_some_and(|window| {
                let hovers = window
                    .match_media("(hover: hover)")
                    .ok()
                    .flatten()
                    .is_some_and(|media| media.matches());
                hovers
                    && window
                        .document()
                        .is_some_and(|d| d.query_selector(selector).ok().flatten().is_some())
            })
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = selector;
            false
        }
    }
}

/// The height for a list that opens upwards: the room between `floor` and the
/// top of its field, at most `most`.
pub fn room_above(field_top: f64, floor: f64, most: f64) -> f64 {
    // 4px between the list and its field, and 4px below the floor. One option
    // always shows.
    (field_top - floor - 8.0).clamp(48.0, most)
}

/// Keeps the list above the field with this id inside the window and below the
/// header, so that it scrolls instead of being cut off.
pub fn fit_above(list_id: &str, field_id: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        let Some(window) = web_sys::window() else {
            return;
        };
        let (Some(list), Some(field)) = (element(list_id), element(field_id)) else {
            return;
        };
        let header = window
            .document()
            .and_then(|d| d.query_selector(".ember-header").ok().flatten())
            .map_or(0.0, |header| header.get_bounding_client_rect().bottom());
        // With an on-screen keyboard the visible part may start lower down.
        let visible = js_sys::Reflect::get(&window, &"visualViewport".into())
            .ok()
            .and_then(|viewport| js_sys::Reflect::get(&viewport, &"offsetTop".into()).ok())
            .and_then(|top| top.as_f64())
            .unwrap_or(0.0);
        let room = room_above(
            field.get_bounding_client_rect().top(),
            header.max(visible),
            240.0,
        );
        if let Ok(list) = list.dyn_into::<web_sys::HtmlElement>() {
            let _ = list
                .style()
                .set_property("max-height", &format!("{room}px"));
            show_selected(&list);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (list_id, field_id);
}

/// Scrolls the list, and not the page, to its selected option.
#[cfg(target_arch = "wasm32")]
fn show_selected(list: &web_sys::HtmlElement) {
    let Some(option) = list.query_selector("[aria-selected=true]").ok().flatten() else {
        return;
    };
    let scroll = f64::from(list.scroll_top());
    let option = option.get_bounding_client_rect();
    let top = option.top() - list.get_bounding_client_rect().top() - f64::from(list.client_top())
        + scroll;
    let to = scroll_to_show(
        top,
        option.height(),
        scroll,
        f64::from(list.client_height()),
    );
    #[allow(clippy::cast_possible_truncation)]
    list.set_scroll_top(to.round() as i32);
}

/// Calls `changed` when the window or its visible part changes size.
pub fn on_resize(changed: impl Fn() + 'static) {
    #[cfg(target_arch = "wasm32")]
    if let Some(window) = web_sys::window() {
        use wasm_bindgen::JsCast;
        let listener = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(changed);
        let callback = listener.as_ref().unchecked_ref();
        let _ = window.add_event_listener_with_callback("resize", callback);
        if let Some(viewport) = js_sys::Reflect::get(&window, &"visualViewport".into())
            .ok()
            .and_then(|viewport| viewport.dyn_into::<web_sys::EventTarget>().ok())
        {
            let _ = viewport.add_event_listener_with_callback("resize", callback);
        }
        listener.forget();
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = changed;
}

/// Closes the popover with this id.
pub fn hide_popover(id: &str) {
    #[cfg(target_arch = "wasm32")]
    if is_popover_open(id)
        && let Some(el) = element(id)
    {
        let _ = el.hide_popover();
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = id;
}

/// Whether the popover with this id is open.
pub fn is_popover_open(id: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        element(id).is_some_and(|el| el.matches(":popover-open").unwrap_or(false))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = id;
        false
    }
}

/// What the browser remembers for this page (`localStorage`).
pub fn storage_get(key: &str) -> Option<String> {
    #[cfg(test)]
    return test_dom::stored(key);
    #[cfg(not(test))]
    {
        #[cfg(target_arch = "wasm32")]
        {
            local_storage()?.get_item(key).ok().flatten()
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = key;
            None
        }
    }
}

#[cfg(all(target_arch = "wasm32", not(test)))]
fn local_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

/// Remembers `value`, or forgets the key with `None`.
pub fn storage_set(key: &str, value: Option<&str>) {
    #[cfg(test)]
    test_dom::store(key, value);
    #[cfg(all(target_arch = "wasm32", not(test)))]
    if let Some(storage) = local_storage() {
        // A full or blocked storage only forgets the choice.
        let _ = match value {
            Some(value) => storage.set_item(key, value),
            None => storage.remove_item(key),
        };
    }
    #[cfg(all(not(target_arch = "wasm32"), not(test)))]
    let _ = (key, value);
}

/// The focus and pointer of native tests.
#[cfg(test)]
pub mod test_dom {
    use std::cell::RefCell;

    thread_local! {
        static FOCUSED: RefCell<Option<String>> = const { RefCell::new(None) };
        static HOVERED: RefCell<Option<String>> = const { RefCell::new(None) };
        static HIDDEN: RefCell<Option<String>> = const { RefCell::new(None) };
        static STORED: RefCell<std::collections::BTreeMap<String, String>> =
            const { RefCell::new(std::collections::BTreeMap::new()) };
    }

    thread_local! {
        static UPLOADS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn record_upload(project: &str) {
        UPLOADS.with_borrow_mut(|u| u.push(project.to_owned()));
    }

    /// The project of each upload that was started, in order.
    pub fn uploads() -> Vec<String> {
        UPLOADS.with_borrow(Clone::clone)
    }

    pub fn stored(key: &str) -> Option<String> {
        STORED.with_borrow(|s| s.get(key).cloned())
    }

    pub fn store(key: &str, value: Option<&str>) {
        STORED.with_borrow_mut(|s| match value {
            Some(value) => drop(s.insert(key.to_owned(), value.to_owned())),
            None => drop(s.remove(key)),
        });
    }

    /// Says that the element with this id is not displayed.
    pub fn set_hidden(id: &str) {
        HIDDEN.set(Some(id.to_owned()));
    }

    pub(super) fn shown(id: &str) -> bool {
        HIDDEN.with_borrow(|h| h.as_deref() != Some(id))
    }

    thread_local! {
        static ASKED: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
    }

    pub(super) fn record_focus(id: &str, fallback: &str) {
        ASKED.set(Some((id.to_owned(), fallback.to_owned())));
    }

    /// The last `focus_or`: the element, and the one to use if it is gone.
    pub fn focus_asked() -> Option<(String, String)> {
        ASKED.with_borrow(Clone::clone)
    }

    pub fn set_focused(id: &str) {
        FOCUSED.set(Some(id.to_owned()));
    }

    pub(super) fn focused() -> Option<String> {
        FOCUSED.with_borrow(Clone::clone)
    }

    pub fn set_hovered(selector: Option<&str>) {
        HOVERED.set(selector.map(str::to_owned));
    }

    pub(super) fn hovered(selector: &str) -> bool {
        HOVERED.with_borrow(|h| h.as_deref() == Some(selector))
    }
}

/// Runs `task` once, `ms` milliseconds from now.
pub fn after(ms: u32, task: impl FnOnce() + 'static) {
    #[cfg(target_arch = "wasm32")]
    if let Some(window) = web_sys::window() {
        use wasm_bindgen::JsCast;
        let run = wasm_bindgen::closure::Closure::once_into_js(task);
        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
            run.unchecked_ref(),
            i32::try_from(ms).unwrap_or(i32::MAX),
        );
    }
    #[cfg(test)]
    test_clock::add(ms, Box::new(task));
    #[cfg(all(not(target_arch = "wasm32"), not(test)))]
    let _ = (ms, task);
}

/// The timers of native tests, which move only when a test says so.
#[cfg(test)]
pub mod test_clock {
    use std::cell::{Cell, RefCell};

    type Timer = (u64, Box<dyn FnOnce()>);

    thread_local! {
        static NOW: Cell<u64> = const { Cell::new(0) };
        static TIMERS: RefCell<Vec<Timer>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn add(ms: u32, task: Box<dyn FnOnce()>) {
        let due = NOW.get() + u64::from(ms);
        TIMERS.with_borrow_mut(|timers| timers.push((due, task)));
    }

    /// Lets `ms` milliseconds pass and runs what comes due.
    pub fn advance(ms: u64) {
        let end = NOW.get() + ms;
        // In the order they come due, so a timer that sets the next one works.
        loop {
            let next = TIMERS.with_borrow_mut(|timers| {
                let (at, _) = timers
                    .iter()
                    .enumerate()
                    .filter(|(_, (due, _))| *due <= end)
                    .min_by_key(|(at, (due, _))| (*due, *at))?;
                Some(timers.remove(at))
            });
            let Some((due, task)) = next else { break };
            NOW.set(due);
            task();
        }
        NOW.set(end);
    }
}

/// Runs `task` once a minute for as long as the page is open.
pub fn every_minute(task: fn()) {
    #[cfg(target_arch = "wasm32")]
    if let Some(window) = web_sys::window() {
        use wasm_bindgen::JsCast;
        let tick = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(task);
        let set = window.set_interval_with_callback_and_timeout_and_arguments_0(
            tick.as_ref().unchecked_ref(),
            60_000,
        );
        if set.is_ok() {
            tick.forget();
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = task;
}

/// The width at which the styles switch to the phone layout.
pub fn is_phone() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()
            .and_then(|w| w.inner_width().ok())
            .and_then(|w| w.as_f64())
            .is_some_and(|w| w <= 860.0)
    }
    #[cfg(not(target_arch = "wasm32"))]
    false
}

/// The id of the element that has the focus, if it has one.
pub fn focused_id() -> Option<String> {
    #[cfg(test)]
    let focused = test_dom::focused;
    #[cfg(not(test))]
    let focused = page_focused_id;
    focused()
}

#[cfg(not(test))]
fn page_focused_id() -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.active_element())
            .map(|el| el.id())
            .filter(|id| !id.is_empty())
    }
    #[cfg(not(target_arch = "wasm32"))]
    None
}

/// Puts the focus back after the list that holds it is drawn again.
pub fn keep_focus() {
    restore_focus(true);
}

/// Like [`keep_focus`], but the page stays where it is: scrolling to the focused
/// element would move other things under the pointer.
pub fn keep_focus_in_place() {
    restore_focus(false);
}

fn restore_focus(scroll: bool) {
    #[cfg(not(target_arch = "wasm32"))]
    let _ = scroll;
    #[cfg(target_arch = "wasm32")]
    if let Some(active) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.active_element())
    {
        use wasm_bindgen::JsCast;
        let id = active.id();
        if id.is_empty() {
            return;
        }
        // A field that is drawn again would take the caret back to the start.
        let caret = active
            .dyn_ref::<web_sys::HtmlInputElement>()
            .and_then(|input| {
                input
                    .selection_start()
                    .ok()
                    .flatten()
                    .zip(input.selection_end().ok().flatten())
            });
        spawn_local(async move {
            let at = web_sys::window()
                .filter(|_| !scroll)
                .and_then(|w| Some((w.scroll_x().ok()?, w.scroll_y().ok()?, w)));
            focus(&id);
            if let Some((x, y, window)) = at {
                window.scroll_to_with_x_and_y(x, y);
            }
            if let Some((start, end)) = caret
                && let Some(input) =
                    element(&id).and_then(|el| el.dyn_into::<web_sys::HtmlInputElement>().ok())
            {
                let _ = input.set_selection_range(start, end);
            }
        });
    }
}

/// Replaces a textarea's text and caret without drawing it again.
pub fn set_textarea(id: &str, value: &str, caret_utf16: usize) {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        if let Some(area) =
            element(id).and_then(|el| el.dyn_into::<web_sys::HtmlTextAreaElement>().ok())
        {
            area.set_value(value);
            let caret = u32::try_from(caret_utf16).unwrap_or(u32::MAX);
            let _ = area.set_selection_range(caret, caret);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (id, value, caret_utf16);
}

/// A file taken from a file input; the bytes stay in the browser under `key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedFile {
    pub key: u64,
    pub name: String,
    pub size_bytes: u64,
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    /// Each picked file and, while it uploads, the function that aborts it.
    static FILES: std::cell::RefCell<
        std::collections::HashMap<u64, (web_sys::File, Option<js_sys::Function>)>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Takes the files of `<input type="file">`, numbering them from `first_key`.
pub fn take_files(input_id: &str, first_key: u64) -> Vec<PickedFile> {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        let Some(input) =
            element(input_id).and_then(|el| el.dyn_into::<web_sys::HtmlInputElement>().ok())
        else {
            return Vec::new();
        };
        let Some(list) = input.files() else {
            return Vec::new();
        };
        let picked = (0..list.length())
            .filter_map(|i| list.get(i))
            .zip(first_key..)
            .map(|(file, key)| {
                let picked = PickedFile {
                    key,
                    name: file.name(),
                    size_bytes: file.size() as u64,
                };
                FILES.with(|f| f.borrow_mut().insert(key, (file, None)));
                picked
            })
            .collect();
        // So that the same file can be picked again.
        input.set_value("");
        picked
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (input_id, first_key);
        Vec::new()
    }
}

/// Uploads a picked file to `POST /api/v1/artifacts`, reporting the percent sent.
// Not an `async fn`: the record above the future must happen at the call.
#[allow(clippy::manual_async_fn)]
pub fn upload_file(
    key: u64,
    filename_header: String,
    project_id: String,
    on_progress: impl FnMut(u8) + 'static,
) -> impl Future<Output = Result<ArtifactMeta, ApiError>> {
    // Recorded at the call: native tests never run the future.
    #[cfg(test)]
    test_dom::record_upload(&project_id);
    async move {
        #[cfg(target_arch = "wasm32")]
        {
            js::upload(key, &filename_header, &project_id, on_progress).await
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (key, filename_header, project_id, on_progress);
            Err(ApiError {
                status: 0,
                code: "NOT_IN_BROWSER".to_owned(),
                message: "uploads run only in the browser".to_owned(),
            })
        }
    }
}

/// Aborts the upload of a picked file and forgets it.
pub fn drop_file(key: u64) {
    #[cfg(target_arch = "wasm32")]
    {
        let removed = FILES.with(|f| f.borrow_mut().remove(&key));
        if let Some((_, Some(abort))) = removed {
            let _ = abort.call0(&wasm_bindgen::JsValue::NULL);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = key;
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

/// Fetches `path` with the caller's credentials and saves the response as a file. The token
/// stays in headers and the bytes are never opened in this page.
#[allow(clippy::unused_async)]
pub async fn api_download(path: &str, fallback_name: &str) -> Result<(), ApiError> {
    #[cfg(target_arch = "wasm32")]
    {
        js::download(path, fallback_name).await
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (path, fallback_name);
        Err(ApiError {
            status: 0,
            code: "NOT_IN_BROWSER".to_owned(),
            message: "downloads run only in the browser".to_owned(),
        })
    }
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
            return Err(reply_error(status, &text));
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
            return Err(reply_error(status, &text));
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
            _documents: None,
        }
    }

    pub(super) fn subscribe_documents(
        path: &str,
        mut callback: impl FnMut(Vec<(String, serde_json::Value)>) + 'static,
    ) -> SubscriptionHandle {
        let Some(bridge) = get_bridge() else {
            return SubscriptionHandle::empty();
        };
        let Some(f) = get_fn(&bridge, "subscribeDocuments") else {
            return SubscriptionHandle::empty();
        };
        let closure = Closure::<dyn FnMut(JsValue)>::new(move |json: JsValue| {
            let text = json.as_string().unwrap_or_default();
            if let Ok(changed) = serde_json::from_str(&text) {
                callback(changed);
            }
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
            _closure: None,
            _documents: Some(closure),
        }
    }

    pub(super) fn push_registered(device_id: &str) {
        if let Some(bridge) = get_bridge()
            && let Some(f) = get_fn(&bridge, "pushRegistered")
        {
            let _ = f.call1(&bridge, &JsValue::from_str(device_id));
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

    fn net_err(message: String) -> ApiError {
        ApiError {
            status: 0,
            code: "NETWORK_ERROR".to_owned(),
            message,
        }
    }

    fn js_err(error: JsValue) -> ApiError {
        net_err(js_error_message(&error))
    }

    fn set(target: &JsValue, key: &str, value: &JsValue) -> Result<(), ApiError> {
        Reflect::set(target, &JsValue::from_str(key), value)
            .map(drop)
            .map_err(js_err)
    }

    /// Calls `target[name](...args)`.
    fn invoke(target: &JsValue, name: &str, args: &[&JsValue]) -> Result<JsValue, ApiError> {
        let method = get_fn(target, name)
            .ok_or_else(|| net_err(format!("browser does not support {name}()")))?;
        let args: js_sys::Array = args.iter().copied().collect();
        method.apply(target, &args).map_err(js_err)
    }

    async fn resolve(value: JsValue) -> Result<JsValue, ApiError> {
        await_js(Ok(value)).await.map_err(net_err)
    }

    /// `fetch` with the `Authorization` and App Check headers added to `headers`.
    async fn authed_fetch(
        method: &str,
        path: &str,
        headers: Object,
        body: Option<&str>,
    ) -> Result<(u16, JsValue), ApiError> {
        if let Ok(Some(token)) = get_id_token().await {
            let auth_val = format!("Bearer {token}");
            set(&headers, "Authorization", &JsValue::from_str(&auth_val))?;
        }

        if let Some(app_check) = get_app_check_token().await {
            set(
                &headers,
                "x-firebase-appcheck",
                &JsValue::from_str(&app_check),
            )?;
        }

        let init = Object::new();
        set(&init, "method", &JsValue::from_str(method))?;
        set(&init, "headers", &headers)?;
        if let Some(payload) = body {
            set(&init, "body", &JsValue::from_str(payload))?;
        }

        let global = JsValue::from(js_sys::global());
        let response = resolve(invoke(
            &global,
            "fetch",
            &[&JsValue::from_str(path), &init],
        )?)
        .await?;

        let status = Reflect::get(&response, &JsValue::from_str("status"))
            .ok()
            .and_then(|s| s.as_f64())
            .map_or(0, |s| s as u16);
        Ok((status, response))
    }

    async fn response_text(response: &JsValue) -> Result<String, ApiError> {
        let text = resolve(invoke(response, "text", &[])?).await?;
        Ok(text.as_string().unwrap_or_default())
    }

    pub(super) async fn copy_text(text: &str) -> Result<(), String> {
        let window = web_sys::window().ok_or("no window")?;
        // Missing on a page that is not served securely.
        let clipboard = Reflect::get(window.navigator().as_ref(), &"clipboard".into())
            .ok()
            .filter(|c| !c.is_undefined() && !c.is_null())
            .ok_or("no clipboard")?;
        let written = invoke(&clipboard, "writeText", &[&JsValue::from_str(text)])
            .map_err(|err| err.message)?;
        resolve(written).await.map(drop).map_err(|err| err.message)
    }

    pub(super) async fn fetch_json(
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> Result<(u16, String), ApiError> {
        let headers = Object::new();
        set(&headers, "Accept", &JsValue::from_str("application/json"))?;
        if body.is_some() {
            set(
                &headers,
                "Content-Type",
                &JsValue::from_str("application/json"),
            )?;
        }
        let (status, response) = authed_fetch(method, path, headers, body).await?;
        Ok((status, response_text(&response).await?))
    }

    pub(super) async fn upload(
        key: u64,
        filename_header: &str,
        project_id: &str,
        mut on_progress: impl FnMut(u8) + 'static,
    ) -> Result<super::ArtifactMeta, ApiError> {
        let file = super::FILES
            .with(|f| f.borrow().get(&key).map(|(file, _)| file.clone()))
            .ok_or_else(|| net_err("the file is no longer available".to_owned()))?;
        let bridge = get_bridge().ok_or_else(|| net_err("Firebase bridge not loaded".into()))?;
        let progress = Closure::<dyn FnMut(f64)>::new(move |percent: f64| {
            on_progress(percent.clamp(0.0, 100.0) as u8);
        });
        let upload = invoke(
            &bridge,
            "uploadArtifact",
            &[
                &file,
                &JsValue::from_str(filename_header),
                progress.as_ref(),
                &JsValue::from_str(project_id),
            ],
        )?;
        let abort = get_fn(&upload, "abort");
        super::FILES.with(|f| {
            if let Some(entry) = f.borrow_mut().get_mut(&key) {
                entry.1 = abort;
            }
        });
        let done = Reflect::get(&upload, &JsValue::from_str("done")).map_err(js_err)?;
        let reply = resolve(done).await?;
        let status = Reflect::get(&reply, &JsValue::from_str("status"))
            .ok()
            .and_then(|s| s.as_f64())
            .map_or(0, |s| s as u16);
        let body = Reflect::get(&reply, &JsValue::from_str("body"))
            .ok()
            .and_then(|b| b.as_string())
            .unwrap_or_default();
        if !(200..300).contains(&status) {
            return Err(super::reply_error(status, &body));
        }
        serde_json::from_str(&body).map_err(|err| ApiError {
            status,
            code: "DECODE_ERROR".to_owned(),
            message: format!("failed to parse response: {err}"),
        })
    }

    pub(super) async fn download(path: &str, fallback_name: &str) -> Result<(), ApiError> {
        let (status, response) = authed_fetch("GET", path, Object::new(), None).await?;
        if !(200..300).contains(&status) {
            return Err(super::reply_error(status, &response_text(&response).await?));
        }

        let headers = Reflect::get(&response, &JsValue::from_str("headers")).map_err(js_err)?;
        let disposition = invoke(
            &headers,
            "get",
            &[&JsValue::from_str("content-disposition")],
        )?;
        let filename = super::download_filename(disposition.as_string().as_deref(), fallback_name);
        let blob = resolve(invoke(&response, "blob", &[])?).await?;

        let global = JsValue::from(js_sys::global());
        let url_api = Reflect::get(&global, &JsValue::from_str("URL")).map_err(js_err)?;
        let object_url = invoke(&url_api, "createObjectURL", &[&blob])?;
        let document = Reflect::get(&global, &JsValue::from_str("document")).map_err(js_err)?;
        let anchor = invoke(&document, "createElement", &[&JsValue::from_str("a")])?;
        set(&anchor, "href", &object_url)?;
        set(&anchor, "download", &JsValue::from_str(&filename))?;
        invoke(&anchor, "click", &[])?;

        // Revoke later: some browsers read the blob after `click()` returns.
        let revoke = Closure::once_into_js(move || {
            let _ = invoke(&url_api, "revokeObjectURL", &[&object_url]);
        });
        invoke(
            &global,
            "setTimeout",
            &[&revoke, &JsValue::from_f64(60_000.0)],
        )?;
        Ok(())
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
            token_sign_in: None,
        };
        assert_eq!(u1.label(), "Alice");

        let u2 = AuthUser {
            uid: "u2".into(),
            email: "b@example.com".into(),
            display_name: String::new(),
            is_demo: true,
            token_sign_in: None,
        };
        assert_eq!(u2.label(), "b@example.com");

        let u3 = AuthUser {
            uid: "u3".into(),
            email: String::new(),
            display_name: String::new(),
            is_demo: true,
            token_sign_in: None,
        };
        assert_eq!(u3.label(), "u3");
    }
}

#[cfg(test)]
mod access_tests {
    use super::*;

    #[test]
    fn only_an_allowlist_refusal_calls_the_hook() {
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = calls.clone();
        on_not_allowlisted(move || seen.set(seen.get() + 1));
        for (status, code) in [(403, "FORBIDDEN"), (500, "INTERNAL_ERROR")] {
            let body = format!(r#"{{"code":"{code}","message":"m"}}"#);
            assert_eq!(reply_error(status, &body).code, code);
        }
        assert_eq!(calls.get(), 0);
        reply_error(403, r#"{"code":"NOT_ALLOWLISTED","message":"m"}"#);
        assert_eq!(calls.get(), 1);
    }
}
