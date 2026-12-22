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
