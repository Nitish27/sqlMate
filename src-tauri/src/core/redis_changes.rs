//! Plans edits to Redis keys without touching the server: which keys to watch, what to check
//! first, what to write, and the commands to show for review.
use crate::core::key_value::{Bytes, KeyAction, KeyChange, KeyChangeSet, KeyPlan, NewValue};
use anyhow::{bail, Result};

/// Starts the value that marks list items to delete. `LREM` removes items by value, so the item
/// at an index is first replaced with a value nothing else holds.
pub const DELETED_MARKER: &str = "__sqlmate_deleted__";

/// What a check expects the server to answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expect {
    /// The reply as bytes (an integer as its digits); None for nil.
    Equals(Option<Vec<u8>>),
    /// Nil or 0.
    Absent,
    /// Neither nil nor 0.
    Present,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub command: Vec<Vec<u8>>,
    pub expect: Expect,
    /// The error when the server does not answer as expected.
    pub conflict: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    /// Watched before the checks, so a write by anyone else before `EXEC` aborts the transaction.
    pub watch: Vec<Vec<u8>>,
    pub checks: Vec<Check>,
    /// Sent between `MULTI` and `EXEC`.
    pub writes: Vec<Vec<Vec<u8>>>,
    /// The error when `EXEC` was aborted because a watched key changed.
    pub conflict: String,
    pub display: KeyPlan,
}

/// Longer values are shortened in the commands shown for review; the writes keep them whole.
const SHOWN_CHARACTERS: usize = 200;

/// One command, as sent and as shown.
struct Command {
    args: Vec<Vec<u8>>,
    shown: String,
}

impl Command {
    fn new(name: &str) -> Self {
        Self { args: vec![name.as_bytes().to_vec()], shown: name.to_string() }
    }

    /// A key, field or value: shown quoted, like `redis-cli` prints it.
    fn data(mut self, bytes: &[u8]) -> Self {
        self.shown.push(' ');
        self.shown.push_str(&quote(bytes));
        self.args.push(bytes.to_vec());
        self
    }

    /// A keyword or number, shown as it is.
    fn word(mut self, word: impl ToString) -> Self {
        let word = word.to_string();
        self.shown.push(' ');
        self.shown.push_str(&word);
        self.args.push(word.into_bytes());
        self
    }

    /// An argument shown as a placeholder.
    fn hidden(mut self, bytes: &[u8], shown: &str) -> Self {
        self.shown.push(' ');
        self.shown.push_str(shown);
        self.args.push(bytes.to_vec());
        self
    }
}

/// Quoted the way `redis-cli` prints replies, but with readable characters kept as they are.
fn quote(bytes: &[u8]) -> String {
    quote_shown(bytes, SHOWN_CHARACTERS)
}

/// [`quote`] that shows at most `shown` characters, then `…`.
pub(crate) fn quote_shown(bytes: &[u8], shown: usize) -> String {
    let mut out = String::from("\"");
    let mut count = 0;
    let mut push = |out: &mut String, piece: &str| {
        count += 1;
        if count <= shown {
            out.push_str(piece);
        }
    };
    for chunk in bytes.utf8_chunks() {
        for character in chunk.valid().chars() {
            match character {
                '"' => push(&mut out, "\\\""),
                '\\' => push(&mut out, "\\\\"),
                '\n' => push(&mut out, "\\n"),
                '\r' => push(&mut out, "\\r"),
                '\t' => push(&mut out, "\\t"),
                character if character.is_control() => {
                    let mut buffer = [0; 4];
                    let escaped: String = character.encode_utf8(&mut buffer).bytes().map(|byte| format!("\\x{byte:02x}")).collect();
                    push(&mut out, &escaped);
                }
                character => push(&mut out, character.encode_utf8(&mut [0; 4])),
            }
        }
        for byte in chunk.invalid() {
            push(&mut out, &format!("\\x{byte:02x}"));
        }
    }
    if count > shown {
        out.push('…');
    }
    out.push('"');
    out
}

