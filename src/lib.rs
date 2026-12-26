//! machinestream-mcp: an MCP server whose job is remote checks, and the way back to the last
//! ones that passed.
//!
//! MachineStream runs an AI coding agent's tests, type checks, linters and builds remotely,
//! on the exact state of the checkout, and returns the same exit code and output a local
//! run gives. The client side of that (the snapshot of the checkout, the stream a run is
//! answered on, the catalog of tools, sign-in) lives in the engine crates shared with the
//! ContextStream MCP server. This crate is the small MCP surface and the CLI around them.

pub mod billing;
pub mod bisect;
pub mod catalog;
pub mod check;
pub mod checkouts;
pub mod cli;
pub mod client_folders;
pub mod config;
pub mod credentials;
pub mod engine;
pub mod first_check;
pub mod for_others;
pub mod format;
pub mod green;
pub mod how_it_fails;
pub mod http;
pub mod install;
pub mod newer;
pub mod nothing_there;
pub mod on_commit;
pub mod own_programs;
pub mod peer;
pub mod push_checks;
pub mod ready;
pub mod routing;
pub mod runlog;
pub mod server;
pub mod setup;
pub mod setup_cli;
pub mod status;
pub mod steady;
