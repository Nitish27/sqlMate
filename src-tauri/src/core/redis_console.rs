//! The Redis console: splitting a typed line into arguments, deciding whether a command reads or
//! writes, and printing replies the way `redis-cli` does. Pure; the session code runs the commands.
use crate::core::redis_changes::quote_shown;
use anyhow::{bail, Result};
use redis::Value;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// Replies longer than this many lines are cut, with a note.
pub const MAX_REPLY_LINES: usize = 10_000;
/// Replies are also cut past this much text, so one huge string cannot flood the window.
const MAX_REPLY_BYTES: usize = 1 << 20;

const SELECT: &str = "Pick the database in the sidebar. SELECT is not available in the console.";
const TRANSACTIONS: &str = "Transactions are not available in the console yet.";
const STREAMING: &str = "Streaming replies are not supported in the console yet.";
const CONNECTION: &str = "This command changes the console's connection.";
const KEYS: &str = "KEYS reads every key name at once and can stall a large server. The key browser uses SCAN.";
/// Commands without the `readonly` flag that only report on the server.
const ALWAYS_READ: [&str; 7] = ["ping", "echo", "time", "info", "lastsave", "role", "command"];

/// Flags of one command from `COMMAND INFO`, and of each subcommand on Redis 7 and later.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommandFlags {
    pub flags: Vec<String>,
    /// By full lowercase name, such as `config|get`.
    pub subcommands: HashMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Class {
    Read { warning: Option<String> },
    Write,
    Refused(String),
}

/// [`Class`] as the interface reads it: `{ class: 'read' | 'write' | 'refused', reason?, warning? }`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConsoleClass {
    pub class: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

impl From<Class> for ConsoleClass {
    fn from(class: Class) -> Self {
        match class {
            Class::Read { warning } => Self { class: "read", reason: None, warning },
            Class::Write => Self { class: "write", reason: None, warning: None },
            Class::Refused(reason) => Self { class: "refused", reason: Some(reason), warning: None },
        }
    }
}

/// One console line to run, on the console tab's own connection to database `db`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsoleRequest {
    pub session_id: Uuid,
    pub query_id: Uuid,
    pub db: u32,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConsoleReply {
    pub text: String,
    pub truncated: bool,
    pub elapsed_ms: u64,
}

/// A command name for completion, with its one-line summary (empty before Redis 7).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CommandDoc {
    pub name: String,
    pub summary: String,
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\n' | b'\r' | b'\t' | 0x0b | 0x0c)
}

fn hex(byte: u8) -> Option<u8> {
    (byte as char).to_digit(16).map(|digit| digit as u8)
}

/// One line split like `redis-cli` does. A blank line or a `#` comment gives no arguments.
pub fn parse_line(line: &str) -> Result<Vec<Vec<u8>>> {
    if line.trim_start().is_empty() || line.trim_start().starts_with('#') {
        return Ok(Vec::new());
    }
    let bytes = line.as_bytes();
    let at = |index: usize| bytes.get(index).copied();
    let mut args = Vec::new();
    let mut index = 0;
    loop {
        while at(index).is_some_and(is_space) {
            index += 1;
        }
        if index == bytes.len() {
            return Ok(args);
        }
        let mut current = Vec::new();
        let (mut double, mut single) = (false, false);
        loop {
            let byte = at(index);
            if double {
                match byte {
                    None => bail!("Unclosed quote."),
                    Some(b'\\') => {
                        match (at(index + 1), at(index + 2).and_then(hex), at(index + 3).and_then(hex)) {
                            (Some(b'x'), Some(high), Some(low)) => {
                                current.push(high * 16 + low);
                                index += 3;
                            }
                            (Some(next), _, _) => {
                                current.push(match next {
                                    b'n' => b'\n',
                                    b'r' => b'\r',
                                    b't' => b'\t',
                                    b'b' => 0x08,
                                    b'a' => 0x07,
                                    other => other,
                                });
                                index += 1;
                            }
                            (None, _, _) => bail!("Unclosed quote."),
                        }
                    }
                    Some(b'"') => {
                        if at(index + 1).is_some_and(|next| !is_space(next)) {
                            bail!("Put a space after the closing quote.");
                        }
                        index += 1;
                        break;
                    }
                    Some(other) => current.push(other),
                }
            } else if single {
                match byte {
                    None => bail!("Unclosed quote."),
                    Some(b'\\') if at(index + 1) == Some(b'\'') => {
                        current.push(b'\'');
                        index += 1;
                    }
                    Some(b'\'') => {
                        if at(index + 1).is_some_and(|next| !is_space(next)) {
                            bail!("Put a space after the closing quote.");
                        }
                        index += 1;
                        break;
                    }
                    Some(other) => current.push(other),
                }
            } else {
                match byte {
                    None => break,
                    Some(space) if is_space(space) => break,
                    Some(b'"') => double = true,
                    Some(b'\'') => single = true,
                    Some(other) => current.push(other),
                }
            }
            index += 1;
        }
        args.push(current);
    }
}

