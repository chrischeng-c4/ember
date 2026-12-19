//! What the browser bridge does for the access screens.

const BRIDGE: &str = include_str!("../public/firebase-bridge.js");

#[test]
fn google_sign_in_asks_which_account_to_use() {
    assert!(BRIDGE.contains(r#"setCustomParameters({ prompt: "select_account" })"#));
}

#[test]
fn a_refused_subscription_reloads_so_the_server_can_answer() {
    assert!(BRIDGE.contains(r#"err?.code === "permission-denied""#));
}

#[test]
fn a_pasted_token_reports_its_subject() {
    assert!(BRIDGE.contains("token_sign_in: tokenSubject(trimmed)"));
}
