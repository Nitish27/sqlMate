use super::{Driver, KeyValueDriver};
use crate::core::key_value::Keyspace;
use crate::core::redis_adapter::Session;
use anyhow::Result;
use async_trait::async_trait;
use std::sync::Arc;

pub struct Redis {
    pub session: Arc<Session>,
}

#[async_trait]
impl Driver for Redis {
    /// Redis numbers its databases; the names are those numbers.
    async fn databases(&self) -> Result<Vec<String>> {
        Ok((0..self.session.database_count).map(|index| index.to_string()).collect())
    }
}

#[async_trait]
impl KeyValueDriver for Redis {
    async fn keyspace(&self) -> Result<Keyspace> {
        self.session.keyspace().await
    }
}