fn items(value: &Value) -> Option<&[Value]> {
    match value {
        Value::Array(items) | Value::Set(items) => Some(items),
        _ => None,
    }
}

fn word(value: &Value) -> Option<String> {
    match value {
        Value::BulkString(bytes) => String::from_utf8(bytes.clone()).ok(),
        Value::SimpleString(text) => Some(text.clone()),
        _ => None,
    }
}

/// Name (element 0) and flags (element 2) of one `COMMAND INFO` entry, the name lowercased.
fn entry(value: &Value) -> Option<(String, Vec<String>, &[Value])> {
    let fields = items(value)?;
    let name = word(fields.first()?)?.to_lowercase();
    let flags = fields.get(2).and_then(items).unwrap_or_default().iter().filter_map(word).map(|flag| flag.to_lowercase()).collect();
    Some((name, flags, fields))
}

/// The commands of a `COMMAND INFO` reply, by lowercase name. Unknown names (nil entries) are left out.
pub fn parse_command_info(reply: &Value) -> HashMap<String, CommandFlags> {
    let mut commands = HashMap::new();
    for value in items(reply).unwrap_or_default() {
        let Some((name, flags, fields)) = entry(value) else { continue };
        // Element 9 lists the subcommands, from Redis 7.0.
        let subcommands = fields
            .get(9)
            .and_then(items)
            .unwrap_or_default()
            .iter()
            .filter_map(|sub| entry(sub).map(|(name, flags, _)| (name, flags)))
            .collect();
        commands.insert(name, CommandFlags { flags, subcommands });
    }
    commands
}

fn lower(args: &[Vec<u8>], index: usize) -> Option<String> {
    args.get(index).map(|arg| String::from_utf8_lossy(arg).to_lowercase())
}

/// Read or write by the server's own flags; a command it does not describe counts as a write.
pub fn classify(args: &[Vec<u8>], info: Option<&CommandFlags>) -> Class {
    let Some(name) = lower(args, 0) else { return Class::Refused("Enter a command.".into()) };
    let sub = lower(args, 1);
    let refused = |reason: &str| Class::Refused(reason.into());
    match name.as_str() {
        "select" => return refused(SELECT),
        "multi" | "exec" | "discard" | "watch" | "unwatch" => return refused(TRANSACTIONS),
        "subscribe" | "psubscribe" | "ssubscribe" | "unsubscribe" | "punsubscribe" | "sunsubscribe" | "monitor" => {
            return refused(STREAMING)
        }
        "auth" | "hello" | "reset" | "quit" => return refused(CONNECTION),
        "client" if sub.as_deref() == Some("reply") => return refused(CONNECTION),
        "keys" => return Class::Read { warning: Some(KEYS.into()) },
        _ => {}
    }
    if ALWAYS_READ.contains(&name.as_str()) {
        return Class::Read { warning: None };
    }
    // A container (CONFIG, CLIENT, OBJECT on Redis 7) is judged by the subcommand's own flags.
    let flags = info.and_then(|info| {
        if info.subcommands.is_empty() {
            Some(&info.flags)
        } else {
            sub.as_ref().and_then(|sub| info.subcommands.get(&format!("{name}|{sub}")))
        }
    });
    if flags.is_some_and(|flags| flags.iter().any(|flag| flag == "readonly")) {
        Class::Read { warning: None }
    } else {
        Class::Write
    }
}

/// An error reply as `redis-cli` prints it: `(error) WRONGTYPE Operation against …`.
pub fn error_text(code: &str, detail: Option<&str>) -> String {
    match detail {
        Some(detail) => format!("(error) {code} {detail}"),
        None => format!("(error) {code}"),
    }
}

