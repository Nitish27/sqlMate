//! Splits a SQL file into statements the way each database's own client does.
//!
//! A missed quote, comment or `COPY` block would run row data as SQL, so anything left
//! open at the end of the file is an error and is never executed.
use anyhow::{anyhow, bail, Result};
use std::io::BufRead;

use crate::core::dialect::Dialect;

#[derive(Debug, PartialEq)]
pub struct Statement {
    pub sql: String,
    /// Line where the statement starts.
    pub line: u64,
    /// Its first few keywords, in lower case.
    pub words: Vec<String>,
    /// `COPY ... FROM stdin`: its rows follow and must be read with `copy_row`.
    pub copies_rows: bool,
}

enum Mode {
    Normal,
    Quoted { close: u8, backslash: bool, start: usize, line: u64 },
    Comment { depth: u32, line: u64 },
    Dollar { tag: Vec<u8>, line: u64 },
}

struct Builder {
    mode: Mode,
    sql: Vec<u8>,
    line: u64,
    has_content: bool,
    words: Vec<String>,
    last_word: String,
    last_word_end: usize,
    copies_rows: bool,
    /// PostgreSQL: open parentheses, and BEGIN or CASE blocks in a routine body.
    parens: u32,
    blocks: u32,
    /// SQLite: a trigger ends at `; END;`. Holds how much of that has been seen.
    trigger: bool,
    trigger_tail: u8,
}

impl Builder {
    fn new() -> Self {
        Self {
            mode: Mode::Normal,
            sql: Vec::new(),
            line: 0,
            has_content: false,
            words: Vec::new(),
            last_word: String::new(),
            last_word_end: 0,
            copies_rows: false,
            parens: 0,
            blocks: 0,
            trigger: false,
            trigger_tail: 0,
        }
    }

    fn content(&mut self, line: u64) {
        if !self.has_content {
            self.has_content = true;
            self.line = line;
        }
        self.trigger_tail = 0;
    }

    fn word(&mut self, word: String, dialect: Dialect) {
        if self.words.len() < 4 {
            self.words.push(word.clone());
        }
        let words: Vec<&str> = self.words.iter().map(String::as_str).collect();
        match dialect {
            Dialect::Postgres => {
                let routine = matches!(
                    words.as_slice(),
                    ["create", "function" | "procedure", ..]
                        | ["create", "or", "replace", "function" | "procedure"]
                );
                if routine && self.parens == 0 {
                    match word.as_str() {
                        "begin" => self.blocks += 1,
                        "case" if self.blocks > 0 => self.blocks += 1,
                        "end" => self.blocks = self.blocks.saturating_sub(1),
                        _ => {}
                    }
                }
                if words[0] == "copy" && self.last_word == "from" && word == "stdin" {
                    self.copies_rows = true;
                }
            }
            Dialect::Sqlite => {
                self.trigger |= matches!(
                    words.as_slice(),
                    ["create", "trigger", ..] | ["create", "temp" | "temporary", "trigger", ..]
                );
            }
            Dialect::MySql | Dialect::DuckDb => {}
        }
        self.last_word = word;
        self.last_word_end = self.sql.len();
    }

    fn ends_at_semicolon(&self, dialect: Dialect) -> bool {
        match dialect {
            Dialect::Postgres => self.parens == 0 && self.blocks == 0,
            Dialect::Sqlite => !self.trigger || self.trigger_tail == 2,
            Dialect::MySql | Dialect::DuckDb => true,
        }
    }

    fn finish(self) -> Result<Statement> {
        let line = self.line;
        Ok(Statement {
            sql: String::from_utf8(self.sql)
                .map_err(|_| anyhow!("Line {line}: the file is not UTF-8 text"))?
                .trim()
                .to_string(),
            line,
            words: self.words,
            copies_rows: self.copies_rows,
        })
    }
}

