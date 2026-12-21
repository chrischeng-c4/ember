//! The deployed indexes cover the collection group queries, which the emulator
//! does not check. See `docs/design/firestore-queries.md`.

use serde_json::{Value, json};

fn config() -> Value {
    serde_json::from_str(include_str!("../../../examples/hub/firestore.indexes.json"))
        .expect("firestore.indexes.json")
}

#[test]
fn mentions_have_a_collection_group_index() {
    let expected = json!({
        "collectionGroup": "messages",
        "queryScope": "COLLECTION_GROUP",
        "fields": [
            {"fieldPath": "mentions", "arrayConfig": "CONTAINS"},
            {"fieldPath": "created_at", "order": "DESCENDING"},
        ],
    });
    assert!(config()["indexes"].as_array().unwrap().contains(&expected));
}

/// An override replaces the automatic indexes, so it must keep those.
#[test]
fn the_token_query_has_a_field_override_that_keeps_the_defaults() {
    let config = config();
    let found = config["fieldOverrides"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["collectionGroup"] == "devices" && o["fieldPath"] == "fcm_token")
        .expect("override for devices.fcm_token");
    let indexes = found["indexes"].as_array().unwrap();
    for expected in [
        json!({"order": "ASCENDING", "queryScope": "COLLECTION"}),
        json!({"order": "DESCENDING", "queryScope": "COLLECTION"}),
        json!({"arrayConfig": "CONTAINS", "queryScope": "COLLECTION"}),
        json!({"order": "ASCENDING", "queryScope": "COLLECTION_GROUP"}),
    ] {
        assert!(indexes.contains(&expected), "missing {expected}");
    }
}

/// The query of the poll (connector protocol, section 15).
#[test]
fn the_poll_query_has_a_composite_index() {
    let expected = json!({
        "collectionGroup": "task_runs",
        "queryScope": "COLLECTION",
        "fields": [
            {"fieldPath": "poll_keys", "arrayConfig": "CONTAINS"},
            {"fieldPath": "claimable_at", "order": "ASCENDING"},
        ],
    });
    assert!(config()["indexes"].as_array().unwrap().contains(&expected));
}

/// The events of a machine, newest first, and what is deleted by TTL (agent
/// enrollment, section 14.3).
#[test]
fn enrollment_has_its_index_and_ttl_policies() {
    let config = config();
    let expected = json!({
        "collectionGroup": "audit_events",
        "queryScope": "COLLECTION",
        "fields": [
            {"fieldPath": "machine_id", "order": "ASCENDING"},
            {"fieldPath": "at", "order": "DESCENDING"},
        ],
    });
    assert!(config["indexes"].as_array().unwrap().contains(&expected));
    for collection in [
        "machine_requests",
        "machine_codes",
        "enrollment_limits",
        "audit_events",
    ] {
        let policy = config["fieldOverrides"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| {
                o["collectionGroup"] == collection
                    && o["fieldPath"] == "delete_at"
                    && o["ttl"] == true
            });
        assert!(policy, "no TTL policy for {collection}");
    }
}
