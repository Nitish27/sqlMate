use super::{Driver, KeyValueDriver};
use crate::core::key_value::{
    Bytes, KeyAction, KeyChangeSet, KeyContent, KeyPage, KeyRead, KeySummary, Keyspace, ReadRequest, ScanRequest,
    StreamEntry,
};
use crate::core::redis_adapter::Session;
use crate::core::redis_changes::{plan_action, plan_changes, plan_delete};
use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use redis::cmd;
use std::collections::HashSet;
use std::sync::Arc;

/// Keys a page of names aims for, and items in one page of a value.
const PAGE: usize = 200;
/// How many slots each `SCAN` call looks at, and how many calls one page may make.
const SCAN_COUNT: usize = 500;
const SCAN_CALLS: usize = 20;
/// Longer strings are cut here; the rest stays on the server.
const STRING_LIMIT: u64 = 512 * 1024;

pub struct Redis {
    pub session: Arc<Session>,
}

#[async_trait]
impl Driver for Redis {
    /// Redis numbers its databases; the names are those numbers.
    async fn databases(&self) -> Result<Vec<String>> {
        Ok((0..self.session.database_count).map(|index| index.to_string()).collect())
    }
}

#[async_trait]
impl KeyValueDriver for Redis {
    async fn keyspace(&self) -> Result<Keyspace> {
        self.session.keyspace().await
    }

    async fn scan(&self, request: &ScanRequest) -> Result<KeyPage> {
        let (session, db) = (&self.session, request.db);
        let kind = request.kind.as_deref().filter(|kind| !kind.is_empty());
        let (names, cursor) = if is_exact_name(&request.pattern) {
            let exists: bool = session.query(db, cmd("EXISTS").arg(&request.pattern)).await?;
            let names = if exists { vec![request.pattern.as_bytes().to_vec()] } else { Vec::new() };
            (names, "0".to_string())
        } else {
            self.scan_names(request, kind).await?
        };

        let mut pipe = redis::pipe();
        for name in &names {
            pipe.cmd("TYPE").arg(name).cmd("PTTL").arg(name);
        }
        let replies: Vec<redis::Value> = if names.is_empty() { Vec::new() } else { session.query_pipe(db, &pipe).await? };
        let mut replies = replies.into_iter();
        let mut found = Vec::new();
        for name in names {
            let (Some(type_reply), Some(ttl_reply)) = (replies.next(), replies.next()) else { break };
            let found_kind: String = redis::from_redis_value(type_reply)?;
            // `none`: the key expired or was deleted since the scan saw it.
            if found_kind == "none" || kind.is_some_and(|kind| kind != found_kind) {
                continue;
            }
            found.push((name, found_kind, ttl(redis::from_redis_value(ttl_reply)?)));
        }

        // A key that changed type since then only loses its size, not the page.
        let mut pipe = redis::pipe();
        pipe.ignore_errors();
        for (name, kind, _) in &found {
            if let Some(command) = size_command(kind) {
                pipe.cmd(command).arg(name);
            }
        }
        pipe.cmd("DBSIZE");
        let mut sizes: Vec<redis::RedisResult<u64>> = session.query_pipe(db, &pipe).await?;
        let total = sizes.pop().ok_or_else(|| anyhow!("Redis did not report the number of keys"))??;
        let mut sizes = sizes.into_iter();
        let keys = found
            .into_iter()
            .map(|(name, kind, ttl_ms)| {
                let size = size_command(&kind).and_then(|_| sizes.next()).and_then(Result::ok);
                KeySummary { key: Bytes::from_vec(name), kind, ttl_ms, size }
            })
            .collect();
        Ok(KeyPage { keys, cursor, total })
    }