/// Lowercase names and summaries from a `COMMAND DOCS` reply (a flat array of name and docs
/// pairs, or a map), sorted by name.
pub fn parse_command_docs(reply: &Value) -> Vec<CommandDoc> {
    fn pairs(value: &Value) -> Vec<(&Value, &Value)> {
        match value {
            Value::Map(pairs) => pairs.iter().map(|(key, value)| (key, value)).collect(),
            Value::Array(items) => items.as_chunks::<2>().0.iter().map(|[key, value]| (key, value)).collect(),
            _ => Vec::new(),
        }
    }
    let mut docs: Vec<CommandDoc> = pairs(reply)
        .into_iter()
        .filter_map(|(name, doc)| {
            let summary = pairs(doc).into_iter().find(|(key, _)| word(key).as_deref() == Some("summary")).and_then(|(_, value)| word(value));
            Some(CommandDoc { name: word(name)?.to_lowercase(), summary: summary.unwrap_or_default() })
        })
        .collect();
    docs.sort_by(|a, b| a.name.cmp(&b.name));
    docs
}

/// Commands whose text replies `redis-cli` prints as they are instead of quoted.
pub fn raw_reply(args: &[Vec<u8>]) -> bool {
    matches!(
        (lower(args, 0).as_deref(), lower(args, 1).as_deref()),
        (Some("info" | "lolwut"), _)
            | (Some("client"), Some("list" | "info"))
            | (Some("memory"), Some("malloc-stats" | "doctor"))
            | (Some("latency"), Some("doctor" | "graph"))
            | (Some("cluster"), Some("nodes" | "info"))
    )
}

struct Out {
    text: String,
    lines: usize,
    max_lines: usize,
    full: bool,
}

impl Out {
    fn line(&mut self, lead: &str, body: &str) {
        if self.full {
            return;
        }
        if self.lines == self.max_lines {
            self.full = true;
            return;
        }
        if self.lines > 0 {
            self.text.push('\n');
        }
        self.lines += 1;
        for piece in [lead, body] {
            let room = MAX_REPLY_BYTES.saturating_sub(self.text.len());
            if piece.len() > room {
                let mut end = room;
                while !piece.is_char_boundary(end) {
                    end -= 1;
                }
                self.text.push_str(&piece[..end]);
                self.full = true;
                return;
            }
            self.text.push_str(piece);
        }
    }
}

/// A reply that fits on one line.
fn scalar(value: &Value) -> String {
    match value {
        Value::Nil => "(nil)".into(),
        Value::Okay => "OK".into(),
        Value::Int(number) => format!("(integer) {number}"),
        Value::Double(number) => format!("(double) {number}"),
        Value::Boolean(true) => "(true)".into(),
        Value::Boolean(false) => "(false)".into(),
        Value::BigNumber(number) => format!("(big number) {number:?}"),
        Value::SimpleString(text) => text.clone(),
        Value::BulkString(bytes) => quote_shown(bytes, usize::MAX),
        Value::VerbatimString { text, .. } => quote_shown(text.as_bytes(), usize::MAX),
        Value::ServerError(error) => error_text(error.code(), error.details()),
        other => format!("{other:?}"),
    }
}

fn write(out: &mut Out, value: &Value, first: &str, rest: &str, raw: bool) {
    match value {
        Value::Array(items) | Value::Set(items) | Value::Push { data: items, .. } if items.is_empty() => out.line(first, "(empty array)"),
        Value::Map(pairs) if pairs.is_empty() => out.line(first, "(empty hash)"),
        Value::Array(items) | Value::Set(items) | Value::Push { data: items, .. } => {
            let width = items.len().to_string().len();
            for (index, item) in items.iter().enumerate() {
                if out.full {
                    return;
                }
                let mark = format!("{:>width$}) ", index + 1);
                let lead = format!("{}{mark}", if index == 0 { first } else { rest });
                write(out, item, &lead, &format!("{rest}{}", " ".repeat(mark.len())), raw);
            }
        }
        Value::Map(pairs) => {
            let width = pairs.len().to_string().len();
            for (index, (key, item)) in pairs.iter().enumerate() {
                if out.full {
                    return;
                }
                let mark = format!("{:>width$}# {} => ", index + 1, scalar(key));
                let lead = format!("{}{mark}", if index == 0 { first } else { rest });
                write(out, item, &lead, &format!("{rest}{}", " ".repeat(mark.chars().count())), raw);
            }
        }
        Value::Attribute { data, .. } => write(out, data, first, rest, raw),
        Value::BulkString(bytes) if raw => {
            let text = String::from_utf8_lossy(bytes);
            for (index, line) in text.trim_end_matches(['\r', '\n']).split('\n').enumerate() {
                out.line(if index == 0 { first } else { rest }, line.strip_suffix('\r').unwrap_or(line));
            }
        }
        other => out.line(first, &scalar(other)),
    }
}

