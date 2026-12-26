//! Document edits, inserts and deletes: what a review shows and what runs. Every edit is an
//! `updateOne` whose filter checks the changed fields still hold what was loaded. Pure: the
//! driver reads the collection and the server, and runs the steps.
use crate::core::document::{CollectionInfo, CollectionKind, DocChange, DocChangeSet, DocDelete, DocEdit, DocPlan, Packed, PathPart, Segment, ServerInfo};
use crate::core::mongo_adapter::check_database_name;
use crate::core::mongo_query::{unpack, unpack_id};
use crate::core::mongo_shell::{field_name, quote, shell_text};
use anyhow::{bail, Result};
use mongodb::bson::{doc, Bson, Document};

/// Documents per `deleteMany`.
const DELETE_CHUNK: usize = 1_000;
/// Past this many characters a value is shortened in the review.
const LONG_TEXT: usize = 2_000;
/// MongoDB 5.0: `$getField`, `$setField` and `$unsetField`, and deletes from capped collections.
const MONGODB_5: i32 = 13;
/// MongoDB 6.0: a capped collection's documents may change size.
const MONGODB_6: i32 = 17;

const NOTHING: &str = "There are no changes to save.";
const NO_CHANGES: &str = "An edit has no changes.";
const NO_FIELD: &str = "A change names no field.";
const ID: &str = "_id cannot be changed.";
const SHARD_EDIT: &str = "Shard key fields cannot be edited here.";
const SHARD_MISSING: &str = "Reload the documents: the collection is sharded, and each change needs the document's shard key.";
const SHARD_CHANGED: &str = "Reload the documents: the collection's shard key changed since they were loaded.";
const NESTED_SPECIAL: &str = "Field names with . or $ can only be edited at the top level of a document.";
const SPECIAL_OLD: &str = "Field names with . or $ can only be edited on MongoDB 5.0 and newer.";
const NEW_NAME_EMPTY: &str = "Enter the new field name.";
const NEW_NAME_SPECIAL: &str = "A new field name cannot hold . or start with $.";
const SAME_NAME: &str = "The new name is the same as the old one.";
const RENAME_IN_ARRAY: &str = "Fields inside arrays cannot be renamed. Edit the array instead.";
const ATTEMPT_ONLY: &str = "Attempt edit is only for time-series collections.";
const CAPPED_DELETES: &str = "MongoDB 4.4 does not delete documents from a capped collection.";

const TIME_SERIES_EDITS: &str = "Time-series documents cannot be changed here: MongoDB refuses updates that find a document by _id. Insert or delete documents instead.";

const ATTEMPTED: &str = "Time-series collections take only inserts and deletes here, and servers before 7.0 refuse some deletes. The server decides; its answer is shown after saving.";
const OVERWRITE: &str = "Overwrite: documents are found by _id alone, so these changes replace what others saved to the same fields since you loaded them.";
const CAPPED_SIZE: &str = "MongoDB 4.4 and 5.0 refuse changes that alter a capped document's size.";
const SHORTENED: &str = "Values longer than 2,000 characters are shortened here; they are saved whole.";

/// An update as operators (`$set`, `$unset`, `$rename`) or, for top-level names with `.` or `$`,
/// as a pipeline.
#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    Operators(Document),
    Pipeline(Vec<Document>),
}

/// One thing to run, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// `edit` is the edit's position in the change set; `target` finds the document by `_id` and
    /// shard key alone, to tell a conflict from a deleted document.
    Update { edit: usize, target: Document, filter: Document, update: Update },
    InsertMany(Vec<Document>),
    DeleteMany { filter: Document, count: usize },
}

/// A statement being written, in parts that are guards or not.
#[derive(Default)]
struct Statement(Vec<Segment>);

impl Statement {
    fn push(&mut self, text: &str, guard: bool) {
        match self.0.last_mut() {
            Some(last) if last.guard == guard => last.text.push_str(text),
            _ => self.0.push(Segment { text: text.to_string(), guard }),
        }
    }
}

/// What the review prints, with long values shortened.
#[derive(Default)]
struct Printer {
    shortened: bool,
}

impl Printer {
    fn value(&mut self, value: &Bson) -> String {
        let text = shell_text(value, 0);
        match text.char_indices().nth(LONG_TEXT) {
            Some((end, _)) => {
                self.shortened = true;
                format!("{}…", &text[..end])
            }
            None => text,
        }
    }

    fn entry(&mut self, name: &str, value: &Bson) -> String {
        format!("{}: {}", field_name(name), self.value(value))
    }

    /// A document whose values are printed one by one, so one long value does not hide the rest.
    fn fields(&mut self, doc: &Document) -> String {
        let entries: Vec<String> = doc.iter().map(|(name, value)| self.entry(name, value)).collect();
        if entries.is_empty() {
            "{}".into()
        } else {
            format!("{{ {} }}", entries.join(", "))
        }
    }
}

fn is_special(name: &str) -> bool {
    name.is_empty() || name.contains('.') || name.starts_with('$')
}

fn label(parts: &[String]) -> String {
    parts.join(".")
}

/// The first parts of the shorter path are the same: changing one changes the other.
fn overlaps(a: &[String], b: &[String]) -> bool {
    let shared = a.len().min(b.len());
    a[..shared] == b[..shared]
}

/// A change's field, checked.
struct Field {
    parts: Vec<String>,
    /// A top-level name with `.` or `$`, changed through a pipeline.
    special: bool,
    in_array: bool,
}

impl Field {
    fn key(&self) -> String {
        label(&self.parts)
    }
}

