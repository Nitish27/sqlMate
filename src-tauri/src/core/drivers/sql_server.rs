use super::{require_no_filters, Driver, Page, SqlDriver};
use crate::core::dialect::Browse;
use crate::core::query_engine::MAX_QUERY_RESULT_ROWS;
use crate::core::{
    connection_manager::ConnectionManager, postgres_table, sql_server_adapter as adapter,
    sql_server_policy, FilterConfig, QueryResult, SidebarItem, SidebarItemType, TableStructure,
};
use anyhow::{bail, Result};
use async_trait::async_trait;
use uuid::Uuid;

/// Read-only preview. Every call opens its own session.
pub struct SqlServer<'a> {
    pub manager: &'a ConnectionManager,
    pub id: Uuid,
    pub database: Option<String>,
}

#[async_trait]
impl Driver for SqlServer<'_> {
    async fn databases(&self) -> Result<Vec<String>> {
        Ok(self.database.iter().cloned().collect())
    }
}

#[async_trait]
impl SqlDriver for SqlServer<'_> {

    async fn sidebar(&self) -> Result<Vec<SidebarItem>> {
        adapter::sidebar(&mut self.manager.sql_server_session(&self.id).await?).await
    }

    async fn tables(&self) -> Result<Vec<String>> {
        Ok(self.sidebar().await?.into_iter()
            .filter(|item| matches!(item.item_type, SidebarItemType::Table))
            .map(|item| postgres_table::encode(item.schema.as_deref().unwrap_or("dbo"), &item.name))
            .collect())
    }

    async fn structure(&self, table: &str) -> Result<TableStructure> {
        adapter::structure(&mut self.manager.sql_server_session(&self.id).await?, table).await
    }

    async fn completion_columns(&self, table: &str, schema: Option<&str>) -> Result<Vec<String>> {
        let table = postgres_table::encode(schema.unwrap_or("dbo"), table);
        Ok(self.structure(&table).await?.columns.into_iter().map(|column| column.name).collect())
    }

    async fn table_data(&self, browse: &Browse) -> Result<QueryResult> {
        require_no_filters(&browse.filters)?;
        if browse.seek_after.is_some() {
            bail!("Keyset paging is not available for SQL Server");
        }
        let mut client = self.manager.sql_server_session(&self.id).await?;
        adapter::table_data(&mut client, &browse.table, browse.limit, browse.offset,
            browse.sort_column.as_deref(), browse.sort_direction.as_deref()).await
    }

    async fn count(&self, table: &str, filters: &[FilterConfig]) -> Result<u64> {
        require_no_filters(filters)?;
        adapter::count(&mut self.manager.sql_server_session(&self.id).await?, table).await
    }

    async fn query(&self, sql: &str, page: Page, _read_only: bool) -> Result<QueryResult> {
        if page.number.unwrap_or(0) > 0 {
            bail!("SQL Server query results use a bounded preview; paginate in your SELECT");
        }
        sql_server_policy::validate_select(sql).map_err(anyhow::Error::msg)?;
        let limit = page.size.map_or(MAX_QUERY_RESULT_ROWS, u64::from).clamp(1, MAX_QUERY_RESULT_ROWS);
        let mut client = self.manager.sql_server_session(&self.id).await?;
        adapter::collect(&mut client, sql, limit as usize, false).await
    }
}
