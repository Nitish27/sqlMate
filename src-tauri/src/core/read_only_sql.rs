//! The check that Safe mode makes before a statement reaches the database.
//!
//! The database refuses writes as well. This check gives a clear message first, and stops what a
//! read-only transaction would let through, such as writing a file or taking locks.

/// SQL with comments and quoted text blanked out, so that only real SQL is inspected.
///
/// Engines disagree on where some comments and strings end. Where they could, the SQL is returned
/// as it is: then a word inside a string can refuse a harmless query, but a harmful one cannot hide.
fn visible_sql(sql: &str) -> Result<String, String> {
    let bytes = sql.as_bytes();
    let ambiguous = || Ok(sql.to_string());
    if sql.contains('\\') {
        return ambiguous();
    }
    let mut visible = Vec::with_capacity(bytes.len());
    let mut brackets = 0_u32;
    let mut at = 0;
    while at < bytes.len() {
        let rest = &bytes[at..];
        let next = rest.get(1).copied();
        match rest[0] {
            b'\'' | b'"' | b'`' if brackets > 0 => return ambiguous(),
            quote @ (b'\'' | b'"' | b'`') => {
                let end = rest[1..].iter().position(|byte| *byte == quote);
                let Some(end) = end else {
                    return Err("A quote in this SQL is never closed".to_string());
                };
                visible.extend_from_slice(b" ? ");
                at += end + 2;
                continue;
            }
            // Only MySQL needs a space after the dashes.
            b'-' if next == Some(b'-') => {
                if rest.get(2).is_some_and(|byte| !byte.is_ascii_whitespace()) {
                    return ambiguous();
                }
                at += rest.iter().position(|byte| *byte == b'\n').unwrap_or(rest.len());
                continue;
            }
            b'/' if next == Some(b'*') => {
                let end = rest[2..].windows(2).position(|pair| pair == b"*/");
                let Some(end) = end else {
                    return Err("A comment in this SQL is never closed".to_string());
                };
                let comment = &rest[2..end + 2];
                // MySQL runs /*! ... */, and PostgreSQL nests comments.
                if comment.starts_with(b"!") || comment.starts_with(b"+") || comment.starts_with(b"M!")
                    || comment.windows(2).any(|pair| pair == b"/*") || comment.ends_with(b"/")
                {
                    return ambiguous();
                }
                visible.push(b' ');
                at += end + 4;
                continue;
            }
            // A MySQL comment, or a PostgreSQL operator or dollar-quoted string.
            b'#' => return ambiguous(),
            b'$' if next.is_none_or(|byte| !byte.is_ascii_digit()) => return ambiguous(),
            b'[' => brackets += 1,
            b']' => brackets = brackets.saturating_sub(1),
            _ => {}
        }
        visible.push(rest[0]);
        at += 1;
    }
    Ok(String::from_utf8_lossy(&visible).into_owned())
}

pub fn validate_read_only_sql(sql: &str) -> Result<(), String> {
    let visible = visible_sql(sql)?;
    let trimmed = visible.trim();
    let statement = trimmed.strip_suffix(';').unwrap_or(trimmed).trim();
    if statement.contains(';') {
        return Err("Read-only mode runs one SELECT statement at a time".to_string());
    }

    let words: Vec<String> = statement
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_uppercase)
        .collect();
    let first = words.first().map_or("", String::as_str);
    let starts_with_word = statement.get(..first.len()).is_some_and(|start| start.eq_ignore_ascii_case(first));
    if !matches!(first, "SELECT" | "WITH") || !starts_with_word {
        return Err("Read-only mode allows only a single SELECT statement".to_string());
    }
    let writes = first == "WITH"
        && words.iter().any(|word| {
            matches!(word.as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "TRUNCATE")
        });
    let locks = words.windows(2).any(|pair| {
        matches!(
            (pair[0].as_str(), pair[1].as_str()),
            ("FOR", "UPDATE" | "SHARE" | "NO" | "KEY") | ("LOCK", "IN")
        )
    });
    let files = words
        .iter()
        .any(|word| matches!(word.as_str(), "INTO" | "OUTFILE" | "DUMPFILE" | "LOAD_FILE"));
    if writes || locks || files {
        return Err("Read-only mode blocks SELECT statements with write or lock side effects".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_read_only_sql;

    #[test]
    fn accepts_single_reads() {
        for sql in [
            "SELECT id FROM users WHERE id = 1;",
            "select count(*) from users",
            "SELECT 'a; DELETE FROM t' AS note, \"into\" FROM users",
            "-- newest first\nSELECT * FROM users; -- done; really",
            "/* for update */ SELECT substring(name from 1 for 2) FROM users",
            "WITH recent AS (SELECT * FROM users) SELECT * FROM recent",
            "SELECT * FROM users WHERE id = $1 AND name = 'it''s'",
            "SELECT tags[1] FROM users WHERE name = 'x; y'",
        ] {
            assert_eq!(validate_read_only_sql(sql), Ok(()), "{sql}");
        }
    }

    #[test]
    fn rejects_writes_and_ambiguous_statements() {
        for sql in [
            "DELETE FROM users",
            "WITH deleted AS (DELETE FROM users RETURNING *) SELECT * FROM deleted",
            "WITH a AS (SELECT 1) UPDATE users SET id = 1",
            "SELECT * FROM users; DELETE FROM users",
            "SELECT * FROM users INTO OUTFILE '/tmp/users'",
            "SELECT * INTO copy FROM users",
            "SELECT * FROM users FOR UPDATE",
            "SELECT * FROM users FOR NO KEY UPDATE",
            "SELECT * FROM users LOCK IN SHARE MODE",
            "SELECT 'open",
            "SELECT 1 /* open",
            "(SELECT 1)",
            "",
            ";",
        ] {
            assert!(validate_read_only_sql(sql).is_err(), "{sql}");
        }
    }

    #[test]
    fn a_write_cannot_hide_where_engines_read_quotes_and_comments_differently() {
        for sql in [
            // MySQL ends this string at the second quote.
            r"SELECT 'a\' , ' INTO OUTFILE 'x'",
            // PostgreSQL: dollar quotes, nested comments, comments without a space.
            "SELECT $$'$$; COMMIT; DELETE FROM t; --'",
            "SELECT $a$'$a$; DELETE FROM t; --'",
            "SELECT 1 /* /* */ ' */ ; DELETE FROM t; --'",
            "SELECT 1 --'\n; DELETE FROM t --'",
            // MySQL: a # comment, and comments that run.
            "SELECT 1 # '\n ; DELETE FROM t -- '",
            "SELECT 1 /*! INTO OUTFILE 'x' */",
            "SELECT 1 /*M! INTO OUTFILE 'x' */",
            // SQLite and SQL Server: names in brackets.
            "SELECT [a'] FROM t; DELETE FROM t; -- '",
        ] {
            assert!(validate_read_only_sql(sql).is_err(), "{sql}");
        }
    }
}