fn field(path: &[PathPart]) -> Result<Field> {
    let Some(PathPart::Key(first)) = path.first() else { bail!(NO_FIELD) };
    if first == "_id" {
        bail!(ID);
    }
    let mut field = Field { parts: Vec::with_capacity(path.len()), special: false, in_array: false };
    for part in path {
        match part {
            PathPart::Key(name) if is_special(name) && path.len() > 1 => bail!(NESTED_SPECIAL),
            PathPart::Key(name) => {
                field.special |= is_special(name);
                field.parts.push(name.clone());
            }
            PathPart::Index(index) => {
                field.in_array = true;
                field.parts.push(index.to_string());
            }
        }
    }
    Ok(field)
}

fn unpack_value(packed: &Packed, what: &str) -> Result<Bson> {
    let mut doc = unpack(packed, what)?;
    match (doc.remove("v"), doc.is_empty()) {
        (Some(value), true) => Ok(value),
        _ => bail!("The {what} is not valid."),
    }
}

/// The shard key values that find the document, in the shard key's order, `_id` left out.
fn shard_values(sent: Option<&Packed>, fields: Option<&Vec<String>>) -> Result<Vec<(String, Bson)>> {
    match (fields, sent) {
        (None, None) => Ok(Vec::new()),
        (None, Some(_)) => bail!(SHARD_CHANGED),
        (Some(_), None) => bail!(SHARD_MISSING),
        (Some(fields), Some(sent)) => {
            let values = unpack(sent, "shard key")?;
            if values.len() != fields.len() || fields.iter().any(|field| !values.contains_key(field)) {
                bail!(SHARD_CHANGED);
            }
            Ok(fields.iter().filter(|field| *field != "_id").map(|field| (field.clone(), values.get(field).cloned().unwrap_or(Bson::Null))).collect())
        }
    }
}

/// `_id` and the shard key values.
fn target(id: &Packed, shard: Option<&Packed>, info: &CollectionInfo) -> Result<Document> {
    let mut target = doc! { "_id": unpack_id(id)? };
    for (field, value) in shard_values(shard, info.shard_key.as_ref())? {
        target.insert(field, value);
    }
    Ok(target)
}

/// What a guard compares, written so the query matches only that value. A query value also matches an array that
/// holds it, so `{a: "x"}` would match `["x", "y"]` and `{a: [1, 2]}` would match `[[1, 2], 3]`: a field someone made
/// into such an array would be overwritten without a conflict. `{a: null}` would also match a missing field, and
/// `{a: /x/}` any text that matches.
fn guard(original: Option<&Bson>) -> Bson {
    Bson::Document(match original {
        None => doc! { "$exists": false },
        Some(Bson::Null) => doc! { "$type": "null", "$not": { "$type": "array" } },
        Some(Bson::Array(items)) => doc! { "$eq": items.clone(), "$not": { "$elemMatch": { "$eq": items.clone() } } },
        Some(value) => doc! { "$eq": value.clone(), "$not": { "$type": "array" } },
    })
}

/// A top-level field by name, in an aggregation expression; `"$a.b"` would mean a path.
fn field_expression(name: &str) -> Bson {
    Bson::Document(doc! { "$getField": { "field": { "$literal": name }, "input": "$$CURRENT" } })
}

fn expression_guard(name: &str, original: Option<&Bson>) -> Bson {
    let field = field_expression(name);
    Bson::Document(match original {
        Some(original) => doc! { "$eq": [field, { "$literal": original.clone() }] },
        None => doc! { "$eq": [{ "$type": field }, "missing"] },
    })
}

fn set_field(name: &str, input: Bson, value: Bson) -> Document {
    doc! { "$replaceWith": { "$setField": { "field": { "$literal": name }, "input": input, "value": value } } }
}

fn unset_field(name: &str, input: Bson) -> Bson {
    Bson::Document(doc! { "$unsetField": { "field": { "$literal": name }, "input": input } })
}

/// One edit's filter and update, worked out change by change.
#[derive(Default)]
struct Planned {
    guards: Vec<(String, Bson)>,
    expressions: Vec<Bson>,
    set: Document,
    unset: Document,
    rename: Document,
    stages: Vec<Document>,
    touched: Vec<Vec<String>>,
    special: Option<String>,
    in_array: bool,
}

impl Planned {
    fn touch(&mut self, parts: &[String], shard_fields: &[Vec<String>]) -> Result<()> {
        if shard_fields.iter().any(|shard| overlaps(shard, parts)) {
            bail!(SHARD_EDIT);
        }
        if let Some(other) = self.touched.iter().find(|other| overlaps(other, parts)) {
            bail!("Two changes to the same field: {} and {}.", label(other), label(parts));
        }
        self.touched.push(parts.to_vec());
        Ok(())
    }

    fn checked(&mut self, field: &Field, original: Option<&Bson>) {
        if field.special {
            self.special.get_or_insert_with(|| field.parts[0].clone());
            self.expressions.push(expression_guard(&field.parts[0], original));
        } else {
            self.guards.push((field.key(), guard(original)));
        }
        self.in_array |= field.in_array;
    }

