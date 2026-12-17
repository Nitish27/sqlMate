use super::{
    postgres_table, ConnectionConfig, QueryResult, SidebarItem, SidebarItemType,
    TableColumnStructure, TableStructure,
};
use anyhow::{anyhow, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime};
use futures::TryStreamExt;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tiberius::{AuthMethod, Client, ColumnData, Config, EncryptionLevel, QueryItem, Row, ToSql};
use tokio::{net::TcpStream, time::timeout};
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

pub type Session = Client<Compat<TcpStream>>;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const QUERY_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_RESULT_BYTES: usize = 16 * 1024 * 1024;
const MAX_CATALOG_OBJECTS: usize = 10_000;

pub async fn connect(config: &ConnectionConfig, password: Option<&str>) -> Result<Session> {
    let host = config
        .host
        .as_deref()
        .ok_or_else(|| anyhow!("SQL Server host is required"))?;
    let host = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    let port = config.port.unwrap_or(1433);
    let mut tds = Config::new();
    tds.host(host);
    tds.port(port);
    tds.database(
        config
            .database
            .as_deref()
            .ok_or_else(|| anyhow!("SQL Server database is required"))?,
    );
    tds.application_name("SqlMate");
    tds.encryption(EncryptionLevel::Required);
    tds.authentication(AuthMethod::sql_server(
        config
            .username
            .as_deref()
            .ok_or_else(|| anyhow!("SQL Server username is required"))?,
        password.unwrap_or_default(),
    ));
    if let Some(path) = config
        .ssl_ca_path
        .as_deref()
        .filter(|path| !path.is_empty())
    {
        tds.trust_cert_ca(path);
    }
    timeout(CONNECT_TIMEOUT, async {
        let tcp = TcpStream::connect((host, port)).await?;
        tcp.set_nodelay(true)?;
        Ok(Client::connect(tds, tcp.compat_write()).await?)
    })
    .await
    .map_err(|_| anyhow!("SQL Server connection timed out"))?
}

async fn catalog(client: &mut Session, sql: &str, params: &[&dyn ToSql]) -> Result<Vec<Row>> {
    timeout(QUERY_TIMEOUT, async {
        client.query(sql, params).await?.into_first_result().await
    })
    .await
    .map_err(|_| anyhow!("SQL Server metadata request timed out"))?
    .map_err(Into::into)
}

pub async fn verify_read_account(client: &mut Session) -> Result<()> {
    let rows = catalog(client, "SELECT CAST(CASE WHEN IS_SRVROLEMEMBER('sysadmin') = 1 OR IS_ROLEMEMBER('db_owner') = 1 OR IS_ROLEMEMBER('db_datawriter') = 1 THEN 1 ELSE 0 END AS bit)", &[]).await?;
    if rows.first().and_then(|row| row.get::<bool, _>(0)) != Some(false) {
        return Err(anyhow!("Use a SQL Server login with read-only permissions, not sysadmin, db_owner or db_datawriter"));
    }
    Ok(())
}

pub async fn sidebar(client: &mut Session) -> Result<Vec<SidebarItem>> {
    let sql = format!("SELECT TOP ({}) TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE FROM INFORMATION_SCHEMA.TABLES ORDER BY TABLE_SCHEMA, TABLE_NAME", MAX_CATALOG_OBJECTS + 1);
    let rows = catalog(client, &sql, &[]).await?;
    if rows.len() > MAX_CATALOG_OBJECTS {
        return Err(anyhow!("SQL Server preview supports up to {MAX_CATALOG_OBJECTS} visible tables and views per database"));
    }
    rows.into_iter()
        .map(|row| {
            Ok(SidebarItem {
                schema: Some(required_text(&row, 0)?.into()),
                name: required_text(&row, 1)?.into(),
                item_type: if required_text(&row, 2)? == "VIEW" {
                    SidebarItemType::View
                } else {
                    SidebarItemType::Table
                },
                routine: None,
            })
        })
        .collect()
}

fn required_text(row: &Row, index: usize) -> Result<&str> {
    row.try_get::<&str, _>(index)?
        .ok_or_else(|| anyhow!("SQL Server returned incomplete metadata"))
}

fn parts(reference: &str) -> (String, String) {
    postgres_table::qualified_parts(reference).unwrap_or_else(|| ("dbo".into(), reference.into()))
}

fn quote(value: &str) -> String {
    format!("[{}]", value.replace(']', "]]"))
}

