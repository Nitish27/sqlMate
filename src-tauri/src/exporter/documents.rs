//! Documents written to a file as MongoDB's tools read them back: canonical Extended JSON, as one
//! array or one document per line (the `mongoexport` format), or CSV of chosen fields.

use crate::core::document::ExportFormat;
use crate::core::mongo_query::full_text;
use anyhow::{bail, Result};
use mongodb::bson::spec::BinarySubtype;
use mongodb::bson::{Bson, RawBsonRef, RawDocument};
use std::io::Write;

/// Canonical Extended JSON of one document, its fields in their order. serde_json sorts object
/// keys in this app, so only single values go through it; documents and arrays are written here.
pub fn canonical(doc: &RawDocument) -> Result<String> {
    let mut out = String::new();
    write_document(doc, &mut out)?;
    Ok(out)
}

fn write_document(doc: &RawDocument, out: &mut String) -> Result<()> {
    out.push('{');
    for (index, element) in doc.iter().enumerate() {
        let (name, value) = element?;
        if index > 0 {
            out.push(',');
        }
        out.push_str(&serde_json::to_string(name.as_str())?);
        out.push(':');
        write_value(value, out)?;
    }
    out.push('}');
    Ok(())
}

fn write_value(value: RawBsonRef, out: &mut String) -> Result<()> {
    match value {
        RawBsonRef::Document(doc) => write_document(doc, out),
        RawBsonRef::Array(array) => {
            out.push('[');
            for (index, item) in array.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(item?, out)?;
            }
            out.push(']');
            Ok(())
        }
        RawBsonRef::JavaScriptCodeWithScope(code) => {
            out.push_str("{\"$code\":");
            out.push_str(&serde_json::to_string(code.code)?);
            out.push_str(",\"$scope\":");
            write_document(code.scope, out)?;
            out.push('}');
            Ok(())
        }
        // A single value's wrapper, such as {"$numberInt": "1"}, has no field order to keep.
        other => {
            out.push_str(&serde_json::to_string(&Bson::try_from(other)?.into_canonical_extjson())?);
            Ok(())
        }
    }
}

/// One CSV cell: the text the grid shows, not cut, or Extended JSON for objects, arrays and the
/// values the grid only describes ("3 bytes", "DBPointer").
pub fn cell_text(value: RawBsonRef) -> Result<String> {
    match value {
        RawBsonRef::Document(_) | RawBsonRef::Array(_) | RawBsonRef::DbPointer(_) => {
            let mut out = String::new();
            write_value(value, &mut out)?;
            Ok(out)
        }
        RawBsonRef::Binary(binary) if binary.subtype != BinarySubtype::Uuid => {
            let mut out = String::new();
            write_value(value, &mut out)?;
            Ok(out)
        }
        other => Ok(full_text(&other)),
    }
}

/// The cell for a field path; empty when the document has nothing there.
fn field_text(doc: &RawDocument, path: &[String]) -> Result<String> {
    let Some((first, rest)) = path.split_first() else {
        return Ok(String::new());
    };
    let Some(mut value) = doc.get(first)? else {
        return Ok(String::new());
    };
    for name in rest {
        let RawBsonRef::Document(inner) = value else {
            return Ok(String::new());
        };
        let Some(next) = inner.get(name)? else {
            return Ok(String::new());
        };
        value = next;
    }
    cell_text(value)
}

enum Output<W: Write> {
    Json(W),
    Lines(W),
    Csv { csv: Box<csv::Writer<W>>, fields: Vec<Vec<String>> },
}

/// Writes documents one at a time, so an export never holds more than one in memory.
pub struct DocumentWriter<W: Write> {
    output: Output<W>,
    written: u64,
}

impl<W: Write> DocumentWriter<W> {
    pub fn new(format: ExportFormat, fields: &[Vec<String>], mut out: W) -> Result<Self> {
        let output = match format {
            ExportFormat::Json => {
                out.write_all(b"[")?;
                Output::Json(out)
            }
            ExportFormat::JsonLines => Output::Lines(out),
            ExportFormat::Csv => {
                if fields.is_empty() {
                    bail!("Choose at least one field for the CSV file.");
                }
                let mut csv = csv::Writer::from_writer(out);
                csv.write_record(fields.iter().map(|path| path.join(".")))?;
                Output::Csv { csv: Box::new(csv), fields: fields.to_vec() }
            }
        };
        Ok(Self { output, written: 0 })
    }

    pub fn write(&mut self, doc: &RawDocument) -> Result<()> {
        match &mut self.output {
            Output::Json(out) => {
                out.write_all(if self.written == 0 { b"\n" } else { b",\n" })?;
                out.write_all(canonical(doc)?.as_bytes())?;
            }
            Output::Lines(out) => {
                out.write_all(canonical(doc)?.as_bytes())?;
                out.write_all(b"\n")?;
            }
            Output::Csv { csv, fields } => {
                let record = fields.iter().map(|path| field_text(doc, path)).collect::<Result<Vec<_>>>()?;
                csv.write_record(&record)?;
            }
        }
        self.written += 1;
        Ok(())
    }

