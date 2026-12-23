use super::{DocumentDriver, Driver};
use crate::core::document::{
    ActionPlan, ApplyReport, CollectionAction, CollectionInfo, CollectionKind, CountRequest, DocChangeSet, DocPlan, EditResult, EditStatus, FindPage,
    FindRequest, Packed, SampleResult, ServerInfo, Topology,
};
use crate::core::mongo_actions::{self, Facts, Found, Plan, Step};
use crate::core::mongo_changes::{self, Update};
use crate::core::mongo_shell::{quote, shell_text};
use crate::core::mongo_adapter::{check_database_name, is_timeout, is_unauthorized, Session};
use crate::core::mongo_query::{self, Frames, DOCUMENTS_BUDGET};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Bson, Document, RawDocumentBuf};
use mongodb::error::{ErrorKind, WriteFailure};
use mongodb::options::Hint;
use mongodb::{Collection, Database};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// A page of the grid; the tab's Stop ends it sooner.
const PAGE_TIME: Duration = Duration::from_secs(60);
/// The first count, and the sampler: after this the tab says "Count not available".
const QUICK_TIME: Duration = Duration::from_secs(5);
const SAMPLE_SIZE: i64 = 1_000;
/// Views and time series: `$sample` would run their whole pipeline first.
const SAMPLE_FIRST: i64 = 100;

pub struct MongoDb {
    pub session: Arc<Session>,
}

fn failed(error: mongodb::error::Error) -> anyhow::Error {
    anyhow!("{}", error.kind)
}

const DELETED: &str = "This document was deleted after you loaded it.";
const CONFLICT: &str = "Someone changed this document after you loaded it, so nothing was saved to it. Reload it, or Overwrite.";
/// `DocumentValidationFailure`: its `errInfo` says which rule failed (from MongoDB 5.0).
const VALIDATION: i32 = 121;

/// The server's own words for a refused write, with the details of a failed validation rule.
fn write_message(error: &mongodb::error::Error) -> String {
    let described = |code: i32, message: &str, details: Option<&Document>| match details {
        Some(details) if code == VALIDATION => format!("{message}\n{}", shell_text(&Bson::Document(details.clone()), 2)),
        _ => message.to_string(),
    };
    match error.kind.as_ref() {
        ErrorKind::Write(WriteFailure::WriteError(write)) => described(write.code, &write.message, write.details.as_ref()),
        ErrorKind::Write(WriteFailure::WriteConcernError(concern)) => {
            format!("The server may have saved this but could not confirm it: {}", concern.message)
        }
        ErrorKind::InsertMany(insert) => match insert.write_errors.as_ref().and_then(|errors| errors.first()) {
            Some(write) => described(write.code, &write.message, write.details.as_ref()),
            None => insert.write_concern_error.as_ref().map(|concern| concern.message.clone()).unwrap_or_else(|| error.kind.to_string()),
        },
        ErrorKind::Command(command) => command.message.clone(),
        other => other.to_string(),
    }
}

/// How many documents an ordered `insertMany` wrote before it stopped.
fn inserted_before(error: &mongodb::error::Error) -> usize {
    match error.kind.as_ref() {
        ErrorKind::InsertMany(insert) => insert.write_errors.as_ref().and_then(|errors| errors.iter().map(|write| write.index).min()).unwrap_or(0),
        _ => 0,
    }
}

/// A new document with `_id` first, made here when it has none, so the report can name it.
fn with_id(doc: Document) -> Document {
    if doc.contains_key("_id") {
        return doc;
    }
    let mut out = doc! { "_id": ObjectId::new() };
    out.extend(doc);
    out
}

/// Marks the operations of one request, so Stop can find them in `$currentOp`.
fn comment(query_id: Uuid) -> String {
    format!("sqlmate:{query_id}")
}