/// The reply as `redis-cli` prints it, and whether it was cut at `max_lines` (or at 1 MB of text).
pub fn reply_text(value: &Value, raw: bool, max_lines: usize) -> (String, bool) {
    let mut out = Out { text: String::new(), lines: 0, max_lines, full: false };
    write(&mut out, value, "", "", raw);
    (out.text, out.full)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value as Json;

    fn args(line: &str) -> Vec<Vec<u8>> {
        parse_line(line).unwrap()
    }

    #[test]
    fn lines_split_like_redis_cli() {
        assert_eq!(args(r#"set k "a b""#), vec![b"set".to_vec(), b"k".to_vec(), b"a b".to_vec()]);
        assert_eq!(args(r#"  get   "\x41\n"  "#), vec![b"get".to_vec(), b"A\n".to_vec()]);
        assert_eq!(args(r#"set k 'it\'s'"#)[2], b"it's");
        // Inside single quotes only \' is special, so \\' is a backslash and an escaped quote, as in redis-cli.
        assert_eq!(args(r#"set k 'a\nb\\c'"#)[2], br"a\nb\\c");
        assert!(parse_line(r#"set k 'a\\'"#).is_err());
        assert_eq!(args(r#"echo "\t\r\b\a\\\"\q""#)[1], b"\t\r\x08\x07\\\"q");
        // \x needs two hex digits; otherwise the x stands for itself.
        assert_eq!(args(r#"echo "\x4g""#)[1], b"x4g");
        // A quote may start inside a word, as in redis-cli.
        assert_eq!(args(r#"echo ab"c d""#), vec![b"echo".to_vec(), b"abc d".to_vec()]);
        assert_eq!(args("echo é"), vec![b"echo".to_vec(), "é".as_bytes().to_vec()]);
        assert_eq!(args(r#"set k """#)[2], b"");
        assert!(args("").is_empty());
        assert!(args("   \t ").is_empty());
        assert!(args("# a comment").is_empty());
        assert!(args("   # indented comment").is_empty());
        assert_eq!(args("get #tag"), vec![b"get".to_vec(), b"#tag".to_vec()]);
    }

    #[test]
    fn broken_quotes_are_errors() {
        for line in [r#"set k "abc"#, "set k 'abc", r#"set k "abc\""#] {
            assert!(parse_line(line).unwrap_err().to_string().contains("Unclosed quote"), "{line}");
        }
        for line in [r#"get "a"b"#, "get 'a'b", r#"echo ab"c d"e"#] {
            assert!(parse_line(line).unwrap_err().to_string().contains("closing quote"), "{line}");
        }
    }

    /// Decodes the recorded `COMMAND INFO` replies (written by `tests/redis.rs`).
    fn value(json: &Json) -> Value {
        match json {
            Json::Null => Value::Nil,
            Json::Array(items) => Value::Array(items.iter().map(value).collect()),
            Json::Object(object) => {
                let (tag, inner) = object.iter().next().unwrap();
                match tag.as_str() {
                    "int" => Value::Int(inner.as_i64().unwrap()),
                    "bulk" => Value::BulkString(inner.as_str().unwrap().as_bytes().to_vec()),
                    "simple" => Value::SimpleString(inner.as_str().unwrap().into()),
                    "set" => Value::Set(inner.as_array().unwrap().iter().map(value).collect()),
                    "map" => Value::Map(inner.as_array().unwrap().iter().map(|pair| (value(&pair[0]), value(&pair[1]))).collect()),
                    other => panic!("unknown fixture tag {other}"),
                }
            }
            other => panic!("unexpected fixture value {other}"),
        }
    }

    fn fixture(version: &str) -> HashMap<String, CommandFlags> {
        let path = format!("{}/tests/fixtures/redis-command-info-{version}.json", env!("CARGO_MANIFEST_DIR"));
        let json: Json = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        parse_command_info(&value(&json))
    }

    fn class(info: &HashMap<String, CommandFlags>, line: &str) -> Class {
        let args = args(line);
        classify(&args, info.get(&String::from_utf8_lossy(&args[0]).to_lowercase()))
    }

    const READ: Class = Class::Read { warning: None };

    #[test]
    fn command_info_gives_flags_and_subcommands() {
        let info = fixture("7.2");
        assert!(info["get"].flags.contains(&"readonly".to_string()));
        assert!(info["set"].flags.contains(&"write".to_string()));
        assert!(info["config"].subcommands["config|get"].contains(&"admin".to_string()));
        assert!(info["client"].subcommands.contains_key("client|list"));
        let old = fixture("6.2");
        assert!(old["config"].subcommands.is_empty());
        assert!(old["config"].flags.contains(&"admin".to_string()));
        assert!(!old.contains_key("eval_ro"), "Redis 6.2 has no EVAL_RO, so COMMAND INFO gives nil for it");
    }

    #[test]
    fn commands_are_classed_by_the_servers_flags() {
        let keys = Class::Read { warning: Some("KEYS reads every key name at once and can stall a large server. The key browser uses SCAN.".into()) };
        for version in ["7.2", "6.2"] {
            let info = fixture(version);
            let eval_ro = if version == "7.2" { READ } else { Class::Write };
            for (line, expected) in [
                ("GET a", READ),
                ("set a 1", Class::Write),
                (r#"EVAL "return 1" 0"#, Class::Write),
                (r#"EVAL_RO "return 1" 0"#, eval_ro),
                ("CONFIG GET maxmemory", Class::Write),
                ("config get maxmemory", Class::Write),
                ("KEYS *", keys.clone()),
                ("PING", READ),
                ("INFO memory", READ),
                ("CLIENT LIST", Class::Write),
                ("XREAD COUNT 1 STREAMS s 0", READ),
                ("BLPOP empty 0", Class::Write),
                ("COMMAND DOCS get", READ),
                ("CONFIG", Class::Write),
            ] {
                assert_eq!(class(&info, line), expected, "{version}: {line}");
            }
        }
        assert_eq!(classify(&args("NOSUCHCOMMAND x"), None), Class::Write);
        assert_eq!(classify(&args("echo hi"), None), READ);
        assert_eq!(classify(&args("time"), None), READ);
    }

    #[test]
    fn some_commands_are_refused_in_every_mode() {
        let info = fixture("7.2");
        let refused = |line: &str| match class(&info, line) {
            Class::Refused(reason) => reason,
            other => panic!("{line}: {other:?}"),
        };
        assert_eq!(refused("SELECT 1"), "Pick the database in the sidebar. SELECT is not available in the console.");
        for line in ["MULTI", "exec", "DISCARD", "WATCH a", "UNWATCH"] {
            assert_eq!(refused(line), "Transactions are not available in the console yet.", "{line}");
        }
        for line in ["SUBSCRIBE c", "psubscribe c*", "SSUBSCRIBE c", "UNSUBSCRIBE", "PUNSUBSCRIBE", "SUNSUBSCRIBE", "MONITOR"] {
            assert_eq!(refused(line), "Streaming replies are not supported in the console yet.", "{line}");
        }
        for line in ["AUTH secret", "HELLO 3", "RESET", "QUIT", "CLIENT REPLY OFF", "client reply skip"] {
            assert_eq!(refused(line), "This command changes the console's connection.", "{line}");
        }
    }

    fn text(value: &Value) -> String {
        let (text, truncated) = reply_text(value, false, MAX_REPLY_LINES);
        assert!(!truncated);
        text
    }

    fn bulk(text: &str) -> Value {
        Value::BulkString(text.as_bytes().to_vec())
    }

    #[test]
    fn replies_print_like_redis_cli() {
        assert_eq!(text(&Value::Okay), "OK");
        assert_eq!(text(&Value::SimpleString("PONG".into())), "PONG");
        assert_eq!(text(&Value::Nil), "(nil)");
        assert_eq!(text(&Value::Int(5)), "(integer) 5");
        assert_eq!(text(&Value::Double(1.5)), "(double) 1.5");
        assert_eq!(text(&Value::Boolean(true)), "(true)");
        assert_eq!(text(&bulk("a\"b\\\n")), r#""a\"b\\\n""#);
        assert_eq!(text(&Value::BulkString(vec![0xff, b'a', 0x01])), r#""\xffa\x01""#);
        assert_eq!(text(&bulk("")), r#""""#);
        let error = redis::parse_redis_value(b"-WRONGTYPE Operation against a key holding the wrong kind of value\r\n").unwrap();
        assert_eq!(text(&error), "(error) WRONGTYPE Operation against a key holding the wrong kind of value");
        assert_eq!(text(&Value::Array(vec![])), "(empty array)");
        assert_eq!(text(&Value::Map(vec![])), "(empty hash)");
        assert_eq!(
            text(&Value::Array(vec![bulk("a"), Value::Array(vec![bulk("b"), Value::Array(vec![bulk("c")])]), Value::Int(3), Value::Array(vec![])])),
            "1) \"a\"\n2) 1) \"b\"\n   2) 1) \"c\"\n3) (integer) 3\n4) (empty array)"
        );
        let ten: Vec<Value> = (1..=10).map(Value::Int).collect();
        assert!(text(&Value::Array(ten)).starts_with(" 1) (integer) 1\n 2) (integer) 2\n"));
        assert_eq!(text(&Value::Set(vec![bulk("x"), bulk("y")])), "1) \"x\"\n2) \"y\"");
        assert_eq!(
            text(&Value::Map(vec![(bulk("k"), bulk("v")), (bulk("n"), Value::Array(vec![Value::Int(1), Value::Int(2)]))])),
            "1# \"k\" => \"v\"\n2# \"n\" => 1) (integer) 1\n          2) (integer) 2"
        );
    }

    #[test]
    fn long_replies_are_cut_at_the_line_limit() {
        let items = |count: i64| Value::Array((1..=count).map(Value::Int).collect());
        let (text, truncated) = reply_text(&items(20), false, 5);
        assert!(truncated);
        assert_eq!(text.lines().count(), 5);
        assert!(text.ends_with(" 5) (integer) 5"));
        let (text, truncated) = reply_text(&items(5), false, 5);
        assert!(!truncated);
        assert_eq!(text.lines().count(), 5);
        let (text, truncated) = reply_text(&Value::Array(vec![items(3), items(3)]), false, 4);
        assert!(truncated);
        assert_eq!(text, "1) 1) (integer) 1\n   2) (integer) 2\n   3) (integer) 3\n2) 1) (integer) 1");
    }

    #[test]
    fn command_docs_give_names_and_summaries() {
        let doc = |summary: &str| Value::Array(vec![bulk("summary"), bulk(summary), bulk("since"), bulk("1.0.0")]);
        let reply = Value::Array(vec![bulk("SET"), doc("Sets the string value of a key."), bulk("get"), doc("Returns the string value of a key.")]);
        assert_eq!(
            parse_command_docs(&reply),
            vec![
                CommandDoc { name: "get".into(), summary: "Returns the string value of a key.".into() },
                CommandDoc { name: "set".into(), summary: "Sets the string value of a key.".into() },
            ]
        );
        let map = Value::Map(vec![(bulk("ping"), Value::Map(vec![(bulk("group"), bulk("connection"))]))]);
        assert_eq!(parse_command_docs(&map), vec![CommandDoc { name: "ping".into(), summary: String::new() }]);
        assert!(parse_command_docs(&Value::Nil).is_empty());
    }

    #[test]
    fn info_and_similar_replies_print_as_they_are() {
        for line in ["INFO", "info memory", "CLIENT LIST", "client info", "MEMORY DOCTOR", "LATENCY DOCTOR", "CLUSTER NODES", "LOLWUT"] {
            assert!(raw_reply(&args(line)), "{line}");
        }
        for line in ["GET a", "CLIENT GETNAME", "MEMORY USAGE a"] {
            assert!(!raw_reply(&args(line)), "{line}");
        }
        let (text, truncated) = reply_text(&bulk("# Server\r\nredis_version:7.2.4\r\n\r\n# Clients\r\nconnected_clients:1\r\n"), true, MAX_REPLY_LINES);
        assert!(!truncated);
        assert_eq!(text, "# Server\nredis_version:7.2.4\n\n# Clients\nconnected_clients:1");
        let (text, truncated) = reply_text(&bulk("a\nb\nc\nd"), true, 2);
        assert!(truncated);
        assert_eq!(text, "a\nb");
        // Errors and other replies are unchanged in raw mode.
        assert_eq!(reply_text(&Value::Int(1), true, 10).0, "(integer) 1");
    }
}
