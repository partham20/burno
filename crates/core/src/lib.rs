//! BurnO core engine.
//!
//! OS-independent: everything talks to a drive through [`ScsiTransport`].
//! Platform crates (e.g. `burno-platform-win`) supply the transport and
//! drive enumeration. No `unsafe` in this crate.
#![forbid(unsafe_code)]

pub mod buf;
pub mod burn;
pub mod bytes;
pub mod cdb;
pub mod cdburn;
pub mod cdtext;
pub mod config;
pub mod cue;
pub mod drive;
pub mod erase;
pub mod error;
pub mod events;
pub mod hex;
pub mod info;
pub mod inquiry;
pub mod job;
pub mod layer;
pub mod logging;
pub mod media;
pub mod mock;
pub mod modepage;
pub mod perf;
pub mod read;
pub mod rip;
pub mod scan;
pub mod sector;
pub mod sense;
pub mod sim;
pub mod store;
pub mod structure;
pub mod toc;
pub mod transport;

pub use drive::Drive;
pub use error::MmcError;
pub use sense::{Sense, SenseClass, SenseKey};
pub use transport::{DataDir, DriveId, Platform, ScsiReply, ScsiTransport, TransportError};
