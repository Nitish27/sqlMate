use crate::core::connection_manager::ConnectionManager;
use crate::core::read_only_sql::validate_read_only_sql;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, OwnedRwLockReadGuard};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SafetyMode {
    #[default]
    Silent,
    Alert,
    Safe,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum Operation {
    Sql(String),
    RowChanges(serde_json::Value),
    CreateDatabase(String),
    CsvImport(serde_json::Value),
    SqlImport(serde_json::Value),
    StructureChanges(serde_json::Value),
    CreateTable(serde_json::Value),
    /// Edits to one Redis key, as the interface sent them.
    KeyChanges(serde_json::Value),
    /// Creating, renaming or deleting Redis keys.
    KeyAction(serde_json::Value),
    /// One console line that writes: `{ "db": 0, "line": "SET a 1" }`.
    RedisCommand(serde_json::Value),
    /// Creating, dropping or emptying a MongoDB collection, or dropping a database.
    CollectionAction(serde_json::Value),
    /// One Save in a MongoDB documents tab: edits, inserts and deletes, as the interface sent them.
    DocumentChanges(serde_json::Value),
    /// One MongoDB console statement that writes: `{ "db": "shop", "statement": { … } }`, the
    /// statement as the interface sent it.
    MongoStatement(serde_json::Value),
}

#[derive(Clone)]
struct Approval {
    connection_id: Uuid,
    database: String,
    operation: Operation,
    created_at: Instant,
}

#[derive(Default)]
pub struct ExecutionPolicy {
    approvals: Mutex<HashMap<Uuid, Approval>>,
}

impl ExecutionPolicy {
    pub async fn prepare(
        &self,
        mode: SafetyMode,
        connection_id: Uuid,
        database: &str,
        operation: Operation,
    ) -> Result<Uuid, String> {
        if mode != SafetyMode::Alert {
            return Err("This connection does not accept execution approvals".to_string());
        }
        let token = Uuid::new_v4();
        let mut approvals = self.approvals.lock().await;
        approvals.retain(|_, approval| approval.created_at.elapsed() < Duration::from_secs(120));
        approvals.insert(
            token,
            Approval {
                connection_id,
                database: database.to_string(),
                operation,
                created_at: Instant::now(),
            },
        );
        Ok(token)
    }

    pub async fn authorize(
        &self,
        mode: SafetyMode,
        connection_id: Uuid,
        actual_database: &str,
        expected_database: &str,
        operation: &Operation,
        approval_token: Option<Uuid>,
    ) -> Result<(), String> {
        if actual_database != expected_database {
            return Err("The database changed. Review the target and try again.".to_string());
        }
        match mode {
            SafetyMode::Silent => Ok(()),
            SafetyMode::Safe => match operation {
                Operation::Sql(sql) => validate_read_only_sql(sql),
                _ => Err("Read-only mode blocks data changes on this connection".to_string()),
            },
            SafetyMode::Alert => {
                let token =
                    approval_token.ok_or("This connection asks for confirmation, and this operation was not confirmed")?;
                let approval = self
                    .approvals
                    .lock()
                    .await
                    .remove(&token)
                    .ok_or("Approval expired or was already used")?;
                if approval.created_at.elapsed() >= Duration::from_secs(120)
                    || approval.connection_id != connection_id
                    || approval.database != actual_database
                    || approval.operation != *operation
                {
                    return Err(
                        "Approval does not match this connection, database, or operation"
                            .to_string(),
                    );
                }
                Ok(())
            }
        }
    }

    pub async fn revoke_connection(&self, connection_id: Uuid) {
        self.approvals
            .lock()
            .await
            .retain(|_, approval| approval.connection_id != connection_id);
    }
}

/// Checks an operation against the connection's safety mode and returns the guard that keeps the
/// connection, its database and its mode as they are until the operation ends.
pub async fn authorize_execution(
    manager: &ConnectionManager,
    policy: &ExecutionPolicy,
    connection_id: Uuid,
    expected_database: &str,
    operation: &Operation,
    approval_token: Option<Uuid>,
) -> Result<(OwnedRwLockReadGuard<()>, SafetyMode), String> {
    let guard = manager.execution_guard(&connection_id).await;
    let (database, mode) = manager.execution_context(&connection_id).await.map_err(|e| e.to_string())?;
    let config = manager.get_config(&connection_id).await.map_err(|error| error.to_string())?;
    if config.db_type.is_read_only_preview() {
        if database != expected_database {
            return Err("The database changed. Review the target and try again.".into());
        }
        if !matches!(operation, Operation::Sql(_)) || mode != SafetyMode::Safe {
            return Err("This read-only preview blocks data changes".into());
        }
        // These engines validate SQL with their own dialect before sending it.
        return Ok((guard, mode));
    }
    policy.authorize(mode, connection_id, &database, expected_database, operation, approval_token).await?;
    Ok((guard, mode))
}

#[cfg(test)]
mod tests {
    use super::{ExecutionPolicy, Operation, SafetyMode};
    use serde_json::json;
    use uuid::Uuid;

    #[tokio::test]
    async fn structure_changes_are_refused_read_only_and_approved_only_as_reviewed() {
        let policy = ExecutionPolicy::default();
        let connection_id = Uuid::new_v4();
        let reviewed = Operation::StructureChanges(json!({"table": "users", "base": "1", "changes": [{"kind": "drop_column", "name": "email"}]}));
        let other = Operation::StructureChanges(json!({"table": "users", "base": "1", "changes": [{"kind": "drop_column", "name": "name"}]}));
        let create = Operation::CreateTable(json!({"name": "t", "columns": []}));
        for operation in [&reviewed, &create] {
            assert!(policy.authorize(SafetyMode::Safe, connection_id, "dev", "dev", operation, None).await.is_err());
        }
        let token = policy.prepare(SafetyMode::Alert, connection_id, "dev", reviewed.clone()).await.unwrap();
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "dev", "dev", &other, Some(token)).await.is_err());
        let token = policy.prepare(SafetyMode::Alert, connection_id, "dev", reviewed.clone()).await.unwrap();
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "dev", "dev", &reviewed, Some(token)).await.is_ok());
    }

    #[tokio::test]
    async fn key_edits_are_refused_read_only_and_approved_only_as_reviewed() {
        let policy = ExecutionPolicy::default();
        let connection_id = Uuid::new_v4();
        let change = |value: &str| json!({"db": 0, "key": {"text": "k"}, "kind": "string", "changes": [{"op": "set_string", "expected": {"text": "a"}, "value": {"text": value}}]});
        let reviewed = Operation::KeyChanges(change("b"));
        let other = Operation::KeyChanges(change("c"));
        let delete = Operation::KeyAction(json!({"action": "delete", "db": 0, "keys": [{"text": "k"}]}));
        for operation in [&reviewed, &delete] {
            assert!(policy.authorize(SafetyMode::Safe, connection_id, "", "", operation, None).await.is_err());
            assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", operation, None).await.is_err());
        }
        let token = policy.prepare(SafetyMode::Alert, connection_id, "", reviewed.clone()).await.unwrap();
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &other, Some(token)).await.is_err());
        let token = policy.prepare(SafetyMode::Alert, connection_id, "", delete.clone()).await.unwrap();
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &reviewed, Some(token)).await.is_err());
        let token = policy.prepare(SafetyMode::Alert, connection_id, "", reviewed.clone()).await.unwrap();
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &reviewed, Some(token)).await.is_ok());
        assert!(policy.authorize(SafetyMode::Silent, connection_id, "", "", &delete, None).await.is_ok());
        let from_interface: Operation = serde_json::from_value(json!({"kind": "key_action", "payload": {"action": "delete"}})).unwrap();
        assert!(matches!(from_interface, Operation::KeyAction(_)));
    }

    #[tokio::test]
    async fn collection_actions_are_refused_read_only_and_approved_only_as_reviewed() {
        let policy = ExecutionPolicy::default();
        let connection_id = Uuid::new_v4();
        let drop = |collection: &str| Operation::CollectionAction(json!({"action": "drop", "db": "app", "collection": collection}));
        let reviewed = drop("orders");
        assert!(policy.authorize(SafetyMode::Safe, connection_id, "", "", &reviewed, None).await.is_err());
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &reviewed, None).await.is_err());
        let token = policy.prepare(SafetyMode::Alert, connection_id, "", reviewed.clone()).await.unwrap();
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &drop("users"), Some(token)).await.is_err());
        let token = policy.prepare(SafetyMode::Alert, connection_id, "", reviewed.clone()).await.unwrap();
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &reviewed, Some(token)).await.is_ok());
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &reviewed, Some(token)).await.is_err(), "a token is used once");
        assert!(policy.authorize(SafetyMode::Silent, connection_id, "", "", &reviewed, None).await.is_ok());
        let from_interface: Operation = serde_json::from_value(json!({"kind": "collection_action", "payload": {"action": "drop"}})).unwrap();
        assert!(matches!(from_interface, Operation::CollectionAction(_)));
    }

    #[tokio::test]
    async fn document_changes_are_refused_read_only_and_approved_only_as_reviewed() {
        let policy = ExecutionPolicy::default();
        let connection_id = Uuid::new_v4();
        let changes = |value: &str| Operation::DocumentChanges(json!({"db": "app", "collection": "orders", "edits": [{"id": "x", "changes": [{"op": "set", "value": value}]}]}));
        let reviewed = changes("a");
        assert!(policy.authorize(SafetyMode::Safe, connection_id, "", "", &reviewed, None).await.is_err());
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &reviewed, None).await.is_err());
        let token = policy.prepare(SafetyMode::Alert, connection_id, "", reviewed.clone()).await.unwrap();
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &changes("b"), Some(token)).await.is_err());
        let token = policy.prepare(SafetyMode::Alert, connection_id, "", reviewed.clone()).await.unwrap();
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &reviewed, Some(token)).await.is_ok());
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &reviewed, Some(token)).await.is_err(), "a token is used once");
        assert!(policy.authorize(SafetyMode::Silent, connection_id, "", "", &reviewed, None).await.is_ok());
        let from_interface: Operation = serde_json::from_value(json!({"kind": "document_changes", "payload": {"db": "app"}})).unwrap();
        assert!(matches!(from_interface, Operation::DocumentChanges(_)));
    }

    #[tokio::test]
    async fn console_writes_are_approved_only_for_the_reviewed_line_and_database() {
        let policy = ExecutionPolicy::default();
        let connection_id = Uuid::new_v4();
        let command = |db: u32, line: &str| Operation::RedisCommand(json!({"db": db, "line": line}));
        let reviewed = command(4, "SET a 1");
        assert!(policy.authorize(SafetyMode::Safe, connection_id, "", "", &reviewed, None).await.is_err());
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &reviewed, None).await.is_err());
        for other in [command(4, "SET a 2"), command(5, "SET a 1")] {
            let token = policy.prepare(SafetyMode::Alert, connection_id, "", reviewed.clone()).await.unwrap();
            assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &other, Some(token)).await.is_err());
        }
        let token = policy.prepare(SafetyMode::Alert, connection_id, "", reviewed.clone()).await.unwrap();
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &reviewed, Some(token)).await.is_ok());
        assert!(policy.authorize(SafetyMode::Silent, connection_id, "", "", &reviewed, None).await.is_ok());
        let from_interface: Operation =
            serde_json::from_value(json!({"kind": "redis_command", "payload": {"db": 4, "line": "SET a 1"}})).unwrap();
        assert_eq!(from_interface, reviewed);
    }

    #[tokio::test]
    async fn mongo_statements_are_approved_only_as_reviewed_on_their_database() {
        let policy = ExecutionPolicy::default();
        let connection_id = Uuid::new_v4();
        let statement = |db: &str, filter: &str| {
            Operation::MongoStatement(json!({"db": db, "statement": {"kind": "call", "db": null, "collection": "users", "method": "deleteOne", "args": [filter], "chain": []}}))
        };
        let reviewed = statement("shop", "a");
        assert!(policy.authorize(SafetyMode::Safe, connection_id, "", "", &reviewed, None).await.unwrap_err().contains("Read-only"));
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &reviewed, None).await.is_err());
        for other in [statement("shop", "b"), statement("sales", "a")] {
            let token = policy.prepare(SafetyMode::Alert, connection_id, "", reviewed.clone()).await.unwrap();
            assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &other, Some(token)).await.is_err());
        }
        let token = policy.prepare(SafetyMode::Alert, connection_id, "", reviewed.clone()).await.unwrap();
        assert!(policy.authorize(SafetyMode::Alert, connection_id, "", "", &reviewed, Some(token)).await.is_ok());
        assert!(policy.authorize(SafetyMode::Silent, connection_id, "", "", &reviewed, None).await.is_ok());
        let from_interface: Operation = serde_json::from_value(json!({"kind": "mongo_statement", "payload": {"db": "shop"}})).unwrap();
        assert!(matches!(from_interface, Operation::MongoStatement(_)));
    }

    #[tokio::test]
    async fn approval_is_bound_to_connection_database_and_exact_sql_and_used_once() {
        let policy = ExecutionPolicy::default();
        let connection_id = Uuid::new_v4();
        let operation = Operation::Sql("DELETE FROM users".to_string());
        let token = policy
            .prepare(SafetyMode::Alert, connection_id, "dev", operation.clone())
            .await
            .unwrap();
        assert!(policy
            .authorize(
                SafetyMode::Alert,
                connection_id,
                "prod",
                "dev",
                &operation,
                Some(token)
            )
            .await
            .is_err());
        assert!(policy
            .authorize(
                SafetyMode::Alert,
                connection_id,
                "dev",
                "dev",
                &Operation::Sql("DELETE FROM admins".to_string()),
                Some(token)
            )
            .await
            .is_err());
        assert!(policy
            .authorize(
                SafetyMode::Alert,
                connection_id,
                "dev",
                "dev",
                &operation,
                Some(token)
            )
            .await
            .is_err());
        let token = policy
            .prepare(SafetyMode::Alert, connection_id, "dev", operation.clone())
            .await
            .unwrap();
        assert!(policy
            .authorize(
                SafetyMode::Alert,
                connection_id,
                "dev",
                "dev",
                &operation,
                Some(token)
            )
            .await
            .is_ok());
        assert!(policy
            .authorize(
                SafetyMode::Alert,
                connection_id,
                "dev",
                "dev",
                &operation,
                Some(token)
            )
            .await
            .is_err());
    }

    #[tokio::test]
    async fn safe_blocks_execution_even_with_approval_and_silent_rejects_stale_context() {
        let policy = ExecutionPolicy::default();
        let connection_id = Uuid::new_v4();
        let operation = Operation::RowChanges(json!({"table_name": "users", "changes": []}));
        let token = policy
            .prepare(SafetyMode::Alert, connection_id, "dev", operation.clone())
            .await
            .unwrap();
        assert!(policy
            .authorize(
                SafetyMode::Safe,
                connection_id,
                "dev",
                "dev",
                &operation,
                Some(token)
            )
            .await
            .is_err());
        assert!(policy
            .authorize(
                SafetyMode::Silent,
                connection_id,
                "prod",
                "dev",
                &operation,
                None
            )
            .await
            .is_err());
        assert!(policy
            .authorize(
                SafetyMode::Silent,
                connection_id,
                "dev",
                "dev",
                &operation,
                None
            )
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn safe_allows_select_but_never_approves_writes() {
        let policy = ExecutionPolicy::default();
        let connection_id = Uuid::new_v4();
        assert!(policy
            .authorize(
                SafetyMode::Safe,
                connection_id,
                "dev",
                "dev",
                &Operation::Sql("SELECT * FROM users".to_string()),
                None,
            )
            .await
            .is_ok());
        assert!(policy
            .authorize(
                SafetyMode::Safe,
                connection_id,
                "dev",
                "dev",
                &Operation::Sql("DELETE FROM users".to_string()),
                None,
            )
            .await
            .is_err());
        assert!(policy
            .authorize(
                SafetyMode::Safe,
                connection_id,
                "dev",
                "prod",
                &Operation::Sql("SELECT * FROM users".to_string()),
                None,
            )
            .await
            .is_err());
    }

    #[tokio::test]
    async fn changing_connection_policy_revokes_pending_approval() {
        let policy = ExecutionPolicy::default();
        let connection_id = Uuid::new_v4();
        let operation = Operation::Sql("DROP TABLE users".to_string());
        let token = policy
            .prepare(SafetyMode::Alert, connection_id, "dev", operation.clone())
            .await
            .unwrap();
        policy.revoke_connection(connection_id).await;
        assert!(policy
            .authorize(
                SafetyMode::Alert,
                connection_id,
                "dev",
                "dev",
                &operation,
                Some(token)
            )
            .await
            .is_err());
    }

    #[test]
    fn operation_payload_matches_the_frontend_contract() {
        let operation: Operation = serde_json::from_value(json!({
            "kind": "sql", "payload": "SELECT 1"
        }))
        .unwrap();
        assert_eq!(operation, Operation::Sql("SELECT 1".to_string()));
        assert_eq!(
            serde_json::to_value(operation).unwrap(),
            json!({
                "kind": "sql", "payload": "SELECT 1"
            })
        );
        let row_changes: Operation = serde_json::from_value(json!({
            "kind": "row_changes", "payload": {
                "table_name": "users", "primary_key_columns": ["id"], "changes": []
            }
        }))
        .unwrap();
        assert!(matches!(row_changes, Operation::RowChanges(_)));
    }
}
