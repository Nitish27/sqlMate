//! The MongoDB console: a statement as the interface parsed it, the server command it sends, and
//! whether it reads or writes. The interface's parser is not trusted: every method, argument and
//! class is decided again here.

use crate::core::document::Packed;
use crate::core::mongo_adapter::check_database_name;
use crate::core::mongo_query::unpack;
use anyhow::{anyhow, bail, Result};
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Bson, Document};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

/// Documents a find or aggregate shows at a time; More shows the next ones.
pub const BATCH: usize = 50;

/// One console statement on a tab, as `mongo_run_statement` gets it. `db` is the tab's current
/// database; `statement` is kept as sent, for the approval.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConsoleRequest {
    pub tab_id: Uuid,
    pub query_id: Uuid,
    pub db: String,
    pub statement: Value,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum Wire {
    // Empty structs rather than unit variants: serde lets unknown fields through on unit variants.
    ShowDbs {},
    ShowCollections {},
    Use { db: String },
    It {},
    Call { db: Option<String>, collection: Option<String>, method: String, args: Vec<Packed>, chain: Vec<WireLink> },
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireLink {
    method: String,
    args: Vec<Packed>,
}

/// What a statement runs and how its answer is shown.
#[derive(Clone, Debug, PartialEq)]
pub enum Run {
    ShowDbs,
    ShowCollections,
    Use(String),
    It,
    /// `find`, `aggregate`, `getIndexes`, `stats`: a cursor; the first batch shows and More continues.
    Cursor(Document),
    /// `findOne`: the first document of a find, if any.
    First(Document),
    /// `countDocuments`: `n` of the aggregate's one document, or 0.
    Count(Document),
    /// A command whose answer is one field of its reply: `estimatedDocumentCount`, `distinct`.
    Field(Document, &'static str),
    /// `_id`s are made here, as drivers do, so the answer can name them.
    Insert { command: Document, ids: Vec<Bson>, many: bool },
    Update(Document),
    Delete(Document),
    /// `findOneAnd*`: the document before or after.
    FindAndModify(Document),
    /// `bulkWrite`: each operation in order, stopping at the first error.
    Bulk(Vec<(String, Run)>),
    /// `createIndex` answers with the name, `createIndexes` with the names.
    CreateIndexes { command: Document, names: Vec<String>, one: bool },
    /// The reply shown as the server sent it.
    Command { command: Document, admin: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Statement {
    pub db: String,
    pub collection: Option<String>,
    /// For messages: `find`, `runCommand`, `show dbs`.
    pub method: String,
    pub run: Run,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Read,
    /// Refused in Safe mode, confirmed in Alert mode, run in Silent mode.
    Write,
    /// A write the interface confirms in every mode, naming what it removes.
    AlwaysAsk,
}

const COLLECTION_METHODS: [&str; 25] = [
    "find", "findOne", "aggregate", "countDocuments", "estimatedDocumentCount", "distinct", "getIndexes", "stats", "insertOne", "insertMany",
    "updateOne", "updateMany", "replaceOne", "deleteOne", "deleteMany", "bulkWrite", "findOneAndUpdate", "findOneAndReplace", "findOneAndDelete",
    "createIndex", "createIndexes", "dropIndex", "dropIndexes", "renameCollection", "drop",
];
const DATABASE_METHODS: [&str; 4] = ["runCommand", "adminCommand", "createCollection", "dropDatabase"];
const FIND_CHAIN: [&str; 11] = ["sort", "limit", "skip", "project", "projection", "hint", "collation", "maxTimeMS", "batchSize", "comment", "allowDiskUse"];

/// `runCommand` commands that only read. Anything else is a write, unknown commands included.
const READ_COMMANDS: [&str; 30] = [
    "find", "count", "distinct", "listCollections", "listIndexes", "listDatabases", "dbStats", "collStats", "dataSize", "ping", "hello", "isMaster",
    "ismaster", "buildInfo", "buildinfo", "hostInfo", "serverStatus", "currentOp", "connectionStatus", "getParameter", "getCmdLineOpts", "getLog",
    "replSetGetStatus", "replSetGetConfig", "top", "validate", "aggregate", "explain", "whatsmyuri", "listCommands",
];

/// Options that belong to one update or delete statement rather than to the command.
const UPDATE_STATEMENT: [&str; 4] = ["upsert", "arrayFilters", "collation", "hint"];
const DELETE_STATEMENT: [&str; 2] = ["collation", "hint"];

fn kind(value: &Bson) -> &'static str {
    match value {
        Bson::Document(_) => "a document",
        Bson::Array(_) => "an array",
        Bson::String(_) => "a string",
        Bson::Boolean(_) => "a boolean",
        Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_) => "a number",
        Bson::Null => "null",
        _ => "another type",
    }
}

/// The arguments of one call, checked as they are taken.
struct Args<'a> {
    owner: String,
    method: &'a str,
    values: Vec<Bson>,
}

impl Args<'_> {
    fn count(&self, min: usize, max: usize, signature: &str) -> Result<()> {
        let n = self.values.len();
        if n < min || n > max {
            let amount = match (min, max) {
                (_, 0) => "no arguments".to_string(),
                (a, b) if a == b => format!("{a} argument{}", if a == 1 { "" } else { "s" }),
                (0, b) => format!("at most {b} argument{}", if b == 1 { "" } else { "s" }),
                (a, b) => format!("{a} to {b} arguments"),
            };
            bail!("{}{} takes {amount}: {signature}.", self.owner, self.method);
        }
        Ok(())
    }

    fn wrong(&self, index: usize, wanted: &str) -> anyhow::Error {
        anyhow!("Argument {} of {} must be {wanted}, not {}.", index + 1, self.method, kind(&self.values[index]))
    }

    fn document(&self, index: usize) -> Result<Option<Document>> {
        match self.values.get(index) {
            None => Ok(None),
            Some(Bson::Document(doc)) => Ok(Some(doc.clone())),
            Some(_) => Err(self.wrong(index, "a document")),
        }
    }

    fn required_document(&self, index: usize) -> Result<Document> {
        self.document(index)?.ok_or_else(|| anyhow!("{} needs argument {}.", self.method, index + 1))
    }

    fn documents(&self, index: usize) -> Result<Vec<Document>> {
        match self.values.get(index) {
            Some(Bson::Array(items)) => items
                .iter()
                .map(|item| match item {
                    Bson::Document(doc) => Ok(doc.clone()),
                    other => bail!("Argument {} of {} must be an array of documents, not one holding {}.", index + 1, self.method, kind(other)),
                })
                .collect(),
            Some(_) => Err(self.wrong(index, "an array of documents")),
            None => bail!("{} needs argument {}.", self.method, index + 1),
        }
    }

    fn string(&self, index: usize) -> Result<String> {
        match self.values.get(index) {
            Some(Bson::String(text)) => Ok(text.clone()),
            Some(_) => Err(self.wrong(index, "a string")),
            None => bail!("{} needs argument {}.", self.method, index + 1),
        }
    }

    fn value(&self, index: usize) -> Option<Bson> {
        self.values.get(index).cloned()
    }
}

