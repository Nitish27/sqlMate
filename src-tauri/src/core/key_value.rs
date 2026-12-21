//! Values shared by engines that hold keys and values, and by the interface that shows them.
use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};

/// Bytes from Redis: text when they are valid UTF-8, otherwise base64.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bytes {
    Text(String),
    Base64(String),
}

impl Bytes {
    pub fn from_vec(bytes: Vec<u8>) -> Self {
        match String::from_utf8(bytes) {
            Ok(text) => Self::Text(text),
            Err(error) => Self::Base64(STANDARD.encode(error.into_bytes())),
        }
    }

    pub fn to_vec(&self) -> Result<Vec<u8>> {
        match self {
            Self::Text(text) => Ok(text.as_bytes().to_vec()),
            Self::Base64(encoded) => STANDARD.decode(encoded).context("The value is not valid base64"),
        }
    }

    /// The way `redis-cli` prints it: printable characters as they are, other bytes as `\xHH`.
    pub fn display(&self) -> String {
        let bytes = match self {
            Self::Text(text) => return escape(text.as_bytes()),
            Self::Base64(_) => self.to_vec().unwrap_or_default(),
        };
        escape(&bytes)
    }
}

fn escape(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        for character in chunk.valid().chars() {
            if character.is_control() {
                let mut buffer = [0; 4];
                for byte in character.encode_utf8(&mut buffer).bytes() {
                    out.push_str(&format!("\\x{byte:02x}"));
                }
            } else {
                out.push(character);
            }
        }
        for byte in chunk.invalid() {
            out.push_str(&format!("\\x{byte:02x}"));
        }
    }
    out
}

/// One numbered database and how many keys it holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyspaceDb {
    pub index: u32,
    pub keys: u64,
    pub expires: u64,
}

/// Every database of a server, empty ones included.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keyspace {
    pub databases: Vec<KeyspaceDb>,
    pub server_version: String,
    /// Older than 6.0, which some commands need.
    pub old_server: bool,
}

/// One page of key names, as `SCAN` finds them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanRequest {
    pub db: u32,
    /// `"0"` for the first page.
    pub cursor: String,
    /// A glob such as `user:*`, or an exact name.
    pub pattern: String,
    /// A `TYPE` reply such as `hash`, to list only keys of that type.
    pub kind: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeySummary {
    pub key: Bytes,
    /// Redis's `TYPE` reply: `string`, `hash`, `list`, `set`, `zset`, `stream`, or a module type.
    pub kind: String,
    /// None when the key does not expire.
    pub ttl_ms: Option<i64>,
    /// Bytes for a string, items for a collection, None for other types.
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyPage {
    pub keys: Vec<KeySummary>,
    /// `"0"` when there is nothing more to scan.
    pub cursor: String,
    /// Keys in the whole database.
    pub total: u64,
}

/// One page of a key's value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadRequest {
    pub db: u32,
    pub key: Bytes,
    /// The `next` of the previous page; None for the first.
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamEntry {
    pub id: String,
    pub fields: Vec<(Bytes, Bytes)>,
}

/// Scores stay Redis's own text (`inf` included): JSON has no infinity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeyContent {
    String { value: Bytes, length: u64, truncated: bool },
    Hash { fields: Vec<(Bytes, Bytes)>, length: u64 },
    List { start: u64, items: Vec<Bytes>, length: u64 },
    Set { members: Vec<Bytes>, length: u64 },
    Zset { start: u64, members: Vec<(Bytes, String)>, length: u64 },
    Stream { entries: Vec<StreamEntry>, length: u64 },
    Other { type_name: String },
    Missing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyRead {
    pub ttl_ms: Option<i64>,
    pub content: KeyContent,
    /// The cursor of the next page; None on the last one.
    pub next: Option<String>,
}

/// One edit to a key's value. `expected` is the value the interface showed: the change is refused
/// when the server no longer holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum KeyChange {
    SetString { expected: Bytes, value: Bytes },
    /// `expected` None: a new field.
    HashSet { field: Bytes, expected: Option<Bytes>, value: Bytes },
    HashRename { from: Bytes, to: Bytes, expected: Bytes },
    HashDelete { field: Bytes, expected: Bytes },
    ListSet { index: u64, expected: Bytes, value: Bytes },
    ListPush { head: bool, value: Bytes },
    ListDelete { index: u64, expected: Bytes },
    SetAdd { member: Bytes },
    SetRemove { member: Bytes },
    SetReplace { from: Bytes, to: Bytes },
    /// Scores are text, as Redis writes them (`inf` included).
    ZsetAdd { member: Bytes, score: String },
    ZsetScore { member: Bytes, expected: String, score: String },
    ZsetReplace { from: Bytes, to: Bytes, score: String },
    ZsetRemove { member: Bytes },
    /// None removes the time to live.
    Expire { ttl_ms: Option<i64> },
}

/// Changes to one key, saved together or not at all.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyChangeSet {
    pub db: u32,
    pub key: Bytes,
    /// The `TYPE` the interface showed.
    pub kind: String,
    pub changes: Vec<KeyChange>,
    /// How many items the interface last saw, to warn when the changes empty the key.
    #[serde(default)]
    pub length: Option<u64>,
}

