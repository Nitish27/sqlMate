//! What document engines (MongoDB) share with the interface.
use serde::Serialize;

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
