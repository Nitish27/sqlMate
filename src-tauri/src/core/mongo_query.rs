//! Reading documents: what a collection tab's page asks the server for, what the grid shows of
//! each document, and what a sample says about the fields. Pure: the driver runs what this builds.
use crate::core::document::{FieldStats, Packed, SampleResult, ViewCell, ViewRow};
use anyhow::{anyhow, bail, Result};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use mongodb::bson::raw::cstr;
use mongodb::bson::spec::BinarySubtype;
use mongodb::bson::{doc, Bson, Document, RawBsonRef, RawDocument, RawDocumentBuf};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const PAGE_SIZES: [u32; 4] = [25, 50, 100, 200];
pub const NO_ID: &str = "Paging needs _id. Remove _id: 0 from the projection.";

/// What one page sends to the server.
#[derive(Clone, Debug, PartialEq)]
pub struct FindPlan {
    pub filter: Document,
    pub sort: Document,
    pub skip: Option<u64>,
    /// One more than the page, to tell whether another page follows.
    pub limit: i64,
}

/// The most a packed value may hold: a BSON document is at most 16 MiB.
const MAX_PACKED: usize = 16 * 1024 * 1024;
const CELL_TEXT: usize = 200;
const ROW_FIELDS: usize = 1_000;
const SAMPLE_DEPTH: usize = 4;
const SAMPLE_PATHS: usize = 500;
/// Distinct paths followed while sampling; documents keyed by data could have millions.
const SAMPLE_TRACKED: usize = 10_000;

/// BSON's order of types, as the server compares values. Each group is one or more `$type`
/// aliases whose values compare with each other.
const TYPE_ORDER: [&[&str]; 17] = [
    &["minKey"],
    &["undefined"],
    &["null"],
    &["double", "int", "long", "decimal"],
    &["string", "symbol"],
    &["object"],
    &["array"],
    &["binData"],
    &["objectId"],
    &["bool"],
    &["date"],
    &["timestamp"],
    &["regex"],
    &["dbPointer"],
    &["javascript"],
    &["javascriptWithScope"],
    &["maxKey"],
];

fn type_group(value: &Bson) -> usize {
    match value {
        Bson::MinKey => 0,
        Bson::Undefined => 1,
        Bson::Null => 2,
        Bson::Double(_) | Bson::Int32(_) | Bson::Int64(_) | Bson::Decimal128(_) => 3,
        Bson::String(_) | Bson::Symbol(_) => 4,
        Bson::Document(_) => 5,
        Bson::Array(_) => 6,
        Bson::Binary(_) => 7,
        Bson::ObjectId(_) => 8,
        Bson::Boolean(_) => 9,
        Bson::DateTime(_) => 10,
        Bson::Timestamp(_) => 11,
        Bson::RegularExpression(_) => 12,
        Bson::DbPointer(_) => 13,
        Bson::JavaScriptCode(_) => 14,
        Bson::JavaScriptCodeWithScope(_) => 15,
        Bson::MaxKey => 16,
    }
}

/// A packed document from the interface; `what` names it in the error.
pub fn unpack(packed: &Packed, what: &str) -> Result<Document> {
    let invalid = || anyhow!("The {what} is not a valid BSON document.");
    if packed.0.len() > MAX_PACKED / 3 * 4 + 4 {
        bail!("The {what} is larger than 16 MiB.");
    }
    let bytes = BASE64.decode(&packed.0).map_err(|_| invalid())?;
    let raw = RawDocumentBuf::from_bytes(bytes).map_err(|_| invalid())?;
    Document::try_from(raw.as_ref()).map_err(|_| invalid())
}

pub fn pack(doc: &RawDocument) -> Packed {
    Packed(BASE64.encode(doc.as_bytes()))
}

/// `{_id: value}` of a document, or None when it has no `_id`.
pub fn pack_id(doc: &RawDocument) -> Option<Packed> {
    let id = doc.get("_id").ok().flatten()?;
    let mut packed = RawDocumentBuf::new();
    packed.append(cstr!("_id"), id);
    Some(pack(&packed))
}

/// The value of a row's `id`.
pub fn unpack_id(packed: &Packed) -> Result<Bson> {
    let mut doc = unpack(packed, "document id")?;
    match (doc.remove("_id"), doc.is_empty()) {
        (Some(id), true) => Ok(id),
        _ => bail!("The document id is not valid."),
    }
}

pub fn check_page_size(size: u32) -> Result<()> {
    if !PAGE_SIZES.contains(&size) {
        bail!("The page size must be 25, 50, 100 or 200.");
    }
    Ok(())
}

/// Paging and loading whole documents both need each row's `_id`.
pub fn check_projection(projection: Option<&Document>) -> Result<()> {
    let hidden = match projection.and_then(|projection| projection.get("_id")) {
        Some(Bson::Int32(0) | Bson::Int64(0) | Bson::Boolean(false)) => true,
        Some(Bson::Double(value)) => *value == 0.0,
        _ => false,
    };
    if hidden {
        bail!(NO_ID);
    }
    Ok(())
}

