// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // What AI clients start: it carries their messages to the running app, with no window.
    if std::env::args().nth(1).as_deref() == Some("--mcp") {
        std::process::exit(sqlmate_agent_link::helper::main());
    }
    sqlmate_db_lib::run()
}
