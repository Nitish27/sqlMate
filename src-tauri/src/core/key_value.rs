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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn bytes_are_sent_to_the_interface_as_text_or_base64() {
        assert_eq!(serde_json::to_string(&Bytes::Text("a".into())).unwrap(), r#"{"text":"a"}"#);
        assert_eq!(serde_json::to_string(&Bytes::Base64("YQ==".into())).unwrap(), r#"{"base64":"YQ=="}"#);
    }
}