pub struct SqlReader<R: BufRead> {
    reader: R,
    dialect: Dialect,
    delimiter: Vec<u8>,
    line: Vec<u8>,
    position: usize,
    line_number: u64,
    pub bytes_read: u64,
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// `$tag$` at the start of the input, including both dollar signs.
fn dollar_tag(input: &[u8]) -> Option<&[u8]> {
    let length = input[1..].iter().position(|byte| !is_word(*byte))?;
    let valid = input[1 + length] == b'$' && !input[1].is_ascii_digit();
    valid.then(|| &input[..length + 2])
}

impl<R: BufRead> SqlReader<R> {
    pub fn new(reader: R, dialect: Dialect) -> Self {
        Self {
            reader,
            dialect,
            delimiter: b";".to_vec(),
            line: Vec::new(),
            position: 0,
            line_number: 0,
            bytes_read: 0,
        }
    }

    fn fill(&mut self) -> Result<bool> {
        self.line.clear();
        self.position = 0;
        let read = self.reader.read_until(b'\n', &mut self.line)?;
        self.bytes_read += read as u64;
        self.line_number += 1;
        if self.line_number == 1 && self.line.starts_with(b"\xEF\xBB\xBF") {
            self.position = 3;
        }
        Ok(read > 0)
    }

    pub fn next_statement(&mut self) -> Result<Option<Statement>> {
        let mut builder = Builder::new();
        loop {
            if self.position >= self.line.len() && !self.fill()? {
                let (what, line) = match builder.mode {
                    Mode::Normal if builder.has_content => return builder.finish().map(Some),
                    Mode::Normal => return Ok(None),
                    Mode::Quoted { line, .. } | Mode::Dollar { line, .. } => ("quoted text", line),
                    Mode::Comment { line, .. } => ("a comment", line),
                };
                bail!("Line {line}: {what} is never closed. The file may be incomplete.");
            }
            if self.position >= self.line.len() {
                continue;
            }
            if self.scan(&mut builder)? {
                return builder.finish().map(Some);
            }
        }
    }

    /// The next row of a `COPY ... FROM stdin` block, or None at its `\.` end marker.
    pub fn copy_row(&mut self) -> Result<Option<&[u8]>> {
        let start = self.line_number;
        if !self.fill()? {
            bail!("Line {start}: COPY data ends without \\. The file may be incomplete.");
        }
        self.position = self.line.len();
        let text = self.line.strip_suffix(b"\n").unwrap_or(&self.line);
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        Ok((text != b"\\.").then_some(self.line.as_slice()))
    }

    /// Consumes one token. Returns true when the statement is complete.
    fn scan(&mut self, builder: &mut Builder) -> Result<bool> {
        let line = std::mem::take(&mut self.line);
        let result = self.scan_line(&line, builder);
        self.line = line;
        result
    }

    fn scan_line(&mut self, line: &[u8], builder: &mut Builder) -> Result<bool> {
        let rest = &line[self.position..];
        let number = self.line_number;
        let dialect = self.dialect;
        let mysql = dialect == Dialect::MySql;

        let consumed = match &mut builder.mode {
            Mode::Quoted { close, backslash, start, .. } => {
                let (close, backslash, start) = (*close, *backslash, *start);
                let mut index = 0;
                let mut closed = false;
                while index < rest.len() && !closed {
                    if backslash && rest[index] == b'\\' {
                        index += 2;
                    } else if rest[index] != close {
                        index += 1;
                    } else if close != b']' && rest.get(index + 1) == Some(&close) {
                        index += 2;
                    } else {
                        index += 1;
                        closed = true;
                    }
                }
                let index = index.min(rest.len());
                builder.sql.extend_from_slice(&rest[..index]);
                if closed {
                    builder.mode = Mode::Normal;
                    match dialect {
                        Dialect::MySql => hex_encode_binary(&mut builder.sql, start),
                        Dialect::Sqlite => decode_unistr(&mut builder.sql, start),
                        Dialect::Postgres | Dialect::DuckDb => {}
                    }
                }
                index
            }
            Mode::Comment { depth, .. } => {
                let close = find(rest, b"*/");
                let open = find(rest, b"/*").filter(|_| matches!(dialect, Dialect::Postgres | Dialect::DuckDb));
                let end = match (open, close) {
                    (Some(open), close) if close.is_none_or(|close| open < close) => {
                        *depth += 1;
                        open + 2
                    }
                    (_, Some(close)) => {
                        *depth -= 1;
                        close + 2
                    }
                    _ => rest.len(),
                };
                if *depth == 0 {
                    builder.mode = Mode::Normal;
                }
                builder.sql.extend_from_slice(&rest[..end]);
                end
            }
            Mode::Dollar { tag, .. } => {
                let end = match find(rest, tag) {
                    Some(index) => {
                        let end = index + tag.len();
                        builder.mode = Mode::Normal;
                        end
                    }
                    None => rest.len(),
                };
                builder.sql.extend_from_slice(&rest[..end]);
                end
            }
            Mode::Normal => {
                if rest.starts_with(&self.delimiter) {
                    if builder.ends_at_semicolon(dialect) {
                        self.position += self.delimiter.len();
                        if builder.has_content {
                            return Ok(true);
                        }
                        *builder = Builder::new();
                        return Ok(false);
                    }
                    builder.sql.push(b';');
                    builder.trigger_tail = 1;
                    self.position += 1;
                    return Ok(false);
                }
                self.scan_token(line, rest, builder, mysql, number)?
            }
        };
        self.position += consumed;
        Ok(false)
    }

