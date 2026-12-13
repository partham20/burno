//! BurnO desktop app: project files and the job queue. The Tauri shell (`src/main.rs`, feature
//! `app`) only wires these to the web UI in `ui/`; every disc operation runs the same command
//! line as the `burno` CLI.

pub mod project;
pub mod queue;