fn unpack_value(packed: &Packed) -> Result<Bson> {
    let mut doc = unpack(packed, "argument")?;
    match (doc.remove("v"), doc.is_empty()) {
        (Some(value), true) => Ok(value),
        _ => bail!("An argument is not valid."),
    }
}

/// Options copied into a command, refusing names that would change what the command targets.
fn merge(command: &mut Document, options: Document, method: &str, reserved: &[&str]) -> Result<()> {
    for (key, value) in options {
        if key.starts_with('$') || reserved.contains(&key.as_str()) || command.keys().next().is_some_and(|name| *name == key) {
            bail!("{method} does not take the option {key} here.");
        }
        command.insert(key, value);
    }
    Ok(())
}

/// Moves the options that belong to one statement of an update or delete out of the command's.
fn split(options: &mut Document, names: &[&str]) -> Document {
    let mut statement = Document::new();
    for name in names {
        if let Some(value) = options.remove(*name) {
            statement.insert(*name, value);
        }
    }
    statement
}

fn operators(update: &Bson, method: &str) -> Result<Bson> {
    match update {
        Bson::Document(doc) if !doc.is_empty() && doc.keys().all(|key| key.starts_with('$')) => Ok(update.clone()),
        Bson::Document(_) => bail!("{method} takes update operators such as {{ $set: {{ … }} }}. To replace the whole document use replaceOne."),
        Bson::Array(stages) if stages.iter().all(|stage| matches!(stage, Bson::Document(_))) => Ok(update.clone()),
        other => bail!("The update of {method} must be a document or a pipeline, not {}.", kind(other)),
    }
}

fn replacement(doc: Document, method: &str) -> Result<Document> {
    if doc.keys().any(|key| key.starts_with('$')) {
        bail!("{method} takes a whole document; it cannot hold update operators such as $set.");
    }
    Ok(doc)
}

/// A new document with `_id` first, made here when it has none.
fn with_id(doc: Document) -> (Document, Bson) {
    if let Some(id) = doc.get("_id") {
        return (doc.clone(), id.clone());
    }
    let id = Bson::ObjectId(ObjectId::new());
    let mut out = doc! { "_id": id.clone() };
    out.extend(doc);
    (out, id)
}

/// The name MongoDB gives an index: each key and its value, joined with `_`.
pub fn index_name(keys: &Document) -> String {
    keys.iter()
        .map(|(key, value)| {
            let value = match value {
                Bson::Int32(n) => n.to_string(),
                Bson::Int64(n) => n.to_string(),
                Bson::Double(n) if n.fract() == 0.0 && n.is_finite() => format!("{}", *n as i64),
                Bson::Double(n) => n.to_string(),
                Bson::String(text) => text.clone(),
                other => other.to_string(),
            };
            format!("{key}_{value}")
        })
        .collect::<Vec<_>>()
        .join("_")
}

fn find_command(collection: &str, args: &Args, chain: Vec<(String, Vec<Bson>)>, one: bool) -> Result<Document> {
    args.count(0, 3, if one { "findOne(filter?, projection?, options?)" } else { "find(filter?, projection?, options?)" })?;
    let mut command = doc! { "find": collection, "filter": args.document(0)?.unwrap_or_default() };
    if let Some(projection) = args.document(1)? {
        command.insert("projection", projection);
    }
    if let Some(options) = args.document(2)? {
        merge(&mut command, options, args.method, &["filter"])?;
    }
    for (method, values) in chain {
        let link = Args { owner: String::new(), method: &method, values };
        let field = match method.as_str() {
            "project" | "projection" => "projection",
            other => other,
        };
        if method == "allowDiskUse" {
            link.count(0, 1, "allowDiskUse(allow?)")?;
            match link.value(0) {
                None | Some(Bson::Boolean(_)) => command.insert(field, link.value(0).unwrap_or(Bson::Boolean(true))),
                Some(_) => return Err(link.wrong(0, "a boolean")),
            };
            continue;
        }
        link.count(1, 1, &format!("{method}(…)"))?;
        let value = link.value(0).unwrap_or(Bson::Null);
        match (field, &value) {
            ("sort" | "projection" | "collation", Bson::Document(_)) | ("hint", Bson::Document(_) | Bson::String(_)) | ("comment", _) => {}
            ("limit" | "skip" | "maxTimeMS" | "batchSize", Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_)) => {}
            ("sort" | "projection" | "collation", _) => return Err(link.wrong(0, "a document")),
            ("hint", _) => return Err(link.wrong(0, "an index name or keys")),
            _ => return Err(link.wrong(0, "a number")),
        }
        command.insert(field, value);
    }
    // mongosh reads a negative limit as "one batch of that many".
    if let Some(limit) = command.get("limit").and_then(number) {
        if limit < 0 {
            command.insert("limit", -limit);
            command.insert("singleBatch", true);
        }
    }
    if one {
        command.insert("limit", 1_i64);
        command.insert("singleBatch", true);
    }
    Ok(command)
}

fn number(value: &Bson) -> Option<i64> {
    match value {
        Bson::Int32(n) => Some(i64::from(*n)),
        Bson::Int64(n) => Some(*n),
        Bson::Double(n) if n.fract() == 0.0 => Some(*n as i64),
        _ => None,
    }
}

fn update_command(collection: &str, filter: Document, update: Bson, multi: bool, mut options: Document, method: &str) -> Result<Document> {
    let mut statement = doc! { "q": filter, "u": update, "multi": multi };
    statement.extend(split(&mut options, &UPDATE_STATEMENT));
    let mut command = doc! { "update": collection, "updates": [statement] };
    merge(&mut command, options, method, &["updates", "multi"])?;
    Ok(command)
}

fn delete_command(collection: &str, filter: Document, many: bool, mut options: Document, method: &str) -> Result<Document> {
    let mut statement = doc! { "q": filter, "limit": if many { 0 } else { 1 } };
    statement.extend(split(&mut options, &DELETE_STATEMENT));
    let mut command = doc! { "delete": collection, "deletes": [statement] };
    merge(&mut command, options, method, &["deletes", "limit"])?;
    Ok(command)
}

fn find_and_modify(collection: &str, filter: Document, change: Option<(&str, Bson)>, mut options: Document, method: &str) -> Result<Document> {
    let mut command = doc! { "findAndModify": collection, "query": filter };
    match change {
        Some((field, value)) => command.insert(field, value),
        None => command.insert("remove", true),
    };
    if let Some(projection) = options.remove("projection") {
        command.insert("fields", projection);
    }
    match options.remove("returnDocument") {
        Some(Bson::String(text)) if text == "after" => drop(command.insert("new", true)),
        Some(Bson::String(text)) if text == "before" => drop(command.insert("new", false)),
        Some(_) => bail!("returnDocument is \"before\" or \"after\"."),
        None => {}
    }
    if let Some(value) = options.remove("returnNewDocument") {
        command.insert("new", value);
    }
    merge(&mut command, options, method, &["query", "update", "remove"])?;
    Ok(command)
}

