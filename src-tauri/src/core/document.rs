//! What document engines (MongoDB) share with the interface.
use serde::{Deserialize, Serialize};

/// The server a document connection signed in to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    /// As `buildInfo` reports it, such as `8.0.4`.
    pub version: String,
    /// The newest wire protocol the server speaks; it tells which commands exist.
    pub wire_max: i32,
    pub topology: Topology,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Topology {
    Standalone,
    ReplicaSet { name: String },
    /// Reached through `mongos`.
    Sharded,
}

/// One collection or view of a database, with what the sidebar shows about it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionInfo {
    pub name: String,
    pub kind: CollectionKind,
    pub capped: bool,
    /// The bucket name, such as `fs`, for the two collections of a GridFS bucket.
    pub bucket: Option<String>,
    /// Its name starts with `system.`.
    pub system: bool,
    /// Queryable Encryption: the collection has `encryptedFields`.
    pub encrypted: bool,
    /// The shard key's fields, in order. None when unsharded or when `config` cannot be read.
    pub shard_key: Option<Vec<String>>,
    /// Why its documents cannot be edited, when they cannot.
    pub read_only: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CollectionKind {
    Collection,
    View,
    TimeSeries,
}

/// Creating, dropping or emptying collections, and dropping databases. With `bucket`, `collection`
/// is a GridFS bucket's name and the action covers its `.files` and `.chunks` collections.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum CollectionAction {
    Create {
        db: String,
        collection: String,
    },
    Drop {
        db: String,
        collection: String,
        #[serde(default)]
        bucket: bool,
    },
    Truncate {
        db: String,
        collection: String,
        #[serde(default)]
        bucket: bool,
    },
    DropDatabase {
        db: String,
    },
}

/// What a review shows: the statements that will run, as mongosh would write them, and warnings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ActionPlan {
    pub statements: Vec<String>,
    pub warnings: Vec<String>,
}

impl CollectionAction {
    /// The database the action changes.
    pub fn db(&self) -> &str {
        match self {
            Self::Create { db, .. } | Self::Drop { db, .. } | Self::Truncate { db, .. } | Self::DropDatabase { db } => db,
        }
    }
}

/// A BSON document as base64 text, both ways over IPC. It keeps every type and the order of
/// fields exactly. A JSON object would not: serde_json sorts keys in this app, and `{a: 1, b: -1}`
/// and `{b: -1, a: 1}` are different sorts, as `{x, y}` and `{y, x}` are different `_id`s.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Packed(pub String);

/// One page of a collection tab.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FindRequest {
    pub db: String,
    pub collection: String,
    pub filter: Packed,
    pub sort: Option<Packed>,
    pub projection: Option<Packed>,
    /// 25, 50, 100 or 200.
    pub page_size: u32,
    /// The last row's `id`, for key paging on `_id`.
    pub after: Option<Packed>,
    /// Other sorts, rows without `_id`, and "Go to page".
    pub skip: Option<u64>,
    pub allow_disk_use: bool,
    pub query_id: uuid::Uuid,
}

/// How an export writes documents: canonical Extended JSON as one array or one document per line
/// (the `mongoexport` format), or CSV of chosen fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExportFormat {
    Json,
    JsonLines,
    Csv,
}

/// Every document the tab's filter, sort and projection find, written by Rust straight to a file.
/// Stop goes through `cancel_query` with `query_id`.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportRequest {
    pub db: String,
    pub collection: String,
    pub filter: Packed,
    pub sort: Option<Packed>,
    pub projection: Option<Packed>,
    pub format: ExportFormat,
    /// CSV only: the columns, in order, each a field path (`["address", "city"]`).
    pub fields: Vec<Vec<String>>,
    pub path: String,
    pub query_id: uuid::Uuid,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FindPage {
    pub rows: Vec<ViewRow>,
    pub more: bool,
    /// From collection metadata: first page, no filter, plain collections only.
    pub estimated: Option<u64>,
}

/// What the grid shows of one document, built from its raw bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewRow {
    /// `{_id: value}`, for paging and for loading the whole document. None when a view's
    /// documents have no `_id`.
    pub id: Option<Packed>,
    /// The document's size in bytes.
    pub size: u32,
    pub fields: Vec<ViewCell>,
    /// Top-level fields past the first 1,000, which the grid does not get.
    pub omitted: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewCell {
    pub name: String,
    pub kind: String,
    /// Cut at 200 characters. Empty for objects and arrays, which have `children`.
    pub text: String,
    pub children: Option<u32>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CountRequest {
    pub db: String,
    pub collection: String,
    pub filter: Packed,
    /// Stop after 5 s; "Count again" sends false and can be stopped instead.
    pub capped: bool,
    pub query_id: uuid::Uuid,
}

/// What a sample of documents says about a collection's fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleResult {
    pub sampled: u32,
    pub fields: Vec<FieldStats>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldStats {
    /// Kept as parts: a field name may itself hold a dot.
    pub path: Vec<String>,
    /// Documents that have the field.
    pub present: u32,
    /// Documents per type of the field's value, most first.
    pub types: Vec<(String, u32)>,
    /// For arrays: documents per type of their elements, most first.
    pub items: Vec<(String, u32)>,
}

/// One step along a field path: a field name, or a position in an array.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum PathPart {
    Key(String),
    Index(u32),
}

/// One change to one document. Values and originals are `{v: value}` packed, so their type and
/// field order arrive as loaded. The original is what the guard checks is still there.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DocChange {
    /// `original` None: the field is new.
    Set { path: Vec<PathPart>, original: Option<Packed>, value: Packed },
    Unset { path: Vec<PathPart>, original: Packed },
    /// To a new name under the same parent.
    Rename { path: Vec<PathPart>, to: String, original: Packed },
}

/// The changes to one document, found by its `_id` (`{_id: value}` packed, as `ViewRow.id`) and,
/// in a sharded collection, its shard key values (`{field: value}` packed).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocEdit {
    pub id: Packed,
    #[serde(default)]
    pub shard_key: Option<Packed>,
    pub changes: Vec<DocChange>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocDelete {
    pub id: Packed,
    #[serde(default)]
    pub shard_key: Option<Packed>,
}

/// Everything one Save sends.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocChangeSet {
    pub db: String,
    pub collection: String,
    #[serde(default)]
    pub edits: Vec<DocEdit>,
    /// New documents, packed.
    #[serde(default)]
    pub inserts: Vec<Packed>,
    #[serde(default)]
    pub deletes: Vec<DocDelete>,
    /// After a conflict: find documents by `_id` and shard key only, without the value guards.
    #[serde(default)]
    pub overwrite: bool,
    /// Attempt edit on a time-series collection: send it and report what the server answers.
    #[serde(default)]
    pub attempt: bool,
}

/// Part of a statement in a review. Guards are the parts that check values are as loaded; the
/// review dims them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Segment {
    pub text: String,
    pub guard: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DocPlan {
    pub statements: Vec<Vec<Segment>>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EditStatus {
    Applied,
    /// The document no longer holds what was loaded; nothing was written to it.
    Conflict,
    Deleted,
    Failed,
}

/// What happened to one edit of a Save.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditResult {
    /// The edit's position in the change set.
    pub index: usize,
    pub id: Packed,
    pub status: EditStatus,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyReport {
    pub edits: Vec<EditResult>,
    /// `{_id: value}` packed, in the order the new documents were sent, for those inserted.
    pub inserted: Vec<Packed>,
    pub deleted: u64,
    /// Why inserts or deletes stopped, when they did.
    pub failures: Vec<String>,
}