    async fn read(&self, request: &ReadRequest) -> Result<KeyRead> {
        let (session, db) = (&self.session, request.db);
        let key = request.key.to_vec()?;
        let mut pipe = redis::pipe();
        pipe.cmd("TYPE").arg(&key).cmd("PTTL").arg(&key);
        let (kind, ttl_ms): (String, i64) = session.query_pipe(db, &pipe).await?;
        let ttl_ms = ttl(ttl_ms);
        let start = || -> Result<u64> {
            request.cursor.as_deref().map(str::parse).transpose().context("This page cursor is not a position").map(Option::unwrap_or_default)
        };
        let (content, next) = match kind.as_str() {
            "none" => (KeyContent::Missing, None),
            "string" => {
                let length: u64 = session.query(db, cmd("STRLEN").arg(&key)).await?;
                let truncated = length > STRING_LIMIT;
                let value: Option<Vec<u8>> = if truncated {
                    session.query(db, cmd("GETRANGE").arg(&key).arg(0).arg(STRING_LIMIT - 1)).await?
                } else {
                    session.query(db, cmd("GET").arg(&key)).await?
                };
                match value {
                    Some(value) => {
                        let value = if truncated { trim_partial_character(value) } else { value };
                        (KeyContent::String { value: Bytes::from_vec(value), length, truncated }, None)
                    }
                    None => (KeyContent::Missing, None),
                }
            }
            "hash" | "set" => {
                let (scan, count) = if kind == "hash" { ("HSCAN", "HLEN") } else { ("SSCAN", "SCARD") };
                let cursor = request.cursor.as_deref().unwrap_or("0");
                let mut pipe = redis::pipe();
                pipe.cmd(scan).arg(&key).arg(cursor).arg("COUNT").arg(PAGE).cmd(count).arg(&key);
                let ((next, flat), length): ((String, Vec<Vec<u8>>), u64) = session.query_pipe(db, &pipe).await?;
                let content = if kind == "hash" {
                    KeyContent::Hash { fields: pairs(flat), length }
                } else {
                    KeyContent::Set { members: flat.into_iter().map(Bytes::from_vec).collect(), length }
                };
                (content, (next != "0").then_some(next))
            }
            "list" | "zset" => {
                let start = start()?;
                let stop = start + PAGE as u64 - 1;
                let mut pipe = redis::pipe();
                if kind == "list" {
                    pipe.cmd("LRANGE").arg(&key).arg(start).arg(stop).cmd("LLEN").arg(&key);
                } else {
                    pipe.cmd("ZRANGE").arg(&key).arg(start).arg(stop).arg("WITHSCORES").cmd("ZCARD").arg(&key);
                }
                let (flat, length): (Vec<Vec<u8>>, u64) = session.query_pipe(db, &pipe).await?;
                let content = if kind == "list" {
                    KeyContent::List { start, items: flat.into_iter().map(Bytes::from_vec).collect(), length }
                } else {
                    let members = pairs(flat)
                        .into_iter()
                        .map(|(member, score)| (member, score.display()))
                        .collect();
                    KeyContent::Zset { start, members, length }
                };
                let shown = match &content {
                    KeyContent::List { items, .. } => items.len(),
                    KeyContent::Zset { members, .. } => members.len(),
                    _ => 0,
                } as u64;
                let end = start + shown;
                (content, (shown > 0 && end < length).then(|| end.to_string()))
            }
            "stream" => {
                let from = match &request.cursor {
                    Some(last) => next_stream_id(last).ok_or_else(|| anyhow!("This page cursor is not a stream entry id"))?,
                    None => "-".to_string(),
                };
                let mut pipe = redis::pipe();
                pipe.cmd("XRANGE").arg(&key).arg(&from).arg("+").arg("COUNT").arg(PAGE).cmd("XLEN").arg(&key);
                let (entries, length): (Vec<(String, Vec<Vec<u8>>)>, u64) = session.query_pipe(db, &pipe).await?;
                let next = if entries.len() == PAGE { entries.last().map(|(id, _)| id.clone()) } else { None };
                let entries = entries.into_iter().map(|(id, fields)| StreamEntry { id, fields: pairs(fields) }).collect();
                (KeyContent::Stream { entries, length }, next)
            }
            other => (KeyContent::Other { type_name: other.to_string() }, None),
        };
        Ok(KeyRead { ttl_ms, content, next })
    }

    async fn apply(&self, set: &KeyChangeSet) -> Result<()> {
        self.session.apply(set.db, &plan_changes(set)?, async {}).await?;
        Ok(())
    }

    async fn act(&self, action: &KeyAction) -> Result<()> {
        let (db, planned) = match action {
            KeyAction::Delete { db, keys } if !self.session.has_unlink() => (*db, plan_delete(keys, "DEL")?),
            KeyAction::Create { db, .. } | KeyAction::Rename { db, .. } | KeyAction::Delete { db, .. } => (*db, plan_action(action)?),
        };
        let replies = self.session.apply(db, &planned, async {}).await?;
        // The checks and `WATCH` make this unlikely, but `RENAMENX` has the last word.
        if let KeyAction::Rename { to, .. } = action {
            if replies.first() == Some(&redis::Value::Int(0)) {
                bail!("A key named {} already exists.", to.display());
            }
        }
        Ok(())
    }
}