#[derive(Default)]
struct Builder {
    watch: Vec<Vec<u8>>,
    checks: Vec<Check>,
    writes: Vec<Command>,
    warnings: Vec<String>,
}

impl Builder {
    fn check(&mut self, command: Command, expect: Expect, conflict: &str) {
        self.checks.push(Check { command: command.args, expect, conflict: conflict.to_string() });
    }

    fn finish(self, conflict: String) -> Planned {
        Planned {
            watch: self.watch,
            checks: self.checks,
            display: KeyPlan { commands: self.writes.iter().map(|command| command.shown.clone()).collect(), warnings: self.warnings },
            writes: self.writes.into_iter().map(|command| command.args).collect(),
            conflict,
        }
    }
}

fn changed(name: &str) -> String {
    format!("{name} changed since you loaded it. Reload to see the current value.")
}

fn equals(bytes: &[u8]) -> Expect {
    Expect::Equals(Some(bytes.to_vec()))
}

/// A score Redis accepts: a number or an infinity, never NaN.
fn score(text: &str) -> Result<&str> {
    match text.parse::<f64>() {
        Ok(value) if !value.is_nan() => Ok(text),
        Ok(_) => bail!("A score cannot be NaN."),
        Err(_) => bail!("The score {text:?} is not a number."),
    }
}

fn ttl(ms: i64) -> Result<i64> {
    if ms <= 0 {
        bail!("A time to live must be more than 0.");
    }
    Ok(ms)
}

fn type_label(kind: &str) -> &str {
    if kind == "zset" { "sorted set" } else { kind }
}

/// The type a change applies to; None for one that applies to any key.
fn change_kind(change: &KeyChange) -> Option<&'static str> {
    use KeyChange::*;
    Some(match change {
        SetString { .. } => "string",
        HashSet { .. } | HashRename { .. } | HashDelete { .. } => "hash",
        ListSet { .. } | ListPush { .. } | ListDelete { .. } => "list",
        SetAdd { .. } | SetRemove { .. } | SetReplace { .. } => "set",
        ZsetAdd { .. } | ZsetScore { .. } | ZsetReplace { .. } | ZsetRemove { .. } => "zset",
        Expire { .. } => return None,
    })
}