fn insert_command(collection: &str, docs: Vec<Document>, mut options: Document, method: &str) -> Result<Run> {
    let many = method == "insertMany";
    let (docs, ids): (Vec<Document>, Vec<Bson>) = docs.into_iter().map(with_id).unzip();
    let mut command = doc! { "insert": collection, "documents": docs, "ordered": options.remove("ordered").unwrap_or(Bson::Boolean(true)) };
    merge(&mut command, options, method, &["documents"])?;
    Ok(Run::Insert { command, ids, many })
}

fn bulk_operation(collection: &str, operation: &Document, shared: &Document, index: usize) -> Result<(String, Run)> {
    let invalid = || anyhow!("Operation {} of bulkWrite must be one of insertOne, updateOne, updateMany, replaceOne, deleteOne or deleteMany.", index + 1);
    let (name, body) = operation.iter().next().ok_or_else(invalid)?;
    let Bson::Document(body) = body else { return Err(invalid()) };
    if operation.len() != 1 {
        return Err(invalid());
    }
    let mut body = body.clone();
    let field = |body: &mut Document, field: &str| -> Result<Bson> {
        body.remove(field).ok_or_else(|| anyhow!("Operation {} of bulkWrite ({name}) needs {field}.", index + 1))
    };
    let document = |value: Bson, field: &str| -> Result<Document> {
        match value {
            Bson::Document(doc) => Ok(doc),
            other => bail!("{field} of operation {} of bulkWrite must be a document, not {}.", index + 1, kind(&other)),
        }
    };
    let run = match name.as_str() {
        "insertOne" => {
            let doc = document(field(&mut body, "document")?, "document")?;
            if !body.is_empty() {
                bail!("insertOne in bulkWrite takes only document.");
            }
            insert_command(collection, vec![doc], shared.clone(), "insertOne")?
        }
        "updateOne" | "updateMany" => {
            let filter = document(field(&mut body, "filter")?, "filter")?;
            let update = operators(&field(&mut body, "update")?, name)?;
            body.extend(shared.clone());
            Run::Update(update_command(collection, filter, update, name == "updateMany", body, name)?)
        }
        "replaceOne" => {
            let filter = document(field(&mut body, "filter")?, "filter")?;
            let replaced = replacement(document(field(&mut body, "replacement")?, "replacement")?, name)?;
            body.extend(shared.clone());
            Run::Update(update_command(collection, filter, Bson::Document(replaced), false, body, name)?)
        }
        "deleteOne" | "deleteMany" => {
            let filter = document(field(&mut body, "filter")?, "filter")?;
            body.extend(shared.clone());
            Run::Delete(delete_command(collection, filter, name == "deleteMany", body, name)?)
        }
        _ => return Err(invalid()),
    };
    Ok((name.clone(), run))
}

