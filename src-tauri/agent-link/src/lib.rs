//! How SqlMate's MCP helper (`sqlmate-db --mcp`) finds the running app, proves it may talk to it,
//! and carries the client's messages. Nothing here knows MCP or Tauri, so it builds and tests
//! quickly on every platform, Windows included.
pub mod handshake;
pub mod helper;
pub mod paths;
pub mod transport;
