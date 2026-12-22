use super::{
    ConnectionConfig, QueryResult, SidebarItem, SidebarItemType, TableColumnStructure,
    TableStructure,
};
use anyhow::{anyhow, bail, Result};
use reqwest::{redirect::Policy, Certificate, Client, Response, Url};
use serde_json::{value::RawValue, Value};
use sqlparser::{
    ast::{SetExpr, Statement},
    dialect::ClickHouseDialect,
    parser::Parser,
    tokenizer::{Token, Tokenizer},
};
use std::{
    net::Ipv6Addr,
    time::{Duration, Instant},
};

const FORMAT: &str = "JSONCompactEachRowWithNamesAndTypes";
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_METADATA_ROWS: usize = 10_000;

#[derive(Clone)]
pub(super) struct Session {
    client: Client,
    endpoint: Url,
    database: String,
    username: String,
    password: String,
}

fn endpoint(host: &str, port: u16) -> Result<Url> {
    let host = host.trim();
    let ip = host.trim_start_matches('[').trim_end_matches(']');
    let authority = if let Ok(ip) = ip.parse::<Ipv6Addr>() {
        format!("[{ip}]")
    } else if !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        host.to_owned()
    } else {
        bail!("Enter a ClickHouse hostname or IP address, without a URL or path");
    };
    Ok(Url::parse(&format!("https://{authority}:{port}/"))?)
}

pub(super) fn validate_select(sql: &str) -> Result<()> {
    const MESSAGE: &str = "ClickHouse preview runs one read-only SELECT at a time";
    if sql.len() > 64 * 1024 {
        bail!("ClickHouse preview accepts queries up to 64 KiB");
    }
    let dialect = ClickHouseDialect {};
    let tokens: Vec<_> = Tokenizer::new(&dialect, sql)
        .tokenize()
        .map_err(|_| anyhow!(MESSAGE))?
        .into_iter()
        .filter(|token| !matches!(token, Token::Whitespace(_)))
        .collect();
    if tokens.iter().any(|token| {
        matches!(token, Token::Word(word) if
        word.quote_style.is_none() && matches!(word.value.to_ascii_uppercase().as_str(),
          "INTO" | "OUTFILE" | "FORMAT" | "SETTINGS"))
    }) {
        bail!("ClickHouse preview does not allow INTO, OUTFILE, FORMAT or SETTINGS clauses");
    }
    let statements = Parser::new(&dialect)
        .with_recursion_limit(50)
        .with_tokens(tokens)
        .parse_statements()
        .map_err(|_| anyhow!(MESSAGE))?;
    let [Statement::Query(query)] = statements.as_slice() else {
        bail!(MESSAGE);
    };
    if !matches!(
        query.body.as_ref(),
        SetExpr::Select(_) | SetExpr::SetOperation { .. } | SetExpr::Query(_)
    ) || !query.locks.is_empty()
    {
        bail!(MESSAGE);
    }
    Ok(())
}

fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
}

pub(super) async fn connect(config: &ConnectionConfig, password: Option<&str>) -> Result<Session> {
    let endpoint = endpoint(
        config.host.as_deref().unwrap_or_default(),
        config.port.unwrap_or(8443),
    )?;
    let mut builder = Client::builder()
        .https_only(true)
        .redirect(Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60));
    if let Some(path) = config
        .ssl_ca_path
        .as_deref()
        .filter(|path| !path.is_empty())
    {
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|_| anyhow!("Could not read the ClickHouse CA certificate"))?;
        let cert = Certificate::from_pem(&bytes)
            .or_else(|_| Certificate::from_der(&bytes))
            .map_err(|_| anyhow!("Choose a PEM or DER ClickHouse CA certificate"))?;
        builder = builder.add_root_certificate(cert);
    }
    let session = Session {
        client: builder.build()?,
        endpoint,
        database: config.database.clone().unwrap_or_default(),
        username: config.username.clone().unwrap_or_default(),
        password: password.unwrap_or_default().into(),
    };
    let result = session
        .collect(
            "SELECT getSetting('readonly'), currentDatabase()",
            1,
            &[],
            false,
        )
        .await?;
    match result.rows.first().map(Vec::as_slice) {
        Some([mode, database]) if (mode.as_u64() == Some(1) || mode.as_str() == Some("1")) && database.as_str() == Some(&session.database) => Ok(session),
        _ => bail!("Use a dedicated ClickHouse account with readonly = 1 and SELECT access to the chosen database"),
    }
}

