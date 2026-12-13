//! BurnO file systems.
//!
//! * [`tree`]: the file tree to burn (host files, in-memory files).
//! * [`iso9660`]: streaming ISO 9660 + Joliet image builder with El Torito boot entries; the
//!   result is a [`burno_core::burn::Source`], so it is burned without a temporary image file.
//! * [`udf`]: UDF 1.02 / 2.01 / 2.50 / 2.60 bridge written into the same image.
//! * [`video`]: DVD-Video and BD-Video layouts (file order, IFO checks, cell boundaries).
//! * [`reader`]: walks ISO 9660 / Joliet and UDF trees (tests, verification, multisession import).
#![forbid(unsafe_code)]

pub mod iso9660;
pub mod reader;
pub mod time;
pub mod tree;
pub mod udf;
pub mod video;

pub use iso9660::{BiosBoot, BootOptions, IsoImage, IsoOptions};
pub use tree::{Content, Dir, FileEntry, Node};
pub use udf::UdfRev;
