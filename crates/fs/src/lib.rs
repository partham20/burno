//! BurnO file systems.
//!
//! * [`tree`]: the file tree to burn (host files, in-memory files).
//! * [`iso9660`]: streaming ISO 9660 + Joliet image builder with El Torito boot entries; the
//!   result is a [`burno_core::burn::Source`], so it is burned without a temporary image file.
//! * [`reader`]: walks an ISO 9660 / Joliet directory tree (tests, verification, multisession import).
#![forbid(unsafe_code)]

pub mod iso9660;
pub mod reader;
pub mod time;
pub mod tree;

pub use iso9660::{BiosBoot, BootOptions, IsoImage, IsoOptions};
pub use tree::{Content, Dir, FileEntry, Node};
