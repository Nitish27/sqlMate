//! MongoDB collections as the sidebar shows them, and collection actions: what a review shows and
//! what runs, planned from what the server reported just before. Pure: the driver reads the server.
use crate::core::document::{ActionPlan, CollectionAction, CollectionInfo, CollectionKind};
use crate::core::mongo_adapter::check_database_name;
use anyhow::{bail, Result};
use mongodb::bson::{Bson, Document};
use std::collections::{BTreeSet, HashMap};

pub const OWN_DATABASES: &str = "SQLMate does not change MongoDB's own databases.";
const SYSTEM_CHANGE: &str = "SQLMate does not change system collections.";

/// The first wire version (MongoDB 5.0) that deletes documents from a capped collection.
/// MongoDB 4.4 refuses with error 20.
const CAPPED_DELETES: i32 = 13;

const VIEW_READ_ONLY: &str = "Views are read-only.";
const TIME_SERIES_READ_ONLY: &str = "Time-series collections are read-only. Use Attempt edit to insert or delete documents.";
const SYSTEM_READ_ONLY: &str = "System collections are read-only.";
const BUCKET_READ_ONLY: &str = "GridFS buckets are read-only in this version.";
const ENCRYPTED_READ_ONLY: &str = "Queryable Encryption collections are read-only in SQLMate.";
const SERVER_READ_ONLY: &str = "The server reports this collection as read-only.";

/// One thing to run, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Create { db: String, collection: String, options: Document },
    CreateIndexes { db: String, collection: String, indexes: Vec<Document> },
    Drop { db: String, collection: String },
    DeleteAll { db: String, collection: String },
    DropDatabase { db: String },
}

#[derive(Debug)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub display: ActionPlan,
}

/// What the server reported about the collections an action touches.
#[derive(Debug, Default)]
pub struct Facts {
    /// False when this user may not list collections: the action then runs on the names given.
    pub listed: bool,
    pub found: HashMap<String, Found>,
    pub wire_max: i32,
}

#[derive(Debug, PartialEq)]
pub struct Found {
    pub kind: CollectionKind,
    pub options: Document,
    /// Read only when the collection must be created again (`needs_indexes`).
    pub indexes: Vec<Document>,
}

impl Found {
    /// One entry of `listCollections`.
    pub fn from_listing(entry: &Document) -> Option<(String, Found)> {
        let name = entry.get_str("name").ok()?.to_string();
        let options = entry.get_document("options").cloned().unwrap_or_default();
        Some((name, Found { kind: kind(entry), options, indexes: Vec::new() }))
    }
}

/// Before 5.0 a capped collection is emptied by creating it again, which needs its indexes.
pub fn needs_indexes(found: &Found, wire_max: i32) -> bool {
    found.kind == CollectionKind::Collection && is_capped(&found.options) && wire_max < CAPPED_DELETES
}

fn kind(entry: &Document) -> CollectionKind {
    match entry.get_str("type") {
        Ok("view") => CollectionKind::View,
        Ok("timeseries") => CollectionKind::TimeSeries,
        _ => CollectionKind::Collection,
    }
}

fn is_capped(options: &Document) -> bool {
    options.get_bool("capped").unwrap_or(false)
}

/// The prefix of a GridFS bucket's collection, when both `.files` and `.chunks` are there.
fn bucket(name: &str, names: &BTreeSet<&str>) -> Option<String> {
    let (prefix, other) = match name.rsplit_once('.') {
        Some((prefix, "files")) => (prefix, format!("{prefix}.chunks")),
        Some((prefix, "chunks")) => (prefix, format!("{prefix}.files")),
        _ => return None,
    };
    (!prefix.is_empty() && names.contains(other.as_str())).then(|| prefix.to_string())
}