pub fn plan_changes(set: &KeyChangeSet) -> Result<Planned> {
    use KeyChange::*;
    if set.changes.is_empty() {
        bail!("There are no changes to save.");
    }
    let key = set.key.to_vec()?;
    let key = key.as_slice();
    let name = set.key.display();
    let conflict = changed(&name);
    let mut plan = Builder { watch: vec![key.to_vec()], ..Builder::default() };
    plan.check(Command::new("TYPE").data(key), equals(set.kind.as_bytes()), &conflict);

    // List items are addressed by the index the interface loaded: set them, and mark the ones to
    // delete, before removing or pushing anything moves the others.
    let marker = format!("{DELETED_MARKER}{}", uuid::Uuid::new_v4().simple()).into_bytes();
    let (mut list_sets, mut pushes, mut list_deletes) = (Vec::new(), Vec::new(), false);
    let mut expiry = None;
    let (mut added, mut removed) = (0u64, 0u64);

    for change in &set.changes {
        if let Some(kind) = change_kind(change).filter(|kind| *kind != set.kind) {
            bail!("This change is for a {}, but {name} is a {}.", type_label(kind), type_label(&set.kind));
        }
        match change {
            SetString { expected, value } => {
                plan.check(Command::new("GET").data(key), equals(&expected.to_vec()?), &conflict);
                plan.writes.push(Command::new("SET").data(key).data(&value.to_vec()?).word("KEEPTTL"));
            }
            HashSet { field, expected, value } => {
                let field = field.to_vec()?;
                match expected {
                    Some(expected) => plan.check(Command::new("HGET").data(key).data(&field), equals(&expected.to_vec()?), &conflict),
                    None => {
                        plan.check(Command::new("HEXISTS").data(key).data(&field), Expect::Absent, &conflict);
                        added += 1;
                    }
                }
                plan.writes.push(Command::new("HSET").data(key).data(&field).data(&value.to_vec()?));
            }
            HashRename { from, to, expected } => {
                if from == to {
                    bail!("The new field name is the same as the old one.");
                }
                let (old, new, value) = (from.to_vec()?, to.to_vec()?, expected.to_vec()?);
                plan.check(Command::new("HGET").data(key).data(&old), equals(&value), &conflict);
                let taken = format!("{name} already has a field {}.", to.display());
                plan.check(Command::new("HEXISTS").data(key).data(&new), Expect::Absent, &taken);
                plan.writes.push(Command::new("HDEL").data(key).data(&old));
                plan.writes.push(Command::new("HSET").data(key).data(&new).data(&value));
            }
            HashDelete { field, expected } => {
                let field = field.to_vec()?;
                plan.check(Command::new("HGET").data(key).data(&field), equals(&expected.to_vec()?), &conflict);
                plan.writes.push(Command::new("HDEL").data(key).data(&field));
                removed += 1;
            }
            ListSet { index, expected, value } => {
                plan.check(Command::new("LINDEX").data(key).word(index), equals(&expected.to_vec()?), &conflict);
                list_sets.push(Command::new("LSET").data(key).word(index).data(&value.to_vec()?));
            }
            ListPush { head, value } => {
                pushes.push(Command::new(if *head { "LPUSH" } else { "RPUSH" }).data(key).data(&value.to_vec()?));
                added += 1;
            }
            ListDelete { index, expected } => {
                plan.check(Command::new("LINDEX").data(key).word(index), equals(&expected.to_vec()?), &conflict);
                list_sets.push(Command::new("LSET").data(key).word(index).hidden(&marker, "<deleted marker>"));
                list_deletes = true;
                removed += 1;
            }
            SetAdd { member } => {
                plan.writes.push(Command::new("SADD").data(key).data(&member.to_vec()?));
                added += 1;
            }
            SetRemove { member } => {
                plan.writes.push(Command::new("SREM").data(key).data(&member.to_vec()?));
                removed += 1;
            }
            SetReplace { from, to } => {
                let old = from.to_vec()?;
                plan.check(Command::new("SISMEMBER").data(key).data(&old), Expect::Present, &conflict);
                plan.writes.push(Command::new("SREM").data(key).data(&old));
                plan.writes.push(Command::new("SADD").data(key).data(&to.to_vec()?));
            }
            ZsetAdd { member, score: value } => {
                let member = member.to_vec()?;
                plan.check(Command::new("ZSCORE").data(key).data(&member), Expect::Absent, &conflict);
                plan.writes.push(Command::new("ZADD").data(key).word("NX").word(score(value)?).data(&member));
                added += 1;
            }
            ZsetScore { member, expected, score: value } => {
                let member = member.to_vec()?;
                plan.check(Command::new("ZSCORE").data(key).data(&member), equals(expected.as_bytes()), &conflict);
                plan.writes.push(Command::new("ZADD").data(key).word("XX").word(score(value)?).data(&member));
            }
            ZsetReplace { from, to, score: value } => {
                if from == to {
                    bail!("The new member is the same as the old one.");
                }
                let (old, new) = (from.to_vec()?, to.to_vec()?);
                plan.check(Command::new("ZSCORE").data(key).data(&old), Expect::Present, &conflict);
                let taken = format!("{name} already has a member {}.", to.display());
                plan.check(Command::new("ZSCORE").data(key).data(&new), Expect::Absent, &taken);
                plan.writes.push(Command::new("ZREM").data(key).data(&old));
                plan.writes.push(Command::new("ZADD").data(key).word(score(value)?).data(&new));
            }
            ZsetRemove { member } => {
                plan.writes.push(Command::new("ZREM").data(key).data(&member.to_vec()?));
                removed += 1;
            }
            Expire { ttl_ms } => {
                expiry = Some(match ttl_ms {
                    Some(ms) => Command::new("PEXPIRE").data(key).word(ttl(*ms)?),
                    None => Command::new("PERSIST").data(key),
                });
            }
        }
    }

    plan.writes.extend(list_sets);
    if list_deletes {
        plan.writes.push(Command::new("LREM").data(key).word(0).hidden(&marker, "<deleted marker>"));
    }
    plan.writes.extend(pushes);
    plan.writes.extend(expiry);
    if set.length.is_some_and(|length| removed > 0 && removed >= length + added) {
        plan.warnings.push("Redis deletes a key when its last item is removed.".into());
    }
    Ok(plan.finish(conflict))
}

