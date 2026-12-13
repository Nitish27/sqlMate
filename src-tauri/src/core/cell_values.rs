//! Converts database cells to the JSON values shown in the grid.
//!
//! Two rules keep the grid trustworthy:
//! - JavaScript numbers are doubles, so integers beyond 2^53 travel as strings.
//! - A value that cannot be decoded is labelled `Binary/Complex (type)`, which the
//!   grid and `row_commit` treat as read-only. It is never shown as NULL or blank.
use serde_json::{Number, Value};
use sqlx::mysql::MySqlRow;
use sqlx::postgres::{PgRow, PgTypeKind, PgValueFormat};
use sqlx::sqlite::SqliteRow;
use sqlx::{Column, Row, TypeInfo, ValueRef};

pub const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

pub(super) fn signed(value: i64) -> Value {
    if value.unsigned_abs() > MAX_SAFE_INTEGER {
        Value::String(value.to_string())
    } else {
        Value::Number(value.into())
    }
}

pub(super) fn unsigned(value: u64) -> Value {
    if value > MAX_SAFE_INTEGER {
        Value::String(value.to_string())
    } else {
        Value::Number(value.into())
    }
}

pub(super) fn double(value: f64) -> Value {
    Number::from_f64(value).map(Value::Number).unwrap_or_else(|| {
        Value::String(
            if value.is_nan() {
                "NaN"
            } else if value > 0.0 {
                "Infinity"
            } else {
                "-Infinity"
            }
            .to_string(),
        )
    })
}

/// Widening 0.1f32 directly gives 0.10000000149011612. Its shortest text form gives 0.1.
pub(super) fn single(value: f32) -> Value {
    double(value.to_string().parse().unwrap_or(f64::from(value)))
}