/// Some(descending) when the page can continue from the last `_id`: no sort, or `_id` alone.
pub fn is_id_sort(sort: Option<&Document>) -> Option<bool> {
    let Some(sort) = sort.filter(|sort| !sort.is_empty()) else {
        return Some(false);
    };
    if sort.len() != 1 {
        return None;
    }
    match sort.get("_id")? {
        Bson::Int32(1) | Bson::Int64(1) => Some(false),
        Bson::Int32(-1) | Bson::Int64(-1) => Some(true),
        Bson::Double(value) if *value == 1.0 => Some(false),
        Bson::Double(value) if *value == -1.0 => Some(true),
        _ => None,
    }
}

/// The filter for the page after `after`: larger `_id`s of the same type, then every type that
/// sorts later (earlier when descending). `$gt` compares only within a type, and one collection
/// may mix numbers, strings and ObjectIds as `_id`.
pub fn page_filter(filter: &Document, descending: bool, after: Option<&Bson>) -> Document {
    let Some(after) = after else {
        return filter.clone();
    };
    let group = type_group(after);
    let (operator, groups) = if descending { ("$lt", &TYPE_ORDER[..group]) } else { ("$gt", &TYPE_ORDER[group + 1..]) };
    let types: Vec<Bson> = groups.iter().flat_map(|group| group.iter()).map(|alias| Bson::String(alias.to_string())).collect();
    let mut either = vec![Bson::Document(doc! { "_id": { operator: after.clone() } })];
    if !types.is_empty() {
        either.push(Bson::Document(doc! { "_id": { "$type": types } }));
    }
    let next = doc! { "$or": either };
    if filter.is_empty() {
        next
    } else {
        doc! { "$and": [filter.clone(), next] }
    }
}

/// What one page sends: key paging when sorted by `_id` alone, otherwise the user's sort with
/// `_id` as tie-breaker, so equal values keep one order between pages, and `skip`.
pub fn find_plan(filter: Document, sort: Option<Document>, after: Option<Bson>, skip: Option<u64>, page_size: u32) -> Result<FindPlan> {
    check_page_size(page_size)?;
    let limit = i64::from(page_size) + 1;
    if let Some(descending) = is_id_sort(sort.as_ref()) {
        let filter = page_filter(&filter, descending, after.as_ref());
        let sort = doc! { "_id": if descending { -1 } else { 1 } };
        return Ok(FindPlan { filter, sort, skip, limit });
    }
    if after.is_some() {
        bail!("Only a sort on _id alone pages from the last row. Use skip for this sort.");
    }
    let mut sort = sort.unwrap_or_default();
    if !sort.contains_key("_id") && !sort.contains_key("$natural") {
        sort.insert("_id", 1);
    }
    Ok(FindPlan { filter, sort, skip, limit })
}

/// The type names the interface shows; `typeTag` in the interface uses the same names.
pub fn kind(value: &RawBsonRef) -> &'static str {
    match value {
        RawBsonRef::String(_) => "String",
        RawBsonRef::Int32(_) => "Int32",
        RawBsonRef::Int64(_) => "Int64",
        RawBsonRef::Double(_) => "Double",
        RawBsonRef::Decimal128(_) => "Decimal128",
        RawBsonRef::Boolean(_) => "Boolean",
        RawBsonRef::DateTime(_) => "Date",
        RawBsonRef::ObjectId(_) => "ObjectId",
        RawBsonRef::Binary(binary) if binary.subtype == BinarySubtype::Uuid && binary.bytes.len() == 16 => "UUID",
        RawBsonRef::Binary(binary) if binary.subtype == BinarySubtype::Encrypted => "Encrypted",
        RawBsonRef::Binary(_) => "Binary",
        RawBsonRef::Null => "Null",
        RawBsonRef::Document(_) => "Object",
        RawBsonRef::Array(_) => "Array",
        RawBsonRef::Timestamp(_) => "Timestamp",
        RawBsonRef::RegularExpression(_) => "Regex",
        RawBsonRef::MinKey => "MinKey",
        RawBsonRef::MaxKey => "MaxKey",
        RawBsonRef::JavaScriptCode(_) | RawBsonRef::JavaScriptCodeWithScope(_) => "Code",
        RawBsonRef::Symbol(_) | RawBsonRef::Undefined | RawBsonRef::DbPointer(_) => "Deprecated",
    }
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(CELL_TEXT) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

/// Shortest digits that read back as the same Double; an exponent only where JavaScript uses one.
fn double_text(value: f64) -> String {
    if value.is_nan() {
        "NaN".into()
    } else if value.is_infinite() {
        if value > 0.0 { "Infinity" } else { "-Infinity" }.into()
    } else if value != 0.0 && (value.abs() >= 1e21 || value.abs() < 1e-6) {
        // JavaScript's form, as the interface prints it: `1e+21`, `1.5e-7`.
        format!("{value:e}").replacen("e", if value.abs() >= 1.0 { "e+" } else { "e" }, 1)
    } else {
        value.to_string()
    }
}