/// Reading may use any collection name the server holds, such as `oplog.$main`.
fn check_names(db: &str, collection: &str) -> Result<()> {
    check_database_name(db)?;
    if collection.is_empty() || collection.contains('\0') {
        bail!("Enter a collection name.");
    }
    Ok(())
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

    /// One collection as the sidebar describes it, read now: whether it may be edited, its kind,
    /// and its shard key. A GridFS bucket's other collection is listed too, so a bucket is seen.
    async fn collection_info(&self, db: &str, collection: &str) -> Result<CollectionInfo> {
        check_names(db, collection)?;
        let mut names = vec![collection.to_string()];
        match collection.rsplit_once('.') {
            Some((prefix, "files")) => names.push(format!("{prefix}.chunks")),
            Some((prefix, "chunks")) => names.push(format!("{prefix}.files")),
            _ => {}
        }
        let database = self.session.client.database(db);
        match all(&database, doc! { "listCollections": 1, "filter": { "name": { "$in": &names } } }).await {
            Ok(listing) => mongo_actions::collections(&listing, &self.shard_keys(db).await, db)
                .into_iter()
                .find(|info| info.name == collection)
                .ok_or_else(|| anyhow!("There is no collection {} in {db}.", quote(collection))),
            Err(error) if is_unauthorized(&error) => Ok(mongo_actions::names_only(vec![collection.to_string()]).remove(0)),
            Err(error) => Err(failed(error)),
        }
    }

    fn raw(&self, db: &str, collection: &str) -> Collection<RawDocumentBuf> {
        self.session.client.database(db).collection(collection)
    }

    /// What `listCollections` says of one collection. None when it is missing or the user may
    /// not list collections: reads then do without what the listing would allow.
    async fn listed(&self, db: &str, collection: &str) -> Option<Found> {
        let database = self.session.client.database(db);
        let listing = all(&database, doc! { "listCollections": 1, "filter": { "name": collection } }).await.ok()?;
        listing.iter().find_map(Found::from_listing).map(|(_, found)| found)
    }

    /// The `count` command, for filters with `$where`, `$near` or `$nearSphere`.
    async fn count_command(&self, request: &CountRequest, filter: Document) -> Result<Option<u64>> {
        let mut command = doc! { "count": &request.collection, "query": filter, "comment": comment(request.query_id) };
        if request.capped {
            command.insert("maxTimeMS", QUICK_TIME.as_millis() as i64);
        }
        match self.session.client.database(&request.db).run_command(command).await {
            Ok(reply) => match reply.get("n") {
                Some(Bson::Int32(n)) => Ok(Some(*n as u64)),
                Some(Bson::Int64(n)) => Ok(Some(*n as u64)),
                Some(Bson::Double(n)) => Ok(Some(*n as u64)),
                _ => bail!("The server's count reply has no number."),
            },
            Err(error) if request.capped && is_timeout(&error) => Ok(None),
            Err(error) => Err(failed(error)),
        }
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

    async fn plan_changes(&self, set: &DocChangeSet) -> Result<DocPlan> {
        let info = self.collection_info(&set.db, &set.collection).await?;
        Ok(mongo_changes::plan(set, &info, &self.session.server)?.1)
    }

    async fn apply_changes(&self, set: &DocChangeSet) -> Result<ApplyReport> {
        let info = self.collection_info(&set.db, &set.collection).await?;
        let (steps, _) = mongo_changes::plan(set, &info, &self.session.server)?;
        let collection = self.session.client.database(&set.db).collection::<Document>(&set.collection);
        let mut report = ApplyReport::default();
        // No transaction: it would need a replica set, and capped and time-series collections refuse one.
        for step in steps {
            match step {
                mongo_changes::Step::Update { edit, target, filter, update, many } => {
                    let result = match (update, many) {
                        (Update::Operators(update), false) => collection.update_one(filter, update).await,
                        (Update::Pipeline(stages), false) => collection.update_one(filter, stages).await,
                        (Update::Operators(update), true) => collection.update_many(filter, update).await,
                        (Update::Pipeline(stages), true) => collection.update_many(filter, stages).await,
                    };
                    let (status, message) = match result {
                        Ok(result) if result.matched_count > 0 => (EditStatus::Applied, None),
                        Ok(_) => match collection.find_one(target).await {
                            Ok(None) => (EditStatus::Deleted, Some(DELETED.to_string())),
                            Ok(Some(_)) => (EditStatus::Conflict, Some(CONFLICT.to_string())),
                            Err(error) => (EditStatus::Failed, Some(write_message(&error))),
                        },
                        Err(error) => (EditStatus::Failed, Some(write_message(&error))),
                    };
                    report.edits.push(EditResult { index: edit, id: set.edits[edit].id.clone(), status, message });
                }
                mongo_changes::Step::InsertMany(docs) => {
                    let docs: Vec<Document> = docs.into_iter().map(with_id).collect();
                    let ids: Vec<Packed> =
                        docs.iter().map(|doc| mongo_query::pack_id_value(doc.get("_id").unwrap_or(&Bson::Null))).collect::<Result<_>>()?;
                    match collection.insert_many(&docs).ordered(true).await {
                        Ok(_) => report.inserted.extend(ids),
                        Err(error) => {
                            report.inserted.extend(ids.into_iter().take(inserted_before(&error)));
                            report.failures.push(write_message(&error));
                        }
                    }
                }
                mongo_changes::Step::DeleteMany { filter, .. } => match collection.delete_many(filter).await {
                    Ok(result) => report.deleted += result.deleted_count,
                    Err(error) => report.failures.push(write_message(&error)),
                },
            }
        }
        Ok(report)
    }

    async fn find(&self, request: &FindRequest) -> Result<FindPage> {
        check_names(&request.db, &request.collection)?;
        let filter = mongo_query::unpack(&request.filter, "filter")?;
        let sort = request.sort.as_ref().map(|sort| mongo_query::unpack(sort, "sort")).transpose()?;
        let projection = request.projection.as_ref().map(|projection| mongo_query::unpack(projection, "projection")).transpose()?;
        mongo_query::check_projection(projection.as_ref())?;
        let after = request.after.as_ref().map(mongo_query::unpack_id).transpose()?;
        let first = after.is_none() && request.skip.unwrap_or(0) == 0;
        let unfiltered = filter.is_empty();
        let plan = mongo_query::find_plan(filter, sort, after, request.skip, request.page_size)?;
        let collection = self.raw(&request.db, &request.collection);
        let mut find = collection
            .find(plan.filter)
            .sort(plan.sort)
            .limit(plan.limit)
            .max_time(PAGE_TIME)
            .comment(comment(request.query_id))
            .allow_disk_use(request.allow_disk_use);
        if let Some(projection) = projection {
            find = find.projection(projection);
        }
        if let Some(skip) = plan.skip.filter(|skip| *skip > 0) {
            find = find.skip(skip);
        }
        let mut cursor = find.await.map_err(failed)?;
        let mut rows = Vec::new();
        let mut more = false;
        while let Some(doc) = cursor.try_next().await.map_err(failed)? {
            if rows.len() == request.page_size as usize {
                more = true;
                break;
            }
            rows.push(mongo_query::view_row(&doc));
        }
        let mut estimated = None;
        if first && unfiltered {
            let found = self.listed(&request.db, &request.collection).await;
            if found.is_some_and(|found| found.kind == CollectionKind::Collection) {
                estimated = collection.estimated_document_count().max_time(QUICK_TIME).await.ok();
            }
        }
        Ok(FindPage { rows, more, estimated })
    }

    async fn count(&self, request: &CountRequest) -> Result<Option<u64>> {
        check_names(&request.db, &request.collection)?;
        let filter = mongo_query::unpack(&request.filter, "filter")?;
        // Counting every document reads the smaller `_id` index instead of the documents. Capped
        // collections from old servers may have no `_id` index, and clustered ones have none.
        let by_id = filter.is_empty()
            && self.listed(&request.db, &request.collection).await.is_some_and(|found| {
                found.kind == CollectionKind::Collection && !found.options.get_bool("capped").unwrap_or(false) && !found.options.contains_key("clusteredIndex")
            });
        if mongo_query::needs_count_command(&filter) {
            return self.count_command(request, filter).await;
        }
        let collection = self.raw(&request.db, &request.collection);
        let count = |hint: bool| {
            let mut count = collection.count_documents(filter.clone()).comment(comment(request.query_id));
            if request.capped {
                count = count.max_time(QUICK_TIME);
            }
            if hint {
                count = count.hint(Hint::Keys(doc! { "_id": 1 }));
            }
            count
        };
        let mut result = count(by_id).await;
        if by_id && result.as_ref().is_err_and(|error| error.to_string().contains("hint")) {
            result = count(false).await;
        }
        match result {
            Ok(count) => Ok(Some(count)),
            Err(error) if request.capped && is_timeout(&error) => Ok(None),
            Err(error) => Err(failed(error)),
        }
    }

    async fn documents(&self, db: &str, collection: &str, ids: &[Packed], projection: Option<&Packed>) -> Result<Vec<u8>> {
        check_names(db, collection)?;
        let projection = projection.map(|projection| mongo_query::unpack(projection, "projection")).transpose()?;
        mongo_query::check_projection(projection.as_ref())?;
        let (mut frames, values) = Frames::new(ids, DOCUMENTS_BUDGET)?;
        if !values.is_empty() {
            let coll = self.raw(db, collection);
            let mut find = coll.find(doc! { "_id": { "$in": values } }).max_time(PAGE_TIME);
            if let Some(projection) = projection {
                find = find.projection(projection);
            }
            let mut cursor = find.await.map_err(failed)?;
            while let Some(doc) = cursor.try_next().await.map_err(failed)? {
                frames.add(doc);
            }
        }
        Ok(frames.finish())
    }

    async fn sample(&self, db: &str, collection: &str) -> Result<SampleResult> {
        check_names(db, collection)?;
        let coll = self.raw(db, collection);
        let plain = self.listed(db, collection).await.is_some_and(|found| found.kind == CollectionKind::Collection);
        let docs: Vec<RawDocumentBuf> = if plain {
            let pipeline = [doc! { "$sample": { "size": SAMPLE_SIZE } }];
            let cursor = coll.aggregate(pipeline).with_type::<RawDocumentBuf>().max_time(QUICK_TIME).allow_disk_use(true).await;
            cursor.map_err(failed)?.try_collect().await.map_err(failed)?
        } else {
            let cursor = coll.find(doc! {}).limit(SAMPLE_FIRST).max_time(QUICK_TIME).await;
            cursor.map_err(failed)?.try_collect().await.map_err(failed)?
        };
        Ok(mongo_query::sample_stats(&docs))
    }

    /// `killOp` on this user's operations that carry the request's comment. A find's later
    /// batches carry it too.
    async fn kill(&self, query_id: Uuid) -> Result<()> {
        let admin = self.session.client.database("admin");
        let pipeline = [doc! { "$currentOp": {} }, doc! { "$match": { "command.comment": comment(query_id) } }];
        let running: Vec<Document> = admin.aggregate(pipeline).await.map_err(failed)?.try_collect().await.map_err(failed)?;
        for operation in running {
            if let Some(opid) = operation.get("opid") {
                admin.run_command(doc! { "killOp": 1, "op": opid.clone() }).await.map_err(failed)?;
            }
        }
        Ok(())
    }
}