impl Session {
    async fn collect(
        &self,
        sql: &str,
        max_rows: usize,
        parameters: &[(&str, &str)],
        enforce_readonly: bool,
    ) -> Result<QueryResult> {
        let start = Instant::now();
        let mut request = self
            .client
            .post(self.endpoint.clone())
            .basic_auth(&self.username, Some(&self.password))
            .query(&[
                ("database", self.database.as_str()),
                ("default_format", FORMAT),
            ])
            .query(parameters)
            .body(sql.to_owned());
        if enforce_readonly {
            request = request.query(&[("readonly", "1")]);
        }
        let response = request.send().await.map_err(http_error)?;
        let status = response.status();
        if !status.is_success()
            || response
                .headers()
                .contains_key("X-ClickHouse-Exception-Code")
        {
            let code = response
                .headers()
                .get("X-ClickHouse-Exception-Code")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u32>().ok());
            bail!(
                "ClickHouse rejected the request (HTTP {status}{})",
                code.map(|code| format!(", code {code}"))
                    .unwrap_or_default()
            );
        }
        let (columns, rows, truncated) = collect_rows(response, max_rows).await?;
        Ok(QueryResult {
            columns,
            rows,
            affected_rows: 0,
            execution_time_ms: start.elapsed().as_millis() as u64,
            total_count: None,
            page: None,
            page_size: None,
            has_more: Some(truncated),
        })
    }

    pub(super) async fn query(&self, sql: &str, limit: usize) -> Result<QueryResult> {
        validate_select(sql)?;
        self.collect(sql, limit, &[], true).await
    }

    pub(super) async fn sidebar(&self) -> Result<Vec<SidebarItem>> {
        let result = self.collect(
            "SELECT name, engine FROM system.tables WHERE database = currentDatabase() AND NOT is_temporary ORDER BY name",
            MAX_METADATA_ROWS, &[], true,
        ).await?;
        if result.has_more == Some(true) {
            bail!("ClickHouse preview supports up to {MAX_METADATA_ROWS} visible tables and views per database");
        }
        result
            .rows
            .iter()
            .map(|row| {
                Ok(SidebarItem {
                    schema: None,
                    name: read_text(row, 0)?.into(),
                    item_type: if matches!(
                        read_text(row, 1)?,
                        "View" | "MaterializedView" | "LiveView" | "WindowView"
                    ) {
                        SidebarItemType::View
                    } else {
                        SidebarItemType::Table
                    },
                    routine: None,
                })
            })
            .collect()
    }

    pub(super) async fn structure(&self, table: &str) -> Result<TableStructure> {
        let result = self.collect(
            "SELECT name, type, default_expression, comment FROM system.columns WHERE database = currentDatabase() AND table = {table:String} ORDER BY position",
            MAX_METADATA_ROWS, &[("param_table", table)], true,
        ).await?;
        if result.has_more == Some(true) {
            bail!("ClickHouse returned too many columns for the preview");
        }
        if result.rows.is_empty() {
            bail!("Table or view is no longer visible. Refresh the ClickHouse sidebar.");
        }
        let columns = result
            .rows
            .iter()
            .map(|row| {
                let data_type = read_text(row, 1)?;
                Ok(TableColumnStructure {
                    name: read_text(row, 0)?.into(),
                    data_type: data_type.into(),
                    is_nullable: data_type.starts_with("Nullable(")
                        || data_type.starts_with("LowCardinality(Nullable("),
                    default_value: Some(read_text(row, 2)?)
                        .filter(|text| !text.is_empty())
                        .map(str::to_owned),
                    comment: Some(read_text(row, 3)?)
                        .filter(|text| !text.is_empty())
                        .map(str::to_owned),
                    // ClickHouse sorting keys are not guaranteed to be unique.
                    is_primary_key: false,
                    ..Default::default()
                })
            })
            .collect::<Result<_>>()?;
        Ok(TableStructure {
            columns,
            indexes: Vec::new(),
            constraints: Vec::new(),
            foreign_keys: Vec::new(),
        })
    }

    pub(super) async fn table_data(
        &self,
        table: &str,
        limit: u32,
        offset: u32,
        sort: Option<&str>,
        direction: Option<&str>,
    ) -> Result<QueryResult> {
        let limit = limit.clamp(1, 1000);
        let table = quote_identifier(table);
        let order = sort
            .map(|column| {
                format!(
                    " ORDER BY {} {}",
                    quote_identifier(column),
                    if direction == Some("DESC") {
                        "DESC"
                    } else {
                        "ASC"
                    }
                )
            })
            .unwrap_or_default();
        let sql = format!(
            "SELECT * FROM {table}{order} LIMIT {} OFFSET {offset}",
            limit + 1
        );
        self.collect(&sql, limit as usize, &[], true).await
    }

    pub(super) async fn count(&self, table: &str) -> Result<u64> {
        let sql = format!("SELECT toString(count()) FROM {}", quote_identifier(table));
        let result = self.collect(&sql, 1, &[], true).await?;
        result
            .rows
            .first()
            .and_then(|row| row.first())
            .and_then(Value::as_str)
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| anyhow!("ClickHouse returned an invalid row count"))
    }
}

