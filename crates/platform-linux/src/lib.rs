//! BurnO Linux platform: SG_IO transport on `/dev/srN` and drive enumeration from sysfs.
//!
//! The only crate with Linux `unsafe`. Every `unsafe` block has a SAFETY note.
//! On other targets this crate is empty.
#![cfg(target_os = "linux")]

mod sgio;
mod sysfs;

pub use sgio::{LinuxPlatform, SgTransport};
pub use sysfs::{list_sr, max_transfer_from_kb, mount_point};
