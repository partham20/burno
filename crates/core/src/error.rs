//! Engine error type.

use crate::sense::{Sense, SenseClass};
use crate::transport::TransportError;
use std::fmt;

#[derive(Debug)]
pub enum MmcError {
    /// Command did not reach the drive.
    Transport(TransportError),
    /// CHECK CONDITION with parsed sense.
    Check(Sense),
    /// CHECK CONDITION but no usable sense data.
    CheckNoSense,
    /// Any other non-GOOD status (BUSY, RESERVATION CONFLICT, ...).
    Status(u8),
    /// Drive answered, but the data makes no sense.
    BadResponse(&'static str),
    /// Drive or medium lacks a required feature.
    Unsupported(&'static str),
    Cancelled,
}

impl MmcError {
    pub fn sense(&self) -> Option<&Sense> {
        match self {
            MmcError::Check(s) => Some(s),
            _ => None,
        }
    }
    pub fn class(&self) -> Option<SenseClass> {
        self.sense().map(Sense::class)
    }
}

impl fmt::Display for MmcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MmcError::Transport(e) => write!(f, "{e}"),
            MmcError::Check(s) => write!(f, "{s}"),
            MmcError::CheckNoSense => write!(f, "CHECK CONDITION without sense data"),
            MmcError::Status(s) => write!(f, "SCSI status {s:02X}h"),
            MmcError::BadResponse(w) => write!(f, "bad response: {w}"),
            MmcError::Unsupported(w) => write!(f, "unsupported: {w}"),
            MmcError::Cancelled => write!(f, "cancelled"),
        }
    }
}

impl std::error::Error for MmcError {}

impl From<TransportError> for MmcError {
    fn from(e: TransportError) -> Self {
        MmcError::Transport(e)
    }
}
