//! BurnO desktop app: project files, the job queue, start-up arguments, Explorer integration and
//! portable mode. The Tauri shell (`src/main.rs`, feature `app`) only wires these to the web UI
//! in `ui/`; every disc operation runs the same command line as the `burno` CLI.

pub mod launch;
pub mod portable;
pub mod project;
pub mod queue;
pub mod shell;