/// The first value of a new key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NewValue {
    String { value: Bytes },
    Hash { fields: Vec<(Bytes, Bytes)> },
    List { items: Vec<Bytes> },
    Set { members: Vec<Bytes> },
    Zset { members: Vec<(Bytes, String)> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum KeyAction {
    Create { db: u32, key: Bytes, value: NewValue, ttl_ms: Option<i64> },
    Rename { db: u32, from: Bytes, to: Bytes },
    Delete { db: u32, keys: Vec<Bytes> },
}

/// What a change or action will send, for review: `redis-cli` style commands and warnings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyPlan {
    pub commands: Vec<String>,
    pub warnings: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_and_actions_have_the_interface_shape() {
        let change: KeyChange = serde_json::from_value(serde_json::json!({
            "op": "hash_set", "field": { "text": "plan" }, "expected": null, "value": { "text": "pro" }
        }))
        .unwrap();
        assert_eq!(change, KeyChange::HashSet { field: Bytes::Text("plan".into()), expected: None, value: Bytes::Text("pro".into()) });
        let set: KeyChangeSet = serde_json::from_value(serde_json::json!({
            "db": 2, "key": { "text": "k" }, "kind": "string", "changes": [{ "op": "expire", "ttl_ms": null }]
        }))
        .unwrap();
        assert_eq!(set.length, None);
        let action: KeyAction = serde_json::from_value(serde_json::json!({
            "action": "create", "db": 0, "key": { "text": "k" }, "ttl_ms": 1000,
            "value": { "kind": "zset", "members": [[{ "text": "a" }, "1.5"]] }
        }))
        .unwrap();
        assert!(matches!(action, KeyAction::Create { value: NewValue::Zset { .. }, ttl_ms: Some(1000), .. }));
    }

    /// Every change as `src/utils/redisKeys.ts` writes it, so a renamed field fails here.
    #[test]
    fn every_change_the_interface_sends_parses() {
        let t = serde_json::json!({ "text": "a" });
        let changes: Vec<KeyChange> = serde_json::from_value(serde_json::json!([
            { "op": "set_string", "expected": t, "value": t },
            { "op": "hash_set", "field": t, "expected": null, "value": t },
            { "op": "hash_rename", "from": t, "to": t, "expected": t },
            { "op": "hash_delete", "field": t, "expected": t },
            { "op": "list_set", "index": 1, "expected": t, "value": t },
            { "op": "list_push", "head": true, "value": t },
            { "op": "list_delete", "index": 1, "expected": t },
            { "op": "set_add", "member": t },
            { "op": "set_remove", "member": t },
            { "op": "set_replace", "from": t, "to": t },
            { "op": "zset_add", "member": t, "score": "1" },
            { "op": "zset_score", "member": t, "expected": "1", "score": "2" },
            { "op": "zset_replace", "from": t, "to": t, "score": "1" },
            { "op": "zset_remove", "member": t },
            { "op": "expire", "ttl_ms": null },
        ]))
        .unwrap();
        assert_eq!(changes.len(), 15);
        for action in [
            serde_json::json!({ "action": "rename", "db": 0, "from": t, "to": t }),
            serde_json::json!({ "action": "delete", "db": 0, "keys": [t] }),
            serde_json::json!({ "action": "create", "db": 0, "key": t, "ttl_ms": null, "value": { "kind": "string", "value": t } }),
            serde_json::json!({ "action": "create", "db": 0, "key": t, "ttl_ms": null, "value": { "kind": "hash", "fields": [[t, t]] } }),
            serde_json::json!({ "action": "create", "db": 0, "key": t, "ttl_ms": null, "value": { "kind": "list", "items": [t] } }),
            serde_json::json!({ "action": "create", "db": 0, "key": t, "ttl_ms": null, "value": { "kind": "set", "members": [t] } }),
        ] {
            serde_json::from_value::<KeyAction>(action.clone()).unwrap_or_else(|error| panic!("{action}: {error}"));
        }
        let set: KeyChangeSet = serde_json::from_value(serde_json::json!({ "db": 0, "key": t, "kind": "hash", "changes": [], "length": 3 })).unwrap();
        assert_eq!(set.length, Some(3));
    }

    #[test]
    fn utf8_stays_text_and_other_bytes_become_base64() {
        assert_eq!(Bytes::from_vec(b"user:1".to_vec()), Bytes::Text("user:1".into()));
        assert_eq!(Bytes::from_vec(vec![0xac, 0xed, 0x00]), Bytes::Base64("rO0A".into()));
    }

    #[test]
    fn binary_bytes_display_like_redis_cli() {
        assert_eq!(Bytes::from_vec(vec![0xac, 0xed, 0x00]).display(), "\\xac\\xed\\x00");
        assert_eq!(Bytes::Text("tab\there é".into()).display(), "tab\\x09here é");
        assert_eq!(Bytes::from_vec(b"caf\xc3\xa9\xff".to_vec()).display(), "café\\xff");
    }

    #[test]
    fn bytes_survive_a_round_trip() {
        for bytes in [b"plain".to_vec(), vec![0xac, 0xed, 0x00], vec![], "é".as_bytes().to_vec()] {
            assert_eq!(Bytes::from_vec(bytes.clone()).to_vec().unwrap(), bytes);
        }
        assert!(Bytes::Base64("not base64!".into()).to_vec().is_err());
    }

    #[test]
    fn content_is_tagged_by_kind() {
        let missing = serde_json::to_value(KeyContent::Missing).unwrap();
        assert_eq!(missing, serde_json::json!({ "kind": "missing" }));
        let zset = KeyContent::Zset { start: 0, members: vec![(Bytes::Text("a".into()), "inf".into())], length: 1 };
        assert_eq!(serde_json::to_value(zset).unwrap()["members"][0][1], "inf");
    }

    #[test]
    fn bytes_are_sent_to_the_interface_as_text_or_base64() {
        assert_eq!(serde_json::to_string(&Bytes::Text("a".into())).unwrap(), r#"{"text":"a"}"#);
        assert_eq!(serde_json::to_string(&Bytes::Base64("YQ==".into())).unwrap(), r#"{"base64":"YQ=="}"#);
    }
}