    fn scan_token(
        &mut self,
        line: &[u8],
        rest: &[u8],
        builder: &mut Builder,
        mysql: bool,
        number: u64,
    ) -> Result<usize> {
        let postgres = self.dialect == Dialect::Postgres;
        let first = rest[0];
        if first.is_ascii_whitespace() {
            builder.sql.push(first);
            return Ok(1);
        }
        let dashes = rest.starts_with(b"--")
            && (!mysql || rest.get(2).is_none_or(|byte| *byte <= b' '));
        if dashes || (mysql && first == b'#') {
            builder.sql.extend_from_slice(rest);
            return Ok(rest.len());
        }
        if rest.starts_with(b"/*") {
            // MySQL runs the content of /*! ... */ comments.
            if mysql && (rest.starts_with(b"/*!") || rest.starts_with(b"/*M!")) {
                builder.content(number);
            }
            builder.mode = Mode::Comment { depth: 1, line: number };
            builder.sql.extend_from_slice(b"/*");
            return Ok(2);
        }
        if postgres && first == b'\\' && !builder.has_content {
            let end = rest[1..].iter().position(u8::is_ascii_whitespace).unwrap_or(rest.len() - 1);
            let command = String::from_utf8_lossy(&rest[1..=end]).into_owned();
            if command == "restrict" || command == "unrestrict" {
                return Ok(rest.len());
            }
            bail!("Line {number}: the psql command \\{command} is not supported. Remove it or use psql.");
        }
        let tail = builder.trigger_tail;
        builder.content(number);

        if is_word(first) {
            let length = rest
                .iter()
                .position(|byte| !is_word(*byte) && *byte != b'$')
                .unwrap_or(rest.len());
            let word = String::from_utf8_lossy(&rest[..length]).to_ascii_lowercase();
            let starts_line = line[..self.position].iter().all(u8::is_ascii_whitespace);
            if mysql && word == "delimiter" && builder.words.is_empty() && starts_line {
                let argument = rest[length..]
                    .split(u8::is_ascii_whitespace)
                    .find(|part| !part.is_empty());
                self.delimiter = argument
                    .ok_or_else(|| anyhow!("Line {number}: DELIMITER needs a value"))?
                    .to_vec();
                *builder = Builder::new();
                return Ok(rest.len());
            }
            builder.sql.extend_from_slice(&rest[..length]);
            if tail == 1 && word == "end" {
                builder.trigger_tail = 2;
            }
            if !first.is_ascii_digit() {
                builder.word(word, self.dialect);
            }
            return Ok(length);
        }

        let duckdb = self.dialect == Dialect::DuckDb;
        let quote = match first {
            b'\'' | b'"' => Some(first),
            b'`' if !postgres && !duckdb => Some(b'`'),
            b'[' if self.dialect == Dialect::Sqlite => Some(b']'),
            _ => None,
        };
        if let Some(close) = quote {
            let escape_string = (postgres || duckdb)
                && first == b'\''
                && builder.last_word == "e"
                && builder.last_word_end == builder.sql.len();
            builder.mode = Mode::Quoted {
                close,
                backslash: (mysql && first != b'`') || escape_string,
                start: builder.sql.len(),
                line: number,
            };
            builder.sql.push(first);
            return Ok(1);
        }
        if (postgres || duckdb) && first == b'$' {
            if let Some(tag) = dollar_tag(rest) {
                builder.mode = Mode::Dollar { tag: tag.to_vec(), line: number };
                builder.sql.extend_from_slice(tag);
                return Ok(tag.len());
            }
        }
        match first {
            b'(' => builder.parens += 1,
            b')' => builder.parens = builder.parens.saturating_sub(1),
            _ => {}
        }
        builder.sql.push(first);
        Ok(1)
    }
}

/// `mysqldump` writes BLOB bytes directly inside quotes. Those bytes are not text, so
/// the same value is sent as a hex literal.
fn hex_encode_binary(sql: &mut Vec<u8>, start: usize) {
    if sql[start] == b'`' || std::str::from_utf8(&sql[start..]).is_ok() {
        return;
    }
    let quote = sql[start];
    let body = &sql[start + 1..sql.len() - 1];
    let mut literal = String::from("0x");
    let mut index = 0;
    while index < body.len() {
        let byte = match body[index] {
            b'\\' => {
                index += 1;
                match body[index] {
                    b'0' => 0,
                    b'b' => 8,
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'Z' => 26,
                    other => other,
                }
            }
            byte => {
                if byte == quote {
                    index += 1; // A doubled quote is one quote.
                }
                byte
            }
        };
        literal.push_str(&format!("{byte:02X}"));
        index += 1;
    }
    sql.truncate(start);
    sql.extend_from_slice(literal.as_bytes());
}

/// Recent `sqlite3 .dump` output wraps text with newlines in `unistr('...')`, a function
/// the bundled SQLite does not have. Replaces the call with the text it stands for.
fn decode_unistr(sql: &mut Vec<u8>, start: usize) {
    let before = sql[..start].trim_ascii_end();
    let Some(before) = before.strip_suffix(b"(") else {
        return;
    };
    let before = before.trim_ascii_end();
    let Some(name) = before.len().checked_sub(6) else {
        return;
    };
    if !before[name..].eq_ignore_ascii_case(b"unistr") || (name > 0 && is_word(before[name - 1])) {
        return;
    }
    let Ok(text) = std::str::from_utf8(&sql[start..]) else {
        return;
    };
    let Some(decoded) = unescape_unistr(&text[1..text.len() - 1]) else {
        return;
    };
    sql.truncate(name);
    sql.extend_from_slice(format!("('{decoded}'").as_bytes());
}

fn unescape_unistr(text: &str) -> Option<String> {
    let mut output = String::new();
    let mut rest = text;
    while let Some(index) = rest.find('\\') {
        output.push_str(&rest[..index]);
        rest = &rest[index + 1..];
        if let Some(after) = rest.strip_prefix('\\') {
            output.push('\\');
            rest = after;
            continue;
        }
        let (prefix, digits) = match rest.as_bytes().first()? {
            b'u' => (1, 4),
            b'U' => (1, 8),
            b'+' => (1, 6),
            _ => (0, 4),
        };
        let code = u32::from_str_radix(rest.get(prefix..prefix + digits)?, 16).ok()?;
        match char::from_u32(code)? {
            '\0' => return None,
            '\'' => output.push_str("''"),
            character => output.push(character),
        }
        rest = &rest[prefix + digits..];
    }
    output.push_str(rest);
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split_bytes(dialect: Dialect, sql: &[u8]) -> Result<Vec<String>> {
        let mut reader = SqlReader::new(sql, dialect);
        let mut statements = Vec::new();
        while let Some(statement) = reader.next_statement()? {
            let copies = statement.copies_rows;
            statements.push(statement.sql);
            while copies {
                match reader.copy_row()? {
                    Some(row) => statements.push(format!("row:{}", String::from_utf8_lossy(row))),
                    None => break,
                }
            }
        }
        Ok(statements)
    }

    fn split(dialect: Dialect, sql: &str) -> Vec<String> {
        split_bytes(dialect, sql.as_bytes()).unwrap()
    }

    use Dialect::{MySql, Postgres, Sqlite};

    #[test]
    fn mysql_backslash_quotes_do_not_release_the_data_as_sql() {
        let sql = r"INSERT INTO t VALUES (1,'it\'s fine; DROP TABLE users; -- ');";
        assert_eq!(split(MySql, sql), [sql.trim_end_matches(';')]);
        assert_eq!(split(MySql, r"SELECT '\\'; SELECT 2"), [r"SELECT '\\'", "SELECT 2"]);
        assert_eq!(split(MySql, r#"SELECT "a\";b", `c;``d`; SELECT 2"#).len(), 2);
    }

    #[test]
    fn backslashes_are_ordinary_text_outside_mysql_and_e_strings() {
        assert_eq!(split(Postgres, r"SELECT 'C:\'; SELECT 2").len(), 2);
        assert_eq!(split(Sqlite, r"SELECT 'C:\'; SELECT 2").len(), 2);
        assert_eq!(split(Postgres, r"SELECT E'it\'s; x'; SELECT 2").len(), 2);
        assert_eq!(split(Postgres, r"SELECT type'C:\'; SELECT 2").len(), 2);
    }

    #[test]
    fn text_that_looks_like_comments_stays_in_strings() {
        let sql = "SELECT 'a\n-- b\n/* c\n# d\n'";
        for dialect in [MySql, Postgres, Sqlite] {
            assert_eq!(split(dialect, sql), [sql]);
        }
    }

    #[test]
    fn semicolons_and_quotes_in_comments_are_ignored() {
        assert_eq!(split(Postgres, "SELECT 1 -- it's; here\n; SELECT 2").len(), 2);
        assert_eq!(split(Postgres, "/* a /* nested; */ still; ' */ SELECT 1; SELECT 2").len(), 2);
        assert_eq!(split(Dialect::DuckDb, "/* a /* nested; */ still; ' */ SELECT 1; SELECT 2").len(), 2);
        assert_eq!(split(MySql, "# it's; \nSELECT 1; SELECT 5--1; SELECT 2").len(), 3);
        assert!(split(Postgres, "-- only a comment;\n/* ; */ ;;\n").is_empty());
        assert_eq!(split(MySql, "/*!40101 SET x=1 */;\n-- done"), ["/*!40101 SET x=1 */"]);
    }

    #[test]
    fn postgres_bodies_and_rules_stay_whole() {
        let function = "CREATE FUNCTION f() RETURNS int AS $body$ BEGIN; $$ ; $$ RETURN 1; END; $body$ LANGUAGE plpgsql";
        assert_eq!(split(Postgres, &format!("{function}; SELECT $1; SELECT a$b$c;")).len(), 3);
        let atomic = "CREATE OR REPLACE FUNCTION f(x int) RETURNS int BEGIN ATOMIC SELECT 1; SELECT CASE WHEN x>1 THEN 2 END; END";
        assert_eq!(split(Postgres, &format!("{atomic}; SELECT 1")), [atomic, "SELECT 1"]);
        let rule = "CREATE RULE r AS ON INSERT TO t DO ALSO (SELECT 1; SELECT 2)";
        assert_eq!(split(Postgres, &format!("{rule}; BEGIN; COMMIT;")), [rule, "BEGIN", "COMMIT"]);
    }

    #[test]
    fn postgres_copy_rows_are_data_not_statements() {
        let sql = "COPY public.t (a) FROM stdin;\nit's; DROP TABLE users;\n\\\\.\n\\.\nSELECT 1;";
        assert_eq!(
            split(Postgres, sql),
            ["COPY public.t (a) FROM stdin", "row:it's; DROP TABLE users;\n", "row:\\\\.\n", "SELECT 1"]
        );
        assert!(split_bytes(Postgres, b"COPY t FROM stdin;\n1\n").is_err());
        assert_eq!(split(Postgres, "COPY t FROM '/stdin'; SELECT 1").len(), 2);
    }

    #[test]
    fn psql_commands_are_skipped_or_refused() {
        assert_eq!(split(Postgres, "\\restrict abc\nSELECT 1;\n\\unrestrict abc\n"), ["SELECT 1"]);
        let error = split_bytes(Postgres, b"SELECT 1;\n\\connect other\n").unwrap_err();
        assert_eq!(
            error.to_string(),
            "Line 2: the psql command \\connect is not supported. Remove it or use psql."
        );
    }

    #[test]
    fn mysql_delimiter_changes_apply_until_changed_back() {
        let sql = "DELIMITER ;;\nCREATE TRIGGER t BEFORE UPDATE ON a FOR EACH ROW BEGIN SET x=1; END;;\nDELIMITER ;\nSELECT 1; SELECT delimiter FROM t;";
        assert_eq!(
            split(MySql, sql),
            [
                "CREATE TRIGGER t BEFORE UPDATE ON a FOR EACH ROW BEGIN SET x=1; END",
                "SELECT 1",
                "SELECT delimiter FROM t"
            ]
        );
    }

    #[test]
    fn mysql_binary_bytes_become_hex_literals() {
        let sql = b"INSERT INTO t VALUES (_binary '\\0\xff\\'\\n;''',  'caf\xc3\xa9');";
        assert_eq!(
            split_bytes(MySql, sql).unwrap(),
            ["INSERT INTO t VALUES (_binary 0x00FF270A3B27,  'café')"]
        );
        assert!(split_bytes(Postgres, b"SELECT '\xff';").is_err());
    }

    #[test]
    fn sqlite_triggers_end_at_their_own_end() {
        let trigger = "CREATE TEMP TRIGGER t AFTER UPDATE ON a BEGIN UPDATE b SET c = CASE WHEN 1 THEN 2 END; DELETE FROM [x;y]; /* ; */ END";
        assert_eq!(split(Sqlite, &format!("{trigger}; SELECT 1")), [trigger, "SELECT 1"]);
    }

    #[test]
    fn sqlite_unistr_literals_are_decoded() {
        assert_eq!(
            split(Sqlite, r"INSERT INTO t VALUES(2,unistr('a\u000ait''s \\ \+01F600'));"),
            ["INSERT INTO t VALUES(2,('a\nit''s \\ 😀'))"]
        );
        assert_eq!(split(Sqlite, r"SELECT my_unistr('\u0041')"), [r"SELECT my_unistr('\u0041')"]);
    }

    #[test]
    fn unfinished_text_is_an_error_with_its_line() {
        for (dialect, sql) in [
            (Sqlite, "SELECT 1;\nSELECT 'open;\nDROP TABLE t;"),
            (Postgres, "SELECT 1;\nSELECT $a$ open;\nDROP TABLE t;"),
            (MySql, "SELECT 1;\n/* open;\nDROP TABLE t;"),
        ] {
            let error = split_bytes(dialect, sql.as_bytes()).unwrap_err().to_string();
            assert!(error.starts_with("Line 2:"), "{error}");
        }
    }

    #[test]
    fn statements_report_where_they_start() {
        let mut reader = SqlReader::new(&b"\xEF\xBB\xBF-- note\n\nSELECT 1;\n\n  SELECT\n2"[..], Postgres);
        let first = reader.next_statement().unwrap().unwrap();
        assert_eq!((first.line, first.words.as_slice()), (3, &["select".to_string()][..]));
        assert_eq!(reader.next_statement().unwrap().unwrap().line, 5);
        assert_eq!(reader.next_statement().unwrap(), None);
    }
}
