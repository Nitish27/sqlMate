//! BSON values as mongosh would write them, for reviews: `ObjectId("…")`, `Long("…")`, `Int32(3)`.
//! The interface prints the same text (`shellText` in `bsonView.ts`); both are checked against
//! `tests/fixtures/mongo-shell.json`.
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use mongodb::bson::spec::BinarySubtype;
use mongodb::bson::{Bson, Document};

/// The largest date JavaScript can hold, in milliseconds from 1970 either way.
const JS_DATE_LIMIT: i64 = 8_640_000_000_000_000;

pub fn quote(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// A name JavaScript accepts unquoted as a key: `[A-Za-z_$][A-Za-z0-9_$]*`.
fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|first| first.is_ascii_alphabetic() || first == '_' || first == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

pub fn field_name(name: &str) -> String {
    if is_identifier(name) {
        name.to_string()
    } else {
        quote(name)
    }
}

/// Shortest digits that read back as the same Double; an exponent only where JavaScript uses one.
pub fn double_text(value: f64) -> String {
    if value.is_nan() {
        "NaN".into()
    } else if value.is_infinite() {
        if value > 0.0 { "Infinity" } else { "-Infinity" }.into()
    } else if value != 0.0 && (value.abs() >= 1e21 || value.abs() < 1e-6) {
        format!("{value:e}").replacen('e', if value.abs() >= 1.0 { "e+" } else { "e" }, 1)
    } else if value == 0.0 {
        // `-0` is written by `Double(-0)` below; Rust's text for it is "-0".
        "0".into()
    } else {
        value.to_string()
    }
}

/// Integer-valued Doubles say so, since a bare `2` would read back as another type.
fn shell_double(value: f64) -> String {
    if value == 0.0 && value.is_sign_negative() {
        "Double(-0)".into()
    } else if value.is_finite() && value.fract() == 0.0 {
        format!("Double({})", double_text(value))
    } else {
        double_text(value)
    }
}

/// Year, month and day of a day count from 1970-01-01 (proleptic Gregorian), as in
/// Howard Hinnant's `civil_from_days`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The date as JavaScript's `toISOString` writes it; None past JavaScript's range ("Invalid Date").
pub fn iso_date(millis: i64) -> Option<String> {
    if !(-JS_DATE_LIMIT..=JS_DATE_LIMIT).contains(&millis) {
        return None;
    }
    let (year, month, day) = civil_from_days(millis.div_euclid(86_400_000));
    let of_day = millis.rem_euclid(86_400_000);
    let (hours, minutes, seconds, ms) = (of_day / 3_600_000, of_day / 60_000 % 60, of_day / 1_000 % 60, of_day % 1_000);
    let year = match year {
        0..=9999 => format!("{year:04}"),
        _ if year < 0 => format!("-{:06}", -year),
        _ => format!("+{year:06}"),
    };
    Some(format!("{year}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}.{ms:03}Z"))
}

fn uuid_text(bytes: &[u8]) -> String {
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("UUID(\"{}-{}-{}-{}-{}\")", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// A regular expression literal where JavaScript can write one; `BSONRegExp(...)` for other flags or line breaks.
fn regex_text(pattern: &str, options: &str) -> String {
    if options.chars().all(|c| "imsu".contains(c)) && !pattern.contains(['\n', '\r']) {
        let mut escaped = String::with_capacity(pattern.len());
        let mut chars = pattern.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    escaped.push('\\');
                    if let Some(next) = chars.next() {
                        escaped.push(next);
                    }
                }
                '/' => escaped.push_str("\\/"),
                other => escaped.push(other),
            }
        }
        let shown = if escaped.is_empty() { "(?:)".to_string() } else { escaped };
        return format!("/{shown}/{options}");
    }
    format!("BSONRegExp({}, {})", quote(pattern), quote(options))
}

/// `{$ref, $id}` with an optional `$db`, and nothing else: mongosh's `DBRef(...)` gives it back as it was.
fn db_ref(doc: &Document) -> Option<(&str, &Bson, Option<&str>)> {
    let collection = doc.get_str("$ref").ok()?;
    let id = doc.get("$id").filter(|id| !matches!(id, Bson::Null))?;
    let db = match doc.get("$db") {
        None => None,
        Some(Bson::String(db)) => Some(db.as_str()),
        Some(_) => return None,
    };
    let allowed = 2 + usize::from(db.is_some());
    (doc.len() == allowed && !collection.contains('.')).then_some((collection, id, db))
}

