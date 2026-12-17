use super::{require_no_filters, Driver, Page, SqlDriver};
use crate::core::dialect::Browse;
use crate::core::query_engine::MAX_QUERY_RESULT_ROWS;
use crate::core::{
    clickhouse_adapter::Session, FilterConfig, QueryResult, SidebarItem, SidebarItemType, TableStructure,
};
use anyhow::{bail, Result};
use async_trait::async_trait;

/// Read-only preview over HTTPS.
pub struct ClickHouse {
    pub session: Session,
    pub database: Option<String>,
}

#[async_trait]
impl Driver for ClickHouse {
    async fn databases(&self) -> Result<Vec<String>> {
        Ok(self.database.iter().cloned().collect())
    }
}

#[async_trait]
impl SqlDriver for ClickHouse {

    async fn sidebar(&self) -> Result<Vec<SidebarItem>> {
        self.session.sidebar().await
    }

    async fn tables(&self) -> Result<Vec<String>> {
        Ok(self.sidebar().await?.into_iter()
            .filter(|item| matches!(item.item_type, SidebarItemType::Table))
            .map(|item| item.name)
            .collect())
    }

    async fn structure(&self, table: &str) -> Result<TableStructure> {
        self.session.structure(table).await
    }

    async fn completion_columns(&self, table: &str, schema: Option<&str>) -> Result<Vec<String>> {
        if schema.is_some() && schema != self.database.as_deref() {
            return Ok(Vec::new());
        }
        Ok(self.structure(table).await?.columns.into_iter().map(|column| column.name).collect())
    }

    async fn table_data(&self, browse: &Browse) -> Result<QueryResult> {
        require_no_filters(&browse.filters)?;
        if browse.seek_after.is_some() {
            bail!("Keyset paging is not available for ClickHouse");
        }
        self.session.table_data(&browse.table, browse.limit, browse.offset,
            browse.sort_column.as_deref(), browse.sort_direction.as_deref()).await
    }

    async fn count(&self, table: &str, filters: &[FilterConfig]) -> Result<u64> {
        require_no_filters(filters)?;
        self.session.count(table).await
    }

    async fn query(&self, sql: &str, page: Page, _read_only: bool) -> Result<QueryResult> {
        if page.number.unwrap_or(0) > 0 {
            bail!("ClickHouse query results use a bounded preview; paginate in your SELECT");
        }
        let limit = page.size.map_or(MAX_QUERY_RESULT_ROWS, u64::from).clamp(1, MAX_QUERY_RESULT_ROWS);
        self.session.query(sql, limit as usize).await
    }
}