fn read_only(kind: CollectionKind, system: bool, bucket: bool, encrypted: bool, server: bool) -> Option<String> {
    let reason = match kind {
        CollectionKind::View => VIEW_READ_ONLY,
        CollectionKind::TimeSeries => TIME_SERIES_READ_ONLY,
        CollectionKind::Collection if system => SYSTEM_READ_ONLY,
        CollectionKind::Collection if bucket => BUCKET_READ_ONLY,
        CollectionKind::Collection if encrypted => ENCRYPTED_READ_ONLY,
        CollectionKind::Collection if server => SERVER_READ_ONLY,
        CollectionKind::Collection => return None,
    };
    Some(reason.to_string())
}

/// The collections of `db` from a full `listCollections`, sorted by name.
pub fn collections(listing: &[Document], shard_keys: &HashMap<String, Vec<String>>, db: &str) -> Vec<CollectionInfo> {
    let names: BTreeSet<&str> = listing.iter().filter_map(|entry| entry.get_str("name").ok()).collect();
    let mut found: Vec<CollectionInfo> = listing
        .iter()
        .filter_map(|entry| {
            let name = entry.get_str("name").ok()?;
            let options = entry.get_document("options").ok();
            let kind = kind(entry);
            let system = name.starts_with("system.");
            let bucket = bucket(name, &names);
            let encrypted = options.is_some_and(|options| options.contains_key("encryptedFields"));
            let server = entry.get_document("info").and_then(|info| info.get_bool("readOnly")).unwrap_or(false);
            Some(CollectionInfo {
                name: name.to_string(),
                kind,
                capped: options.is_some_and(is_capped),
                read_only: read_only(kind, system, bucket.is_some(), encrypted, server),
                bucket,
                system,
                encrypted,
                shard_key: shard_keys.get(&format!("{db}.{name}")).cloned(),
            })
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// For a user who may list only collection names: what the names alone tell.
pub fn names_only(mut names: Vec<String>) -> Vec<CollectionInfo> {
    names.sort();
    let set: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    names
        .iter()
        .map(|name| {
            let system = name.starts_with("system.");
            let bucket = bucket(name, &set);
            CollectionInfo {
                name: name.clone(),
                kind: CollectionKind::Collection,
                capped: false,
                read_only: read_only(CollectionKind::Collection, system, bucket.is_some(), false, false),
                bucket,
                system,
                encrypted: false,
                shard_key: None,
            }
        })
        .collect()
}

/// Shard keys by namespace from `config.collections`, for the collections of `db`.
pub fn shard_keys(entries: &[Document], db: &str) -> HashMap<String, Vec<String>> {
    let prefix = format!("{db}.");
    entries
        .iter()
        .filter(|entry| !entry.get_bool("dropped").unwrap_or(false))
        .filter_map(|entry| {
            let namespace = entry.get_str("_id").ok()?;
            let key = entry.get_document("key").ok()?;
            namespace.starts_with(&prefix).then(|| (namespace.to_string(), key.keys().cloned().collect()))
        })
        .collect()
}

fn check_collection_name(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("Enter a collection name.");
    }
    if name.contains(['$', '\0']) {
        bail!("A MongoDB collection name cannot hold $ or NUL characters.");
    }
    if name.starts_with("system.") {
        bail!("Names starting with system. are reserved for MongoDB.");
    }
    Ok(())
}

/// The collections an action reads before it is planned: a bucket's two, or the one given.
pub fn targets(action: &CollectionAction) -> Vec<String> {
    match action {
        CollectionAction::Drop { collection, bucket: true, .. } | CollectionAction::Truncate { collection, bucket: true, .. } => {
            vec![format!("{collection}.files"), format!("{collection}.chunks")]
        }
        CollectionAction::Create { collection, .. } | CollectionAction::Drop { collection, .. } | CollectionAction::Truncate { collection, .. } => {
            vec![collection.clone()]
        }
        CollectionAction::DropDatabase { .. } => Vec::new(),
    }
}

/// Checks names and refuses MongoDB's own databases and system collections, before the server is asked.
pub fn check(action: &CollectionAction) -> Result<()> {
    let db = action.db();
    check_database_name(db)?;
    if ["admin", "local", "config"].iter().any(|own| own.eq_ignore_ascii_case(db)) {
        bail!(OWN_DATABASES);
    }
    match action {
        CollectionAction::Create { collection, .. } => check_collection_name(collection),
        CollectionAction::Drop { collection, .. } | CollectionAction::Truncate { collection, .. } => {
            if collection.is_empty() {
                bail!("Enter a collection name.");
            }
            if targets(action).iter().any(|name| name.starts_with("system.")) {
                bail!(SYSTEM_CHANGE);
            }
            Ok(())
        }
        CollectionAction::DropDatabase { .. } => Ok(()),
    }
}

fn quote(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// Relaxed Extended JSON in the document's own key order, which matters for index keys.
fn json(value: &Bson) -> String {
    let list = |items: Vec<String>| items.join(", ");
    match value {
        Bson::Document(document) => {
            format!("{{{}}}", list(document.iter().map(|(key, value)| format!("{}: {}", quote(key), json(value))).collect()))
        }
        Bson::Array(items) => format!("[{}]", list(items.iter().map(json).collect())),
        other => other.clone().into_relaxed_extjson().to_string(),
    }
}

/// The targets to act on: those the server listed, or all of them when it would not list.
fn present<'a>(action: &CollectionAction, facts: &'a Facts) -> Result<Vec<(String, Option<&'a Found>)>> {
    let names = targets(action);
    if !facts.listed {
        return Ok(names.into_iter().map(|name| (name, None)).collect());
    }
    let present: Vec<_> = names
        .into_iter()
        .filter_map(|name| facts.found.get(&name).map(|found| (name, Some(found))))
        .collect();
    if present.is_empty() {
        let (what, name) = match action {
            CollectionAction::Drop { collection, bucket: true, .. } | CollectionAction::Truncate { collection, bucket: true, .. } => ("bucket", collection),
            CollectionAction::Drop { collection, .. } | CollectionAction::Truncate { collection, .. } => ("collection", collection),
            _ => unreachable!("only drop and truncate have targets"),
        };
        bail!("There is no {what} {} in {}. Refresh the list.", quote(name), action.db());
    }
    Ok(present)
}

pub fn plan(action: &CollectionAction, facts: &Facts) -> Result<Plan> {
    check(action)?;
    let db = action.db().to_string();
    let mut statements = vec![format!("use {db}")];
    let mut warnings = Vec::new();
    let mut steps = Vec::new();
    match action {
        CollectionAction::Create { collection, .. } => {
            // The server answers ok to creating a collection that is already there with the same options.
            if let Some(found) = facts.found.get(collection) {
                let what = if found.kind == CollectionKind::View { "view" } else { "collection" };
                bail!("There is already a {what} {} in {db}.", quote(collection));
            }
            statements.push(format!("db.createCollection({})", quote(collection)));
            steps.push(Step::Create { db, collection: collection.clone(), options: Document::new() });
        }
        CollectionAction::Drop { bucket, .. } => {
            let present = present(action, facts)?;
            let view = present.iter().any(|(_, found)| found.is_some_and(|found| found.kind == CollectionKind::View));
            warnings.push(
                match (bucket, view) {
                    (true, _) => "Deletes the bucket's files and chunks.",
                    (false, true) => "Deletes the view; the collection it reads from stays.",
                    (false, false) => "Deletes the collection, its documents and its indexes.",
                }
                .to_string(),
            );
            for (name, _) in present {
                statements.push(format!("db.getCollection({}).drop()", quote(&name)));
                steps.push(Step::Drop { db: db.clone(), collection: name });
            }
        }
        CollectionAction::Truncate { bucket, .. } => {
            warnings.push(
                if *bucket {
                    "Deletes every file in the bucket; the bucket and its indexes stay."
                } else {
                    "Deletes every document; the collection and its indexes stay."
                }
                .to_string(),
            );
            for (name, found) in present(action, facts)? {
                match found {
                    Some(found) if found.kind == CollectionKind::View => bail!("A view holds no documents of its own."),
                    Some(found) if needs_indexes(found, facts.wire_max) => {
                        warnings.push(
                            "This server cannot delete documents from a capped collection, so SQLMate drops it and \
                             creates it again with the same options and indexes. Documents others write meanwhile are lost."
                                .to_string(),
                        );
                        let indexes: Vec<Document> = found
                            .indexes
                            .iter()
                            .filter(|index| index.get_str("name").ok() != Some("_id_"))
                            .map(|index| index.iter().filter(|(key, _)| !matches!(key.as_str(), "v" | "ns")).map(|(k, v)| (k.clone(), v.clone())).collect())
                            .collect();
                        statements.push(format!("db.getCollection({}).drop()", quote(&name)));
                        statements.push(format!("db.createCollection({}, {})", quote(&name), json(&Bson::Document(found.options.clone()))));
                        steps.push(Step::Drop { db: db.clone(), collection: name.clone() });
                        steps.push(Step::Create { db: db.clone(), collection: name.clone(), options: found.options.clone() });
                        if !indexes.is_empty() {
                            let command = mongodb::bson::doc! { "createIndexes": &name, "indexes": indexes.clone() };
                            statements.push(format!("db.runCommand({})", json(&Bson::Document(command))));
                            steps.push(Step::CreateIndexes { db: db.clone(), collection: name, indexes });
                        }
                    }
                    _ => {
                        statements.push(format!("db.getCollection({}).deleteMany({{}})", quote(&name)));
                        steps.push(Step::DeleteAll { db: db.clone(), collection: name });
                    }
                }
            }
        }
        CollectionAction::DropDatabase { .. } => {
            warnings.push("Deletes the database and all its collections.".to_string());
            statements.push("db.dropDatabase()".to_string());
            steps.push(Step::DropDatabase { db });
        }
    }
    Ok(Plan { steps, display: ActionPlan { statements, warnings } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::doc;

    fn listing() -> Vec<Document> {
        vec![
            doc! { "name": "orders", "type": "collection", "options": {}, "info": { "readOnly": false } },
            doc! { "name": "log", "type": "collection", "options": { "capped": true, "size": 4096, "max": 50 }, "info": { "readOnly": false } },
            doc! { "name": "recent", "type": "view", "options": { "viewOn": "orders", "pipeline": [] }, "info": { "readOnly": true } },
            doc! { "name": "metrics", "type": "timeseries", "options": { "timeseries": { "timeField": "t" } }, "info": { "readOnly": false } },
            doc! { "name": "system.buckets.metrics", "type": "collection", "options": {} },
            doc! { "name": "fs.files", "type": "collection", "options": {} },
            doc! { "name": "fs.chunks", "type": "collection", "options": {} },
            doc! { "name": "photos.files", "type": "collection", "options": {} },
            doc! { "name": "secrets", "type": "collection", "options": { "encryptedFields": { "fields": [] } } },
            doc! { "name": "archive", "type": "collection", "options": {}, "info": { "readOnly": true } },
        ]
    }

    fn info<'a>(found: &'a [CollectionInfo], name: &str) -> &'a CollectionInfo {
        found.iter().find(|info| info.name == name).unwrap()
    }

    #[test]
    fn collections_get_their_kind_badges_and_read_only_reason() {
        let keys = HashMap::from([("app.orders".to_string(), vec!["region".to_string(), "_id".to_string()])]);
        let found = collections(&listing(), &keys, "app");
        let names: Vec<&str> = found.iter().map(|info| info.name.as_str()).collect();
        assert_eq!(names, ["archive", "fs.chunks", "fs.files", "log", "metrics", "orders", "photos.files", "recent", "secrets", "system.buckets.metrics"]);
        let orders = info(&found, "orders");
        assert_eq!((orders.kind, orders.capped, orders.read_only.as_deref()), (CollectionKind::Collection, false, None));
        assert_eq!(orders.shard_key.as_deref(), Some(&["region".to_string(), "_id".to_string()][..]));
        assert!(info(&found, "log").capped && info(&found, "log").read_only.is_none());
        assert_eq!(info(&found, "recent").kind, CollectionKind::View);
        assert_eq!(info(&found, "recent").read_only.as_deref(), Some(VIEW_READ_ONLY));
        assert_eq!(info(&found, "metrics").kind, CollectionKind::TimeSeries);
        assert_eq!(info(&found, "metrics").read_only.as_deref(), Some(TIME_SERIES_READ_ONLY));
        assert!(info(&found, "system.buckets.metrics").system);
        assert_eq!(info(&found, "system.buckets.metrics").read_only.as_deref(), Some(SYSTEM_READ_ONLY));
        for name in ["fs.files", "fs.chunks"] {
            assert_eq!(info(&found, name).bucket.as_deref(), Some("fs"));
            assert_eq!(info(&found, name).read_only.as_deref(), Some(BUCKET_READ_ONLY));
        }
        assert_eq!(info(&found, "photos.files").bucket, None, "a bucket needs both collections");
        assert!(info(&found, "secrets").encrypted);
        assert_eq!(info(&found, "secrets").read_only.as_deref(), Some(ENCRYPTED_READ_ONLY));
        assert_eq!(info(&found, "archive").read_only.as_deref(), Some(SERVER_READ_ONLY));
        assert!(found.iter().filter(|info| info.name != "orders").all(|info| info.shard_key.is_none()));
    }

    #[test]
    fn a_user_who_may_list_only_names_gets_what_the_names_tell() {
        let found = names_only(vec!["fs.chunks".into(), "orders".into(), "system.js".into(), "fs.files".into()]);
        let names: Vec<&str> = found.iter().map(|info| info.name.as_str()).collect();
        assert_eq!(names, ["fs.chunks", "fs.files", "orders", "system.js"]);
        assert_eq!(info(&found, "fs.files").bucket.as_deref(), Some("fs"));
        assert_eq!(info(&found, "system.js").read_only.as_deref(), Some(SYSTEM_READ_ONLY));
        let orders = info(&found, "orders");
        assert_eq!((orders.kind, orders.capped, orders.encrypted, orders.read_only.as_deref()), (CollectionKind::Collection, false, false, None));
    }

    #[test]
    fn shard_keys_come_from_config_collections_in_order_for_this_database_only() {
        let entries = [
            doc! { "_id": "app.orders", "key": { "region": 1, "_id": 1 } },
            doc! { "_id": "app.gone", "key": { "a": 1 }, "dropped": true },
            doc! { "_id": "application.users", "key": { "b": 1 } },
            doc! { "_id": "app.broken" },
        ];
        let keys = shard_keys(&entries, "app");
        assert_eq!(keys, HashMap::from([("app.orders".to_string(), vec!["region".to_string(), "_id".to_string()])]));
    }

    fn facts(wire_max: i32) -> Facts {
        let mut found: HashMap<String, Found> = listing().iter().filter_map(Found::from_listing).collect();
        found.get_mut("log").unwrap().indexes = vec![
            doc! { "v": 2, "key": { "_id": 1 }, "name": "_id_" },
            doc! { "v": 2, "key": { "b": 1, "a": -1 }, "name": "b_1_a_-1", "ns": "app.log" },
        ];
        Facts { listed: true, found, wire_max }
    }

    fn action(json: serde_json::Value) -> CollectionAction {
        serde_json::from_value(json).unwrap()
    }

    fn display(action: &CollectionAction, facts: &Facts) -> (Vec<String>, Vec<String>) {
        let plan = plan(action, facts).unwrap();
        (plan.display.statements, plan.display.warnings)
    }

    #[test]
    fn each_action_plans_its_statements_and_warnings() {
        let facts = facts(29);
        let create = action(serde_json::json!({ "action": "create", "db": "app", "collection": "new \"one\"" }));
        assert_eq!(display(&create, &facts), (vec!["use app".into(), r#"db.createCollection("new \"one\"")"#.into()], vec![]));
        let drop = action(serde_json::json!({ "action": "drop", "db": "app", "collection": "orders" }));
        assert_eq!(
            display(&drop, &facts),
            (vec!["use app".into(), r#"db.getCollection("orders").drop()"#.into()], vec!["Deletes the collection, its documents and its indexes.".into()])
        );
        let drop_view = action(serde_json::json!({ "action": "drop", "db": "app", "collection": "recent" }));
        assert_eq!(display(&drop_view, &facts).1, ["Deletes the view; the collection it reads from stays."]);
        let truncate = action(serde_json::json!({ "action": "truncate", "db": "app", "collection": "orders" }));
        assert_eq!(
            display(&truncate, &facts),
            (vec!["use app".into(), r#"db.getCollection("orders").deleteMany({})"#.into()], vec!["Deletes every document; the collection and its indexes stay.".into()])
        );
        let drop_database = action(serde_json::json!({ "action": "drop_database", "db": "app" }));
        assert_eq!(
            display(&drop_database, &facts),
            (vec!["use app".into(), "db.dropDatabase()".into()], vec!["Deletes the database and all its collections.".into()])
        );
        assert_eq!(plan(&drop_database, &facts).unwrap().steps, [Step::DropDatabase { db: "app".into() }]);
        assert!(serde_json::from_value::<CollectionAction>(serde_json::json!({ "action": "drop", "db": "app", "collection": "x", "extra": 1 })).is_err());
    }

    #[test]
    fn a_capped_collection_is_emptied_by_creating_it_again_before_mongodb_5_0() {
        let truncate = action(serde_json::json!({ "action": "truncate", "db": "app", "collection": "log" }));
        let (statements, warnings) = display(&truncate, &facts(CAPPED_DELETES));
        assert_eq!(statements, ["use app", r#"db.getCollection("log").deleteMany({})"#]);
        assert_eq!(warnings.len(), 1);
        let old = plan(&truncate, &facts(9)).unwrap();
        assert_eq!(
            old.display.statements,
            [
                "use app",
                r#"db.getCollection("log").drop()"#,
                r#"db.createCollection("log", {"capped": true, "size": 4096, "max": 50})"#,
                r#"db.runCommand({"createIndexes": "log", "indexes": [{"key": {"b": 1, "a": -1}, "name": "b_1_a_-1"}]})"#,
            ]
        );
        assert!(old.display.warnings[1].starts_with("This server cannot delete documents from a capped collection"));
        assert_eq!(
            old.steps,
            [
                Step::Drop { db: "app".into(), collection: "log".into() },
                Step::Create { db: "app".into(), collection: "log".into(), options: doc! { "capped": true, "size": 4096, "max": 50 } },
                Step::CreateIndexes { db: "app".into(), collection: "log".into(), indexes: vec![doc! { "key": { "b": 1, "a": -1 }, "name": "b_1_a_-1" }] },
            ]
        );
        let unlisted = Facts { listed: false, found: HashMap::new(), wire_max: 9 };
        assert_eq!(display(&truncate, &unlisted).0, ["use app", r#"db.getCollection("log").deleteMany({})"#]);
    }

    #[test]
    fn buckets_are_dropped_and_emptied_as_their_two_collections() {
        let facts = facts(29);
        let drop = action(serde_json::json!({ "action": "drop", "db": "app", "collection": "fs", "bucket": true }));
        assert_eq!(
            display(&drop, &facts),
            (
                vec!["use app".into(), r#"db.getCollection("fs.files").drop()"#.into(), r#"db.getCollection("fs.chunks").drop()"#.into()],
                vec!["Deletes the bucket's files and chunks.".into()]
            )
        );
        let truncate = action(serde_json::json!({ "action": "truncate", "db": "app", "collection": "fs", "bucket": true }));
        assert_eq!(
            display(&truncate, &facts).0,
            ["use app", r#"db.getCollection("fs.files").deleteMany({})"#, r#"db.getCollection("fs.chunks").deleteMany({})"#]
        );
        let missing = action(serde_json::json!({ "action": "drop", "db": "app", "collection": "photos2", "bucket": true }));
        assert_eq!(plan(&missing, &facts).unwrap_err().to_string(), r#"There is no bucket "photos2" in app. Refresh the list."#);
    }

    #[test]
    fn mongodbs_own_databases_and_system_collections_are_never_changed() {
        let facts = facts(29);
        for db in ["admin", "local", "config", "Admin"] {
            for json in [
                serde_json::json!({ "action": "create", "db": db, "collection": "x" }),
                serde_json::json!({ "action": "drop", "db": db, "collection": "x" }),
                serde_json::json!({ "action": "truncate", "db": db, "collection": "x" }),
                serde_json::json!({ "action": "drop_database", "db": db }),
            ] {
                assert_eq!(plan(&action(json), &facts).unwrap_err().to_string(), OWN_DATABASES);
            }
        }
        for verb in ["drop", "truncate"] {
            let system = action(serde_json::json!({ "action": verb, "db": "app", "collection": "system.buckets.metrics" }));
            assert_eq!(plan(&system, &facts).unwrap_err().to_string(), SYSTEM_CHANGE);
        }
        let system_bucket = action(serde_json::json!({ "action": "drop", "db": "app", "collection": "system", "bucket": true }));
        assert_eq!(check(&system_bucket).unwrap_err().to_string(), SYSTEM_CHANGE);
    }

    #[test]
    fn views_cannot_be_emptied_and_missing_or_taken_names_are_named() {
        let facts = facts(29);
        let view = action(serde_json::json!({ "action": "truncate", "db": "app", "collection": "recent" }));
        assert_eq!(plan(&view, &facts).unwrap_err().to_string(), "A view holds no documents of its own.");
        let missing = action(serde_json::json!({ "action": "truncate", "db": "app", "collection": "gone" }));
        assert_eq!(plan(&missing, &facts).unwrap_err().to_string(), r#"There is no collection "gone" in app. Refresh the list."#);
        let taken = action(serde_json::json!({ "action": "create", "db": "app", "collection": "orders" }));
        assert_eq!(plan(&taken, &facts).unwrap_err().to_string(), r#"There is already a collection "orders" in app."#);
        let taken_by_view = action(serde_json::json!({ "action": "create", "db": "app", "collection": "recent" }));
        assert_eq!(plan(&taken_by_view, &facts).unwrap_err().to_string(), r#"There is already a view "recent" in app."#);
    }

    #[test]
    fn names_are_checked_before_the_server_is_asked() {
        let errors = |json: serde_json::Value| check(&action(json)).unwrap_err().to_string();
        assert_eq!(errors(serde_json::json!({ "action": "create", "db": "app", "collection": "" })), "Enter a collection name.");
        assert_eq!(errors(serde_json::json!({ "action": "drop", "db": "app", "collection": "" })), "Enter a collection name.");
        assert_eq!(errors(serde_json::json!({ "action": "create", "db": "app", "collection": "a$b" })), "A MongoDB collection name cannot hold $ or NUL characters.");
        assert_eq!(errors(serde_json::json!({ "action": "create", "db": "app", "collection": "system.x" })), "Names starting with system. are reserved for MongoDB.");
        assert_eq!(errors(serde_json::json!({ "action": "drop_database", "db": "a.b" })), "A MongoDB database name cannot hold / \\ . \" $ or spaces.");
        assert_eq!(targets(&action(serde_json::json!({ "action": "drop_database", "db": "app" }))), Vec::<String>::new());
    }
}
