//! The one seam between the OS-independent engine and the OS.

use crate::sense::SenseBuf;
use std::fmt;
use std::time::Duration;

/// Direction and buffer of the data phase.
pub enum DataDir<'a> {
    None,
    /// Device -> host.
    In(&'a mut [u8]),
    /// Host -> device.
    Out(&'a [u8]),
}

impl DataDir<'_> {
    pub fn len(&self) -> usize {
        match self {
            DataDir::None => 0,
            DataDir::In(b) => b.len(),
            DataDir::Out(b) => b.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn label(&self) -> &'static str {
        match self {
            DataDir::None => "none",
            DataDir::In(_) => "in",
            DataDir::Out(_) => "out",
        }
    }
}

/// SCSI status byte values (SAM).
pub mod status {
    pub const GOOD: u8 = 0x00;
    pub const CHECK_CONDITION: u8 = 0x02;
    pub const BUSY: u8 = 0x08;
    pub const RESERVATION_CONFLICT: u8 = 0x18;
}

/// Result of one command at the transport level. A CHECK CONDITION is *not*
/// a transport error; it is returned here and interpreted by [`crate::Drive`].
#[derive(Debug, Clone)]
pub struct ScsiReply {
    pub status: u8,
    pub sense: SenseBuf,
    /// Bytes actually moved in the data phase (residual already subtracted).
    pub transferred: usize,
}

impl ScsiReply {
    pub fn good(transferred: usize) -> Self {
        Self { status: status::GOOD, sense: SenseBuf::default(), transferred }
    }
    pub fn check(sense: SenseBuf) -> Self {
        Self { status: status::CHECK_CONDITION, sense, transferred: 0 }
    }
}

/// The command never reached the drive, or the OS rejected it.
#[derive(Debug)]
pub enum TransportError {
    Io(std::io::Error),
    InvalidCdb(&'static str),
    NotFound(String),
    Unsupported(&'static str),
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransportError::Io(e) => write!(f, "OS error: {e}"),
            TransportError::InvalidCdb(w) => write!(f, "invalid CDB: {w}"),
            TransportError::NotFound(d) => write!(f, "drive not found: {d}"),
            TransportError::Unsupported(w) => write!(f, "unsupported: {w}"),
        }
    }
}

impl std::error::Error for TransportError {}

impl From<std::io::Error> for TransportError {
    fn from(e: std::io::Error) -> Self {
        TransportError::Io(e)
    }
}

/// One open drive. Owned by exactly one thread (Send, not Sync).
pub trait ScsiTransport: Send {
    fn execute(&mut self, cdb: &[u8], data: DataDir<'_>, timeout: Duration) -> Result<ScsiReply, TransportError>;

    /// Largest data phase the adapter accepts in one command.
    fn max_transfer(&self) -> usize {
        64 * 1024
    }

    /// Required data buffer alignment in bytes (power of two).
    fn alignment(&self) -> usize {
        1
    }

    /// Take (`true`) or release exclusive access for a burn so the OS and other apps keep off the drive
    /// (Windows: IOCTL_CDROM_EXCLUSIVE_ACCESS). Returns `false` where the platform has no such lock.
    fn exclusive(&mut self, _on: bool) -> Result<bool, TransportError> {
        Ok(false)
    }
}

impl<T: ScsiTransport + ?Sized> ScsiTransport for Box<T> {
    fn execute(&mut self, cdb: &[u8], data: DataDir<'_>, timeout: Duration) -> Result<ScsiReply, TransportError> {
        (**self).execute(cdb, data, timeout)
    }
    fn max_transfer(&self) -> usize {
        (**self).max_transfer()
    }
    fn alignment(&self) -> usize {
        (**self).alignment()
    }
    fn exclusive(&mut self, on: bool) -> Result<bool, TransportError> {
        (**self).exclusive(on)
    }
}

/// How a platform names a drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveId {
    /// Short user-facing name, e.g. `E:`.
    pub name: String,
    /// OS path used to open it, e.g. `\\.\E:`.
    pub path: String,
}

/// Per-OS drive discovery.
pub trait Platform {
    type Transport: ScsiTransport;
    fn enumerate(&self) -> Result<Vec<DriveId>, TransportError>;
    fn open(&self, id: &DriveId) -> Result<Self::Transport, TransportError>;
}