    fn change(&mut self, change: &DocChange, shard_fields: &[Vec<String>]) -> Result<()> {
        match change {
            DocChange::Set { path, original, value } => {
                let field = field(path)?;
                self.touch(&field.parts, shard_fields)?;
                let value = unpack_value(value, "new value")?;
                let original = original.as_ref().map(|original| unpack_value(original, "loaded value")).transpose()?;
                self.checked(&field, original.as_ref());
                if field.special {
                    self.stages.push(set_field(&field.parts[0], "$$ROOT".into(), Bson::Document(doc! { "$literal": value })));
                } else {
                    self.stages.push(doc! { "$set": { field.key(): { "$literal": value.clone() } } });
                    self.set.insert(field.key(), value);
                }
            }
            DocChange::Unset { path, original } => {
                let field = field(path)?;
                self.touch(&field.parts, shard_fields)?;
                let original = unpack_value(original, "loaded value")?;
                self.checked(&field, Some(&original));
                if field.special {
                    self.stages.push(doc! { "$replaceWith": unset_field(&field.parts[0], "$$ROOT".into()) });
                } else {
                    self.stages.push(doc! { "$unset": field.key() });
                    self.unset.insert(field.key(), "");
                }
            }
            DocChange::Rename { path, to, original } => {
                let field = field(path)?;
                if to.is_empty() {
                    bail!(NEW_NAME_EMPTY);
                }
                if is_special(to) {
                    bail!(NEW_NAME_SPECIAL);
                }
                if path.len() == 1 && to == "_id" {
                    bail!(ID);
                }
                if field.parts.last() == Some(to) {
                    bail!(SAME_NAME);
                }
                if field.in_array {
                    bail!(RENAME_IN_ARRAY);
                }
                let mut destination = field.parts[..field.parts.len() - 1].to_vec();
                destination.push(to.clone());
                self.touch(&field.parts, shard_fields)?;
                self.touch(&destination, shard_fields)?;
                let original = unpack_value(original, "loaded value")?;
                self.checked(&field, Some(&original));
                self.guards.push((label(&destination), guard(None)));
                if field.special {
                    let name = &field.parts[0];
                    let value = Bson::Document(doc! { "$getField": { "field": { "$literal": name.as_str() }, "input": "$$ROOT" } });
                    self.stages.push(set_field(to, unset_field(name, "$$ROOT".into()), value));
                } else {
                    self.stages.push(doc! { "$set": { label(&destination): format!("${}", field.key()) } });
                    self.stages.push(doc! { "$unset": field.key() });
                    self.rename.insert(field.key(), label(&destination));
                }
            }
        }
        Ok(())
    }
}

fn plan_edit(index: usize, edit: &DocEdit, info: &CollectionInfo, wire_max: i32, overwrite: bool, printer: &mut Printer) -> Result<(Step, Statement)> {
    if edit.changes.is_empty() {
        bail!(NO_CHANGES);
    }
    let target = target(&edit.id, edit.shard_key.as_ref(), info)?;
    let shard_fields: Vec<Vec<String>> =
        info.shard_key.iter().flatten().map(|field| field.split('.').map(str::to_string).collect()).collect();
    let mut planned = Planned::default();
    for change in &edit.changes {
        planned.change(change, &shard_fields)?;
    }
    if let Some(name) = &planned.special {
        if wire_max < MONGODB_5 {
            bail!(SPECIAL_OLD);
        }
        if planned.in_array {
            bail!("A change to {} cannot be saved together with changes inside arrays. Save them one at a time.", quote(name));
        }
    }

    let mut filter = target.clone();
    let mut guards = Vec::new();
    if !overwrite {
        for (key, value) in &planned.guards {
            filter.insert(key.clone(), value.clone());
            guards.push(printer.entry(key, value));
        }
        let expression = match planned.expressions.len() {
            0 => None,
            1 => planned.expressions.pop(),
            _ => Some(Bson::Document(doc! { "$and": planned.expressions.clone() })),
        };
        if let Some(expression) = expression {
            guards.push(printer.entry("$expr", &expression));
            filter.insert("$expr", expression);
        }
    }

    let (update, update_text) = if planned.special.is_some() {
        let stages: Vec<String> = planned.stages.iter().map(|stage| printer.value(&Bson::Document(stage.clone()))).collect();
        (Update::Pipeline(planned.stages), format!("[{}]", stages.join(", ")))
    } else {
        let mut operators = Document::new();
        let mut parts = Vec::new();
        for (name, fields) in [("$set", planned.set), ("$unset", planned.unset), ("$rename", planned.rename)] {
            if !fields.is_empty() {
                parts.push(format!("{name}: {}", printer.fields(&fields)));
                operators.insert(name, fields);
            }
        }
        (Update::Operators(operators), format!("{{ {} }}", parts.join(", ")))
    };

    let mut statement = Statement::default();
    let found: Vec<String> = target.iter().map(|(name, value)| printer.entry(name, value)).collect();
    statement.push(&format!("db.getCollection({}).updateOne(\n  {{ {}", quote(&info.name), found.join(", ")), false);
    for guard in guards {
        statement.push(&format!(", {guard}"), true);
    }
    statement.push(&format!(" }},\n  {update_text}\n)"), false);
    Ok((Step::Update { edit: index, target, filter, update }, statement))
}

fn plan_deletes(deletes: &[DocDelete], info: &CollectionInfo, printer: &mut Printer) -> Result<Vec<(Step, Statement)>> {
    let sharded = info.shard_key.is_some();
    let targets: Vec<Document> = deletes.iter().map(|delete| target(&delete.id, delete.shard_key.as_ref(), info)).collect::<Result<_>>()?;
    Ok(targets
        .chunks(DELETE_CHUNK)
        .map(|chunk| {
            let (filter, shown) = if sharded {
                let shown: Vec<String> = chunk.iter().map(|target| printer.value(&Bson::Document(target.clone()))).collect();
                (doc! { "$or": chunk.to_vec() }, format!("{{ $or: [{}] }}", shown.join(", ")))
            } else {
                let ids: Vec<Bson> = chunk.iter().filter_map(|target| target.get("_id").cloned()).collect();
                let shown: Vec<String> = ids.iter().map(|id| printer.value(id)).collect();
                (doc! { "_id": { "$in": ids } }, format!("{{ _id: {{ $in: [{}] }} }}", shown.join(", ")))
            };
            let mut statement = Statement::default();
            statement.push(&format!("db.getCollection({}).deleteMany({shown})", quote(&info.name)), false);
            (Step::DeleteMany { filter, count: chunk.len() }, statement)
        })
        .collect())
}