    /// Ends the file and says how many documents it holds.
    pub fn finish(self) -> Result<u64> {
        match self.output {
            Output::Json(mut out) => {
                out.write_all(if self.written == 0 { b"]\n" } else { b"\n]\n" })?;
                out.flush()?;
            }
            Output::Lines(mut out) => out.flush()?,
            Output::Csv { mut csv, .. } => csv.flush()?,
        }
        Ok(self.written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::oid::ObjectId;
    use mongodb::bson::spec::BinarySubtype;
    use mongodb::bson::{doc, Binary, Bson, DateTime, RawDocumentBuf};

    fn raw(doc: mongodb::bson::Document) -> RawDocumentBuf {
        RawDocumentBuf::try_from(&doc).unwrap()
    }

    fn written(format: ExportFormat, fields: &[&[&str]], docs: &[mongodb::bson::Document]) -> (String, u64) {
        let fields: Vec<Vec<String>> = fields.iter().map(|path| path.iter().map(|name| name.to_string()).collect()).collect();
        let mut out = Vec::new();
        let mut writer = DocumentWriter::new(format, &fields, &mut out).unwrap();
        for doc in docs {
            writer.write(&raw(doc.clone())).unwrap();
        }
        let count = writer.finish().unwrap();
        (String::from_utf8(out).unwrap(), count)
    }

    #[test]
    fn canonical_json_keeps_the_field_order_and_every_type() {
        let id = ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap();
        let doc = doc! { "z": 1, "a": { "y": 2_i64, "b": 1.5 }, "list": [true, Bson::Null, "x"], "when": DateTime::from_millis(0), "_id": id };
        assert_eq!(
            canonical(&raw(doc)).unwrap(),
            concat!(
                r#"{"z":{"$numberInt":"1"},"a":{"y":{"$numberLong":"2"},"b":{"$numberDouble":"1.5"}},"#,
                r#""list":[true,null,"x"],"when":{"$date":{"$numberLong":"0"}},"_id":{"$oid":"65a1b2c3d4e5f60718293a4b"}}"#
            )
        );
        // Names and strings are escaped as JSON; the scope of code with scope keeps its order too.
        let code = Bson::JavaScriptCodeWithScope(mongodb::bson::JavaScriptCodeWithScope { code: "f()".into(), scope: doc! { "q": 1, "p": 2 } });
        assert_eq!(canonical(&raw(doc! { "a\"b": "line\nbreak", "c": code })).unwrap(),
            r#"{"a\"b":"line\nbreak","c":{"$code":"f()","$scope":{"q":{"$numberInt":"1"},"p":{"$numberInt":"2"}}}}"#);
    }

    #[test]
    fn json_is_one_array_and_json_lines_one_document_per_line() {
        let docs = [doc! { "n": 1 }, doc! { "n": 2 }];
        assert_eq!(written(ExportFormat::Json, &[], &docs), ("[\n{\"n\":{\"$numberInt\":\"1\"}},\n{\"n\":{\"$numberInt\":\"2\"}}\n]\n".into(), 2));
        assert_eq!(written(ExportFormat::JsonLines, &[], &docs), ("{\"n\":{\"$numberInt\":\"1\"}}\n{\"n\":{\"$numberInt\":\"2\"}}\n".into(), 2));
        assert_eq!(written(ExportFormat::Json, &[], &[]), ("[]\n".into(), 0));
        assert_eq!(written(ExportFormat::JsonLines, &[], &[]), (String::new(), 0));
    }

    #[test]
    fn csv_writes_the_chosen_fields_with_rfc_4180_quoting() {
        let long = "x".repeat(300);
        let docs = [
            doc! { "name": "Smith, \"Jo\"\nJr", "tags": ["a", "b"], "address": { "city": "Pune" }, "n": 5, "long": &long },
            doc! { "name": "Lee", "n": 2.5 },
        ];
        let fields: &[&[&str]] = &[&["name"], &["tags"], &["address", "city"], &["n"], &["missing"], &["long"]];
        let (text, count) = written(ExportFormat::Csv, fields, &docs);
        assert_eq!(count, 2);
        let expected = format!(
            "name,tags,address.city,n,missing,long\n\"Smith, \"\"Jo\"\"\nJr\",\"[\"\"a\"\",\"\"b\"\"]\",Pune,5,,{long}\nLee,,,2.5,,\n"
        );
        assert_eq!(text, expected, "objects and arrays are Extended JSON text, long text is not cut, missing fields are empty");
    }

    #[test]
    fn csv_cells_are_the_grid_text_or_extended_json_where_the_grid_only_describes_the_value() {
        let uuid = uuid::Uuid::parse_str("0f8fad5b-d9cb-469f-a165-70867728950e").unwrap();
        let doc = raw(doc! {
            "id": ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap(),
            "when": DateTime::from_millis(1_700_000_000_123),
            "uuid": Binary { subtype: BinarySubtype::Uuid, bytes: uuid.as_bytes().to_vec() },
            "bytes": Binary { subtype: BinarySubtype::Generic, bytes: vec![1, 2, 3] },
            "flag": false, "nothing": Bson::Null,
        });
        let cells: Vec<String> = doc.iter().map(|element| cell_text(element.unwrap().1).unwrap()).collect();
        assert_eq!(cells, [
            "65a1b2c3d4e5f60718293a4b",
            "2023-11-14T22:13:20.123Z",
            "0f8fad5b-d9cb-469f-a165-70867728950e",
            r#"{"$binary":{"base64":"AQID","subType":"00"}}"#,
            "false",
            "null",
        ]);
    }

    #[test]
    fn csv_needs_at_least_one_field() {
        let error = DocumentWriter::new(ExportFormat::Csv, &[], Vec::new()).err().unwrap();
        assert_eq!(error.to_string(), "Choose at least one field for the CSV file.");
    }
}
