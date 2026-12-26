use super::{DocumentDriver, Driver};
use crate::core::document::{
    ActionPlan, ApplyReport, CollectionAction, CollectionInfo, CollectionKind, CountRequest, DocChangeSet, DocPlan, EditResult, EditStatus, ExportRequest, FindPage,
    FindRequest, Packed, SampleResult, ServerInfo, Topology,
};
use crate::core::mongo_actions::{self, Facts, Found, Plan, Step};
use crate::core::mongo_changes::{self, Update};
use crate::core::mongo_shell::{quote, shell_text};
use crate::core::mongo_adapter::{check_database_name, is_timeout, is_unauthorized, ConsoleCursor, Session};
use crate::core::mongo_console::{self, Run, Statement, BATCH};
use crate::core::mongo_query::{self, Frames, DOCUMENTS_BUDGET};
use crate::exporter::documents::DocumentWriter;
use crate::exporter::table_export::PendingExport;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use futures::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Bson, Document, RawDocumentBuf};
use mongodb::error::{ErrorKind, WriteFailure};
use mongodb::options::Hint;
use mongodb::{Collection, Cursor, Database};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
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
            format!("{UNCONFIRMED}{}", concern.message)
        }
        ErrorKind::InsertMany(insert) => match insert.write_errors.as_ref().and_then(|errors| errors.first()) {
            Some(write) => described(write.code, &write.message, write.details.as_ref()),
            None => insert.write_concern_error.as_ref().map(|concern| format!("{UNCONFIRMED}{}", concern.message)).unwrap_or_else(|| error.kind.to_string()),
        },
        ErrorKind::Command(command) => command.message.clone(),
        other => other.to_string(),
    }
}

const UNCONFIRMED: &str = "The server may have saved this but could not confirm it: ";