pub fn plan_action(action: &KeyAction) -> Result<Planned> {
    match action {
        KeyAction::Create { key, value, ttl_ms, .. } => {
            let exists = format!("A key named {} already exists.", key.display());
            let key_bytes = key.to_vec()?;
            if key_bytes.is_empty() {
                bail!("Enter a key name.");
            }
            let key = key_bytes.as_slice();
            let mut plan = Builder { watch: vec![key.to_vec()], ..Builder::default() };
            plan.check(Command::new("EXISTS").data(key), Expect::Absent, &exists);
            let empty = |what: &str| format!("A new {what}: Redis does not keep empty ones.");
            let command = match value {
                NewValue::String { value } => Command::new("SET").data(key).data(&value.to_vec()?).word("NX"),
                NewValue::Hash { fields } => {
                    if fields.is_empty() {
                        bail!(empty("hash needs at least one field"));
                    }
                    let mut command = Command::new("HSET").data(key);
                    for (field, value) in fields {
                        command = command.data(&field.to_vec()?).data(&value.to_vec()?);
                    }
                    command
                }
                NewValue::List { items } | NewValue::Set { members: items } => {
                    let (name, what) = if matches!(value, NewValue::List { .. }) { ("RPUSH", "list needs at least one item") } else { ("SADD", "set needs at least one member") };
                    if items.is_empty() {
                        bail!(empty(what));
                    }
                    let mut command = Command::new(name).data(key);
                    for item in items {
                        command = command.data(&item.to_vec()?);
                    }
                    command
                }
                NewValue::Zset { members } => {
                    if members.is_empty() {
                        bail!(empty("sorted set needs at least one member"));
                    }
                    let mut command = Command::new("ZADD").data(key);
                    for (member, value) in members {
                        command = command.word(score(value)?).data(&member.to_vec()?);
                    }
                    command
                }
            };
            plan.writes.push(command);
            if let Some(ms) = ttl_ms {
                plan.writes.push(Command::new("PEXPIRE").data(key).word(ttl(*ms)?));
            }
            Ok(plan.finish(exists))
        }
        KeyAction::Rename { from, to, .. } => {
            let (old, new) = (from.to_vec()?, to.to_vec()?);
            if new.is_empty() {
                bail!("Enter the new key name.");
            }
            if old == new {
                bail!("The new name is the same as the old one.");
            }
            let (from_name, to_name) = (from.display(), to.display());
            let mut plan = Builder { watch: vec![old.clone(), new.clone()], ..Builder::default() };
            plan.check(Command::new("EXISTS").data(&old), Expect::Present, &format!("{from_name} no longer exists."));
            plan.check(Command::new("EXISTS").data(&new), Expect::Absent, &format!("A key named {to_name} already exists."));
            plan.writes.push(Command::new("RENAMENX").data(&old).data(&new));
            Ok(plan.finish(format!("{from_name} or {to_name} changed meanwhile. Reload and try again.")))
        }
        KeyAction::Delete { keys, .. } => plan_delete(keys, "UNLINK"),
    }
}