fn qualified(schema: &str, name: &str) -> String {
    format!("{}.{}", quote(schema), quote(name))
}

async fn columns(client: &mut Session, schema: &str, table: &str) -> Result<Vec<Row>> {
    catalog(client, r#"
        SELECT c.name, ty.name, c.is_nullable, dc.definition, CAST(COALESCE(pk.key_ordinal, 0) AS int)
        FROM sys.objects o
        JOIN sys.schemas s ON s.schema_id = o.schema_id
        JOIN sys.columns c ON c.object_id = o.object_id
        JOIN sys.types ty ON ty.user_type_id = c.user_type_id
        LEFT JOIN sys.default_constraints dc ON dc.object_id = c.default_object_id
        LEFT JOIN (
            SELECT ic.object_id, ic.column_id, ic.key_ordinal FROM sys.index_columns ic
            JOIN sys.indexes i ON i.object_id = ic.object_id AND i.index_id = ic.index_id
            WHERE i.is_primary_key = 1 AND ic.key_ordinal > 0
        ) pk ON pk.object_id = c.object_id AND pk.column_id = c.column_id
        WHERE s.name = @P1 AND o.name = @P2 AND o.type IN ('U', 'V')
        ORDER BY c.column_id
    "#, &[&schema, &table]).await
}

pub async fn structure(client: &mut Session, reference: &str) -> Result<TableStructure> {
    let (schema, table) = parts(reference);
    let rows = columns(client, &schema, &table).await?;
    if rows.is_empty() {
        return Err(anyhow!(
            "Table or view is no longer visible. Refresh the SQL Server sidebar."
        ));
    }
    Ok(TableStructure {
        columns: rows
            .into_iter()
            .map(|row| {
                Ok(TableColumnStructure {
                    name: required_text(&row, 0)?.into(),
                    data_type: required_text(&row, 1)?.into(),
                    is_nullable: row.try_get(2)?.unwrap_or(true),
                    default_value: row.try_get::<&str, _>(3)?.map(str::to_owned),
                    is_primary_key: row.try_get::<i32, _>(4)?.unwrap_or(0) > 0,
                    comment: None,
                    ..Default::default()
                })
            })
            .collect::<Result<_>>()?,
        indexes: Vec::new(),
        constraints: Vec::new(),
        foreign_keys: Vec::new(),
    })
}

pub async fn table_data(
    client: &mut Session,
    reference: &str,
    limit: u32,
    offset: u32,
    sort: Option<&str>,
    direction: Option<&str>,
) -> Result<QueryResult> {
    let limit = limit.clamp(1, 1000);
    let (schema, name) = parts(reference);
    let mut keys: Vec<_> = columns(client, &schema, &name)
        .await?
        .into_iter()
        .filter_map(|row| {
            let ordinal = row.get::<i32, _>(4)?;
            let name = row.get::<&str, _>(0)?;
            (ordinal > 0 && Some(name) != sort).then(|| (ordinal, quote(name)))
        })
        .collect();
    keys.sort_unstable_by_key(|(ordinal, _)| *ordinal);
    let mut order = sort
        .map(|column| {
            format!(
                "{} {}",
                quote(column),
                match direction {
                    Some("DESC") => "DESC",
                    _ => "ASC",
                }
            )
        })
        .into_iter()
        .collect::<Vec<_>>();
    order.extend(keys.into_iter().map(|(_, name)| name));
    let order = if order.is_empty() {
        "(SELECT NULL)".into()
    } else {
        order.join(", ")
    };
    let target = qualified(&schema, &name);
    let next = limit + 1;
    let sql = format!(
        "SELECT * FROM {target} ORDER BY {order} OFFSET {offset} ROWS FETCH NEXT {next} ROWS ONLY"
    );
    collect(client, &sql, limit as usize, true).await
}

pub async fn count(client: &mut Session, reference: &str) -> Result<u64> {
    let (schema, name) = parts(reference);
    let sql = format!("SELECT COUNT_BIG(*) FROM {}", qualified(&schema, &name));
    let rows = catalog(client, &sql, &[]).await?;
    let value = rows
        .first()
        .and_then(|row| row.get::<i64, _>(0))
        .ok_or_else(|| anyhow!("No SQL Server count returned"))?;
    Ok(u64::try_from(value)?)
}

fn format_decimal(value: i128, scale: u8) -> String {
    if scale == 0 {
        return value.to_string();
    }
    let scale = usize::from(scale);
    let digits = format!("{:0width$}", value.unsigned_abs(), width = scale + 1);
    let (integer, fraction) = digits.split_at(digits.len() - scale);
    let sign = if value < 0 { "-" } else { "" };
    format!("{sign}{integer}.{fraction}")
}

fn cell_value(row: &Row, index: usize, cell: &ColumnData<'_>) -> Result<Value> {
    let result = match cell {
        ColumnData::U8(value) => json!(value),
        ColumnData::I16(value) => json!(value),
        ColumnData::I32(value) => json!(value),
        ColumnData::I64(value) => match value {
            Some(value) if value.unsigned_abs() > 9_007_199_254_740_991 => json!(value.to_string()),
            _ => json!(value),
        },
        ColumnData::F32(value) => json!(value),
        ColumnData::F64(value) => json!(value),
        ColumnData::Bit(value) => json!(value),
        ColumnData::String(value) => json!(value),
        ColumnData::Guid(value) => json!(value),
        ColumnData::Binary(value) => json!(value.as_ref().map(|data| STANDARD.encode(data))),
        ColumnData::Numeric(value) => {
            json!(value.map(|number| format_decimal(number.value(), number.scale())))
        }
        ColumnData::Xml(value) => json!(value.as_ref().map(|xml| xml.as_ref().as_ref())),
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            json!(row.try_get::<NaiveDateTime, _>(index)?)
        }
        ColumnData::DateTimeOffset(_) => json!(row.try_get::<DateTime<FixedOffset>, _>(index)?),
        ColumnData::Date(_) => json!(row.try_get::<NaiveDate, _>(index)?),
        ColumnData::Time(_) => json!(row.try_get::<NaiveTime, _>(index)?),
    };
    Ok(result)
}

