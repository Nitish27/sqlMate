use crate::core::{connection_manager::ConnectionManager, AppState};
use crate::exporter::table_export::{export_script, export_table, Format, Selection};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;

#[derive(Serialize, Clone)]
pub struct ExportProgress {
    pub export_id: String,
    pub current_table: String,
    pub rows_exported: u64,
    pub status: String, // "processing" | "complete" | "error"
    pub error: Option<String>,
}

#[derive(Deserialize, Debug)]
pub struct ExportOptions {
    pub tables: Vec<String>,
    pub output_path: String,
    pub format: String, // "csv" | "json" | "sql"
    pub include_schema: bool,
    pub include_data: bool,
}

fn multi_table_path(base: &str, table: &str, index: usize, extension: &str) -> String {
    let suffix: String = table.chars().take(80).map(|ch| {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') { ch } else { '_' }
    }).collect();
    format!("{base}_{}_{suffix}.{extension}", index + 1)
}

#[tauri::command]
pub async fn export_data(
    app_handle: AppHandle,
    state: State<'_, AppState>,
    connection_id: Uuid,
    export_id: String,
    options: ExportOptions,
) -> std::result::Result<(), String> {
    let manager = state.connection_manager.clone();

    tokio::spawn(async move {
        let emit = |progress: ExportProgress| {
            let _ = app_handle.emit("export-progress", progress);
        };
        if let Err(error) =
            export_tables(&emit, &manager, &connection_id, &export_id, &options).await
        {
            emit(ExportProgress {
                export_id: export_id.clone(),
                current_table: "".to_string(),
                rows_exported: 0,
                status: "error".to_string(),
                error: Some(error.to_string()),
            });
        }
    });

    Ok(())
}

pub async fn export_tables(
    emit: &(dyn Fn(ExportProgress) + Send + Sync),
    manager: &ConnectionManager,
    connection_id: &Uuid,
    export_id: &str,
    options: &ExportOptions,
) -> Result<()> {
    let format = Format::parse(&options.format)?;
    let report = |table: &str, rows_exported: u64, status: &str| {
        emit(ExportProgress {
            export_id: export_id.to_string(),
            current_table: table.to_string(),
            rows_exported,
            status: status.to_string(),
            error: None,
        })
    };

    let mut total = 0;
    if format == Format::Sql {
        export_script(
            manager,
            connection_id,
            &options.tables,
            options.include_schema,
            options.include_data,
            &options.output_path,
            &|table, rows| report(table, rows, "processing"),
        )
        .await?;
    } else {
        for (index, table) in options.tables.iter().enumerate() {
            let path = if options.tables.len() > 1 {
                multi_table_path(&options.output_path, table, index, &options.format)
            } else {
                options.output_path.clone()
            };
            total += export_table(
                manager,
                connection_id,
                table,
                &Selection::default(),
                format,
                &path,
                &|rows| report(table, rows, "processing"),
            )
            .await?;
        }
    }
    report("", total, "complete");
    Ok(())
}