/// How many of the `sent` documents an ordered `insertMany` wrote before it stopped. With no write error, only a
/// write-concern error, the server wrote them all but could not confirm it: counting them keeps a Save from inserting
/// them again under new `_id`s.
fn inserted_before(error: &mongodb::error::Error, sent: usize) -> usize {
    match error.kind.as_ref() {
        ErrorKind::InsertMany(insert) => match insert.write_errors.as_ref().and_then(|errors| errors.iter().map(|write| write.index).min()) {
            Some(index) => index,
            None if insert.write_concern_error.is_some() => sent,
            None => 0,
        },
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

// The console.

/// MongoDB's own name for a server error, with its code and message.
fn console_error(error: mongodb::error::Error) -> anyhow::Error {
    match error.kind.as_ref() {
        ErrorKind::Command(command) if command.code == CURSOR_NOT_FOUND => anyhow!(EXPIRED),
        ErrorKind::Command(command) if command.code_name.is_empty() => anyhow!("Error {}: {}", command.code, command.message),
        ErrorKind::Command(command) => anyhow!("{} ({}): {}", command.code_name, command.code, command.message),
        ErrorKind::Write(_) | ErrorKind::InsertMany(_) => anyhow!("{}", write_message(&error)),
        other => anyhow!("{other}"),
    }
}

const CURSOR_NOT_FOUND: i32 = 43;
const EXPIRED: &str = "The results expired on the server. Run again.";
const NOTHING_MORE: &str = "There is nothing more to show. Run a find or aggregate first.";

fn number(value: Option<&Bson>) -> i64 {
    match value {
        Some(Bson::Int32(n)) => i64::from(*n),
        Some(Bson::Int64(n)) => *n,
        Some(Bson::Double(n)) => *n as i64,
        _ => 0,
    }
}

/// The header, then the documents, each a BSON document.
fn console_reply(mut header: Document, docs: &[RawDocumentBuf], started: Instant) -> Result<Vec<u8>> {
    header.insert("elapsedMs", started.elapsed().as_millis() as i64);
    let mut bytes = RawDocumentBuf::try_from(&header)?.into_bytes();
    for doc in docs {
        bytes.extend_from_slice(doc.as_bytes());
    }
    Ok(bytes)
}

/// The next documents of a cursor: up to `BATCH`, and no more than the byte budget unless one
/// document is larger alone. Tells whether more remain.
async fn next_batch(cursor: &mut Cursor<RawDocumentBuf>, pending: &mut Option<RawDocumentBuf>) -> Result<(Vec<RawDocumentBuf>, bool)> {
    let mut docs = Vec::new();
    let mut bytes = 0;
    if let Some(doc) = pending.take() {
        bytes += doc.as_bytes().len();
        docs.push(doc);
    }
    while docs.len() < BATCH {
        let Some(doc) = cursor.try_next().await.map_err(console_error)? else {
            return Ok((docs, false));
        };
        let size = doc.as_bytes().len();
        if !docs.is_empty() && bytes + size > DOCUMENTS_BUDGET {
            *pending = Some(doc);
            return Ok((docs, true));
        }
        bytes += size;
        docs.push(doc);
    }
    // Read one more to tell whether More has anything to show.
    match cursor.try_next().await.map_err(console_error)? {
        Some(doc) => {
            *pending = Some(doc);
            Ok((docs, true))
        }
        None => Ok((docs, false)),
    }
}

/// What one insert, update or delete wrote, for its answer and for a bulkWrite's.
#[derive(Default)]
struct Written {
    inserted: Vec<(usize, Bson)>,
    matched: i64,
    modified: i64,
    deleted: i64,
    upserted: Vec<(usize, Bson)>,
}

impl Written {
    fn summary(&self) -> String {
        format!(
            "{} inserted, {} matched, {} modified, {} upserted, {} deleted",
            self.inserted.len(),
            self.matched,
            self.modified,
            self.upserted.len(),
            self.deleted
        )
    }

    fn ids(ids: &[(usize, Bson)]) -> Document {
        ids.iter().map(|(index, id)| (index.to_string(), id.clone())).collect()
    }
}

/// Why a write command's reply says it failed: its first write error, or a write concern error.
fn write_failure(reply: &Document) -> Option<String> {
    if let Some(Bson::Document(error)) = reply.get_array("writeErrors").ok().and_then(|errors| errors.first()) {
        let message = error.get_str("errmsg").unwrap_or("The server refused the write.");
        return Some(match (error.get_i32("code"), error.get_document("errInfo")) {
            (Ok(VALIDATION), Ok(details)) => format!("{message}\n{}", shell_text(&Bson::Document(details.clone()), 2)),
            _ => message.to_string(),
        });
    }
    reply.get_document("writeConcernError").ok().map(|concern| {
        format!("The server may have saved this but could not confirm it: {}", concern.get_str("errmsg").unwrap_or("write concern error"))
    })
}

impl MongoDb {
    async fn command(&self, db: &str, command: Document, query_id: Uuid) -> Result<Document> {
        self.session.client.database(db).run_command(mongo_console::with_comment(command, query_id)).await.map_err(console_error)
    }

    /// An insert, update or delete, offset by `index` within a bulkWrite. On failure, what it
    /// wrote before the error and why.
    async fn write(&self, db: &str, run: &Run, query_id: Uuid, index: usize) -> std::result::Result<Written, (Written, String)> {
        let mut written = Written::default();
        let command = match run {
            Run::Insert { command, .. } | Run::Update(command) | Run::Delete(command) => command.clone(),
            _ => return Err((written, "Not a write.".into())),
        };
        let reply = self.command(db, command, query_id).await.map_err(|error| (Written::default(), error.to_string()))?;
        let n = number(reply.get("n"));
        match run {
            Run::Insert { ids, .. } => written.inserted = ids.iter().take(n as usize).cloned().enumerate().map(|(at, id)| (index + at, id)).collect(),
            Run::Update(_) => {
                let upserted = reply.get_array("upserted").map(|items| items.as_slice()).unwrap_or(&[]);
                written.upserted = upserted.iter().filter_map(Bson::as_document).filter_map(|item| item.get("_id").cloned()).map(|id| (index, id)).collect();
                written.matched = n - written.upserted.len() as i64;
                written.modified = number(reply.get("nModified"));
            }
            _ => written.deleted = n,
        }
        match write_failure(&reply) {
            Some(message) => Err((written, message)),
            None => Ok(written),
        }
    }

    async fn keep(&self, tab: Uuid, entry: Option<ConsoleCursor>) {
        let mut consoles = self.session.consoles.lock().await;
        match entry {
            Some(entry) => drop(consoles.insert(tab, entry)),
            None => drop(consoles.remove(&tab)),
        }
    }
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
                mongo_changes::Step::Update { edit, target, filter, update } => {
                    let result = match update {
                        Update::Operators(update) => collection.update_one(filter, update).await,
                        Update::Pipeline(stages) => collection.update_one(filter, stages).await,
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
                            report.inserted.extend(ids.into_iter().take(inserted_before(&error, docs.len())));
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

    async fn export(&self, request: &ExportRequest) -> Result<u64> {
        check_names(&request.db, &request.collection)?;
        let filter = mongo_query::unpack(&request.filter, "filter")?;
        let sort = request.sort.as_ref().map(|sort| mongo_query::unpack(sort, "sort")).transpose()?;
        let projection = request.projection.as_ref().map(|projection| mongo_query::unpack(projection, "projection")).transpose()?;
        mongo_query::check_projection(projection.as_ref())?;
        // Written beside the file and moved into place at the end: Stop or an error drops it.
        let (pending, file) = PendingExport::create(&request.path)?;
        let mut writer = DocumentWriter::new(request.format, &request.fields, std::io::BufWriter::new(file))?;
        // No time limit, as the whole result is read; Stop ends the find through its comment. A
        // sort without an index may need more memory than the server allows without disk.
        let collection = self.raw(&request.db, &request.collection);
        let mut find = collection.find(filter).comment(comment(request.query_id)).allow_disk_use(true);
        if let Some(sort) = sort {
            find = find.sort(sort);
        }
        if let Some(projection) = projection {
            find = find.projection(projection);
        }
        let mut cursor = find.await.map_err(failed)?;
        while let Some(doc) = cursor.try_next().await.map_err(failed)? {
            writer.write(&doc)?;
        }
        let written = writer.finish()?;
        pending.commit()?;
        Ok(written)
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
    /// batches carry it too, so a console More is found by its statement's comment.
    async fn kill(&self, query_id: Uuid) -> Result<()> {
        let admin = self.session.client.database("admin");
        let mut comments = vec![comment(query_id)];
        comments.extend(self.session.more_statement(query_id).map(comment));
        let pipeline = [doc! { "$currentOp": {} }, doc! { "$match": { "command.comment": { "$in": comments } } }];
        let running: Vec<Document> = admin.aggregate(pipeline).await.map_err(failed)?.try_collect().await.map_err(failed)?;
        for operation in running {
            if let Some(opid) = operation.get("opid") {
                admin.run_command(doc! { "killOp": 1, "op": opid.clone() }).await.map_err(failed)?;
            }
        }
        Ok(())
    }

    async fn run(&self, tab: Uuid, query_id: Uuid, statement: &Statement) -> Result<Vec<u8>> {
        let started = Instant::now();
        let db = statement.db.as_str();
        let value = |value: Bson| doc! { "kind": "value", "value": value };
        let write = |result: Document| doc! { "kind": "write", "result": result };
        match &statement.run {
            Run::It => self.more(tab, query_id).await,
            Run::Use(name) => console_reply(doc! { "kind": "use", "db": name }, &[], started),
            Run::ShowDbs => {
                let rows: Vec<Document> = match self.session.client.list_databases().authorized_databases(true).await {
                    Ok(mut found) => {
                        found.sort_by(|a, b| a.name.cmp(&b.name));
                        found.into_iter().map(|spec| doc! { "name": spec.name, "sizeOnDisk": spec.size_on_disk as i64, "empty": spec.empty }).collect()
                    }
                    Err(error) if is_unauthorized(&error) => self.session.fallback_databases.iter().map(|name| doc! { "name": name }).collect(),
                    Err(error) => return Err(console_error(error)),
                };
                let docs = rows.iter().map(RawDocumentBuf::try_from).collect::<std::result::Result<Vec<_>, _>>()?;
                console_reply(doc! { "kind": "documents", "more": false }, &docs, started)
            }
            Run::ShowCollections => {
                let found = self.collections(db).await?;
                let docs = found
                    .iter()
                    .map(|info| {
                        let kind = match info.kind {
                            CollectionKind::Collection => "collection",
                            CollectionKind::View => "view",
                            CollectionKind::TimeSeries => "timeseries",
                        };
                        RawDocumentBuf::try_from(&doc! { "name": &info.name, "type": kind })
                    })
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                console_reply(doc! { "kind": "documents", "more": false }, &docs, started)
            }
            Run::Cursor(command) | Run::First(command) => {
                let command = mongo_console::with_comment(command.clone(), query_id);
                let cursor = self.session.client.database(db).run_cursor_command(command).await.map_err(console_error)?;
                let mut cursor = cursor.with_type::<RawDocumentBuf>();
                if matches!(statement.run, Run::First(_)) {
                    let docs: Vec<RawDocumentBuf> = cursor.try_next().await.map_err(console_error)?.into_iter().collect();
                    return console_reply(doc! { "kind": "documents", "more": false }, &docs, started);
                }
                let mut pending = None;
                let (docs, more) = next_batch(&mut cursor, &mut pending).await?;
                self.keep(tab, more.then_some(ConsoleCursor { cursor, pending, query_id })).await;
                console_reply(doc! { "kind": "documents", "more": more }, &docs, started)
            }
            Run::Count(command) => {
                let command = mongo_console::with_comment(command.clone(), query_id);
                let mut cursor = self.session.client.database(db).run_cursor_command(command).await.map_err(console_error)?;
                let n = cursor.try_next().await.map_err(console_error)?.and_then(|doc| doc.get("n").cloned()).unwrap_or(Bson::Int32(0));
                console_reply(value(n), &[], started)
            }
            Run::Field(command, field) => {
                let reply = self.command(db, command.clone(), query_id).await?;
                console_reply(value(reply.get(*field).cloned().unwrap_or(Bson::Null)), &[], started)
            }
            Run::FindAndModify(command) => {
                let reply = self.command(db, command.clone(), query_id).await?;
                if let Some(message) = write_failure(&reply) {
                    bail!(message);
                }
                console_reply(value(reply.get("value").cloned().unwrap_or(Bson::Null)), &[], started)
            }
            Run::Insert { command, ids, many } => match self.write(db, &statement.run, query_id, 0).await {
                Ok(_) if *many => console_reply(write(doc! { "acknowledged": true, "insertedIds": Written::ids(&ids.iter().cloned().enumerate().collect::<Vec<_>>()) }), &[], started),
                Ok(_) => console_reply(write(doc! { "acknowledged": true, "insertedId": ids.first().cloned().unwrap_or(Bson::Null) }), &[], started),
                // Unordered, the server goes on past an error, so which ones were written is not known here.
                Err((written, message)) if *many && matches!(command.get("ordered"), Some(Bson::Boolean(false))) => {
                    bail!("{message}\n{} of {} documents were inserted; see the error for the others.", written.inserted.len(), ids.len())
                }
                Err((written, message)) if *many => bail!("{message}\n{} of {} documents were inserted before this error.", written.inserted.len(), ids.len()),
                Err((_, message)) => bail!(message),
            },
            Run::Update(_) => {
                let written = self.write(db, &statement.run, query_id, 0).await.map_err(|(_, message)| anyhow!(message))?;
                let mut result = doc! { "acknowledged": true, "matchedCount": written.matched, "modifiedCount": written.modified, "upsertedCount": written.upserted.len() as i64 };
                if let Some((_, id)) = written.upserted.first() {
                    result.insert("upsertedId", id.clone());
                }
                console_reply(write(result), &[], started)
            }
            Run::Delete(_) => {
                let written = self.write(db, &statement.run, query_id, 0).await.map_err(|(_, message)| anyhow!(message))?;
                console_reply(write(doc! { "acknowledged": true, "deletedCount": written.deleted }), &[], started)
            }
            Run::Bulk(operations) => {
                let mut total = Written::default();
                for (index, (name, run)) in operations.iter().enumerate() {
                    let outcome = self.write(db, run, query_id, index).await;
                    let (written, failure) = match outcome {
                        Ok(written) => (written, None),
                        Err((written, message)) => (written, Some(message)),
                    };
                    total.inserted.extend(written.inserted);
                    total.matched += written.matched;
                    total.modified += written.modified;
                    total.deleted += written.deleted;
                    total.upserted.extend(written.upserted);
                    if let Some(message) = failure {
                        bail!("Operation {} of {} ({name}) failed: {message}\nWritten before it: {}.", index + 1, operations.len(), total.summary());
                    }
                }
                let result = doc! {
                    "acknowledged": true, "insertedCount": total.inserted.len() as i64, "matchedCount": total.matched, "modifiedCount": total.modified,
                    "deletedCount": total.deleted, "upsertedCount": total.upserted.len() as i64,
                    "insertedIds": Written::ids(&total.inserted), "upsertedIds": Written::ids(&total.upserted),
                };
                console_reply(write(result), &[], started)
            }
            Run::CreateIndexes { command, names, one } => {
                self.command(db, command.clone(), query_id).await?;
                let answer = if *one { Bson::String(names[0].clone()) } else { Bson::Array(names.iter().cloned().map(Bson::String).collect()) };
                console_reply(value(answer), &[], started)
            }
            Run::Command { command, admin } => {
                let target = if *admin { "admin" } else { db };
                let reply = self.command(target, command.clone(), query_id).await?;
                console_reply(doc! { "kind": "reply" }, &[RawDocumentBuf::try_from(&reply)?], started)
            }
        }
    }

    async fn more(&self, tab: Uuid, query_id: Uuid) -> Result<Vec<u8>> {
        let started = Instant::now();
        let Some(mut entry) = self.session.consoles.lock().await.remove(&tab) else {
            bail!(NOTHING_MORE);
        };
        self.session.more_ids.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(tab, (query_id, entry.query_id));
        let (docs, more) = next_batch(&mut entry.cursor, &mut entry.pending).await?;
        if more {
            self.keep(tab, Some(entry)).await;
        }
        console_reply(doc! { "kind": "documents", "more": more }, &docs, started)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::error::{Error, InsertManyError};

    fn insert_error(failure: Document) -> Error {
        Error::from(ErrorKind::InsertMany(mongodb::bson::deserialize_from_document::<InsertManyError>(failure).unwrap()))
    }

    #[test]
    fn an_insert_the_server_wrote_but_could_not_confirm_counts_as_inserted() {
        let unconfirmed = insert_error(doc! { "writeConcernError": { "code": 64, "codeName": "WriteConcernTimeout", "errmsg": "waiting for replication timed out" } });
        assert_eq!(inserted_before(&unconfirmed, 3), 3, "all three were written, so Save must not insert them again");
        assert_eq!(write_message(&unconfirmed), "The server may have saved this but could not confirm it: waiting for replication timed out");

        let duplicate = insert_error(doc! {
            "writeErrors": [{ "index": 1, "code": 11000, "errmsg": "E11000 duplicate key" }],
            "writeConcernError": { "code": 64, "errmsg": "waiting for replication timed out" },
        });
        assert_eq!(inserted_before(&duplicate, 3), 1, "an ordered insert stops at its first write error");
        assert_eq!(write_message(&duplicate), "E11000 duplicate key");
    }
}