pub async fn collect(
    client: &mut Session,
    sql: &str,
    max_rows: usize,
    table_page: bool,
) -> Result<QueryResult> {
    timeout(QUERY_TIMEOUT, async {
        let started = Instant::now();
        let mut stream = client.query(sql, &[]).await?;
        let mut columns = Vec::new();
        let mut rows = Vec::new();
        let mut bytes = 0;
        let mut has_more = false;
        while let Some(item) = stream.try_next().await? {
            match item {
                QueryItem::Metadata(metadata) => {
                    columns = metadata
                        .columns()
                        .iter()
                        .map(|column| column.name().to_owned())
                        .collect();
                }
                QueryItem::Row(row) => {
                    if rows.len() == max_rows {
                        has_more = true;
                        break;
                    }
                    let values = row
                        .cells()
                        .enumerate()
                        .map(|(index, (_, cell))| cell_value(&row, index, cell))
                        .collect::<Result<Vec<_>>>()?;
                    bytes += serde_json::to_vec(&values)?.len();
                    if bytes > MAX_RESULT_BYTES {
                        if table_page || rows.is_empty() {
                            return Err(anyhow!(
                                "SQL Server result exceeds 16 MiB. Select fewer columns or rows."
                            ));
                        }
                        has_more = true;
                        break;
                    }
                    rows.push(values);
                }
            }
        }
        Ok(QueryResult {
            columns,
            rows,
            affected_rows: 0,
            execution_time_ms: started.elapsed().as_millis() as u64,
            total_count: None,
            page: None,
            page_size: None,
            has_more: Some(has_more),
        })
    })
    .await
    .map_err(|_| anyhow!("SQL Server query timed out"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{
        connection_manager::ConnectionManager, execution_policy::SafetyMode,
        query_engine::QueryEngine,
    };

    #[test]
    fn identifiers_keep_schema_boundaries_and_escape_brackets() {
        let reference = postgres_table::encode("sales.eu", "Orders ] 2026");
        let (schema, table) = parts(&reference);
        assert_eq!(qualified(&schema, &table), "[sales.eu].[Orders ]] 2026]");
        assert_eq!(parts("orders"), ("dbo".into(), "orders".into()));
    }

    #[test]
    fn decimal_values_keep_their_sign_and_exact_scale() {
        assert_eq!(format_decimal(-1, 2), "-0.01");
        assert_eq!(format_decimal(-120, 2), "-1.20");
        assert_eq!(format_decimal(0, 3), "0.000");
        assert_eq!(format_decimal(i128::MIN, 0), i128::MIN.to_string());
    }

    #[tokio::test]
    #[ignore = "requires the disposable SQL Server TLS fixture; run bash scripts/sql-server-smoke.sh"]
    async fn sql_server_live_read_only() -> Result<()> {
        let port: u16 = std::env::var("SQLMATE_SQL_SERVER_PORT")?.parse()?;
        let password = std::env::var("SQLMATE_SQL_SERVER_PASSWORD")?;
        let ca = std::env::var("SQLMATE_SQL_SERVER_CA")?;
        let id = uuid::Uuid::new_v4();
        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": id, "name": "SQL Server fixture", "db_type": "SqlServer",
            "host": "localhost", "port": port, "username": "sqlmate_reader", "database": "sqlmate_smoke",
            "ssl_enabled": true, "ssl_mode": "verify-full", "ssl_ca_path": ca,
            "ssh_enabled": false, "safety_mode": "Silent", "ai_enabled": true,
        }))?;
        let manager = ConnectionManager::new();
        let mut missing_ca = config.clone();
        missing_ca.ssl_ca_path = None;
        assert!(manager
            .test_connection(missing_ca, Some(password.clone()))
            .await
            .is_err());
        let mut wrong_host = config.clone();
        wrong_host.host = Some("127.0.0.1".into());
        assert!(manager
            .test_connection(wrong_host, Some(password.clone()))
            .await
            .is_err());

        manager.connect(config, Some(password)).await?;
        assert_eq!(
            manager.execution_context(&id).await?,
            ("sqlmate_smoke".into(), SafetyMode::Safe)
        );
        assert!(manager
            .set_safety_mode(&id, SafetyMode::Silent)
            .await
            .is_err());
        assert!(manager.authorize_ai(&id).await.is_err());
        assert_eq!(
            QueryEngine::get_databases(&manager, &id).await?,
            ["sqlmate_smoke"]
        );
        let sidebar = QueryEngine::get_sidebar_items(&manager, &id).await?;
        assert!(sidebar
            .iter()
            .any(|table| table.name == "orders" && table.schema.as_deref() == Some("sales")));
        assert!(sidebar
            .iter()
            .any(|table| table.name == "orders" && table.schema.as_deref() == Some("dbo")));
        assert!(sidebar.iter().any(|table| table.name == "order_summary"
            && matches!(table.item_type, SidebarItemType::View)));
        let table = postgres_table::encode("sales", "orders");
        let structure = QueryEngine::get_table_structure(&manager, &id, &table).await?;
        assert!(structure
            .columns
            .iter()
            .any(|column| column.name == "id" && column.is_primary_key));
        let first = QueryEngine::get_table_data(
            &manager,
            &id,
            &table,
            1,
            0,
            vec![],
            None,
            None,
            vec![],
            None,
        )
        .await?;
        assert_eq!(first.rows[0][0], json!(1));
        assert_eq!(first.has_more, Some(true));
        let second = QueryEngine::get_table_data(
            &manager,
            &id,
            &table,
            1,
            1,
            vec![],
            Some("id".into()),
            Some("ASC".into()),
            vec![],
            None,
        )
        .await?;
        assert_eq!(second.rows[0][0], json!(2));
        assert_eq!(second.has_more, Some(false));
        assert_eq!(
            QueryEngine::get_table_count(&manager, &id, &table, vec![]).await?,
            2
        );
        let query = "WITH orders AS (SELECT id, amount, note FROM sales.orders) SELECT TOP (1) id, amount, note FROM orders ORDER BY id";
        let result = QueryEngine::execute_read_only_query(&manager, &id, query, None, None).await?;
        assert_eq!(result.rows, [vec![json!(1), json!("12.34"), Value::Null]]);
        let empty = QueryEngine::execute_read_only_query(
            &manager,
            &id,
            "SELECT id FROM sales.orders WHERE id = -1",
            None,
            None,
        )
        .await?;
        assert_eq!(empty.columns, ["id"]);
        assert!(empty.rows.is_empty());
        assert!(QueryEngine::execute_read_only_query(
            &manager,
            &id,
            "SELECT id INTO dbo.no FROM sales.orders",
            None,
            None
        )
        .await
        .is_err());
        assert!(
            QueryEngine::execute_query(&manager, &id, "DELETE FROM sales.orders", None, None)
                .await
                .is_err()
        );
        manager.disconnect(&id).await?;
        Ok(())
    }
}