/// Items of a document or array, each already printed, joined on one line or one per line.
fn block(open: &str, close: &str, items: Vec<String>, indent: usize, depth: usize) -> String {
    if items.is_empty() {
        return format!("{open}{close}");
    }
    if indent == 0 {
        return if open == "[" { format!("[{}]", items.join(", ")) } else { format!("{open} {} {close}", items.join(", ")) };
    }
    let inner = " ".repeat(indent * (depth + 1));
    let lines: Vec<String> = items.into_iter().map(|item| format!("{inner}{item}")).collect();
    format!("{open}\n{}\n{}{close}", lines.join(",\n"), " ".repeat(indent * depth))
}

fn document_text(doc: &Document, indent: usize, depth: usize) -> String {
    if let Some((collection, id, db)) = db_ref(doc) {
        let mut args = vec![quote(collection), text(id, indent, depth)];
        args.extend(db.map(quote));
        return format!("DBRef({})", args.join(", "));
    }
    let items = doc.iter().map(|(name, value)| format!("{}: {}", field_name(name), text(value, indent, depth + 1))).collect();
    block("{", "}", items, indent, depth)
}

fn text(value: &Bson, indent: usize, depth: usize) -> String {
    match value {
        Bson::Null => "null".into(),
        Bson::Undefined => "undefined".into(),
        Bson::String(text) => quote(text),
        Bson::Boolean(value) => value.to_string(),
        Bson::Double(value) => shell_double(*value),
        Bson::Int32(value) => format!("Int32({value})"),
        Bson::Int64(value) => format!("Long(\"{value}\")"),
        Bson::Decimal128(value) => format!("Decimal128(\"{value}\")"),
        Bson::DateTime(date) => match iso_date(date.timestamp_millis()) {
            Some(iso) => format!("ISODate(\"{iso}\")"),
            None => "ISODate(\"Invalid Date\")".into(),
        },
        Bson::ObjectId(id) => format!("ObjectId(\"{}\")", id.to_hex()),
        Bson::Binary(binary) if binary.subtype == BinarySubtype::Uuid && binary.bytes.len() == 16 => uuid_text(&binary.bytes),
        Bson::Binary(binary) => format!("BinData({}, \"{}\")", u8::from(binary.subtype), BASE64.encode(&binary.bytes)),
        Bson::Timestamp(ts) => format!("Timestamp({{ t: {}, i: {} }})", ts.time, ts.increment),
        Bson::RegularExpression(regex) => regex_text(regex.pattern.as_str(), regex.options.as_str()),
        Bson::MinKey => "MinKey()".into(),
        Bson::MaxKey => "MaxKey()".into(),
        Bson::Symbol(symbol) => format!("BSONSymbol({})", quote(symbol)),
        Bson::JavaScriptCode(code) => format!("Code({})", quote(code)),
        Bson::JavaScriptCodeWithScope(code) => format!("Code({}, {})", quote(&code.code), document_text(&code.scope, indent, depth)),
        Bson::DbPointer(_) => db_pointer_text(value),
        Bson::Array(items) => block("[", "]", items.iter().map(|item| text(item, indent, depth + 1)).collect(), indent, depth),
        Bson::Document(doc) => document_text(doc, indent, depth),
    }
}

/// The interface reads a DBPointer as a DBRef to its namespace, as js-bson does.
fn db_pointer_text(value: &Bson) -> String {
    let ejson = value.clone().into_canonical_extjson();
    let pointer = &ejson["$dbPointer"];
    let namespace = pointer["$ref"].as_str().unwrap_or_default();
    let id = pointer["$id"]["$oid"].as_str().unwrap_or_default();
    match namespace.split('.').collect::<Vec<_>>().as_slice() {
        [db, collection] => format!("DBRef({}, ObjectId(\"{id}\"), {})", quote(collection), quote(db)),
        _ => format!("DBRef({}, ObjectId(\"{id}\"))", quote(namespace)),
    }
}