fn http_error(error: reqwest::Error) -> anyhow::Error {
    if error.is_timeout() {
        anyhow!("ClickHouse request timed out. Narrow the query or check your connection.")
    } else if error.is_connect() {
        anyhow!(
            "Could not connect to ClickHouse. Check the HTTPS port, hostname and TLS certificate."
        )
    } else {
        anyhow!("Could not read the ClickHouse response")
    }
}

fn read_text(row: &[Value], index: usize) -> Result<&str> {
    row.get(index)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("ClickHouse returned incomplete metadata"))
}

#[derive(Default)]
struct Rows {
    columns: Option<Vec<String>>,
    preserve_as_text: Option<Vec<bool>>,
    rows: Vec<Vec<Value>>,
}

fn needs_exact_text(mut data_type: &str) -> bool {
    while let Some(inner) = ["Nullable(", "LowCardinality("].iter().find_map(|&prefix| {
        data_type
            .strip_prefix(prefix)
            .and_then(|ty| ty.strip_suffix(')'))
    }) {
        data_type = inner;
    }
    matches!(
        data_type,
        "Int64" | "UInt64" | "Int128" | "UInt128" | "Int256" | "UInt256" | "Dynamic" | "JSON"
    ) || [
        "Decimal", "Array(", "Map(", "Tuple(", "Nested(", "Variant(", "JSON(", "Object(",
    ]
    .iter()
    .any(|&prefix| data_type.starts_with(prefix))
}

impl Rows {
    fn line(&mut self, line: &[u8], limit: usize) -> Result<bool> {
        const INVALID: &str = "ClickHouse returned an invalid or incomplete query result";
        let Some(preserve_as_text) = &self.preserve_as_text else {
            let fields: Vec<String> = serde_json::from_slice(line).map_err(|_| anyhow!(INVALID))?;
            if let Some(columns) = &self.columns {
                if fields.len() != columns.len() {
                    bail!(INVALID);
                }
                self.preserve_as_text =
                    Some(fields.iter().map(|ty| needs_exact_text(ty)).collect());
            } else {
                self.columns = Some(fields);
            }
            return Ok(false);
        };
        let raw: Vec<&RawValue> = serde_json::from_slice(line).map_err(|_| anyhow!(INVALID))?;
        if preserve_as_text.len() != raw.len() {
            bail!(INVALID);
        }
        if self.rows.len() == limit {
            return Ok(true);
        }
        let row = raw
            .into_iter()
            .zip(preserve_as_text)
            .map(|(cell, preserve)| {
                let json = cell.get();
                // Exact numbers and nested values must not round-trip through JavaScript numbers.
                if *preserve && json != "null" && !json.starts_with('"') {
                    Ok(Value::String(json.to_owned()))
                } else {
                    serde_json::from_str(json).map_err(|_| anyhow!(INVALID))
                }
            })
            .collect::<Result<_>>()?;
        self.rows.push(row);
        Ok(false)
    }
}