fn collection_call(db: &str, collection: &str, method: &str, args: &Args, chain: Vec<(String, Vec<Bson>)>) -> Result<Run> {
    if !chain.is_empty() && method != "find" {
        bail!("Only find takes {}.", FIND_CHAIN.join(", "));
    }
    let options = |index: usize| -> Result<Document> { Ok(args.document(index)?.unwrap_or_default()) };
    Ok(match method {
        "find" => Run::Cursor(find_command(collection, args, chain, false)?),
        "findOne" => Run::First(find_command(collection, args, chain, true)?),
        "aggregate" => {
            args.count(1, 2, "aggregate(pipeline, options?)")?;
            let pipeline = args.documents(0)?;
            let mut options = options(1)?;
            let mut cursor = Document::new();
            if let Some(size) = options.remove("batchSize") {
                cursor.insert("batchSize", size);
            }
            let explain = options.get_bool("explain").unwrap_or(false);
            let mut command = doc! { "aggregate": collection, "pipeline": pipeline };
            if !explain {
                command.insert("cursor", cursor);
            }
            merge(&mut command, options, method, &["pipeline", "cursor"])?;
            if explain {
                Run::Command { command, admin: false }
            } else {
                Run::Cursor(command)
            }
        }
        "countDocuments" => {
            args.count(0, 2, "countDocuments(filter?, options?)")?;
            let mut options = options(1)?;
            let mut pipeline = vec![doc! { "$match": args.document(0)?.unwrap_or_default() }];
            for stage in ["skip", "limit"] {
                if let Some(value) = options.remove(stage) {
                    pipeline.push(doc! { format!("${stage}"): value });
                }
            }
            pipeline.push(doc! { "$group": { "_id": 1, "n": { "$sum": 1 } } });
            let mut command = doc! { "aggregate": collection, "pipeline": pipeline, "cursor": {} };
            merge(&mut command, options, method, &["pipeline", "cursor"])?;
            Run::Count(command)
        }
        "estimatedDocumentCount" => {
            args.count(0, 1, "estimatedDocumentCount(options?)")?;
            let mut command = doc! { "count": collection };
            merge(&mut command, options(0)?, method, &["query"])?;
            Run::Field(command, "n")
        }
        "distinct" => {
            args.count(1, 3, "distinct(field, filter?, options?)")?;
            let mut command = doc! { "distinct": collection, "key": args.string(0)?, "query": args.document(1)?.unwrap_or_default() };
            merge(&mut command, options(2)?, method, &["key", "query"])?;
            Run::Field(command, "values")
        }
        "getIndexes" => {
            args.count(0, 0, "getIndexes()")?;
            Run::Cursor(doc! { "listIndexes": collection })
        }
        "stats" => {
            args.count(0, 1, "stats(options?)")?;
            let mut storage = Document::new();
            match args.value(0) {
                None => {}
                Some(Bson::Document(options)) => storage.extend(options),
                Some(scale @ (Bson::Int32(_) | Bson::Int64(_) | Bson::Double(_))) => drop(storage.insert("scale", scale)),
                Some(_) => return Err(args.wrong(0, "a document or a scale")),
            }
            Run::Cursor(doc! { "aggregate": collection, "pipeline": [{ "$collStats": { "storageStats": storage } }], "cursor": {} })
        }
        "insertOne" => {
            args.count(1, 2, "insertOne(document, options?)")?;
            insert_command(collection, vec![args.required_document(0)?], options(1)?, method)?
        }
        "insertMany" => {
            args.count(1, 2, "insertMany(documents, options?)")?;
            let docs = args.documents(0)?;
            if docs.is_empty() {
                bail!("insertMany needs at least one document.");
            }
            insert_command(collection, docs, options(1)?, method)?
        }
        "updateOne" | "updateMany" => {
            args.count(2, 3, &format!("{method}(filter, update, options?)"))?;
            let update = operators(&args.value(1).unwrap_or(Bson::Null), method)?;
            Run::Update(update_command(collection, args.required_document(0)?, update, method == "updateMany", options(2)?, method)?)
        }
        "replaceOne" => {
            args.count(2, 3, "replaceOne(filter, replacement, options?)")?;
            let replaced = replacement(args.required_document(1)?, method)?;
            Run::Update(update_command(collection, args.required_document(0)?, Bson::Document(replaced), false, options(2)?, method)?)
        }
        "deleteOne" | "deleteMany" => {
            args.count(1, 2, &format!("{method}(filter, options?)"))?;
            Run::Delete(delete_command(collection, args.required_document(0)?, method == "deleteMany", options(1)?, method)?)
        }
        "findOneAndUpdate" => {
            args.count(2, 3, "findOneAndUpdate(filter, update, options?)")?;
            let update = operators(&args.value(1).unwrap_or(Bson::Null), method)?;
            Run::FindAndModify(find_and_modify(collection, args.required_document(0)?, Some(("update", update)), options(2)?, method)?)
        }
        "findOneAndReplace" => {
            args.count(2, 3, "findOneAndReplace(filter, replacement, options?)")?;
            let replaced = replacement(args.required_document(1)?, method)?;
            Run::FindAndModify(find_and_modify(collection, args.required_document(0)?, Some(("update", Bson::Document(replaced))), options(2)?, method)?)
        }
        "findOneAndDelete" => {
            args.count(1, 2, "findOneAndDelete(filter, options?)")?;
            Run::FindAndModify(find_and_modify(collection, args.required_document(0)?, None, options(1)?, method)?)
        }
        "bulkWrite" => {
            args.count(1, 2, "bulkWrite(operations, options?)")?;
            let operations = args.documents(0)?;
            if operations.is_empty() {
                bail!("bulkWrite needs at least one operation.");
            }
            let mut shared = options(1)?;
            if matches!(shared.remove("ordered"), Some(Bson::Boolean(false))) {
                bail!("The console runs bulkWrite operations in order and stops at the first error; ordered: false is not available.");
            }
            Run::Bulk(operations.iter().enumerate().map(|(index, operation)| bulk_operation(collection, operation, &shared, index)).collect::<Result<_>>()?)
        }
        "createIndex" | "createIndexes" => {
            let one = method == "createIndex";
            args.count(1, 2, if one { "createIndex(keys, options?)" } else { "createIndexes(keyPatterns, options?)" })?;
            let keys = if one { vec![args.required_document(0)?] } else { args.documents(0)? };
            let mut options = options(1)?;
            let commit = options.remove("commitQuorum");
            if !one && keys.len() > 1 && options.contains_key("name") {
                bail!("createIndexes cannot give one name to several indexes. Create them one at a time.");
            }
            let mut names = Vec::new();
            let mut indexes = Vec::new();
            for key in keys {
                if key.is_empty() {
                    bail!("An index needs at least one key.");
                }
                let name = match options.get("name") {
                    Some(Bson::String(name)) => name.clone(),
                    Some(_) => bail!("The index name must be a string."),
                    None => index_name(&key),
                };
                let mut spec = doc! { "key": key, "name": name.clone() };
                for (option, value) in &options {
                    if option != "name" {
                        spec.insert(option.clone(), value.clone());
                    }
                }
                names.push(name);
                indexes.push(spec);
            }
            let mut command = doc! { "createIndexes": collection, "indexes": indexes };
            if let Some(commit) = commit {
                command.insert("commitQuorum", commit);
            }
            Run::CreateIndexes { command, names, one }
        }
        "dropIndex" => {
            args.count(1, 1, "dropIndex(index)")?;
            let index = match args.value(0) {
                Some(Bson::String(name)) if name == "*" => bail!("To drop every index, use dropIndexes()."),
                Some(value @ (Bson::String(_) | Bson::Document(_))) => value,
                _ => return Err(args.wrong(0, "an index name or keys")),
            };
            Run::Command { command: doc! { "dropIndexes": collection, "index": index }, admin: false }
        }
        "dropIndexes" => {
            args.count(0, 1, "dropIndexes(indexes?)")?;
            let index = match args.value(0) {
                None => Bson::String("*".into()),
                Some(value @ (Bson::String(_) | Bson::Document(_))) => value,
                Some(Bson::Array(names)) if names.iter().all(|name| matches!(name, Bson::String(_))) => Bson::Array(names),
                Some(_) => return Err(args.wrong(0, "an index name, keys or a list of names")),
            };
            Run::Command { command: doc! { "dropIndexes": collection, "index": index }, admin: false }
        }
        "renameCollection" => {
            args.count(1, 2, "renameCollection(newName, dropTarget?)")?;
            let to = args.string(0)?;
            let mut command = doc! { "renameCollection": format!("{db}.{collection}"), "to": format!("{db}.{to}") };
            match args.value(1) {
                None => {}
                Some(Bson::Boolean(drop)) => drop_target(&mut command, drop),
                Some(_) => return Err(args.wrong(1, "a boolean")),
            }
            Run::Command { command, admin: true }
        }
        "drop" => {
            args.count(0, 1, "drop(options?)")?;
            let mut command = doc! { "drop": collection };
            merge(&mut command, options(0)?, method, &[])?;
            Run::Command { command, admin: false }
        }
        other => bail!("db.{collection}.{other} is not supported. Supported: {}.", COLLECTION_METHODS.join(", ")),
    })
}

fn drop_target(command: &mut Document, drop: bool) {
    command.insert("dropTarget", drop);
}

fn database_call(method: &str, args: &Args) -> Result<Run> {
    Ok(match method {
        "runCommand" | "adminCommand" => {
            args.count(1, 1, &format!("{method}(command)"))?;
            let command = match args.value(0) {
                Some(Bson::Document(command)) if !command.is_empty() => command,
                Some(Bson::Document(_)) => bail!("Name the command, such as {{ ping: 1 }}."),
                Some(Bson::String(name)) if !name.is_empty() => doc! { name: 1 },
                _ => return Err(args.wrong(0, "a command document")),
            };
            Run::Command { command, admin: method == "adminCommand" }
        }
        "createCollection" => {
            args.count(1, 2, "createCollection(name, options?)")?;
            let mut command = doc! { "create": args.string(0)? };
            merge(&mut command, args.document(1)?.unwrap_or_default(), method, &[])?;
            Run::Command { command, admin: false }
        }
        "dropDatabase" => {
            args.count(0, 0, "dropDatabase()")?;
            Run::Command { command: doc! { "dropDatabase": 1 }, admin: false }
        }
        other => bail!("db.{other} is not supported. Supported: getCollection, getSiblingDB, {}.", DATABASE_METHODS.join(", ")),
    })
}

