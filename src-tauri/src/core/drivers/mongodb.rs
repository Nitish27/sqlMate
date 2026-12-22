use super::{DocumentDriver, Driver};
use crate::core::document::{ActionPlan, CollectionAction, CollectionInfo, ServerInfo, Topology};
use crate::core::mongo_actions::{self, Facts, Found, Plan, Step};
use crate::core::mongo_adapter::{check_database_name, is_unauthorized, Session};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use futures::TryStreamExt;
use mongodb::bson::{doc, Document};
use mongodb::Database;
use std::collections::HashMap;
use std::sync::Arc;

pub struct MongoDb {
    pub session: Arc<Session>,
}

fn failed(error: mongodb::error::Error) -> anyhow::Error {
    anyhow!("{}", error.kind)
}

/// Every document of a command's cursor, such as `listCollections`.
async fn all(database: &Database, command: Document) -> mongodb::error::Result<Vec<Document>> {
    database.run_cursor_command(command).await?.try_collect().await
}

impl MongoDb {
    /// Shard keys by namespace. Only `mongos` has them; a user who may not read `config` gets none.
    async fn shard_keys(&self, db: &str) -> HashMap<String, Vec<String>> {
        if self.session.server.topology != Topology::Sharded {
            return HashMap::new();
        }
        let config = self.session.client.database("config");
        let command = doc! { "find": "collections", "projection": { "_id": 1, "key": 1, "dropped": 1 } };
        match all(&config, command).await {
            Ok(entries) => mongo_actions::shard_keys(&entries, db),
            Err(_) => HashMap::new(),
        }
    }

    /// What the server says about the collections an action touches, read just before it is planned.
    async fn facts(&self, action: &CollectionAction) -> Result<Facts> {
        let wire_max = self.session.server.wire_max;
        let targets = mongo_actions::targets(action);
        if targets.is_empty() {
            return Ok(Facts { listed: false, found: HashMap::new(), wire_max });
        }
        let database = self.session.client.database(action.db());
        let listing = match all(&database, doc! { "listCollections": 1, "filter": { "name": { "$in": &targets } } }).await {
            Ok(listing) => listing,
            Err(error) if is_unauthorized(&error) => return Ok(Facts { listed: false, found: HashMap::new(), wire_max }),
            Err(error) => return Err(failed(error)),
        };
        let mut found: HashMap<String, Found> = listing.iter().filter_map(Found::from_listing).collect();
        for (name, found) in found.iter_mut() {
            if mongo_actions::needs_indexes(found, wire_max) {
                found.indexes = all(&database, doc! { "listIndexes": name.as_str() }).await.map_err(failed)?;
            }
        }
        Ok(Facts { listed: true, found, wire_max })
    }

    async fn plan(&self, action: &CollectionAction) -> Result<Plan> {
        mongo_actions::check(action)?;
        let facts = self.facts(action).await?;
        mongo_actions::plan(action, &facts)
    }

    async fn run(&self, step: Step) -> Result<()> {
        let client = &self.session.client;
        match step {
            Step::Create { db, collection, options } => {
                let mut command = doc! { "create": collection };
                command.extend(options);
                client.database(&db).run_command(command).await.map_err(failed)?;
            }
            Step::CreateIndexes { db, collection, indexes } => {
                let command = doc! { "createIndexes": collection, "indexes": indexes };
                client.database(&db).run_command(command).await.map_err(failed)?;
            }
            Step::Drop { db, collection } => client.database(&db).collection::<Document>(&collection).drop().await.map_err(failed)?,
            Step::DeleteAll { db, collection } => {
                client.database(&db).collection::<Document>(&collection).delete_many(doc! {}).await.map_err(failed)?;
            }
            Step::DropDatabase { db } => client.database(&db).drop().await.map_err(failed)?,
        }
        Ok(())
    }
}

#[async_trait]
impl Driver for MongoDb {
    /// The databases this user may read. A user who may not list them gets the default database
    /// and the one they sign in to.
    async fn databases(&self) -> Result<Vec<String>> {
        match self.session.client.list_database_names().authorized_databases(true).await {
            Ok(names) => Ok(names),
            Err(error) if is_unauthorized(&error) => Ok(self.session.fallback_databases.clone()),
            Err(error) => Err(failed(error)),
        }
    }
}

#[async_trait]
impl DocumentDriver for MongoDb {
    fn server(&self) -> ServerInfo {
        self.session.server.clone()
    }

    async fn collections(&self, db: &str) -> Result<Vec<CollectionInfo>> {
        check_database_name(db)?;
        let database = self.session.client.database(db);
        match all(&database, doc! { "listCollections": 1 }).await {
            Ok(listing) => Ok(mongo_actions::collections(&listing, &self.shard_keys(db).await, db)),
            Err(error) if is_unauthorized(&error) => {
                let names = database.list_collection_names().authorized_collections(true).await.map_err(failed)?;
                Ok(mongo_actions::names_only(names))
            }
            Err(error) => Err(failed(error)),
        }
    }

    async fn plan_action(&self, action: &CollectionAction) -> Result<ActionPlan> {
        Ok(self.plan(action).await?.display)
    }

    /// Plans again from what the server says now, then runs the steps in order.
    async fn act(&self, action: &CollectionAction) -> Result<()> {
        for step in self.plan(action).await?.steps {
            self.run(step).await?;
        }
        Ok(())
    }
}