/// ISO 8601 in UTC with milliseconds, or the milliseconds when the date is out of range.
fn date_text(millis: i64) -> String {
    match chrono::DateTime::<chrono::Utc>::from_timestamp_millis(millis) {
        Some(date) => date.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        None => format!("Date({millis})"),
    }
}

fn text(value: &RawBsonRef) -> String {
    match value {
        RawBsonRef::String(text) | RawBsonRef::Symbol(text) | RawBsonRef::JavaScriptCode(text) => cut(text),
        RawBsonRef::JavaScriptCodeWithScope(code) => cut(code.code),
        RawBsonRef::Int32(value) => value.to_string(),
        RawBsonRef::Int64(value) => value.to_string(),
        RawBsonRef::Double(value) => double_text(*value),
        RawBsonRef::Decimal128(value) => value.to_string(),
        RawBsonRef::Boolean(value) => value.to_string(),
        RawBsonRef::DateTime(value) => date_text(value.timestamp_millis()),
        RawBsonRef::ObjectId(value) => value.to_hex(),
        RawBsonRef::Binary(binary) if kind(value) == "UUID" => uuid::Uuid::from_slice(binary.bytes).map(|uuid| uuid.to_string()).unwrap_or_default(),
        RawBsonRef::Binary(binary) => format!("{} bytes", binary.bytes.len()),
        RawBsonRef::Null => "null".into(),
        RawBsonRef::Undefined => "undefined".into(),
        RawBsonRef::Timestamp(value) => format!("Timestamp({{ t: {}, i: {} }})", value.time, value.increment),
        RawBsonRef::RegularExpression(regex) => cut(&format!("/{}/{}", regex.pattern.as_str(), regex.options.as_str())),
        RawBsonRef::MinKey => "MinKey".into(),
        RawBsonRef::MaxKey => "MaxKey".into(),
        RawBsonRef::DbPointer(_) => "DBPointer".into(),
        RawBsonRef::Document(_) | RawBsonRef::Array(_) => String::new(),
    }
}

fn children(value: &RawBsonRef) -> Option<u32> {
    match value {
        RawBsonRef::Document(doc) => Some(doc.iter().count() as u32),
        RawBsonRef::Array(array) => Some(array.into_iter().count() as u32),
        _ => None,
    }
}

/// What the grid shows of one document. A field that cannot be read ends the row with its error.
pub fn view_row(doc: &RawDocument) -> ViewRow {
    let mut fields = Vec::new();
    let mut omitted = 0;
    for element in doc.iter() {
        match element {
            Ok(_) if fields.len() == ROW_FIELDS => omitted += 1,
            Ok((name, value)) => fields.push(ViewCell {
                name: name.as_str().to_string(),
                kind: kind(&value).into(),
                text: text(&value),
                children: children(&value),
            }),
            Err(error) => {
                fields.push(ViewCell { name: "…".into(), kind: "Invalid".into(), text: cut(&error.to_string()), children: None });
                break;
            }
        }
    }
    ViewRow { id: pack_id(doc), size: doc.as_bytes().len() as u32, fields, omitted }
}

