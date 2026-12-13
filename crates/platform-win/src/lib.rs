//! BurnO Windows platform: SPTI transport and optical drive enumeration.
//!
//! The only crate with Win32 `unsafe`. Every `unsafe` block has a SAFETY note.
//! On non-Windows targets this crate is empty.
#![cfg(windows)]

mod spti;

pub use spti::{SptiTransport, WinPlatform};