/// A value as mongosh would write it. `indent` 0 keeps it on one line.
pub fn shell_text(value: &Bson, indent: usize) -> String {
    text(value, indent, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::{doc, oid::ObjectId, DateTime};
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Case {
        /// Read by `Bson`'s own deserializer, which takes keys in the file's order.
        ejson: Bson,
        shell: String,
    }

    fn fixture() -> Vec<(Bson, String)> {
        let cases: Vec<Case> = serde_json::from_str(include_str!("../../tests/fixtures/mongo-shell.json")).expect("fixture parses");
        cases.into_iter().map(|case| (case.ejson, case.shell)).collect()
    }

    #[test]
    fn every_value_prints_as_the_shared_fixture_says() {
        let cases = fixture();
        assert!(cases.len() >= 33);
        for (value, shell) in cases {
            assert_eq!(shell_text(&value, 0), shell, "{value:?}");
        }
    }

    #[test]
    fn the_fixture_is_read_as_typed_values_in_file_order() {
        let cases = fixture();
        let kinds: Vec<&str> = cases.iter().take(13).map(|(value, _)| match value {
            Bson::Int32(_) => "int",
            Bson::Int64(_) => "long",
            Bson::Double(_) => "double",
            Bson::Decimal128(_) => "decimal",
            _ => "other",
        }).collect();
        assert_eq!(kinds, ["int", "int", "long", "long", "double", "double", "double", "double", "double", "double", "double", "double", "decimal"]);
        let keyed = cases.iter().find(|(_, shell)| shell.starts_with("{ \"a.b\"")).expect("dotted keys case");
        let Bson::Document(doc) = &keyed.0 else { panic!("a document") };
        assert_eq!(doc.keys().collect::<Vec<_>>(), ["a.b", "x y"]);
    }

    #[test]
    fn documents_print_over_several_lines_when_indented() {
        let value = Bson::Document(doc! { "a": 1, "b": [true, { "c": Bson::Null }], "d": {} });
        assert_eq!(shell_text(&value, 2), "{\n  a: Int32(1),\n  b: [\n    true,\n    {\n      c: null\n    }\n  ],\n  d: {}\n}");
    }

    #[test]
    fn dates_read_as_javascript_writes_them_before_1970_and_after_9999() {
        assert_eq!(iso_date(-1).as_deref(), Some("1969-12-31T23:59:59.999Z"));
        assert_eq!(iso_date(-62_198_755_200_000).as_deref(), Some("-000001-01-01T00:00:00.000Z"));
        assert_eq!(iso_date(-62_167_219_200_000).as_deref(), Some("0000-01-01T00:00:00.000Z"));
        assert_eq!(iso_date(253_402_300_800_000).as_deref(), Some("+010000-01-01T00:00:00.000Z"));
        assert_eq!(iso_date(JS_DATE_LIMIT).as_deref(), Some("+275760-09-13T00:00:00.000Z"));
        assert_eq!(iso_date(-JS_DATE_LIMIT).as_deref(), Some("-271821-04-20T00:00:00.000Z"));
        assert_eq!(iso_date(JS_DATE_LIMIT + 1), None);
        assert_eq!(shell_text(&Bson::DateTime(DateTime::from_millis(i64::MAX)), 0), "ISODate(\"Invalid Date\")");
    }

    #[test]
    fn a_dbref_prints_as_one_only_when_mongosh_would_give_it_back_whole() {
        let id = ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap();
        let print = |doc: Document| shell_text(&Bson::Document(doc), 0);
        assert_eq!(print(doc! { "$id": id, "$ref": "users" }), r#"DBRef("users", ObjectId("65a1b2c3d4e5f60718293a4b"))"#);
        assert_eq!(print(doc! { "$ref": "users", "$id": 1, "$db": "app" }), r#"DBRef("users", Int32(1), "app")"#);
        assert_eq!(print(doc! { "$ref": "users", "$id": 1, "note": "x" }), r#"{ $ref: "users", $id: Int32(1), note: "x" }"#);
        assert_eq!(print(doc! { "$ref": "app.users", "$id": 1 }), r#"{ $ref: "app.users", $id: Int32(1) }"#);
        assert_eq!(print(doc! { "$ref": "users", "$id": Bson::Null }), r#"{ $ref: "users", $id: null }"#);
    }

    #[test]
    fn names_are_quoted_unless_javascript_takes_them_bare() {
        let value = Bson::Document(doc! { "plain_1": 1, "$set": 2, "1a": 3, "": 4, "é": 5, "a-b": 6 });
        assert_eq!(shell_text(&value, 0), r#"{ plain_1: Int32(1), $set: Int32(2), "1a": Int32(3), "": Int32(4), "é": Int32(5), "a-b": Int32(6) }"#);
    }
}