pub(super) fn hex(bytes: &[u8]) -> Value {
    Value::String(format!(
        "0x{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}

pub(super) fn unreadable(type_name: &str) -> Value {
    Value::String(format!("Binary/Complex ({type_name})"))
}

fn mysql_is_boolean(type_name: &str, type_display: &str) -> bool {
    type_name == "bool"
        || type_name == "boolean"
        || (type_name == "tinyint" && type_display.to_uppercase().contains("TINYINT(1)"))
}

/// Decodes PostgreSQL's binary `numeric`, which has no digit limit, without losing digits.
fn postgres_numeric(bytes: &[u8]) -> Option<String> {
    let word = |index: usize| -> Option<i16> {
        let pair = bytes.get(index * 2..index * 2 + 2)?;
        Some(i16::from_be_bytes([pair[0], pair[1]]))
    };
    let digits = usize::try_from(word(0)?).ok()?;
    let weight = i32::from(word(1)?);
    let sign = word(2)? as u16;
    let scale = usize::try_from(word(3)?).ok()?;
    match sign {
        0x0000 | 0x4000 => {}
        0xC000 => return Some("NaN".into()),
        0xD000 => return Some("Infinity".into()),
        0xF000 => return Some("-Infinity".into()),
        _ => return None,
    }
    // Each stored digit is a base-10000 group; `weight` is the power of the first one.
    let group = |power: i32| -> Option<i16> {
        match usize::try_from(weight - power) {
            Ok(index) if index < digits => word(4 + index),
            _ => Some(0),
        }
    };
    let mut integer = String::new();
    for power in (0..=weight.max(0)).rev() {
        integer.push_str(&format!("{:04}", group(power)?));
    }
    let integer = integer.trim_start_matches('0');
    let mut fraction = String::new();
    let mut power = -1;
    while fraction.len() < scale {
        fraction.push_str(&format!("{:04}", group(power)?));
        power -= 1;
    }
    fraction.truncate(scale);
    Some(format!(
        "{}{}{}{}",
        if sign == 0x4000 { "-" } else { "" },
        if integer.is_empty() { "0" } else { integer },
        if scale > 0 { "." } else { "" },
        fraction
    ))
}

fn postgres_bits(bytes: &[u8]) -> Option<String> {
    let length = usize::try_from(i32::from_be_bytes(bytes.get(..4)?.try_into().ok()?)).ok()?;
    (0..length)
        .map(|bit| {
            let byte = bytes.get(4 + bit / 8)?;
            Some(if byte >> (7 - bit % 8) & 1 == 1 { '1' } else { '0' })
        })
        .collect()
}

/// `infinity` dates are stored as the extreme values, which chrono cannot represent.
fn postgres_infinite_date(bytes: &[u8]) -> Option<&'static str> {
    let (max, min) = match bytes.len() {
        4 => (bytes == i32::MAX.to_be_bytes(), bytes == i32::MIN.to_be_bytes()),
        8 => (bytes == i64::MAX.to_be_bytes(), bytes == i64::MIN.to_be_bytes()),
        _ => (false, false),
    };
    if max {
        Some("infinity")
    } else if min {
        Some("-infinity")
    } else {
        None
    }
}

fn postgres_cell(row: &PgRow, i: usize) -> Value {
    let Ok(raw) = row.try_get_raw(i) else {
        return unreadable("unknown");
    };
    if raw.is_null() {
        return Value::Null;
    }
    let type_info = raw.type_info().into_owned();
    let name = type_info.name().to_lowercase();
    let binary = raw.format() == PgValueFormat::Binary;
    // Simple queries return PostgreSQL's own text, a readable fallback for every type.
    let server_text = if binary { None } else { raw.as_str().ok().map(str::to_string) };
    let bytes = if binary { raw.as_bytes().ok() } else { None };

    let decoded = match name.as_str() {
        "bool" => row.try_get(i).ok().map(Value::Bool),
        "int2" => row.try_get::<i16, _>(i).ok().map(|n| signed(n.into())),
        "int4" => row.try_get::<i32, _>(i).ok().map(|n| signed(n.into())),
        "int8" => row.try_get::<i64, _>(i).ok().map(signed),
        "float4" => row.try_get::<f32, _>(i).ok().map(single),
        "float8" => row.try_get::<f64, _>(i).ok().map(double),
        "numeric" => bytes.and_then(postgres_numeric).map(Value::String),
        "bit" | "varbit" => bytes.and_then(postgres_bits).map(Value::String),
        "uuid" => row.try_get::<uuid::Uuid, _>(i).ok().map(|u| Value::String(u.to_string())),
        "json" | "jsonb" => row
            .try_get::<sqlx::types::Json<Value>, _>(i)
            .ok()
            .map(|json| Value::String(json.0.to_string())),
        "bytea" => row.try_get::<Vec<u8>, _>(i).ok().map(|bytes| hex(&bytes)),
        "timestamptz" | "timestamp" | "date"
            if bytes.and_then(postgres_infinite_date).is_some() =>
        {
            bytes.and_then(postgres_infinite_date).map(|text| Value::String(text.into()))
        }
        "timestamptz" => row
            .try_get::<chrono::DateTime<chrono::Utc>, _>(i)
            .ok()
            .map(|date| Value::String(date.to_rfc3339())),
        "timestamp" => row
            .try_get::<chrono::NaiveDateTime, _>(i)
            .ok()
            .map(|date| Value::String(date.format("%Y-%m-%d %H:%M:%S%.f").to_string())),
        "date" => row
            .try_get::<chrono::NaiveDate, _>(i)
            .ok()
            .map(|date| Value::String(date.to_string())),
        "time" => row
            .try_get::<chrono::NaiveTime, _>(i)
            .ok()
            .map(|time| Value::String(time.to_string())),
        _ if matches!(type_info.kind(), PgTypeKind::Enum(_)) => {
            row.try_get_unchecked(i).ok().map(Value::String)
        }
        _ => row.try_get(i).ok().map(Value::String),
    };
    decoded
        .or(server_text.map(Value::String))
        .unwrap_or_else(|| unreadable(&name))
}

fn mysql_cell(row: &MySqlRow, i: usize) -> Value {
    let Ok(raw) = row.try_get_raw(i) else {
        return unreadable("unknown");
    };
    if raw.is_null() {
        return Value::Null;
    }
    let type_info = raw.type_info().into_owned();
    let name = type_info.name().to_lowercase();
    let text = || row.try_get_unchecked::<String, _>(i).ok();

    let decoded = if mysql_is_boolean(&name, &type_info.to_string()) {
        // BOOLEAN is TINYINT(1), which can hold any value from -128 to 255.
        row.try_get::<i8, _>(i)
            .map(|n| signed(n.into()))
            .or_else(|_| row.try_get::<u8, _>(i).map(|n| unsigned(n.into())))
            .ok()
    } else if name.contains("int") || name == "year" || name == "bit" {
        row.try_get::<i64, _>(i)
            .map(signed)
            .or_else(|_| row.try_get::<u64, _>(i).map(unsigned))
            .ok()
    } else if name == "float" {
        // Reading FLOAT as f64 can panic in sqlx when the server sends four bytes.
        row.try_get::<f32, _>(i).ok().map(single)
    } else if name == "double" {
        row.try_get::<f64, _>(i).ok().map(double)
    } else if name == "decimal" || name == "json" {
        // Both protocols send these as text.
        text().map(Value::String)
    } else if name == "timestamp" {
        row.try_get::<chrono::DateTime<chrono::Utc>, _>(i)
            .ok()
            .map(|date| Value::String(date.to_rfc3339()))
    } else if name == "datetime" {
        row.try_get::<chrono::NaiveDateTime, _>(i)
            .ok()
            .map(|date| Value::String(date.format("%Y-%m-%d %H:%M:%S%.f").to_string()))
    } else if name == "date" {
        row.try_get::<chrono::NaiveDate, _>(i)
            .ok()
            .map(|date| Value::String(date.to_string()))
    } else if name == "time" {
        row.try_get::<chrono::NaiveTime, _>(i)
            .ok()
            .map(|time| Value::String(time.to_string()))
    } else if <String as sqlx::Type<sqlx::MySql>>::compatible(&type_info) {
        // `_bin` collations are text too, although the type is then named like a binary one.
        text().map(Value::String)
    } else if name.contains("blob") || name.contains("binary") {
        row.try_get::<Vec<u8>, _>(i).ok().map(|bytes| {
            match uuid::Uuid::from_slice(&bytes) {
                Ok(uuid) => Value::String(uuid.to_string()),
                Err(_) => hex(&bytes),
            }
        })
    } else {
        row.try_get(i).ok().map(Value::String)
    };
    decoded
        .or_else(|| {
            // Dates such as 0000-00-00 have no chrono value but are readable as text.
            text()
                .filter(|text| !text.is_empty() && !text.chars().any(char::is_control))
                .filter(|_| name.contains("date") || name.contains("time"))
                .map(Value::String)
        })
        .unwrap_or_else(|| unreadable(&name))
}

fn sqlite_cell(row: &SqliteRow, i: usize) -> Value {
    let Ok(raw) = row.try_get_raw(i) else {
        return unreadable("unknown");
    };
    if raw.is_null() {
        return Value::Null;
    }
    // SQLite types belong to values, not columns: an INTEGER column can hold text.
    let name = raw.type_info().name().to_lowercase();
    let decoded = match name.as_str() {
        "integer" => row.try_get_unchecked::<i64, _>(i).ok().map(|n| {
            let declared_boolean = row.column(i).type_info().name() == "BOOLEAN";
            match n {
                0 | 1 if declared_boolean => Value::Bool(n == 1),
                _ => signed(n),
            }
        }),
        "real" => row.try_get_unchecked::<f64, _>(i).ok().map(double),
        "text" => row.try_get_unchecked(i).ok().map(Value::String),
        "blob" => row.try_get_unchecked::<Vec<u8>, _>(i).ok().map(|bytes| hex(&bytes)),
        _ => None,
    };
    decoded.unwrap_or_else(|| unreadable(&name))
}

pub fn postgres_row(row: &PgRow) -> Vec<Value> {
    (0..row.len()).map(|i| postgres_cell(row, i)).collect()
}

pub fn mysql_row(row: &MySqlRow) -> Vec<Value> {
    (0..row.len()).map(|i| mysql_cell(row, i)).collect()
}

pub fn sqlite_row(row: &SqliteRow) -> Vec<Value> {
    (0..row.len()).map(|i| sqlite_cell(row, i)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn integers_javascript_would_round_become_strings() {
        assert_eq!(signed(9_007_199_254_740_991), json!(9_007_199_254_740_991_i64));
        assert_eq!(signed(9_007_199_254_740_992), json!("9007199254740992"));
        assert_eq!(signed(-9_007_199_254_740_992), json!("-9007199254740992"));
        assert_eq!(signed(i64::MIN), json!("-9223372036854775808"));
        assert_eq!(unsigned(u64::MAX), json!("18446744073709551615"));
    }

    #[test]
    fn recognizes_mariadb_boolean_types() {
        assert!(mysql_is_boolean("boolean", "BOOLEAN"));
        assert!(mysql_is_boolean("tinyint", "TINYINT(1)"));
        assert!(!mysql_is_boolean("tinyint", "TINYINT(4)"));
    }

    #[test]
    fn decodes_postgres_numeric_groups() {
        let encode = |words: &[i16]| words.iter().flat_map(|w| w.to_be_bytes()).collect::<Vec<_>>();
        for (words, text) in [
            (vec![0, 0, 0, 0], "0"),
            (vec![0, 0, 0, 2], "0.00"),
            (vec![2, 1, 0, 0, 1, 2], "10002"),
            (vec![1, 1, 0, 0, 5], "50000"),
            (vec![2, 0, 0x4000, 2, 12, 3400], "-12.34"),
            (vec![1, -2, 0, 8, 5], "0.00000005"),
            (vec![0, 0, 0xC000_u16 as i16, 0], "NaN"),
        ] {
            assert_eq!(postgres_numeric(&encode(&words)).as_deref(), Some(text));
        }
        assert_eq!(postgres_numeric(&[0, 1]), None);
    }
}