/// `UNLINK`, or `DEL` for servers older than 4.0. Nothing is checked: the keys go whatever they hold.
/// [`plan_action`] for one server: before Redis 4.0 there is no `UNLINK`, so deletes use `DEL`.
/// The review and the write both come from here, so they always match.
pub fn plan_action_for(action: &KeyAction, has_unlink: bool) -> Result<Planned> {
    match action {
        KeyAction::Delete { keys, .. } if !has_unlink => plan_delete(keys, "DEL"),
        _ => plan_action(action),
    }
}

/// Refuses what this server cannot do before anything is sent: inside `MULTI` a command the server
/// rejects fails alone at `EXEC`, while the rest of the change is still written.
pub fn check_server(set: &KeyChangeSet, old_server: bool) -> Result<()> {
    if old_server && set.changes.iter().any(|change| matches!(change, KeyChange::SetString { .. })) {
        bail!("Saving a string keeps its time to live with SET … KEEPTTL, which needs Redis 6.0. Change it in the console on this server.");
    }
    Ok(())
}

pub fn plan_delete(keys: &[Bytes], command: &str) -> Result<Planned> {
    let mut seen = std::collections::HashSet::new();
    let mut write = Command::new(command);
    for key in keys {
        let key = key.to_vec()?;
        if seen.insert(key.clone()) {
            write = write.data(&key);
        }
    }
    let count = seen.len();
    if count == 0 {
        bail!("Choose keys to delete.");
    }
    let mut plan = Builder { writes: vec![write], ..Builder::default() };
    plan.warnings.push(if count == 1 { "Deletes 1 key and its value.".into() } else { format!("Deletes {count} keys and their values.") });
    Ok(plan.finish(String::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyChange::*;

    fn text(value: &str) -> Bytes {
        Bytes::Text(value.into())
    }

    fn args(parts: &[&str]) -> Vec<Vec<u8>> {
        parts.iter().map(|part| part.as_bytes().to_vec()).collect()
    }

    fn change_set(kind: &str, changes: Vec<KeyChange>) -> KeyChangeSet {
        KeyChangeSet { db: 0, key: text("k"), kind: kind.into(), changes, length: None }
    }

    fn planned(kind: &str, changes: Vec<KeyChange>) -> Planned {
        plan_changes(&change_set(kind, changes)).unwrap()
    }

    fn refused(kind: &str, changes: Vec<KeyChange>) -> String {
        plan_changes(&change_set(kind, changes)).unwrap_err().to_string()
    }

    fn check(command: &[&str], expect: Expect) -> (Vec<Vec<u8>>, Expect) {
        (args(command), expect)
    }

    fn checks(planned: &Planned) -> Vec<(Vec<Vec<u8>>, Expect)> {
        planned.checks.iter().map(|check| (check.command.clone(), check.expect.clone())).collect()
    }

    fn equals(value: &str) -> Expect {
        Expect::Equals(Some(value.as_bytes().to_vec()))
    }

    #[test]
    fn a_string_edit_checks_the_old_value_and_keeps_the_time_to_live() {
        let plan = planned("string", vec![SetString { expected: text("old"), value: text("new") }]);
        assert_eq!(plan.watch, args(&["k"]));
        assert_eq!(checks(&plan), [check(&["TYPE", "k"], equals("string")), check(&["GET", "k"], equals("old"))]);
        assert_eq!(plan.writes, [args(&["SET", "k", "new", "KEEPTTL"])]);
        assert_eq!(plan.display.commands, [r#"SET "k" "new" KEEPTTL"#]);
        assert!(plan.conflict.contains("k changed since you loaded it"));
    }

    #[test]
    fn hash_changes_check_each_field_they_touch() {
        let plan = planned("hash", vec![
            HashSet { field: text("plan"), expected: Some(text("free")), value: text("pro") },
            HashSet { field: text("new"), expected: None, value: text("1") },
            HashRename { from: text("a"), to: text("b"), expected: text("va") },
            HashDelete { field: text("gone"), expected: text("x") },
        ]);
        assert_eq!(checks(&plan), [
            check(&["TYPE", "k"], equals("hash")),
            check(&["HGET", "k", "plan"], equals("free")),
            check(&["HEXISTS", "k", "new"], Expect::Absent),
            check(&["HGET", "k", "a"], equals("va")),
            check(&["HEXISTS", "k", "b"], Expect::Absent),
            check(&["HGET", "k", "gone"], equals("x")),
        ]);
        assert_eq!(plan.display.commands, [
            r#"HSET "k" "plan" "pro""#, r#"HSET "k" "new" "1""#, r#"HDEL "k" "a""#, r#"HSET "k" "b" "va""#, r#"HDEL "k" "gone""#,
        ]);
        assert!(plan.checks[4].conflict.contains("already has a field b"));
    }

    #[test]
    fn list_items_are_set_by_their_loaded_index_before_anything_moves_them() {
        let plan = planned("list", vec![
            ListPush { head: true, value: text("first") },
            ListSet { index: 0, expected: text("a"), value: text("A") },
            ListDelete { index: 3, expected: text("d") },
            ListPush { head: false, value: text("last") },
        ]);
        assert_eq!(checks(&plan), [
            check(&["TYPE", "k"], equals("list")),
            check(&["LINDEX", "k", "0"], equals("a")),
            check(&["LINDEX", "k", "3"], equals("d")),
        ]);
        assert_eq!(plan.display.commands, [
            r#"LSET "k" 0 "A""#, r#"LSET "k" 3 <deleted marker>"#, r#"LREM "k" 0 <deleted marker>"#, r#"LPUSH "k" "first""#, r#"RPUSH "k" "last""#,
        ]);
        let marker = &plan.writes[1][3];
        assert_eq!(&plan.writes[2][3], marker);
        assert_eq!(plan.writes[2][..3], args(&["LREM", "k", "0"]));
    }

    #[test]
    fn the_deleted_marker_is_new_for_every_plan() {
        let delete = || planned("list", vec![ListDelete { index: 0, expected: text("a") }]).writes[0][3].clone();
        let (first, second) = (delete(), delete());
        assert_ne!(first, second);
        assert!(first.starts_with(DELETED_MARKER.as_bytes()));
        assert!(first.len() > DELETED_MARKER.len() + 16);
    }

    #[test]
    fn set_and_sorted_set_changes() {
        let set = planned("set", vec![
            SetAdd { member: text("a") },
            SetRemove { member: text("b") },
            SetReplace { from: text("c"), to: text("d") },
        ]);
        assert_eq!(checks(&set)[1..], [check(&["SISMEMBER", "k", "c"], Expect::Present)]);
        assert_eq!(set.display.commands, [r#"SADD "k" "a""#, r#"SREM "k" "b""#, r#"SREM "k" "c""#, r#"SADD "k" "d""#]);

        let zset = planned("zset", vec![
            ZsetAdd { member: text("a"), score: "1".into() },
            ZsetScore { member: text("b"), expected: "2".into(), score: "-inf".into() },
            ZsetReplace { from: text("c"), to: text("d"), score: "3.5".into() },
            ZsetRemove { member: text("e") },
        ]);
        assert_eq!(checks(&zset)[1..], [
            check(&["ZSCORE", "k", "a"], Expect::Absent),
            check(&["ZSCORE", "k", "b"], equals("2")),
            check(&["ZSCORE", "k", "c"], Expect::Present),
            check(&["ZSCORE", "k", "d"], Expect::Absent),
        ]);
        assert_eq!(zset.display.commands, [
            r#"ZADD "k" NX 1 "a""#, r#"ZADD "k" XX -inf "b""#, r#"ZREM "k" "c""#, r#"ZADD "k" 3.5 "d""#, r#"ZREM "k" "e""#,
        ]);
    }

    #[test]
    fn the_time_to_live_is_written_last() {
        let plan = planned("hash", vec![Expire { ttl_ms: Some(90_000) }, HashDelete { field: text("f"), expected: text("v") }]);
        assert_eq!(plan.display.commands, [r#"HDEL "k" "f""#, r#"PEXPIRE "k" 90000"#]);
        // Any type can expire.
        assert_eq!(planned("stream", vec![Expire { ttl_ms: None }]).display.commands, [r#"PERSIST "k""#]);
    }

    #[test]
    fn a_change_for_another_type_is_refused() {
        let error = refused("list", vec![HashSet { field: text("f"), expected: None, value: text("v") }]);
        assert!(error.contains("hash") && error.contains("list"), "{error}");
    }

    #[test]
    fn scores_must_be_numbers_and_times_to_live_positive() {
        for score in ["NaN", "nan", "abc", " 1", ""] {
            let error = refused("zset", vec![ZsetAdd { member: text("a"), score: score.into() }]);
            assert!(error.contains("score"), "{score}: {error}");
        }
        for score in ["inf", "+inf", "-inf", "1.5e3", "-0"] {
            planned("zset", vec![ZsetAdd { member: text("a"), score: score.into() }]);
        }
        for ttl_ms in [0, -5] {
            assert!(refused("string", vec![Expire { ttl_ms: Some(ttl_ms) }]).contains("more than 0"));
        }
    }

    #[test]
    fn nothing_to_save_is_refused() {
        assert!(refused("string", vec![]).contains("no changes"));
    }

    #[test]
    fn emptying_a_collection_warns_that_redis_deletes_the_key() {
        let deletes = vec![HashDelete { field: text("a"), expected: text("1") }, HashDelete { field: text("b"), expected: text("2") }];
        let warn = |length: u64, mut changes: Vec<KeyChange>| {
            changes.extend(deletes.clone());
            let set = KeyChangeSet { length: Some(length), ..change_set("hash", changes) };
            plan_changes(&set).unwrap().display.warnings
        };
        assert_eq!(warn(2, vec![]), ["Redis deletes a key when its last item is removed."]);
        assert!(warn(3, vec![]).is_empty());
        assert!(warn(2, vec![HashSet { field: text("c"), expected: None, value: text("3") }]).is_empty());
    }

    #[test]
    fn review_shows_values_quoted_like_redis_cli_and_shortens_long_ones() {
        let quoted = planned("string", vec![SetString { expected: text(""), value: text("say \"hi\"\\\n") }]);
        assert_eq!(quoted.display.commands, [r#"SET "k" "say \"hi\"\\\n" KEEPTTL"#]);
        let binary = planned("set", vec![SetAdd { member: Bytes::from_vec(vec![0xac, 0x00]) }]);
        assert_eq!(binary.display.commands, [r#"SADD "k" "\xac\x00""#]);

        let long = "é".repeat(500);
        let plan = planned("string", vec![SetString { expected: text(""), value: text(&long) }]);
        assert_eq!(plan.display.commands, [format!(r#"SET "k" "{}…" KEEPTTL"#, "é".repeat(200))]);
        assert_eq!(plan.writes[0][2], long.as_bytes(), "the write keeps the whole value");
    }

    #[test]
    fn a_new_key_must_not_exist_and_must_hold_something() {
        let create = |value: NewValue, ttl_ms: Option<i64>| plan_action(&KeyAction::Create { db: 0, key: text("k"), value, ttl_ms });
        let plan = create(NewValue::Hash { fields: vec![(text("a"), text("1")), (text("b"), text("2"))] }, Some(60_000)).unwrap();
        assert_eq!(plan.watch, args(&["k"]));
        assert_eq!(checks(&plan), [check(&["EXISTS", "k"], Expect::Absent)]);
        assert_eq!(plan.display.commands, [r#"HSET "k" "a" "1" "b" "2""#, r#"PEXPIRE "k" 60000"#]);
        assert!(plan.checks[0].conflict.contains("already exists"));

        let commands = |value| create(value, None).unwrap().display.commands;
        assert_eq!(commands(NewValue::String { value: text("v") }), [r#"SET "k" "v" NX"#]);
        assert_eq!(commands(NewValue::List { items: vec![text("a"), text("b")] }), [r#"RPUSH "k" "a" "b""#]);
        assert_eq!(commands(NewValue::Set { members: vec![text("a")] }), [r#"SADD "k" "a""#]);
        assert_eq!(commands(NewValue::Zset { members: vec![(text("a"), "1".into())] }), [r#"ZADD "k" 1 "a""#]);

        assert!(create(NewValue::Hash { fields: vec![] }, None).unwrap_err().to_string().contains("at least one"));
        assert!(create(NewValue::Zset { members: vec![(text("a"), "NaN".into())] }, None).is_err());
        assert!(create(NewValue::String { value: text("v") }, Some(0)).is_err());
        let empty_name = plan_action(&KeyAction::Create { db: 0, key: text(""), value: NewValue::String { value: text("v") }, ttl_ms: None });
        assert!(empty_name.unwrap_err().to_string().contains("key name"));
    }

    #[test]
    fn a_rename_never_overwrites_a_key() {
        let plan = plan_action(&KeyAction::Rename { db: 0, from: text("a"), to: text("b") }).unwrap();
        assert_eq!(plan.watch, args(&["a", "b"]));
        assert_eq!(checks(&plan), [check(&["EXISTS", "a"], Expect::Present), check(&["EXISTS", "b"], Expect::Absent)]);
        assert_eq!(plan.display.commands, [r#"RENAMENX "a" "b""#]);
        assert!(plan.checks[1].conflict.contains("A key named b already exists"));
        assert!(plan_action(&KeyAction::Rename { db: 0, from: text("a"), to: text("a") }).is_err());
        assert!(plan_action(&KeyAction::Rename { db: 0, from: text("a"), to: text("") }).is_err());
    }

    #[test]
    fn deleting_names_every_key_once_and_says_how_many() {
        let keys = vec![text("a"), text("b"), text("a"), text("c")];
        let plan = plan_action(&KeyAction::Delete { db: 0, keys: keys.clone() }).unwrap();
        assert!(plan.watch.is_empty() && plan.checks.is_empty());
        assert_eq!(plan.display.commands, [r#"UNLINK "a" "b" "c""#]);
        assert_eq!(plan.display.warnings, ["Deletes 3 keys and their values."]);
        assert_eq!(plan_delete(&keys[..1], "DEL").unwrap().display, KeyPlan {
            commands: vec![r#"DEL "a""#.into()],
            warnings: vec!["Deletes 1 key and its value.".into()],
        });
        assert!(plan_action(&KeyAction::Delete { db: 0, keys: vec![] }).is_err());
    }

    #[test]
    fn deletes_use_del_where_the_server_has_no_unlink() {
        let delete = KeyAction::Delete { db: 0, keys: vec![text("a")] };
        assert_eq!(plan_action_for(&delete, true).unwrap().display.commands, [r#"UNLINK "a""#]);
        let old = plan_action_for(&delete, false).unwrap();
        assert_eq!(old.display.commands, [r#"DEL "a""#]);
        assert_eq!(old.writes, [args(&["DEL", "a"])]);
        let rename = KeyAction::Rename { db: 0, from: text("a"), to: text("b") };
        assert_eq!(plan_action_for(&rename, false).unwrap().writes, plan_action(&rename).unwrap().writes);
    }

    #[test]
    fn string_edits_need_redis_6_for_keepttl() {
        let edit = change_set("string", vec![SetString { expected: text("old"), value: text("new") }]);
        assert!(check_server(&edit, false).is_ok());
        let error = check_server(&edit, true).unwrap_err().to_string();
        assert!(error.contains("Redis 6.0"), "{error}");
        // Other changes do not use KEEPTTL.
        assert!(check_server(&change_set("hash", vec![HashDelete { field: text("f"), expected: text("v") }]), true).is_ok());
        assert!(check_server(&change_set("string", vec![Expire { ttl_ms: None }]), true).is_ok());
    }
}
