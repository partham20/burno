//! BurnO images: sources to burn from, and the image-backed virtual drive.
#![forbid(unsafe_code)]

pub mod cd;
pub mod iso;
pub mod virt;

pub use iso::{ImageSource, Iso};
pub use virt::{VirtualPlatform, VirtualSpec};