/// A statement as the interface sent it, checked and turned into what it runs. `current` is the
/// tab's database, used unless the statement names another with `getSiblingDB`.
pub fn parse(statement: &Value, current: &str) -> Result<Statement> {
    let wire: Wire = serde_json::from_value(statement.clone()).map_err(|error| anyhow!("The statement is not valid: {error}"))?;
    let simple = |method: &str, run: Run| Statement { db: current.to_string(), collection: None, method: method.into(), run };
    match wire {
        Wire::ShowDbs {} => Ok(simple("show dbs", Run::ShowDbs)),
        Wire::ShowCollections {} => {
            check_database_name(current)?;
            Ok(simple("show collections", Run::ShowCollections))
        }
        Wire::Use { db } => {
            check_database_name(&db)?;
            Ok(simple("use", Run::Use(db)))
        }
        Wire::It {} => Ok(simple("it", Run::It)),
        Wire::Call { db, collection, method, args, chain } => {
            let db = db.unwrap_or_else(|| current.to_string());
            check_database_name(&db)?;
            let values = args.iter().map(unpack_value).collect::<Result<Vec<_>>>()?;
            let chain = chain
                .into_iter()
                .map(|link| {
                    if !FIND_CHAIN.contains(&link.method.as_str()) {
                        bail!("{} is not supported after find. Supported: {}.", link.method, FIND_CHAIN.join(", "));
                    }
                    Ok((link.method, link.args.iter().map(unpack_value).collect::<Result<Vec<_>>>()?))
                })
                .collect::<Result<Vec<_>>>()?;
            let run = match &collection {
                Some(name) => {
                    if name.is_empty() || name.contains('\0') {
                        bail!("Enter a collection name.");
                    }
                    if !COLLECTION_METHODS.contains(&method.as_str()) {
                        bail!("db.{name}.{method} is not supported. Supported: {}.", COLLECTION_METHODS.join(", "));
                    }
                    let args = Args { owner: format!("db.{name}."), method: &method, values };
                    collection_call(&db, name, &method, &args, chain)?
                }
                None => {
                    if !chain.is_empty() {
                        bail!("Only find takes {}.", FIND_CHAIN.join(", "));
                    }
                    let args = Args { owner: "db.".into(), method: &method, values };
                    database_call(&method, &args)?
                }
            };
            let db = if matches!(run, Run::Command { admin: true, .. }) && method == "adminCommand" { "admin".to_string() } else { db };
            Ok(Statement { db, collection, method, run })
        }
    }
}

/// Whether a pipeline writes: `$out` or `$merge` at any depth, `$lookup`, `$facet` and
/// `$unionWith` sub-pipelines included.
pub fn pipeline_writes(value: &Bson) -> bool {
    match value {
        Bson::Document(doc) => doc.iter().any(|(key, value)| key == "$out" || key == "$merge" || pipeline_writes(value)),
        Bson::Array(items) => items.iter().any(pipeline_writes),
        _ => false,
    }
}

/// A command sent with `runCommand` or `adminCommand`.
pub fn command_class(command: &Document) -> Class {
    let Some((name, value)) = command.iter().next() else { return Class::Write };
    match name.as_str() {
        "dropDatabase" | "drop" => Class::AlwaysAsk,
        "delete" => {
            let many = command.get_array("deletes").is_ok_and(|deletes| {
                deletes.iter().any(|delete| matches!(delete, Bson::Document(delete) if delete.get("limit").and_then(number) == Some(0)))
            });
            if many {
                Class::AlwaysAsk
            } else {
                Class::Write
            }
        }
        "aggregate" if command.get("pipeline").is_some_and(pipeline_writes) => Class::Write,
        "validate" if command.get_bool("repair").unwrap_or(false) => Class::Write,
        "explain" => match value {
            Bson::Document(inner) if command_class(inner) == Class::Read => Class::Read,
            _ => Class::Write,
        },
        name if READ_COMMANDS.contains(&name) => Class::Read,
        _ => Class::Write,
    }
}

pub fn classify(statement: &Statement) -> Class {
    match &statement.run {
        Run::ShowDbs | Run::ShowCollections | Run::Use(_) | Run::It | Run::First(_) | Run::Count(_) | Run::Field(..) => Class::Read,
        Run::Cursor(command) if command.get("pipeline").is_some_and(pipeline_writes) => Class::Write,
        Run::Cursor(_) => Class::Read,
        Run::Command { command, .. } => match statement.method.as_str() {
            "runCommand" | "adminCommand" => command_class(command),
            "drop" | "dropDatabase" => Class::AlwaysAsk,
            // aggregate with explain: the pipeline is planned, not run, but a write is still named one.
            "aggregate" if command.get("pipeline").is_some_and(pipeline_writes) => Class::Write,
            "aggregate" => Class::Read,
            _ => Class::Write,
        },
        Run::Delete(_) if statement.method == "deleteMany" => Class::AlwaysAsk,
        Run::Bulk(operations) if operations.iter().any(|(name, _)| name == "deleteMany") => Class::AlwaysAsk,
        Run::Insert { .. } | Run::Update(_) | Run::Delete(_) | Run::FindAndModify(_) | Run::Bulk(_) | Run::CreateIndexes { .. } => Class::Write,
    }
}

/// What the interface says before an always-ask statement runs, in every safety mode.
pub fn warning(statement: &Statement) -> Option<String> {
    if classify(statement) != Class::AlwaysAsk {
        return None;
    }
    let collection = statement.collection.as_deref().unwrap_or("");
    Some(match (&statement.run, statement.method.as_str()) {
        (Run::Delete(command), "deleteMany") => {
            let everything = command.get_array("deletes").ok().and_then(|deletes| deletes.first()).and_then(Bson::as_document).and_then(|delete| delete.get_document("q").ok()).is_some_and(Document::is_empty);
            if everything {
                format!("deleteMany with an empty filter removes every document in {collection}.")
            } else {
                format!("deleteMany removes every document in {collection} that matches the filter.")
            }
        }
        (Run::Bulk(_), _) => format!("This bulkWrite has deleteMany, which removes every document in {collection} that matches its filter."),
        (_, "drop") => format!("drop removes the collection {collection} and its indexes."),
        (_, "dropDatabase") => format!("dropDatabase removes the database {} and every collection in it.", statement.db),
        _ => "This command drops or deletes data.".to_string(),
    })
}

/// What the console confirms before a statement runs. `mongo_run_statement` decides again.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct StatementClass {
    /// `read`, `write` or `always`.
    pub class: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

pub fn class_of(statement: &Value, current: &str) -> Result<StatementClass> {
    let statement = parse(statement, current)?;
    let class = match classify(&statement) {
        Class::Read => "read",
        Class::Write => "write",
        Class::AlwaysAsk => "always",
    };
    Ok(StatementClass { class, warning: warning(&statement) })
}