async fn collect_rows(
    mut response: Response,
    limit: usize,
) -> Result<(Vec<String>, Vec<Vec<Value>>, bool)> {
    let mut parsed = Rows::default();
    let mut pending = Vec::new();
    let mut received = 0;
    let mut truncated = false;
    'read: while let Some(chunk) = response.chunk().await.map_err(http_error)? {
        let mut pieces = chunk.split_inclusive(|byte| *byte == b'\n');
        for piece in &mut pieces {
            received += piece.len();
            if received > MAX_BYTES {
                bail!(
                    "ClickHouse result exceeded 16 MiB. Select fewer columns or narrow the query."
                );
            }
            pending.extend_from_slice(piece);
            if pending.last() == Some(&b'\n') {
                truncated = parsed.line(&pending, limit)?;
                pending.clear();
                if truncated {
                    break 'read;
                }
            }
        }
    }
    if !pending.is_empty() {
        truncated = parsed.line(&pending, limit)?;
    }
    if parsed.preserve_as_text.is_none() {
        bail!("ClickHouse returned incomplete column metadata");
    }
    Ok((parsed.columns.unwrap_or_default(), parsed.rows, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_is_https_and_cannot_include_credentials_or_path() {
        assert_eq!(
            endpoint("node.example.com", 8443).unwrap().as_str(),
            "https://node.example.com:8443/"
        );
        assert_eq!(
            endpoint("::1", 8443).unwrap().as_str(),
            "https://[::1]:8443/"
        );
        for host in [
            "http://example.com",
            "example.com@other.example",
            "foo/bar",
            "foo?bar",
            "foo#bar",
            "host:12",
        ] {
            assert!(endpoint(host, 8443).is_err(), "{host}");
        }
    }

    #[test]
    fn preview_allows_selects_not_writes_multiple_queries_or_overrides() {
        assert!(validate_select("SELECT count() FROM events WHERE kind = 'a;settings'").is_ok());
        assert!(validate_select("WITH hits AS (SELECT 1 AS id) SELECT id FROM hits;").is_ok());
        for sql in [
            "INSERT INTO t VALUES (1)",
            "SELECT 1; SELECT 2",
            "SELECT 1 FORMAT CSV",
            "SELECT 1 SETTINGS readonly=0",
            "SELECT 1 INTO OUTFILE 'out'",
        ] {
            assert!(validate_select(sql).is_err(), "{sql}");
        }
    }

    #[test]
    fn rows_preserve_duplicate_names_and_large_integers_and_detect_truncation() {
        let mut rows = Rows::default();
        assert!(!rows.line(br#"["id","id"]"#, 1).unwrap());
        assert!(!rows.line(br#"["UInt64","Nullable(String)"]"#, 1).unwrap());
        assert!(!rows.line(br#"[18446744073709551615,null]"#, 1).unwrap());
        assert!(rows.line(br#"["123","second"]"#, 1).unwrap());
        assert_eq!(rows.rows[0][0].as_str(), Some("18446744073709551615"));
        assert_eq!(rows.columns.as_deref().unwrap(), ["id", "id"]);
        assert!(rows.line(b"DB::Exception", 1).is_err());
    }

    #[test]
    fn clickhouse_identifier_escaping_handles_backslashes_and_quotes() {
        assert_eq!(quote_identifier(r#"a\" b"#), r#""a\\\" b""#);
    }

    #[tokio::test]
    #[ignore = "requires the disposable fixture from scripts/clickhouse-smoke.sh"]
    async fn clickhouse_live_read_only() {
        use crate::core::{
            connection_manager::ConnectionManager, execution_policy::SafetyMode,
            query_engine::QueryEngine, DatabaseType,
        };
        use std::env::var;
        let manager = ConnectionManager::new();
        let id = uuid::Uuid::new_v4();
        let password = var("SQLMATE_CLICKHOUSE_PASSWORD").unwrap();
        let config = ConnectionConfig {
            id,
            name: "Disposable ClickHouse preview".into(),
            db_type: DatabaseType::ClickHouse,
            host: Some("localhost".into()),
            port: Some(var("SQLMATE_CLICKHOUSE_PORT").unwrap().parse().unwrap()),
            username: Some("sqlmate_reader".into()),
            database: Some("sqlmate_smoke".into()),
            ssl_enabled: true,
            ssl_mode: Some("verify-full".into()),
            ssl_ca_path: Some(var("SQLMATE_CLICKHOUSE_CA").unwrap()),
            ssl_cert_path: None,
            ssl_key_path: None,
            ssh_enabled: false,
            ssh_host: None,
            ssh_port: None,
            ssh_host_fingerprint: None,
            ssh_username: None,
            ssh_auth_method: None,
            ssh_password: None,
            ssh_private_key_path: None,
            environment: None,
            color_tag: None,
            safety_mode: SafetyMode::Silent,
            ai_enabled: Some(true),
            mongo: None,
        };
        let mut no_ca = config.clone();
        no_ca.ssl_ca_path = None;
        assert!(manager
            .connect(no_ca, Some(password.clone()))
            .await
            .is_err());
        let mut wrong_host = config.clone();
        wrong_host.host = Some("127.0.0.1".into());
        assert!(manager
            .connect(wrong_host, Some(password.clone()))
            .await
            .is_err());
        let mut wrong_mode = config.clone();
        wrong_mode.username = Some("sqlmate_no_profile".into());
        assert!(manager
            .connect(wrong_mode, Some(password.clone()))
            .await
            .unwrap_err()
            .to_string()
            .contains("readonly = 1"));
        manager.connect(config, Some(password)).await.unwrap();
        assert_eq!(
            manager.execution_context(&id).await.unwrap().1,
            SafetyMode::Safe
        );
        assert!(manager
            .set_safety_mode(&id, SafetyMode::Silent)
            .await
            .is_err());
        assert!(manager.authorize_ai(&id).await.is_err());

        let sidebar = QueryEngine::get_sidebar_items(&manager, &id).await.unwrap();
        assert!(sidebar.iter().any(
            |item| item.name == "event.log" && matches!(item.item_type, SidebarItemType::Table)
        ));
        assert!(sidebar
            .iter()
            .any(|item| item.name == "event_summary"
                && matches!(item.item_type, SidebarItemType::View)));
        let structure = QueryEngine::get_table_structure(&manager, &id, "event.log")
            .await
            .unwrap();
        assert_eq!(structure.columns[1].data_type, "Nullable(String)");
        assert!(structure.columns[1].is_nullable);
        assert!(!structure.columns[0].is_primary_key);
        let page = QueryEngine::get_table_data(
            &manager,
            &id,
            "event.log",
            1,
            1,
            Vec::new(),
            Some("id".into()),
            Some("ASC".into()),
            Vec::new(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(page.rows[0][1], "fixture");
        assert_eq!(page.has_more, Some(true));
        assert_eq!(
            QueryEngine::get_table_count(&manager, &id, "event.log", Vec::new())
                .await
                .unwrap(),
            3
        );

        let rows = QueryEngine::execute_read_only_query(
            &manager,
            &id,
            "SELECT id, note FROM \"event.log\" ORDER BY id",
            None,
            Some(1),
        )
        .await
        .unwrap();
        assert_eq!(rows.columns, ["id", "note"]);
        assert_eq!(rows.rows[0], [Value::String("1".into()), Value::Null]);
        assert_eq!(rows.has_more, Some(true));
        let empty = QueryEngine::execute_read_only_query(
            &manager,
            &id,
            "SELECT id, note FROM \"event.log\" WHERE id = 0",
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(empty.columns, ["id", "note"]);
        assert!(empty.rows.is_empty());
        assert_eq!(empty.has_more, Some(false));
        let precision = QueryEngine::execute_read_only_query(
            &manager, &id, "SELECT toUInt64('18446744073709551615') AS big, toDecimal128('9007199254740992.99', 2) AS amount",
            None, None,
        ).await.unwrap();
        assert_eq!(precision.rows[0][0], "18446744073709551615");
        assert_eq!(precision.rows[0][1], "9007199254740992.99");
        assert!(QueryEngine::execute_read_only_query(
            &manager,
            &id,
            "INSERT INTO \"event.log\" VALUES (4, NULL)",
            None,
            None
        )
        .await
        .is_err());
        manager.disconnect(&id).await.unwrap();
        assert!(manager.clickhouse_session(&id).await.is_err());
    }
}
