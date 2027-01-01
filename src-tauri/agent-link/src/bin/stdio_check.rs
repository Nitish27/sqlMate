//! A check for Windows CI. The release app is a GUI-subsystem program (no console), and AI clients
//! start `sqlmate-db.exe --mcp` with pipes. This program is built the same way and runs the same
//! helper code, with no key and no app, so it must answer a request with an error on stdout.
#![windows_subsystem = "windows"]

use sqlmate_agent_link::{helper, paths};

fn main() {
    // A folder that does not exist: no key, so the helper answers that agents are turned off.
    let folder = std::env::temp_dir().join(format!("sqlmate-stdio-check-{}", std::process::id()));
    std::env::set_var(paths::DIR_ENV, folder);
    std::env::set_var(helper::NO_LAUNCH_ENV, "1");
    std::process::exit(helper::main());
}