impl Redis {
    /// `SCAN` until the page has enough names, the scan ends, or enough calls were made.
    async fn scan_names(&self, request: &ScanRequest, kind: Option<&str>) -> Result<(Vec<Vec<u8>>, String)> {
        let mut cursor = request.cursor.clone();
        let mut names = Vec::new();
        let mut seen = HashSet::new();
        for _ in 0..SCAN_CALLS {
            let mut command = cmd("SCAN");
            command.arg(&cursor).arg("MATCH").arg(&request.pattern).arg("COUNT").arg(SCAN_COUNT);
            // Servers before 6.0 cannot filter by type: `scan` drops other types after reading them.
            if let Some(kind) = kind.filter(|_| !self.session.old_server) {
                command.arg("TYPE").arg(kind);
            }
            let (next, batch): (String, Vec<Vec<u8>>) = self.session.query(request.db, &command).await?;
            names.extend(batch.into_iter().filter(|name| seen.insert(name.clone())));
            cursor = next;
            if cursor == "0" || names.len() >= PAGE {
                break;
            }
        }
        Ok((names, cursor))
    }
}

/// `PTTL` answers -1 for a key that does not expire and -2 for one that is gone.
fn ttl(reply: i64) -> Option<i64> {
    (reply >= 0).then_some(reply)
}

fn size_command(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "string" => "STRLEN",
        "hash" => "HLEN",
        "list" => "LLEN",
        "set" => "SCARD",
        "zset" => "ZCARD",
        "stream" => "XLEN",
        _ => return None,
    })
}

/// `[field, value, field, value, ...]` as pairs.
fn pairs(flat: Vec<Vec<u8>>) -> Vec<(Bytes, Bytes)> {
    let mut flat = flat.into_iter();
    std::iter::from_fn(|| Some((Bytes::from_vec(flat.next()?), Bytes::from_vec(flat.next()?)))).collect()
}

/// A cut string may end inside a character; dropping that partial character keeps the text readable.
fn trim_partial_character(mut value: Vec<u8>) -> Vec<u8> {
    if let Err(error) = std::str::from_utf8(&value) {
        if error.error_len().is_none() {
            value.truncate(error.valid_up_to());
        }
    }
    value
}

/// A name without `*`, `?` or `[` is looked up as it is instead of scanned for.
fn is_exact_name(pattern: &str) -> bool {
    !pattern.contains(['*', '?', '['])
}

/// The smallest stream id after `id`, so the next page starts after the last entry shown. Works on
/// every server, unlike the exclusive `(id` range, which needs Redis 6.2.
fn next_stream_id(id: &str) -> Option<String> {
    let (milliseconds, sequence) = id.split_once('-')?;
    let milliseconds: u64 = milliseconds.parse().ok()?;
    let sequence: u64 = sequence.parse().ok()?;
    Some(match sequence.checked_add(1) {
        Some(sequence) => format!("{milliseconds}-{sequence}"),
        None => format!("{}-0", milliseconds.checked_add(1)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_without_wildcards_is_looked_up_directly() {
        assert!(is_exact_name("user:42"));
        assert!(is_exact_name(""));
        for pattern in ["user:*", "user:?", "user:[12]", "*"] {
            assert!(!is_exact_name(pattern), "{pattern}");
        }
    }

    #[test]
    fn the_next_stream_page_starts_after_the_last_id() {
        assert_eq!(next_stream_id("1700000000000-5").as_deref(), Some("1700000000000-6"));
        assert_eq!(next_stream_id("7-18446744073709551615").as_deref(), Some("8-0"));
        assert_eq!(next_stream_id("not-an-id"), None);
        assert_eq!(next_stream_id("12"), None);
    }

    #[test]
    fn a_cut_string_does_not_end_inside_a_character() {
        assert_eq!(trim_partial_character("aé".as_bytes()[..2].to_vec()), b"a");
        assert_eq!(trim_partial_character(b"abc".to_vec()), b"abc");
        // Bytes that are not text at all stay as they are.
        assert_eq!(trim_partial_character(vec![0xff, 0x41]), [0xff, 0x41]);
    }

    #[test]
    fn flat_replies_become_pairs() {
        let flat = vec![b"f".to_vec(), b"v".to_vec(), b"g".to_vec(), b"w".to_vec()];
        assert_eq!(pairs(flat), [(Bytes::Text("f".into()), Bytes::Text("v".into())), (Bytes::Text("g".into()), Bytes::Text("w".into()))]);
    }
}
