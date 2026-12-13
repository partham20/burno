//! GET EVENT STATUS NOTIFICATION, media class (MMC-6 §6.7).

use crate::bytes::*;
use crate::error::MmcError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaEventCode {
    NoChange,
    EjectRequest,
    NewMedia,
    MediaRemoval,
    MediaChanged,
    BgFormatCompleted,
    BgFormatRestarted,
    Other(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaEvent {
    pub event: MediaEventCode,
    pub present: bool,
    pub tray_open: bool,
}

impl MediaEvent {
    /// `None` when the drive reports No Event Available or another class.
    pub fn parse(b: &[u8]) -> Result<Option<Self>, MmcError> {
        if b.len() < 4 {
            return Err(MmcError::BadResponse("GESN header shorter than 4 bytes"));
        }
        if b[2] & 0x80 != 0 || b[2] & 7 != 4 || b.len() < 8 || be16(b, 0) < 6 {
            return Ok(None);
        }
        let event = match b[4] & 0x0F {
            0 => MediaEventCode::NoChange,
            1 => MediaEventCode::EjectRequest,
            2 => MediaEventCode::NewMedia,
            3 => MediaEventCode::MediaRemoval,
            4 => MediaEventCode::MediaChanged,
            5 => MediaEventCode::BgFormatCompleted,
            6 => MediaEventCode::BgFormatRestarted,
            x => MediaEventCode::Other(x),
        };
        Ok(Some(MediaEvent { event, present: b[5] & 2 != 0, tray_open: b[5] & 1 != 0 }))
    }

    pub fn encode(&self) -> Vec<u8> {
        let code = match self.event {
            MediaEventCode::NoChange => 0,
            MediaEventCode::EjectRequest => 1,
            MediaEventCode::NewMedia => 2,
            MediaEventCode::MediaRemoval => 3,
            MediaEventCode::MediaChanged => 4,
            MediaEventCode::BgFormatCompleted => 5,
            MediaEventCode::BgFormatRestarted => 6,
            MediaEventCode::Other(x) => x & 0x0F,
        };
        vec![0, 6, 4, 0x10, code, ((self.present as u8) << 1) | self.tray_open as u8, 0, 0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip() {
        let e = MediaEvent { event: MediaEventCode::NewMedia, present: true, tray_open: false };
        assert_eq!(MediaEvent::parse(&e.encode()).unwrap(), Some(e));
        assert_eq!(MediaEvent::parse(&[0, 2, 0x80, 0x10]).unwrap(), None);
        assert!(MediaEvent::parse(&[0, 2]).is_err());
    }
}
