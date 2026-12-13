//! BurnO core engine.
//!
//! OS-independent: everything talks to a drive through [`ScsiTransport`].
//! Platform crates (e.g. `burno-platform-win`) supply the transport and
//! drive enumeration. No `unsafe` in this crate.
#![forbid(unsafe_code)]

pub mod buf;
pub mod cdb;
pub mod config;
pub mod drive;
pub mod error;
pub mod hex;
pub mod inquiry;
pub mod logging;
pub mod mock;
pub mod sense;
pub mod transport;

pub use drive::Drive;
pub use error::MmcError;
pub use sense::{Sense, SenseClass, SenseKey};
pub use transport::{DataDir, DriveId, Platform, ScsiReply, ScsiTransport, TransportError};
