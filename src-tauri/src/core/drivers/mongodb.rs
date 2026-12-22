use super::{DocumentDriver, Driver};
use crate::core::document::ServerInfo;
use crate::core::mongo_adapter::{is_unauthorized, Session};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::sync::Arc;

pub struct MongoDb {
    pub session: Arc<Session>,
}

#[async_trait]
impl Driver for MongoDb {
    /// The databases this user may read. A user who may not list them gets the default database
    /// and the one they sign in to.
    async fn databases(&self) -> Result<Vec<String>> {
        match self.session.client.list_database_names().authorized_databases(true).await {
            Ok(names) => Ok(names),
            Err(error) if is_unauthorized(&error) => Ok(self.session.fallback_databases.clone()),
            Err(error) => Err(anyhow!("{}", error.kind)),
        }
    }
}

#[async_trait]
impl DocumentDriver for MongoDb {
    fn server(&self) -> ServerInfo {
        self.session.server.clone()
    }
}