fn thousands(count: usize) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The steps for one Save and what its review shows. `info` and `server` come from the server,
/// never from the interface.
pub fn plan(set: &DocChangeSet, info: &CollectionInfo, server: &ServerInfo) -> Result<(Vec<Step>, DocPlan)> {
    check_database_name(&set.db)?;
    if set.collection.is_empty() || set.collection.contains('\0') {
        bail!("Enter a collection name.");
    }
    if set.edits.is_empty() && set.inserts.is_empty() && set.deletes.is_empty() {
        bail!(NOTHING);
    }
    let time_series = info.kind == CollectionKind::TimeSeries;
    if set.attempt && !time_series {
        bail!(ATTEMPT_ONLY);
    }
    let mut warnings = Vec::new();
    if let Some(reason) = &info.read_only {
        if !(time_series && set.attempt) {
            bail!("{reason}");
        }
        // 7.0 to 9.0 refuse an update unless it filters on the metaField alone.
        if !set.edits.is_empty() {
            bail!(TIME_SERIES_EDITS);
        }
        warnings.push(ATTEMPTED.to_string());
    }
    if info.capped && !set.deletes.is_empty() && server.wire_max < MONGODB_5 {
        bail!(CAPPED_DELETES);
    }
    if set.overwrite && !set.edits.is_empty() {
        warnings.push(OVERWRITE.to_string());
    }
    if info.capped && !set.edits.is_empty() && server.wire_max < MONGODB_6 {
        warnings.push(CAPPED_SIZE.to_string());
    }

    let mut printer = Printer::default();
    let mut steps = Vec::new();
    let mut statements = vec![vec![Segment { text: format!("use {}", set.db), guard: false }]];
    for (index, edit) in set.edits.iter().enumerate() {
        let (step, statement) = plan_edit(index, edit, info, server.wire_max, set.overwrite, &mut printer)?;
        steps.push(step);
        statements.push(statement.0);
    }
    if !set.inserts.is_empty() {
        let docs: Vec<Document> = set.inserts.iter().map(|packed| unpack(packed, "new document")).collect::<Result<_>>()?;
        let shown: Vec<String> = docs.iter().map(|doc| printer.value(&Bson::Document(doc.clone()))).collect();
        let mut statement = Statement::default();
        statement.push(&format!("db.getCollection({}).insertMany([\n  {}\n])", quote(&info.name), shown.join(",\n  ")), false);
        steps.push(Step::InsertMany(docs));
        statements.push(statement.0);
    }
    if !set.deletes.is_empty() {
        for (step, statement) in plan_deletes(&set.deletes, info, &mut printer)? {
            steps.push(step);
            statements.push(statement.0);
        }
        let count = set.deletes.len();
        warnings.push(format!("Deletes {} {}.", thousands(count), if count == 1 { "document" } else { "documents" }));
    }
    if printer.shortened {
        warnings.push(SHORTENED.to_string());
    }
    Ok((steps, DocPlan { statements, warnings }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::document::{CollectionKind, DocChange, DocDelete, DocEdit, Packed, PathPart, Segment, Topology};
    use crate::core::mongo_query::pack;
    use mongodb::bson::raw::CString;
    use mongodb::bson::{doc, oid::ObjectId, RawDocumentBuf, Regex};

    fn packed(doc: Document) -> Packed {
        pack(&RawDocumentBuf::try_from(&doc).unwrap())
    }

    fn value(value: impl Into<Bson>) -> Packed {
        packed(doc! { "v": value.into() })
    }

    fn oid() -> ObjectId {
        ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap()
    }

    fn id() -> Packed {
        packed(doc! { "_id": oid() })
    }

    fn key(name: &str) -> PathPart {
        PathPart::Key(name.into())
    }

    fn path(parts: &[&str]) -> Vec<PathPart> {
        parts.iter().map(|part| part.parse::<u32>().map(PathPart::Index).unwrap_or_else(|_| key(part))).collect()
    }

    fn set(parts: &[&str], original: Option<Bson>, new: impl Into<Bson>) -> DocChange {
        DocChange::Set { path: path(parts), original: original.map(value), value: value(new) }
    }

    fn unset(parts: &[&str], original: impl Into<Bson>) -> DocChange {
        DocChange::Unset { path: path(parts), original: value(original) }
    }

    fn rename(parts: &[&str], to: &str, original: impl Into<Bson>) -> DocChange {
        DocChange::Rename { path: path(parts), to: to.into(), original: value(original) }
    }

    fn edit(changes: Vec<DocChange>) -> DocEdit {
        DocEdit { id: id(), shard_key: None, changes }
    }

    fn changes(edits: Vec<DocEdit>) -> DocChangeSet {
        DocChangeSet { db: "shop".into(), collection: "orders".into(), edits, inserts: vec![], deletes: vec![], overwrite: false, attempt: false }
    }

    fn info() -> CollectionInfo {
        CollectionInfo {
            name: "orders".into(),
            kind: CollectionKind::Collection,
            capped: false,
            bucket: None,
            system: false,
            encrypted: false,
            shard_key: None,
            read_only: None,
        }
    }

    fn server(wire_max: i32) -> ServerInfo {
        ServerInfo { version: "8.0.4".into(), wire_max, topology: Topology::Standalone }
    }

    fn run(set: &DocChangeSet) -> (Vec<Step>, DocPlan) {
        plan(set, &info(), &server(25)).unwrap()
    }

    fn refused(set: &DocChangeSet, info: &CollectionInfo, wire_max: i32) -> String {
        plan(set, info, &server(wire_max)).unwrap_err().to_string()
    }

    fn text(statement: &[Segment]) -> String {
        statement.iter().map(|segment| segment.text.as_str()).collect()
    }

    fn guards(statement: &[Segment]) -> Vec<&str> {
        statement.iter().filter(|segment| segment.guard).map(|segment| segment.text.as_str()).collect()
    }

    /// The guard for a value that is not an array: equal, and not an array holding it.
    fn exact(value: impl Into<Bson>) -> Bson {
        Bson::Document(doc! { "$eq": value.into(), "$not": { "$type": "array" } })
    }

    fn update_one(step: &Step) -> (&Document, &Update) {
        match step {
            Step::Update { filter, update, .. } => (filter, update),
            other => panic!("an update, not {other:?}"),
        }
    }

    #[test]
    fn a_changed_field_is_set_only_if_it_still_holds_what_was_loaded() {
        let (steps, display) = run(&changes(vec![edit(vec![set(&["qty"], Some(Bson::Int32(5)), 6)])]));
        assert_eq!(
            steps,
            [Step::Update {
                edit: 0,
                target: doc! { "_id": oid() },
                filter: doc! { "_id": oid(), "qty": exact(5) },
                update: Update::Operators(doc! { "$set": { "qty": 6 } }),
            }]
        );
        assert_eq!(text(&display.statements[0]), "use shop");
        assert_eq!(
            text(&display.statements[1]),
            "db.getCollection(\"orders\").updateOne(\n  { _id: ObjectId(\"65a1b2c3d4e5f60718293a4b\"), qty: { $eq: Int32(5), $not: { $type: \"array\" } } },\n  { $set: { qty: Int32(6) } }\n)"
        );
        assert_eq!(guards(&display.statements[1]), [", qty: { $eq: Int32(5), $not: { $type: \"array\" } }"]);
        assert!(display.warnings.is_empty());
    }

    #[test]
    fn new_removed_and_renamed_fields_have_their_own_guards() {
        let (steps, display) = run(&changes(vec![edit(vec![
            set(&["note"], None, "new"),
            unset(&["old"], "gone"),
            rename(&["name"], "title", "Lamp"),
        ])]));
        let (filter, update) = update_one(&steps[0]);
        assert_eq!(
            filter,
            &doc! { "_id": oid(), "note": { "$exists": false }, "old": exact("gone"), "name": exact("Lamp"), "title": { "$exists": false } }
        );
        assert_eq!(update, &Update::Operators(doc! { "$set": { "note": "new" }, "$unset": { "old": "" }, "$rename": { "name": "title" } }));
        assert_eq!(
            guards(&display.statements[1]),
            [", note: { $exists: false }, old: { $eq: \"gone\", $not: { $type: \"array\" } }, name: { $eq: \"Lamp\", $not: { $type: \"array\" } }, title: { $exists: false }"]
        );
    }

    #[test]
    fn nested_fields_and_array_items_use_dotted_paths() {
        let (steps, _) = run(&changes(vec![edit(vec![
            set(&["items", "2", "qty"], Some(Bson::Int32(1)), 2),
            set(&["address", "city"], Some("Pune".into()), "Delhi"),
            rename(&["address", "zip"], "postcode", "411001"),
        ])]));
        let (filter, update) = update_one(&steps[0]);
        assert_eq!(
            filter,
            &doc! { "_id": oid(), "items.2.qty": exact(1), "address.city": exact("Pune"), "address.zip": exact("411001"), "address.postcode": { "$exists": false } }
        );
        assert_eq!(
            update,
            &Update::Operators(doc! { "$set": { "items.2.qty": 2, "address.city": "Delhi" }, "$rename": { "address.zip": "address.postcode" } })
        );
    }

    #[test]
    fn a_whole_array_is_set_and_checked_as_one_value() {
        let (steps, display) = run(&changes(vec![edit(vec![set(&["tags"], Some(Bson::Array(vec!["a".into(), "b".into()])), vec!["b"])])]));
        let (filter, update) = update_one(&steps[0]);
        assert_eq!(filter, &doc! { "_id": oid(), "tags": { "$eq": ["a", "b"], "$not": { "$elemMatch": { "$eq": ["a", "b"] } } } });
        assert_eq!(update, &Update::Operators(doc! { "$set": { "tags": ["b"] } }));
        assert!(text(&display.statements[1]).contains("{ $set: { tags: [\"b\"] } }"));
    }

    #[test]
    fn guards_match_null_regex_documents_and_arrays_exactly() {
        let regex = Bson::RegularExpression(Regex { pattern: CString::try_from("^a").unwrap(), options: CString::try_from("i").unwrap() });
        let (steps, _) = run(&changes(vec![edit(vec![
            set(&["a"], Some(Bson::Null), 1),
            set(&["b"], Some(regex.clone()), "x"),
            set(&["c"], Some(Bson::Document(doc! { "$gt": 5 })), 1),
            set(&["d"], Some(Bson::Document(doc! { "plain": 5 })), 1),
        ])]));
        let (filter, _) = update_one(&steps[0]);
        assert_eq!(
            filter,
            &doc! {
                "_id": oid(),
                "a": { "$type": "null", "$not": { "$type": "array" } },
                "b": exact(regex),
                "c": exact(doc! { "$gt": 5 }),
                "d": exact(doc! { "plain": 5 }),
            }
        );
    }

    #[test]
    fn two_changes_to_the_same_field_are_refused() {
        for both in [
            vec![set(&["a"], Some(1.into()), 2), set(&["a"], Some(1.into()), 3)],
            vec![set(&["a"], Some(Bson::Document(doc! { "b": 1 })), 2), set(&["a", "b"], Some(1.into()), 3)],
            vec![rename(&["a"], "b", 1), set(&["b"], None, 2)],
            vec![set(&["items", "0"], Some(1.into()), 2), unset(&["items"], Bson::Array(vec![1.into()]))],
        ] {
            assert!(refused(&changes(vec![edit(both)]), &info(), 25).starts_with("Two changes to the same field"));
        }
    }

    #[test]
    fn top_level_names_with_dots_or_dollars_are_changed_through_a_pipeline() {
        let (steps, display) = run(&changes(vec![edit(vec![
            set(&["a.b"], Some(1.into()), 2),
            unset(&["$price"], 5),
            set(&["plain"], None, true),
        ])]));
        let (filter, update) = update_one(&steps[0]);
        let field = |name: &str| doc! { "$getField": { "field": { "$literal": name }, "input": "$$CURRENT" } };
        assert_eq!(
            filter,
            &doc! {
                "_id": oid(),
                "plain": { "$exists": false },
                "$expr": { "$and": [
                    { "$eq": [field("a.b"), { "$literal": 1 }] },
                    { "$eq": [field("$price"), { "$literal": 5 }] },
                ] },
            }
        );
        assert_eq!(
            update,
            &Update::Pipeline(vec![
                doc! { "$replaceWith": { "$setField": { "field": { "$literal": "a.b" }, "input": "$$ROOT", "value": { "$literal": 2 } } } },
                doc! { "$replaceWith": { "$unsetField": { "field": { "$literal": "$price" }, "input": "$$ROOT" } } },
                doc! { "$set": { "plain": { "$literal": true } } },
            ])
        );
        assert!(text(&display.statements[1]).contains("[{ $replaceWith: "));

        let (steps, _) = run(&changes(vec![edit(vec![set(&["a.b"], None, 2)])]));
        let (filter, _) = update_one(&steps[0]);
        assert_eq!(filter, &doc! { "_id": oid(), "$expr": { "$eq": [{ "$type": field("a.b") }, "missing"] } });
    }

    #[test]
    fn names_with_dots_or_dollars_are_refused_below_the_top_level_and_before_mongodb_5() {
        let nested = refused(&changes(vec![edit(vec![set(&["meta", "x.y"], Some(1.into()), 2)])]), &info(), 25);
        assert_eq!(nested, "Field names with . or $ can only be edited at the top level of a document.");
        let inside = refused(&changes(vec![edit(vec![set(&["a.b", "c"], Some(1.into()), 2)])]), &info(), 25);
        assert_eq!(inside, "Field names with . or $ can only be edited at the top level of a document.");
        let old = refused(&changes(vec![edit(vec![set(&["a.b"], Some(1.into()), 2)])]), &info(), 9);
        assert_eq!(old, "Field names with . or $ can only be edited on MongoDB 5.0 and newer.");
        let mixed = refused(&changes(vec![edit(vec![set(&["a.b"], Some(1.into()), 2), set(&["items", "0"], Some(1.into()), 2)])]), &info(), 25);
        assert_eq!(mixed, "A change to \"a.b\" cannot be saved together with changes inside arrays. Save them one at a time.");
        let renamed = refused(&changes(vec![edit(vec![rename(&["a"], "b.c", 1)])]), &info(), 25);
        assert_eq!(renamed, "A new field name cannot hold . or start with $.");
    }

    #[test]
    fn id_and_shard_key_fields_cannot_be_changed() {
        for change in [set(&["_id"], Some(1.into()), 2), unset(&["_id", "x"], 1), rename(&["a"], "_id", 1)] {
            assert_eq!(refused(&changes(vec![edit(vec![change])]), &info(), 25), "_id cannot be changed.");
        }
        let sharded = CollectionInfo { shard_key: Some(vec!["region".into(), "meta.tenant".into()]), ..info() };
        let key = packed(doc! { "region": "eu", "meta.tenant": 7 });
        for change in [set(&["region"], Some("eu".into()), "us"), set(&["meta"], Some(Bson::Document(doc! {})), 1), unset(&["meta", "tenant", "x"], 1)] {
            let set = changes(vec![DocEdit { id: id(), shard_key: Some(key.clone()), changes: vec![change] }]);
            assert_eq!(refused(&set, &sharded, 25), "Shard key fields cannot be edited here.");
        }
    }

    #[test]
    fn a_sharded_collection_finds_each_document_by_its_shard_key_too() {
        let sharded = CollectionInfo { shard_key: Some(vec!["region".into()]), ..info() };
        let edit = |shard_key: Option<Packed>| DocEdit { id: id(), shard_key, changes: vec![set(&["qty"], Some(1.into()), 2)] };
        let (steps, display) = plan(&changes(vec![edit(Some(packed(doc! { "region": "eu" })))]), &sharded, &server(25)).unwrap();
        assert_eq!(
            steps[0],
            Step::Update {
                edit: 0,
                target: doc! { "_id": oid(), "region": "eu" },
                filter: doc! { "_id": oid(), "region": "eu", "qty": exact(1) },
                update: Update::Operators(doc! { "$set": { "qty": 2 } }),
            }
        );
        assert_eq!(guards(&display.statements[1]), [", qty: { $eq: Int32(1), $not: { $type: \"array\" } }"]);

        assert!(refused(&changes(vec![edit(None)]), &sharded, 25).starts_with("Reload the documents: the collection is sharded"));
        assert!(refused(&changes(vec![edit(Some(packed(doc! { "zone": 1 })))]), &sharded, 25).starts_with("Reload the documents: the collection's shard key changed"));
        assert!(refused(&changes(vec![edit(Some(packed(doc! { "region": "eu" })))]), &info(), 25).starts_with("Reload the documents: the collection's shard key changed"));
    }

    #[test]
    fn overwrite_drops_the_value_guards_and_keeps_id_and_shard_key() {
        let sharded = CollectionInfo { shard_key: Some(vec!["region".into()]), ..info() };
        let mut set = changes(vec![DocEdit {
            id: id(),
            shard_key: Some(packed(doc! { "region": "eu" })),
            changes: vec![set(&["qty"], Some(1.into()), 2), set(&["a.b"], None, 1), rename(&["x"], "y", 1)],
        }]);
        set.overwrite = true;
        let (steps, display) = plan(&set, &sharded, &server(25)).unwrap();
        let (filter, _) = update_one(&steps[0]);
        assert_eq!(filter, &doc! { "_id": oid(), "region": "eu" });
        assert!(guards(&display.statements[1]).is_empty());
        assert!(display.warnings.iter().any(|warning| warning.starts_with("Overwrite:")));
    }

    #[test]
    fn read_only_collections_are_refused_and_time_series_only_attempted() {
        for (kind, reason) in [
            (CollectionKind::View, "Views are read-only."),
            (CollectionKind::Collection, "System collections are read-only."),
        ] {
            let read_only = CollectionInfo { kind, read_only: Some(reason.into()), ..info() };
            assert_eq!(refused(&changes(vec![edit(vec![set(&["a"], None, 1)])]), &read_only, 25), reason);
        }
        let series = CollectionInfo {
            kind: CollectionKind::TimeSeries,
            read_only: Some("Time-series collections are read-only. Use Attempt edit to insert or delete documents.".into()),
            ..info()
        };
        let mut set = changes(vec![edit(vec![set(&["a"], None, 1)])]);
        assert_eq!(refused(&set, &series, 25), "Time-series collections are read-only. Use Attempt edit to insert or delete documents.");
        set.attempt = true;
        assert_eq!(
            refused(&set, &series, 25),
            "Time-series documents cannot be changed here: MongoDB refuses updates that find a document by _id. Insert or delete documents instead."
        );
        assert_eq!(refused(&set, &info(), 25), "Attempt edit is only for time-series collections.");

        let mut set = changes(vec![]);
        set.inserts = vec![packed(doc! { "t": 1, "v": 2 })];
        set.deletes = vec![DocDelete { id: packed(doc! { "_id": 7 }), shard_key: None }];
        assert_eq!(refused(&set, &series, 25), "Time-series collections are read-only. Use Attempt edit to insert or delete documents.");
        set.attempt = true;
        let (steps, display) = plan(&set, &series, &server(25)).unwrap();
        assert!(matches!(steps[..], [Step::InsertMany(_), Step::DeleteMany { .. }]));
        assert!(display.warnings.iter().any(|warning| warning.starts_with("Time-series collections take only inserts and deletes")));
    }

    #[test]
    fn inserts_keep_their_field_order_and_deletes_go_in_chunks_of_1000() {
        let mut set = changes(vec![]);
        set.inserts = vec![packed(doc! { "b": 1, "a": 2 }), packed(doc! { "_id": 7, "name": "x" })];
        let (steps, display) = run(&set);
        assert_eq!(steps, [Step::InsertMany(vec![doc! { "b": 1, "a": 2 }, doc! { "_id": 7, "name": "x" }])]);
        assert_eq!(text(&display.statements[1]), "db.getCollection(\"orders\").insertMany([\n  { b: Int32(1), a: Int32(2) },\n  { _id: Int32(7), name: \"x\" }\n])");

        let mut set = changes(vec![]);
        set.deletes = (0..2_500).map(|n| DocDelete { id: packed(doc! { "_id": n }), shard_key: None }).collect();
        let (steps, display) = run(&set);
        let counts: Vec<usize> = steps.iter().map(|step| match step {
            Step::DeleteMany { count, .. } => *count,
            other => panic!("a delete, not {other:?}"),
        }).collect();
        assert_eq!(counts, [1_000, 1_000, 500]);
        let Step::DeleteMany { filter, .. } = &steps[2] else { unreachable!() };
        assert_eq!(filter, &doc! { "_id": { "$in": (2_000..2_500).collect::<Vec<i32>>() } });
        assert_eq!(display.statements.len(), 4);
        assert!(text(&display.statements[3]).starts_with("db.getCollection(\"orders\").deleteMany({ _id: { $in: [Int32(2000), Int32(2001), "));
        assert_eq!(display.warnings, ["Deletes 2,500 documents."]);

        let sharded = CollectionInfo { shard_key: Some(vec!["region".into()]), ..info() };
        let mut set = changes(vec![]);
        set.deletes = vec![DocDelete { id: id(), shard_key: Some(packed(doc! { "region": "eu" })) }];
        let (steps, display) = plan(&set, &sharded, &server(25)).unwrap();
        assert_eq!(steps, [Step::DeleteMany { filter: doc! { "$or": [{ "_id": oid(), "region": "eu" }] }, count: 1 }]);
        assert_eq!(display.warnings, ["Deletes 1 document."]);
    }

    #[test]
    fn capped_collections_warn_about_size_before_mongodb_6_and_refuse_deletes_before_5() {
        let capped = CollectionInfo { capped: true, ..info() };
        let (_, display) = plan(&changes(vec![edit(vec![set(&["a"], None, 1)])]), &capped, &server(13)).unwrap();
        assert_eq!(display.warnings, ["MongoDB 4.4 and 5.0 refuse changes that alter a capped document's size."]);
        let (_, display) = plan(&changes(vec![edit(vec![set(&["a"], None, 1)])]), &capped, &server(17)).unwrap();
        assert!(display.warnings.is_empty());
        let mut set = changes(vec![]);
        set.deletes = vec![DocDelete { id: id(), shard_key: None }];
        assert_eq!(refused(&set, &capped, 9), "MongoDB 4.4 does not delete documents from a capped collection.");
        assert!(plan(&set, &capped, &server(13)).is_ok());
    }

    #[test]
    fn long_values_are_shortened_in_the_review_and_saved_whole() {
        let long = "x".repeat(5_000);
        let (steps, display) = run(&changes(vec![edit(vec![set(&["note"], Some("short".into()), long.as_str())])]));
        let (_, update) = update_one(&steps[0]);
        assert_eq!(update, &Update::Operators(doc! { "$set": { "note": long.as_str() } }));
        let shown = text(&display.statements[1]);
        assert!(shown.len() < 2_200, "{}", shown.len());
        assert!(shown.contains("…"));
        assert_eq!(display.warnings, ["Values longer than 2,000 characters are shortened here; they are saved whole."]);
    }

    #[test]
    fn empty_and_malformed_changes_are_refused() {
        assert_eq!(refused(&changes(vec![]), &info(), 25), "There are no changes to save.");
        assert_eq!(refused(&changes(vec![edit(vec![])]), &info(), 25), "An edit has no changes.");
        assert_eq!(refused(&changes(vec![edit(vec![DocChange::Set { path: vec![], original: None, value: value(1) }])]), &info(), 25), "A change names no field.");
        assert_eq!(
            refused(&changes(vec![edit(vec![DocChange::Set { path: vec![PathPart::Index(0)], original: None, value: value(1) }])]), &info(), 25),
            "A change names no field."
        );
        assert_eq!(refused(&changes(vec![edit(vec![rename(&["a"], "", 1)])]), &info(), 25), "Enter the new field name.");
        assert_eq!(refused(&changes(vec![edit(vec![rename(&["a"], "a", 1)])]), &info(), 25), "The new name is the same as the old one.");
        assert_eq!(
            refused(&changes(vec![edit(vec![rename(&["items", "0", "a"], "b", 1)])]), &info(), 25),
            "Fields inside arrays cannot be renamed. Edit the array instead."
        );
        let not_v = DocChange::Set { path: path(&["a"]), original: None, value: packed(doc! { "x": 1 }) };
        assert_eq!(refused(&changes(vec![edit(vec![not_v])]), &info(), 25), "The new value is not valid.");
    }

    #[test]
    fn the_change_set_reads_as_the_interface_sends_it() {
        let json = serde_json::json!({
            "db": "shop",
            "collection": "orders",
            "edits": [{
                "id": id().0,
                "changes": [
                    { "op": "set", "path": ["items", 2, "qty"], "original": value(1).0, "value": value(2).0 },
                    { "op": "set", "path": ["note"], "value": value("x").0 },
                    { "op": "unset", "path": ["old"], "original": value(1).0 },
                    { "op": "rename", "path": ["a"], "to": "b", "original": value(1).0 },
                ],
            }],
            "deletes": [{ "id": id().0 }],
        });
        let sent: DocChangeSet = serde_json::from_value(json).unwrap();
        assert_eq!(sent.edits[0].changes[0], set(&["items", "2", "qty"], Some(1.into()), 2));
        assert_eq!(sent.edits[0].changes[1], set(&["note"], None, "x"));
        assert!(!sent.overwrite && !sent.attempt && sent.inserts.is_empty());
        let unknown = serde_json::json!({ "db": "shop", "collection": "orders", "replace": true });
        assert!(serde_json::from_value::<DocChangeSet>(unknown).is_err());
    }

    /// The interface writes this file's change set (tests/documentDrafts.test.ts checks it), so the
    /// two sides agree on its shape.
    #[test]
    fn the_change_set_the_interface_sends_reads_and_plans() {
        let set: DocChangeSet = serde_json::from_str(include_str!("../../tests/fixtures/doc-change-set.json")).unwrap();
        let changes = &set.edits[0].changes;
        assert_eq!(changes.len(), 5);
        assert!(matches!(&changes[1], DocChange::Set { original: None, .. }));
        assert!(matches!(&changes[4], DocChange::Set { path, original: Some(_), .. } if *path == vec![key("tags"), PathPart::Index(1)]));
        assert!(matches!(&changes[3], DocChange::Rename { to, .. } if to == "legacy"));
        let sharded = CollectionInfo { name: "items".into(), shard_key: Some(vec!["region".into()]), ..info() };
        let (steps, review) = plan(&set, &sharded, &server(25)).unwrap();
        assert_eq!(steps.len(), 3);
        let all = review.statements.iter().map(|statement| text(statement)).collect::<Vec<_>>().join("\n");
        for part in [
            r#"db.getCollection("items").updateOne("#,
            r#"region: "eu", name: { $eq: "Lamp", $not: { $type: "array" } }, color: { $exists: false }"#,
            r#"$rename: { old: "legacy" }"#,
            r#""tags.1": "z""#,
            r#"db.getCollection("items").insertMany("#,
            r#"{ _id: Int32(7), region: "us" }"#,
        ] {
            assert!(all.contains(part), "{part} in {all}");
        }
    }

}