/// What one document has at each path: the types of the values, and of array elements.
#[derive(Default)]
struct Seen {
    types: HashSet<(Vec<String>, &'static str)>,
    items: HashSet<(Vec<String>, &'static str)>,
}

impl Seen {
    fn walk(&mut self, doc: &RawDocument, path: &mut Vec<String>) {
        for (name, value) in doc.iter().map_while(|element| element.ok()) {
            path.push(name.as_str().to_string());
            self.types.insert((path.clone(), kind(&value)));
            if path.len() < SAMPLE_DEPTH {
                self.descend(&value, path);
            }
            path.pop();
        }
    }

    /// Fields of a sub-document, and of documents inside an array, which share the array's path.
    fn descend(&mut self, value: &RawBsonRef, path: &mut Vec<String>) {
        match value {
            RawBsonRef::Document(doc) => self.walk(doc, path),
            RawBsonRef::Array(array) => {
                for item in array.into_iter().map_while(|item| item.ok()) {
                    self.items.insert((path.clone(), kind(&item)));
                    if let RawBsonRef::Document(doc) = item {
                        self.walk(doc, path);
                    }
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Tally {
    present: u32,
    types: BTreeMap<&'static str, u32>,
    items: BTreeMap<&'static str, u32>,
}

/// The path's tally; a new path only while fewer than `SAMPLE_TRACKED` are followed.
fn tally<'a>(tallies: &'a mut HashMap<Vec<String>, Tally>, path: &[String]) -> Option<&'a mut Tally> {
    if !tallies.contains_key(path) && tallies.len() >= SAMPLE_TRACKED {
        return None;
    }
    Some(tallies.entry(path.to_vec()).or_default())
}

fn most_first(counts: BTreeMap<&'static str, u32>) -> Vec<(String, u32)> {
    let mut counts: Vec<(String, u32)> = counts.into_iter().map(|(name, count)| (name.to_string(), count)).collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    counts
}

/// Fields up to 4 levels deep: how many documents have each, and with which types. Keeps the
/// 500 most present.
pub fn sample_stats(docs: &[RawDocumentBuf]) -> SampleResult {
    let mut tallies: HashMap<Vec<String>, Tally> = HashMap::new();
    for doc in docs {
        let mut seen = Seen::default();
        seen.walk(doc, &mut Vec::new());
        let present: HashSet<&Vec<String>> = seen.types.iter().map(|(path, _)| path).collect();
        for path in present {
            if let Some(tally) = tally(&mut tallies, path) {
                tally.present += 1;
            }
        }
        for (path, kind) in &seen.types {
            if let Some(tally) = tally(&mut tallies, path) {
                *tally.types.entry(kind).or_default() += 1;
            }
        }
        for (path, kind) in &seen.items {
            if let Some(tally) = tally(&mut tallies, path) {
                *tally.items.entry(kind).or_default() += 1;
            }
        }
    }
    let mut fields: Vec<FieldStats> = tallies
        .into_iter()
        .map(|(path, tally)| FieldStats { path, present: tally.present, types: most_first(tally.types), items: most_first(tally.items) })
        .collect();
    fields.sort_by(|a, b| b.present.cmp(&a.present).then_with(|| a.path.cmp(&b.path)));
    fields.truncate(SAMPLE_PATHS);
    SampleResult { sampled: docs.len() as u32, fields }
}

/// `countDocuments` runs the filter in an aggregation `$match`, which refuses these; the
/// `count` command takes them.
const COUNT_COMMAND_ONLY: [&str; 3] = ["$where", "$near", "$nearSphere"];

/// Whether the filter uses an operator only the `count` command can count with.
pub fn needs_count_command(filter: &Document) -> bool {
    filter.iter().any(|(key, value)| COUNT_COMMAND_ONLY.contains(&key.as_str()) || holds_count_only(value))
}

fn holds_count_only(value: &Bson) -> bool {
    match value {
        Bson::Document(doc) => needs_count_command(doc),
        Bson::Array(items) => items.iter().any(holds_count_only),
        _ => false,
    }
}

/// The most documents one `mongo_documents` call loads.
pub const MAX_IDS: usize = 1_000;
/// What one `mongo_documents` reply carries before documents become stubs.
pub const DOCUMENTS_BUDGET: usize = 16 * 1024 * 1024;

/// The reply to `mongo_documents`: consecutive BSON documents, first a header
/// `{docs: [index], stubs: [{index, size}], missing: [index]}`, then the documents in the order
/// of `docs`. Indexes count the request's ids. Documents past the budget become stubs, which the
/// interface loads alone; the earliest documents are the ones kept.
pub struct Frames {
    wanted: HashMap<Vec<u8>, usize>,
    count: usize,
    kept: BTreeMap<usize, RawDocumentBuf>,
    bytes: usize,
    stubs: BTreeMap<usize, u32>,
    budget: usize,
}

impl Frames {
    /// The frames for these ids, and the `_id` values to look up.
    pub fn new(ids: &[Packed], budget: usize) -> Result<(Self, Vec<Bson>)> {
        if ids.len() > MAX_IDS {
            bail!("Load at most {MAX_IDS} documents at a time.");
        }
        let mut wanted = HashMap::new();
        let mut values = Vec::new();
        for (index, id) in ids.iter().enumerate() {
            values.push(unpack_id(id)?);
            let key = BASE64.decode(&id.0).map_err(|_| anyhow!("The document id is not valid."))?;
            wanted.entry(key).or_insert(index);
        }
        let frames = Self { wanted, count: ids.len(), kept: BTreeMap::new(), bytes: 0, stubs: BTreeMap::new(), budget };
        Ok((frames, values))
    }

    pub fn add(&mut self, doc: RawDocumentBuf) {
        let Some(key) = pack_id(&doc).and_then(|id| BASE64.decode(id.0).ok()) else {
            return;
        };
        let Some(&index) = self.wanted.get(&key) else {
            return;
        };
        if self.kept.contains_key(&index) || self.stubs.contains_key(&index) {
            return;
        }
        self.bytes += doc.as_bytes().len();
        self.kept.insert(index, doc);
        while self.bytes > self.budget && self.kept.len() > 1 {
            let (index, doc) = self.kept.pop_last().expect("more than one kept");
            self.bytes -= doc.as_bytes().len();
            self.stubs.insert(index, doc.as_bytes().len() as u32);
        }
    }

    pub fn finish(self) -> Vec<u8> {
        let index = |index: &usize| Bson::Int32(*index as i32);
        let missing: Vec<Bson> = (0..self.count)
            .filter(|i| !self.kept.contains_key(i) && !self.stubs.contains_key(i) && self.wanted.values().any(|first| first == i))
            .map(|i| index(&i))
            .collect();
        let header = doc! {
            "docs": self.kept.keys().map(index).collect::<Vec<_>>(),
            "stubs": self.stubs.iter().map(|(i, size)| doc! { "index": index(i), "size": *size as i64 }).collect::<Vec<_>>(),
            "missing": missing,
        };
        let header = RawDocumentBuf::try_from(&header).expect("a header of numbers encodes");
        let mut bytes = header.into_bytes();
        for doc in self.kept.into_values() {
            bytes.extend_from_slice(doc.as_bytes());
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::{oid::ObjectId, Binary, DateTime, Decimal128, JavaScriptCodeWithScope, Regex, Timestamp};

    fn raw(doc: Document) -> RawDocumentBuf {
        RawDocumentBuf::try_from(&doc).unwrap()
    }

    fn cell(row: &ViewRow, name: &str) -> (String, String, Option<u32>) {
        let cell = row.fields.iter().find(|cell| cell.name == name).unwrap();
        (cell.kind.clone(), cell.text.clone(), cell.children)
    }

    #[test]
    fn packed_documents_keep_field_order_and_types() {
        let sort = raw(doc! { "b": -1, "a": 1 });
        let back = unpack(&pack(&sort), "sort").unwrap();
        assert_eq!(back.keys().collect::<Vec<_>>(), ["b", "a"]);
        let id = raw(doc! { "_id": { "y": 1_i64, "x": "k" }, "other": 1 });
        let packed = pack_id(&id).unwrap();
        assert_eq!(unpack_id(&packed).unwrap(), Bson::Document(doc! { "y": 1_i64, "x": "k" }));
        assert!(pack_id(&raw(doc! { "name": "no id" })).is_none());
        assert!(unpack(&Packed("not base64!".into()), "filter").unwrap_err().to_string().contains("filter"));
        assert!(unpack(&Packed("AAAA".into()), "filter").is_err());
        assert!(unpack_id(&pack(&raw(doc! { "a": 1 }))).is_err());
    }

    #[test]
    fn page_sizes_and_projections_are_checked() {
        for size in PAGE_SIZES {
            check_page_size(size).unwrap();
        }
        assert!(check_page_size(30).is_err());
        check_projection(None).unwrap();
        check_projection(Some(&doc! { "name": 1 })).unwrap();
        check_projection(Some(&doc! { "_id": 1, "name": 0 })).unwrap();
        for off in [Bson::Int32(0), Bson::Int64(0), Bson::Double(0.0), Bson::Boolean(false)] {
            assert_eq!(check_projection(Some(&doc! { "_id": off })).unwrap_err().to_string(), NO_ID);
        }
    }

    #[test]
    fn only_a_sort_on_id_alone_pages_by_key() {
        assert_eq!(is_id_sort(None), Some(false));
        assert_eq!(is_id_sort(Some(&doc! {})), Some(false));
        assert_eq!(is_id_sort(Some(&doc! { "_id": 1 })), Some(false));
        assert_eq!(is_id_sort(Some(&doc! { "_id": -1_i64 })), Some(true));
        assert_eq!(is_id_sort(Some(&doc! { "_id": -1.0 })), Some(true));
        assert_eq!(is_id_sort(Some(&doc! { "name": 1 })), None);
        assert_eq!(is_id_sort(Some(&doc! { "_id": 1, "name": 1 })), None);
        assert_eq!(is_id_sort(Some(&doc! { "_id": "asc" })), None);
    }

    #[test]
    fn key_paging_continues_after_the_last_id_and_into_later_types() {
        assert_eq!(page_filter(&doc! { "a": 1 }, false, None), doc! { "a": 1 });
        let after = Bson::String("m".into());
        assert_eq!(
            page_filter(&doc! {}, false, Some(&after)),
            doc! { "$or": [
                { "_id": { "$gt": "m" } },
                { "_id": { "$type": ["object", "array", "binData", "objectId", "bool", "date", "timestamp", "regex", "dbPointer", "javascript", "javascriptWithScope", "maxKey"] } },
            ] }
        );
        assert_eq!(
            page_filter(&doc! { "a": 1 }, true, Some(&after)),
            doc! { "$and": [{ "a": 1 }, { "$or": [
                { "_id": { "$lt": "m" } },
                { "_id": { "$type": ["minKey", "undefined", "null", "double", "int", "long", "decimal"] } },
            ] }] }
        );
        // Numbers are one group: an Int64 page continues into Doubles above it, then into strings.
        let filter = page_filter(&doc! {}, false, Some(&Bson::Int64(7)));
        let types = filter.get_array("$or").unwrap()[1].as_document().unwrap().get_document("_id").unwrap().get_array("$type").unwrap().clone();
        assert_eq!(types[0], Bson::String("string".into()));
        // Nothing sorts after MaxKey, or before MinKey: no type clause.
        assert_eq!(page_filter(&doc! {}, false, Some(&Bson::MaxKey)), doc! { "$or": [{ "_id": { "$gt": Bson::MaxKey } }] });
        assert_eq!(page_filter(&doc! {}, true, Some(&Bson::MinKey)), doc! { "$or": [{ "_id": { "$lt": Bson::MinKey } }] });
        // Every type an _id can hold has a group.
        let ids = [
            Bson::MinKey, Bson::Null, Bson::Int32(1), Bson::Double(1.5), Bson::Decimal128("1".parse::<Decimal128>().unwrap()),
            Bson::String("s".into()), Bson::Symbol("s".into()), Bson::Document(doc! { "a": 1 }),
            Bson::Binary(Binary { subtype: BinarySubtype::Generic, bytes: vec![1] }), Bson::ObjectId(ObjectId::new()),
            Bson::Boolean(true), Bson::DateTime(DateTime::from_millis(0)), Bson::Timestamp(Timestamp { time: 1, increment: 1 }),
            Bson::JavaScriptCode("f".into()), Bson::MaxKey,
        ];
        for id in ids {
            for descending in [false, true] {
                let filter = page_filter(&doc! {}, descending, Some(&id));
                assert!(filter.get_array("$or").is_ok(), "{id:?}");
            }
        }
    }

    #[test]
    fn other_sorts_skip_and_break_ties_on_id() {
        let plan = find_plan(doc! { "a": 1 }, Some(doc! { "name": -1 }), None, Some(50), 25).unwrap();
        assert_eq!(plan, FindPlan { filter: doc! { "a": 1 }, sort: doc! { "name": -1, "_id": 1 }, skip: Some(50), limit: 26 });
        let natural = find_plan(doc! {}, Some(doc! { "$natural": -1 }), None, None, 50).unwrap();
        assert_eq!(natural.sort, doc! { "$natural": -1 });
        let keyed = find_plan(doc! {}, Some(doc! { "_id": -1 }), Some(Bson::Int32(5)), None, 100).unwrap();
        assert_eq!(keyed.sort, doc! { "_id": -1 });
        assert_eq!(keyed.filter.get_array("$or").unwrap()[0], Bson::Document(doc! { "_id": { "$lt": 5 } }));
        assert_eq!(keyed.limit, 101);
        assert!(find_plan(doc! {}, Some(doc! { "name": 1 }), Some(Bson::Int32(5)), None, 25).is_err());
        assert!(find_plan(doc! {}, None, None, None, 30).is_err());
    }

    #[test]
    fn the_grid_gets_each_kind_with_short_text() {
        let id = ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap();
        let uuid = uuid::Uuid::parse_str("0e4b8c2a-3f61-4c2e-9d7b-5a6f1e2d3c4b").unwrap();
        let doc = raw(doc! {
            "_id": id,
            "s": "x".repeat(250),
            "i": 3, "l": 9_007_199_254_740_993_i64, "d": 2.0, "big": 1e300, "tiny": -1.5e-7, "nan": f64::NAN,
            "dec": "1234.5600".parse::<Decimal128>().unwrap(),
            "b": true, "n": Bson::Null,
            "when": DateTime::from_millis(1_700_000_000_123),
            "u": Binary { subtype: BinarySubtype::Uuid, bytes: uuid.as_bytes().to_vec() },
            "bin": Binary { subtype: BinarySubtype::Generic, bytes: vec![0; 12] },
            "enc": Binary { subtype: BinarySubtype::Encrypted, bytes: vec![0; 40] },
            "o": { "a": 1, "b": 2 }, "arr": [1, 2, 3],
            "ts": Timestamp { time: 1_700_000_000, increment: 7 },
            "re": Regex { pattern: "^a.*".try_into().unwrap(), options: "i".try_into().unwrap() },
            "min": Bson::MinKey, "max": Bson::MaxKey,
            "code": Bson::JavaScriptCode("function () {}".into()),
            "scoped": JavaScriptCodeWithScope { code: "x".into(), scope: doc! {} },
            "sym": Bson::Symbol("old".into()), "undef": Bson::Undefined,
        });
        let row = view_row(&doc);
        assert_eq!(row.size as usize, doc.as_bytes().len());
        assert_eq!(row.omitted, 0);
        assert_eq!(unpack_id(row.id.as_ref().unwrap()).unwrap(), Bson::ObjectId(id));
        assert_eq!(row.fields[0].name, "_id");
        assert_eq!(cell(&row, "_id"), ("ObjectId".into(), "65a1b2c3d4e5f60718293a4b".into(), None));
        let (kind, text, _) = cell(&row, "s");
        assert_eq!(kind, "String");
        assert_eq!(text.chars().count(), 201);
        assert!(text.ends_with('…'));
        assert_eq!(cell(&row, "i"), ("Int32".into(), "3".into(), None));
        assert_eq!(cell(&row, "l"), ("Int64".into(), "9007199254740993".into(), None));
        assert_eq!(cell(&row, "d"), ("Double".into(), "2".into(), None));
        assert_eq!(cell(&row, "big").1, "1e+300");
        assert_eq!(cell(&row, "tiny").1, "-1.5e-7");
        assert_eq!(cell(&row, "nan").1, "NaN");
        assert_eq!(cell(&row, "dec"), ("Decimal128".into(), "1234.5600".into(), None));
        assert_eq!(cell(&row, "b"), ("Boolean".into(), "true".into(), None));
        assert_eq!(cell(&row, "n"), ("Null".into(), "null".into(), None));
        assert_eq!(cell(&row, "when"), ("Date".into(), "2023-11-14T22:13:20.123Z".into(), None));
        assert_eq!(cell(&row, "u"), ("UUID".into(), "0e4b8c2a-3f61-4c2e-9d7b-5a6f1e2d3c4b".into(), None));
        assert_eq!(cell(&row, "bin"), ("Binary".into(), "12 bytes".into(), None));
        assert_eq!(cell(&row, "enc"), ("Encrypted".into(), "40 bytes".into(), None));
        assert_eq!(cell(&row, "o"), ("Object".into(), String::new(), Some(2)));
        assert_eq!(cell(&row, "arr"), ("Array".into(), String::new(), Some(3)));
        assert_eq!(cell(&row, "ts"), ("Timestamp".into(), "Timestamp({ t: 1700000000, i: 7 })".into(), None));
        assert_eq!(cell(&row, "re"), ("Regex".into(), "/^a.*/i".into(), None));
        assert_eq!(cell(&row, "min").0, "MinKey");
        assert_eq!(cell(&row, "max").0, "MaxKey");
        assert_eq!(cell(&row, "code"), ("Code".into(), "function () {}".into(), None));
        assert_eq!(cell(&row, "scoped"), ("Code".into(), "x".into(), None));
        assert_eq!(cell(&row, "sym"), ("Deprecated".into(), "old".into(), None));
        assert_eq!(cell(&row, "undef"), ("Deprecated".into(), "undefined".into(), None));
    }

    #[test]
    fn wide_documents_send_the_first_thousand_fields() {
        let mut wide = Document::new();
        for i in 0..1_200 {
            wide.insert(format!("f{i}"), i);
        }
        let row = view_row(&raw(wide));
        assert!(row.id.is_none());
        assert_eq!(row.fields.len(), 1_000);
        assert_eq!(row.omitted, 200);
    }

    #[test]
    fn the_sampler_counts_presence_and_types_per_document() {
        let docs = [
            raw(doc! { "_id": 1, "name": "a", "tags": ["x", "y"], "items": [{ "qty": 1 }, { "qty": 2.5 }] }),
            raw(doc! { "_id": 2, "name": 5, "tags": [], "a.b": true }),
            raw(doc! { "_id": 3, "name": "c", "deep": { "l2": { "l3": { "l4": { "l5": 1 } } } } }),
        ];
        let result = sample_stats(&docs);
        assert_eq!(result.sampled, 3);
        let field = |path: &[&str]| result.fields.iter().find(|field| field.path == path).cloned();
        let id = field(&["_id"]).unwrap();
        assert_eq!((id.present, id.types.clone()), (3, vec![("Int32".into(), 3)]));
        let name = field(&["name"]).unwrap();
        assert_eq!(name.types, vec![("String".into(), 2), ("Int32".into(), 1)]);
        let tags = field(&["tags"]).unwrap();
        assert_eq!((tags.present, tags.types.clone(), tags.items.clone()), (2, vec![("Array".into(), 2)], vec![("String".into(), 1)]));
        // Elements share the array's path; each document counts once per type.
        let qty = field(&["items", "qty"]).unwrap();
        assert_eq!((qty.present, qty.types.clone()), (1, vec![("Double".into(), 1), ("Int32".into(), 1)]));
        assert_eq!(field(&["items"]).unwrap().items, vec![("Object".into(), 1)]);
        // A dot inside a name stays one part.
        assert_eq!(field(&["a.b"]).unwrap().types, vec![("Boolean".into(), 1)]);
        assert!(field(&["deep", "l2", "l3", "l4"]).is_some());
        assert!(field(&["deep", "l2", "l3", "l4", "l5"]).is_none());
        // Most present first.
        assert_eq!(result.fields[0].present, 3);
    }

    #[test]
    fn the_sampler_keeps_at_most_500_paths() {
        let docs: Vec<RawDocumentBuf> = (0..3)
            .map(|n| {
                let mut doc = doc! { "common": 1 };
                for i in 0..300 {
                    doc.insert(format!("k{n}_{i}"), i);
                }
                raw(doc)
            })
            .collect();
        let result = sample_stats(&docs);
        assert_eq!(result.fields.len(), 500);
        assert_eq!(result.fields[0].path, ["common"]);
        assert_eq!(result.fields[0].present, 3);
    }

    fn split(bytes: &[u8]) -> Vec<Document> {
        let mut docs = Vec::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            let len = i32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            docs.push(Document::try_from(RawDocument::from_bytes(&rest[..len]).unwrap()).unwrap());
            rest = &rest[len..];
        }
        docs
    }

    fn id_of(doc: Document) -> Packed {
        pack_id(&raw(doc)).unwrap()
    }

    #[test]
    fn whole_documents_come_in_request_order_with_stubs_past_the_budget() {
        let ids: Vec<Packed> = (0..4).map(|i| id_of(doc! { "_id": i })).collect();
        let (mut frames, values) = Frames::new(&ids, 250).unwrap();
        assert_eq!(values, [Bson::Int32(0), Bson::Int32(1), Bson::Int32(2), Bson::Int32(3)]);
        // The server answers in its own order; document 2 was deleted meanwhile.
        for i in [3, 1, 0] {
            frames.add(raw(doc! { "_id": i, "pad": "x".repeat(100) }));
        }
        frames.add(raw(doc! { "_id": 9 }));
        let docs = split(&frames.finish());
        assert_eq!(docs[0].get_array("docs").unwrap(), &vec![Bson::Int32(0), Bson::Int32(1)]);
        let stub = docs[0].get_array("stubs").unwrap()[0].as_document().unwrap().clone();
        assert_eq!(stub.get_i32("index").unwrap(), 3);
        assert!(stub.get_i64("size").unwrap() > 100);
        assert_eq!(docs[0].get_array("missing").unwrap(), &vec![Bson::Int32(2)]);
        assert_eq!(docs[1].get_i32("_id").unwrap(), 0);
        assert_eq!(docs[2].get_i32("_id").unwrap(), 1);
        assert_eq!(docs.len(), 3);
    }

    #[test]
    fn one_document_larger_than_the_budget_still_loads() {
        let ids = [id_of(doc! { "_id": "big" })];
        let (mut frames, _) = Frames::new(&ids, 10).unwrap();
        frames.add(raw(doc! { "_id": "big", "pad": "x".repeat(100) }));
        let docs = split(&frames.finish());
        assert_eq!(docs.len(), 2);
        assert!(docs[0].get_array("stubs").unwrap().is_empty());
    }

    #[test]
    fn compound_ids_match_by_their_exact_bytes() {
        let ids = [id_of(doc! { "_id": { "b": 1, "a": 2 } })];
        let (mut frames, values) = Frames::new(&ids, DOCUMENTS_BUDGET).unwrap();
        assert_eq!(values[0], Bson::Document(doc! { "b": 1, "a": 2 }));
        frames.add(raw(doc! { "_id": { "b": 1, "a": 2 }, "v": 1 }));
        let docs = split(&frames.finish());
        assert_eq!(docs[1].get_i32("v").unwrap(), 1);
        assert!(Frames::new(&vec![ids[0].clone(); MAX_IDS + 1], DOCUMENTS_BUDGET).is_err());
    }

    #[test]
    fn filters_the_aggregation_count_refuses_use_the_count_command() {
        assert!(!needs_count_command(&doc! {}));
        assert!(!needs_count_command(&doc! { "a": { "$gt": 1 }, "b": "$where" }));
        assert!(needs_count_command(&doc! { "$where": "true" }));
        assert!(needs_count_command(&doc! { "loc": { "$near": [0, 0] } }));
        assert!(needs_count_command(&doc! { "$or": [{ "a": 1 }, { "loc": { "$nearSphere": [0, 0] } }] }));
        assert!(needs_count_command(&doc! { "$and": [{ "$nor": [{ "$where": "false" }] }] }));
    }

    #[test]
    fn requests_arrive_as_the_documents_tab_sends_them() {
        use crate::core::document::{CountRequest, FindRequest};
        let filter = pack(&raw(doc! { "a": 1 })).0;
        let find: FindRequest = serde_json::from_value(serde_json::json!({
            "db": "shop", "collection": "orders", "filter": filter, "sort": null, "projection": null, "pageSize": 50,
            "after": null, "skip": 100, "allowDiskUse": false, "queryId": "6f1c2a8e-3b4d-4e5f-8a9b-0c1d2e3f4a5b",
        }))
        .unwrap();
        assert_eq!((find.page_size, find.skip, unpack(&find.filter, "filter").unwrap()), (50, Some(100), doc! { "a": 1 }));
        let typo = serde_json::json!({ "db": "shop", "collection": "orders", "filter": filter, "pagesize": 50, "allowDiskUse": false, "queryId": uuid::Uuid::nil() });
        assert!(serde_json::from_value::<FindRequest>(typo).is_err());
        let count: CountRequest = serde_json::from_value(serde_json::json!({
            "db": "shop", "collection": "orders", "filter": filter, "capped": true, "queryId": uuid::Uuid::nil(),
        }))
        .unwrap();
        assert!(count.capped);
        let row = view_row(&raw(doc! { "_id": 1, "n": "x" }));
        let sent = serde_json::to_value(&row).unwrap();
        assert_eq!(sent["fields"][1], serde_json::json!({ "name": "n", "kind": "String", "text": "x", "children": null }));
        assert!(sent["id"].is_string() && sent.get("omitted").is_some());
    }
}