/// Marks a command so Stop can find it in `$currentOp`, unless the statement set its own comment.
pub fn with_comment(mut command: Document, query_id: Uuid) -> Document {
    if !command.contains_key("comment") {
        command.insert("comment", format!("sqlmate:{query_id}"));
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::mongo_query::pack;
    use mongodb::bson::RawDocumentBuf;
    use serde_json::json;

    fn arg(value: impl Into<Bson>) -> String {
        pack(&RawDocumentBuf::try_from(&doc! { "v": value.into() }).unwrap()).0
    }

    fn call(collection: Option<&str>, method: &str, args: Vec<Bson>) -> Value {
        json!({ "kind": "call", "db": null, "collection": collection, "method": method, "args": args.into_iter().map(arg).collect::<Vec<_>>(), "chain": [] })
    }

    fn on(method: &str, args: Vec<Bson>) -> Result<Statement> {
        parse(&call(Some("users"), method, args), "shop")
    }

    fn run(method: &str, args: Vec<Bson>) -> Run {
        on(method, args).unwrap().run
    }

    fn refused(method: &str, args: Vec<Bson>) -> String {
        on(method, args).unwrap_err().to_string()
    }

    fn class_of(method: &str, args: Vec<Bson>) -> Class {
        classify(&on(method, args).unwrap())
    }

    fn d(doc: Document) -> Bson {
        Bson::Document(doc)
    }

    #[test]
    fn shell_commands_and_the_database_they_use() {
        assert_eq!(parse(&json!({ "kind": "showDbs" }), "shop").unwrap().run, Run::ShowDbs);
        assert_eq!(parse(&json!({ "kind": "showCollections" }), "shop").unwrap().run, Run::ShowCollections);
        assert_eq!(parse(&json!({ "kind": "use", "db": "sales" }), "shop").unwrap().run, Run::Use("sales".into()));
        assert_eq!(parse(&json!({ "kind": "it" }), "shop").unwrap().run, Run::It);
        assert!(parse(&json!({ "kind": "use", "db": "a.b" }), "shop").unwrap_err().to_string().contains("cannot hold"));
        assert!(parse(&json!({ "kind": "eval", "code": "1" }), "shop").unwrap_err().to_string().starts_with("The statement is not valid"));
        assert!(parse(&json!({ "kind": "it", "extra": 1 }), "shop").is_err(), "unknown fields are refused");
        let sibling = json!({ "kind": "call", "db": "sales", "collection": "orders", "method": "find", "args": [], "chain": [] });
        assert_eq!(parse(&sibling, "shop").unwrap().db, "sales");
        let admin = parse(&call(None, "adminCommand", vec![d(doc! { "ping": 1 })]), "shop").unwrap();
        assert_eq!((admin.db.as_str(), admin.run), ("admin", Run::Command { command: doc! { "ping": 1 }, admin: true }));
    }

    #[test]
    fn find_takes_its_options_and_chain_as_the_find_command() {
        let mut statement = call(Some("users"), "find", vec![d(doc! { "a": 1 }), d(doc! { "b": 1 }), d(doc! { "maxTimeMS": 500 })]);
        statement["chain"] = json!([
            { "method": "sort", "args": [arg(doc! { "c": -1 })] },
            { "method": "limit", "args": [arg(-5)] },
            { "method": "project", "args": [arg(doc! { "d": 1 })] },
            { "method": "allowDiskUse", "args": [] },
        ]);
        let found = parse(&statement, "shop").unwrap().run;
        assert_eq!(found, Run::Cursor(doc! {
            "find": "users", "filter": { "a": 1 }, "projection": { "d": 1 }, "maxTimeMS": 500, "sort": { "c": -1 }, "limit": 5_i64,
            "allowDiskUse": true, "singleBatch": true,
        }));
        assert_eq!(run("findOne", vec![]), Run::First(doc! { "find": "users", "filter": {}, "limit": 1_i64, "singleBatch": true }));
        assert_eq!(refused("find", vec![d(doc! {}), d(doc! {}), d(doc! { "find": "other" })]), "find does not take the option find here.");
        assert_eq!(refused("find", vec![d(doc! {}), d(doc! {}), d(doc! { "$db": "x" })]), "find does not take the option $db here.");
        assert_eq!(refused("find", vec![Bson::Int32(1)]), "Argument 1 of find must be a document, not a number.");
        assert_eq!(refused("find", vec![d(doc! {}); 4]), "db.users.find takes at most 3 arguments: find(filter?, projection?, options?).");
        let mut bad = call(Some("users"), "find", vec![]);
        bad["chain"] = json!([{ "method": "toArray", "args": [] }]);
        assert!(parse(&bad, "shop").unwrap_err().to_string().starts_with("toArray is not supported after find."));
        let mut sort = call(Some("users"), "aggregate", vec![Bson::Array(vec![])]);
        sort["chain"] = json!([{ "method": "sort", "args": [arg(doc! {})] }]);
        assert!(parse(&sort, "shop").unwrap_err().to_string().starts_with("Only find takes sort"));
    }

    #[test]
    fn reads_become_the_commands_mongosh_sends() {
        let pipeline = Bson::Array(vec![d(doc! { "$match": { "a": 1 } })]);
        assert_eq!(run("aggregate", vec![pipeline.clone(), d(doc! { "batchSize": 10, "allowDiskUse": true })]), Run::Cursor(doc! {
            "aggregate": "users", "pipeline": [{ "$match": { "a": 1 } }], "cursor": { "batchSize": 10 }, "allowDiskUse": true,
        }));
        assert!(matches!(run("aggregate", vec![pipeline, d(doc! { "explain": true })]), Run::Command { .. }));
        assert_eq!(run("countDocuments", vec![d(doc! { "a": 1 }), d(doc! { "limit": 5, "hint": "a_1" })]), Run::Count(doc! {
            "aggregate": "users", "pipeline": [{ "$match": { "a": 1 } }, { "$limit": 5 }, { "$group": { "_id": 1, "n": { "$sum": 1 } } }], "cursor": {}, "hint": "a_1",
        }));
        assert_eq!(run("estimatedDocumentCount", vec![]), Run::Field(doc! { "count": "users" }, "n"));
        assert_eq!(run("distinct", vec![Bson::String("a".into())]), Run::Field(doc! { "distinct": "users", "key": "a", "query": {} }, "values"));
        assert_eq!(run("getIndexes", vec![]), Run::Cursor(doc! { "listIndexes": "users" }));
        assert_eq!(run("stats", vec![Bson::Int32(1024)]), Run::Cursor(doc! {
            "aggregate": "users", "pipeline": [{ "$collStats": { "storageStats": { "scale": 1024 } } }], "cursor": {},
        }));
        assert_eq!(refused("distinct", vec![]), "db.users.distinct takes 1 to 3 arguments: distinct(field, filter?, options?).");
    }

    #[test]
    fn writes_become_the_commands_mongosh_sends() {
        let Run::Insert { command, ids, many } = run("insertMany", vec![Bson::Array(vec![d(doc! { "a": 1 }), d(doc! { "_id": 7, "b": 2 })])]) else { panic!() };
        assert!(many);
        assert_eq!(ids[1], Bson::Int32(7));
        let docs = command.get_array("documents").unwrap();
        assert_eq!(docs[0].as_document().unwrap().keys().collect::<Vec<_>>(), ["_id", "a"], "_id first, made here");
        assert_eq!(docs[0].as_document().unwrap().get("_id"), Some(&ids[0]));
        assert_eq!(command.get("ordered"), Some(&Bson::Boolean(true)));

        assert_eq!(run("updateOne", vec![d(doc! { "a": 1 }), d(doc! { "$set": { "b": 2 } }), d(doc! { "upsert": true, "comment": "x" })]), Run::Update(doc! {
            "update": "users", "updates": [{ "q": { "a": 1 }, "u": { "$set": { "b": 2 } }, "multi": false, "upsert": true }], "comment": "x",
        }));
        assert!(matches!(run("updateMany", vec![d(doc! {}), Bson::Array(vec![d(doc! { "$set": { "n": 1 } })])]), Run::Update(command) if command.get_array("updates").unwrap()[0].as_document().unwrap().get_bool("multi").unwrap()));
        assert_eq!(refused("updateOne", vec![d(doc! {}), d(doc! { "b": 2 })]), "updateOne takes update operators such as { $set: { … } }. To replace the whole document use replaceOne.");
        assert_eq!(refused("replaceOne", vec![d(doc! {}), d(doc! { "$set": { "b": 2 } })]), "replaceOne takes a whole document; it cannot hold update operators such as $set.");
        assert_eq!(run("deleteMany", vec![d(doc! { "a": 1 }), d(doc! { "hint": "a_1" })]), Run::Delete(doc! {
            "delete": "users", "deletes": [{ "q": { "a": 1 }, "limit": 0, "hint": "a_1" }],
        }));
        assert_eq!(run("findOneAndUpdate", vec![d(doc! {}), d(doc! { "$inc": { "n": 1 } }), d(doc! { "returnDocument": "after", "projection": { "n": 1 } })]), Run::FindAndModify(doc! {
            "findAndModify": "users", "query": {}, "update": { "$inc": { "n": 1 } }, "fields": { "n": 1 }, "new": true,
        }));
        assert_eq!(run("findOneAndDelete", vec![d(doc! { "a": 1 })]), Run::FindAndModify(doc! { "findAndModify": "users", "query": { "a": 1 }, "remove": true }));
        assert_eq!(run("createIndex", vec![d(doc! { "a": 1, "b": -1, "c": "text" })]), Run::CreateIndexes {
            command: doc! { "createIndexes": "users", "indexes": [{ "key": { "a": 1, "b": -1, "c": "text" }, "name": "a_1_b_-1_c_text" }] },
            names: vec!["a_1_b_-1_c_text".into()], one: true,
        });
        assert!(refused("createIndexes", vec![Bson::Array(vec![d(doc! { "a": 1 }), d(doc! { "b": 1 })]), d(doc! { "name": "x" })]).contains("one name to several"));
        assert_eq!(run("dropIndexes", vec![]), Run::Command { command: doc! { "dropIndexes": "users", "index": "*" }, admin: false });
        assert_eq!(refused("dropIndex", vec![Bson::String("*".into())]), "To drop every index, use dropIndexes().");
        assert_eq!(run("renameCollection", vec![Bson::String("people".into()), Bson::Boolean(true)]), Run::Command {
            command: doc! { "renameCollection": "shop.users", "to": "shop.people", "dropTarget": true }, admin: true,
        });
        let bulk = run("bulkWrite", vec![Bson::Array(vec![
            d(doc! { "insertOne": { "document": { "a": 1 } } }),
            d(doc! { "updateMany": { "filter": {}, "update": { "$set": { "b": 1 } }, "upsert": true } }),
            d(doc! { "deleteOne": { "filter": { "a": 1 } } }),
        ])]);
        let Run::Bulk(operations) = bulk else { panic!() };
        assert_eq!(operations.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["insertOne", "updateMany", "deleteOne"]);
        assert!(refused("bulkWrite", vec![Bson::Array(vec![d(doc! { "remove": {} })])]).starts_with("Operation 1 of bulkWrite must be one of"));
        assert!(refused("bulkWrite", vec![Bson::Array(vec![d(doc! { "insertOne": { "document": {} } })]), d(doc! { "ordered": false })]).contains("ordered: false"));
    }

    #[test]
    fn unknown_methods_are_refused_whatever_the_interface_sends() {
        assert!(refused("mapReduce", vec![]).starts_with("db.users.mapReduce is not supported. Supported: find, findOne, aggregate"));
        assert!(refused("constructor", vec![]).starts_with("db.users.constructor is not supported."));
        assert!(parse(&call(None, "eval", vec![]), "shop").unwrap_err().to_string().starts_with("db.eval is not supported."));
        assert!(parse(&call(None, "runCommand", vec![d(doc! {})]), "shop").unwrap_err().to_string().contains("Name the command"));
        let bad_arg = json!({ "kind": "call", "db": null, "collection": "users", "method": "find", "args": ["not base64!"], "chain": [] });
        assert!(parse(&bad_arg, "shop").is_err());
        assert!(parse(&json!({ "kind": "call", "db": "a b", "collection": "x", "method": "find", "args": [], "chain": [] }), "shop").is_err());
    }

    #[test]
    fn reads_writes_and_what_always_asks() {
        for method in ["find", "findOne", "countDocuments", "estimatedDocumentCount", "getIndexes", "stats"] {
            assert_eq!(class_of(method, vec![]), Class::Read, "{method}");
        }
        assert_eq!(class_of("distinct", vec![Bson::String("a".into())]), Class::Read);
        assert_eq!(class_of("aggregate", vec![Bson::Array(vec![d(doc! { "$match": {} })])]), Class::Read);
        assert_eq!(class_of("aggregate", vec![Bson::Array(vec![d(doc! { "$out": "copy" })])]), Class::Write);
        let nested = Bson::Array(vec![d(doc! { "$facet": { "a": [{ "$lookup": { "from": "x", "as": "y", "pipeline": [{ "$unionWith": { "coll": "z", "pipeline": [{ "$merge": "w" }] } }] } }] } })]);
        assert_eq!(class_of("aggregate", vec![nested.clone()]), Class::Write);
        assert_eq!(class_of("aggregate", vec![nested, d(doc! { "explain": true })]), Class::Write);
        assert_eq!(class_of("insertOne", vec![d(doc! {})]), Class::Write);
        assert_eq!(class_of("updateMany", vec![d(doc! {}), d(doc! { "$set": { "a": 1 } })]), Class::Write);
        assert_eq!(class_of("deleteOne", vec![d(doc! {})]), Class::Write);
        assert_eq!(class_of("deleteMany", vec![d(doc! {})]), Class::AlwaysAsk);
        assert_eq!(class_of("drop", vec![]), Class::AlwaysAsk);
        assert_eq!(class_of("createIndex", vec![d(doc! { "a": 1 })]), Class::Write);
        assert_eq!(class_of("bulkWrite", vec![Bson::Array(vec![d(doc! { "deleteMany": { "filter": {} } })])]), Class::AlwaysAsk);
        assert_eq!(classify(&parse(&call(None, "dropDatabase", vec![]), "shop").unwrap()), Class::AlwaysAsk);
        assert_eq!(classify(&parse(&call(None, "createCollection", vec![Bson::String("x".into())]), "shop").unwrap()), Class::Write);
        for show in ["showDbs", "showCollections", "it"] {
            assert_eq!(classify(&parse(&json!({ "kind": show }), "shop").unwrap()), Class::Read);
        }
    }

    #[test]
    fn run_command_reads_only_from_its_list() {
        let class = |command: Document| command_class(&command);
        for read in [doc! { "ping": 1 }, doc! { "hello": 1 }, doc! { "listCollections": 1 }, doc! { "serverStatus": 1 }, doc! { "find": "x", "filter": {} }, doc! { "validate": "x" }] {
            assert_eq!(class(read.clone()), Class::Read, "{read}");
        }
        assert_eq!(class(doc! { "aggregate": "x", "pipeline": [{ "$merge": "y" }], "cursor": {} }), Class::Write);
        assert_eq!(class(doc! { "explain": { "find": "x" } }), Class::Read);
        assert_eq!(class(doc! { "explain": { "update": "x", "updates": [] } }), Class::Write);
        assert_eq!(class(doc! { "validate": "x", "repair": true }), Class::Write);
        assert_eq!(class(doc! { "shutdown": 1 }), Class::Write);
        assert_eq!(class(doc! { "noSuchCommand": 1 }), Class::Write, "unknown commands are writes");
        assert_eq!(class(doc! { "dropDatabase": 1 }), Class::AlwaysAsk);
        assert_eq!(class(doc! { "drop": "x" }), Class::AlwaysAsk);
        assert_eq!(class(doc! { "delete": "x", "deletes": [{ "q": {}, "limit": 0 }] }), Class::AlwaysAsk);
        assert_eq!(class(doc! { "delete": "x", "deletes": [{ "q": {}, "limit": 1 }] }), Class::Write);
        assert_eq!(class(doc! {}), Class::Write);
        let string = parse(&call(None, "runCommand", vec![Bson::String("ping".into())]), "shop").unwrap();
        assert_eq!(string.run, Run::Command { command: doc! { "ping": 1 }, admin: false });
        assert_eq!(classify(&string), Class::Read);
    }

    #[test]
    fn always_ask_statements_say_what_they_remove() {
        assert_eq!(warning(&on("deleteMany", vec![d(doc! {})]).unwrap()).as_deref(), Some("deleteMany with an empty filter removes every document in users."));
        assert_eq!(warning(&on("deleteMany", vec![d(doc! { "a": 1 })]).unwrap()).as_deref(), Some("deleteMany removes every document in users that matches the filter."));
        assert_eq!(warning(&on("drop", vec![]).unwrap()).as_deref(), Some("drop removes the collection users and its indexes."));
        assert_eq!(warning(&parse(&call(None, "dropDatabase", vec![]), "shop").unwrap()).as_deref(), Some("dropDatabase removes the database shop and every collection in it."));
        assert_eq!(warning(&on("deleteOne", vec![d(doc! {})]).unwrap()), None);
    }

    #[test]
    fn index_names_follow_mongodb() {
        assert_eq!(index_name(&doc! { "a": 1 }), "a_1");
        assert_eq!(index_name(&doc! { "a.b": -1, "c": 1.0 }), "a.b_-1_c_1");
        assert_eq!(index_name(&doc! { "loc": "2dsphere", "n": 1_i64 }), "loc_2dsphere_n_1");
    }

    #[test]
    fn comments_mark_commands_unless_the_statement_sets_one() {
        let id = Uuid::nil();
        assert_eq!(with_comment(doc! { "find": "x" }, id), doc! { "find": "x", "comment": format!("sqlmate:{id}") });
        assert_eq!(with_comment(doc! { "find": "x", "comment": "mine" }, id), doc! { "find": "x", "comment": "mine" });
    }

    /// The interface's parser and this module agree on every method, and on how each statement is
    /// classed, through `tests/fixtures/mongo-console.json`, which the parser's tests also check.
    #[test]
    fn the_parsers_statements_are_classed_as_the_shared_fixture_says() {
        let fixture: Value = serde_json::from_str(include_str!("../../tests/fixtures/mongo-console.json")).expect("fixture parses");
        let names = |key: &str| -> Vec<String> { serde_json::from_value(fixture["methods"][key].clone()).unwrap() };
        assert_eq!(names("collection"), COLLECTION_METHODS);
        assert_eq!(names("database"), DATABASE_METHODS);
        assert_eq!(names("chain"), FIND_CHAIN);
        let cases = fixture["statements"].as_array().unwrap();
        assert!(cases.len() > 40);
        let mut methods = std::collections::HashSet::new();
        for case in cases {
            let source = case["source"].as_str().unwrap();
            let class = super::class_of(&case["statement"], "shop").unwrap_or_else(|error| panic!("{source}: {error}"));
            assert_eq!(class.class, case["class"].as_str().unwrap(), "{source}");
            assert_eq!(class.warning.as_deref(), case["warning"].as_str(), "{source}");
            let statement = parse(&case["statement"], "shop").unwrap();
            methods.insert(statement.method.clone());
            if let Run::Cursor(command) = &statement.run {
                for link in case["statement"]["chain"].as_array().unwrap() {
                    let name = link["method"].as_str().unwrap();
                    let field = match name {
                        "project" | "projection" => "projection",
                        other => other,
                    };
                    assert!(command.contains_key(field), "{source}: {name} reached the command");
                }
            }
        }
        for method in COLLECTION_METHODS.iter().chain(DATABASE_METHODS.iter()) {
            assert!(methods.contains(*method), "the fixture has no {method}");
        }
        let values = cases.iter().find(|case| case["source"].as_str().unwrap().contains("NumberLong")).unwrap();
        let Run::Insert { command, .. } = parse(&values["statement"], "shop").unwrap().run else { panic!("not an insert") };
        let doc = command.get_array("documents").unwrap()[0].as_document().unwrap();
        assert_eq!(doc.get("n"), Some(&Bson::Int64(9_007_199_254_740_993)));
        assert_eq!(doc.get("d"), Some(&Bson::Decimal128("1.50".parse().unwrap())));
        assert_eq!(doc.get("i"), Some(&Bson::Int32(7)));
        assert_eq!(doc.get("f"), Some(&Bson::Double(1.5)));
        assert!(matches!(doc.get("t"), Some(Bson::DateTime(_))));
        assert!(matches!(doc.get("u"), Some(Bson::Binary(binary)) if binary.subtype == mongodb::bson::spec::BinarySubtype::Uuid));
        assert!(matches!(doc.get("r"), Some(Bson::RegularExpression(regex)) if regex.pattern.as_str() == "a.b" && regex.options.as_str() == "i"));
        assert!(matches!(doc.get("ts"), Some(Bson::Timestamp(_))));
        assert_eq!((doc.get("lo"), doc.get("hi")), (Some(&Bson::MinKey), Some(&Bson::MaxKey)));
    }
}
