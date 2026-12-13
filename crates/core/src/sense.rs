//! Sense data parsing and classification (SPC-4 fixed + descriptor formats).

use std::fmt;

pub const SENSE_LEN: usize = 32;

/// Raw sense bytes as returned by the transport.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SenseBuf {
    pub bytes: [u8; SENSE_LEN],
    pub len: u8,
}

impl Default for SenseBuf {
    fn default() -> Self {
        Self { bytes: [0; SENSE_LEN], len: 0 }
    }
}

impl fmt::Debug for SenseBuf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SenseBuf[{}]", crate::hex::bytes(self.as_slice()))
    }
}

impl SenseBuf {
    pub fn from_slice(b: &[u8]) -> Self {
        let mut s = Self::default();
        let n = b.len().min(SENSE_LEN);
        s.bytes[..n].copy_from_slice(&b[..n]);
        s.len = n as u8;
        s
    }
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }
    pub fn parse(&self) -> Option<Sense> {
        Sense::parse(self.as_slice())
    }
    /// Build fixed-format (70h) sense. Used by mock/virtual drives and tests.
    pub fn fixed(key: SenseKey, asc: u8, ascq: u8) -> Self {
        let mut b = [0u8; 18];
        b[0] = 0x70;
        b[2] = key.code();
        b[7] = 10;
        b[12] = asc;
        b[13] = ascq;
        Self::from_slice(&b)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SenseKey {
    NoSense,
    RecoveredError,
    NotReady,
    MediumError,
    HardwareError,
    IllegalRequest,
    UnitAttention,
    DataProtect,
    BlankCheck,
    VendorSpecific,
    CopyAborted,
    AbortedCommand,
    VolumeOverflow,
    Miscompare,
    Other(u8),
}

impl SenseKey {
    pub fn from_code(c: u8) -> Self {
        match c & 0x0F {
            0x0 => Self::NoSense,
            0x1 => Self::RecoveredError,
            0x2 => Self::NotReady,
            0x3 => Self::MediumError,
            0x4 => Self::HardwareError,
            0x5 => Self::IllegalRequest,
            0x6 => Self::UnitAttention,
            0x7 => Self::DataProtect,
            0x8 => Self::BlankCheck,
            0x9 => Self::VendorSpecific,
            0xA => Self::CopyAborted,
            0xB => Self::AbortedCommand,
            0xD => Self::VolumeOverflow,
            0xE => Self::Miscompare,
            x => Self::Other(x),
        }
    }
    pub fn code(self) -> u8 {
        match self {
            Self::NoSense => 0x0,
            Self::RecoveredError => 0x1,
            Self::NotReady => 0x2,
            Self::MediumError => 0x3,
            Self::HardwareError => 0x4,
            Self::IllegalRequest => 0x5,
            Self::UnitAttention => 0x6,
            Self::DataProtect => 0x7,
            Self::BlankCheck => 0x8,
            Self::VendorSpecific => 0x9,
            Self::CopyAborted => 0xA,
            Self::AbortedCommand => 0xB,
            Self::VolumeOverflow => 0xD,
            Self::Miscompare => 0xE,
            Self::Other(x) => x & 0x0F,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::NoSense => "NO SENSE",
            Self::RecoveredError => "RECOVERED ERROR",
            Self::NotReady => "NOT READY",
            Self::MediumError => "MEDIUM ERROR",
            Self::HardwareError => "HARDWARE ERROR",
            Self::IllegalRequest => "ILLEGAL REQUEST",
            Self::UnitAttention => "UNIT ATTENTION",
            Self::DataProtect => "DATA PROTECT",
            Self::BlankCheck => "BLANK CHECK",
            Self::VendorSpecific => "VENDOR SPECIFIC",
            Self::CopyAborted => "COPY ABORTED",
            Self::AbortedCommand => "ABORTED COMMAND",
            Self::VolumeOverflow => "VOLUME OVERFLOW",
            Self::Miscompare => "MISCOMPARE",
            Self::Other(_) => "RESERVED",
        }
    }
}

/// What the engine should do about a sense condition (PLAN.md §2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SenseClass {
    /// Not an error (NO SENSE / RECOVERED).
    Ok,
    /// Drive busy / becoming ready / long op in progress: poll and retry.
    Busy,
    /// No medium present.
    NoMedium,
    /// Medium error (read/write failure on the disc).
    Media,
    /// Drive hardware failure.
    Hardware,
    /// Command or parameter not supported, or an engine bug.
    IllegalRequest,
    /// Medium changed / reset: re-read state, retry once.
    UnitAttention,
    /// Write protected.
    DataProtect,
    /// Transient abort: retry.
    Aborted,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sense {
    pub key: SenseKey,
    pub asc: u8,
    pub ascq: u8,
    /// Progress indication (0..=65535 of 65536) when SKSV is set on NOT READY / NO SENSE.
    pub progress: Option<u16>,
}

impl Sense {
    pub fn new(key: SenseKey, asc: u8, ascq: u8) -> Self {
        Self { key, asc, ascq, progress: None }
    }

    /// Parse fixed (70h/71h) or descriptor (72h/73h) sense data.
    pub fn parse(b: &[u8]) -> Option<Sense> {
        let code = *b.first()? & 0x7F;
        match code {
            0x70 | 0x71 => {
                let key = SenseKey::from_code(*b.get(2)?);
                let asc = b.get(12).copied().unwrap_or(0);
                let ascq = b.get(13).copied().unwrap_or(0);
                let progress = match (b.get(15), b.get(16), b.get(17)) {
                    (Some(&s), Some(&h), Some(&l))
                        if s & 0x80 != 0 && matches!(key, SenseKey::NotReady | SenseKey::NoSense) =>
                    {
                        Some(u16::from_be_bytes([h, l]))
                    }
                    _ => None,
                };
                Some(Sense { key, asc, ascq, progress })
            }
            0x72 | 0x73 => {
                let key = SenseKey::from_code(*b.get(1)?);
                let asc = b.get(2).copied().unwrap_or(0);
                let ascq = b.get(3).copied().unwrap_or(0);
                let add = b.get(7).copied().unwrap_or(0) as usize;
                let end = (8 + add).min(b.len());
                let mut progress = None;
                let mut off = 8;
                while off + 2 <= end {
                    let ty = b[off];
                    let dl = b[off + 1] as usize;
                    // Descriptor 02h: sense-key specific, SKSV in byte 4, progress bytes 5..7.
                    if ty == 0x02 && off + 7 <= end && b[off + 4] & 0x80 != 0 {
                        progress = Some(u16::from_be_bytes([b[off + 5], b[off + 6]]));
                    }
                    off += 2 + dl;
                }
                Some(Sense { key, asc, ascq, progress })
            }
            _ => None,
        }
    }

    pub fn class(&self) -> SenseClass {
        use SenseKey::*;
        match (self.key, self.asc, self.ascq) {
            (NoSense | RecoveredError, _, _) => SenseClass::Ok,
            (NotReady, 0x3A, _) => SenseClass::NoMedium,
            (NotReady, 0x04, 0x01 | 0x04 | 0x07 | 0x08) => SenseClass::Busy,
            (NotReady, 0x00, 0x16) => SenseClass::Busy,
            (NotReady, _, _) => SenseClass::Busy,
            (MediumError, _, _) => SenseClass::Media,
            (HardwareError, _, _) => SenseClass::Hardware,
            (IllegalRequest, _, _) => SenseClass::IllegalRequest,
            (UnitAttention, _, _) => SenseClass::UnitAttention,
            (DataProtect, _, _) => SenseClass::DataProtect,
            (AbortedCommand, _, _) => SenseClass::Aborted,
            _ => SenseClass::Other,
        }
    }

    /// Human text for common ASC/ASCQ pairs seen with MMC devices.
    pub fn description(&self) -> &'static str {
        asc_text(self.asc, self.ascq)
    }
}

impl fmt::Display for Sense {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {:02X}/{:02X}: {}", self.key.name(), self.asc, self.ascq, self.description())?;
        if let Some(p) = self.progress {
            write!(f, " ({:.1}%)", p as f64 * 100.0 / 65536.0)?;
        }
        Ok(())
    }
}

pub fn asc_text(asc: u8, ascq: u8) -> &'static str {
    match (asc, ascq) {
        (0x00, 0x00) => "no additional sense information",
        (0x00, 0x16) => "operation in progress",
        (0x04, 0x00) => "logical unit not ready, cause not reportable",
        (0x04, 0x01) => "logical unit is in process of becoming ready",
        (0x04, 0x02) => "logical unit not ready, initializing command required",
        (0x04, 0x04) => "logical unit not ready, format in progress",
        (0x04, 0x07) => "logical unit not ready, operation in progress",
        (0x04, 0x08) => "logical unit not ready, long write in progress",
        (0x09, 0x00) => "track following error",
        (0x0C, 0x00) => "write error",
        (0x0C, 0x09) => "write error - loss of streaming",
        (0x0C, 0x0A) => "write error - padding blocks added",
        (0x11, 0x00) => "unrecovered read error",
        (0x11, 0x05) => "L-EC uncorrectable error",
        (0x11, 0x06) => "CIRC unrecovered error",
        (0x15, 0x00) => "random positioning error",
        (0x1A, 0x00) => "parameter list length error",
        (0x20, 0x00) => "invalid command operation code",
        (0x21, 0x00) => "logical block address out of range",
        (0x21, 0x02) => "invalid address for write",
        (0x24, 0x00) => "invalid field in CDB",
        (0x26, 0x00) => "invalid field in parameter list",
        (0x27, 0x00) => "write protected",
        (0x28, 0x00) => "not ready to ready change, medium may have changed",
        (0x29, _) => "power on, reset, or bus device reset occurred",
        (0x2A, 0x01) => "mode parameters changed",
        (0x2C, 0x00) => "command sequence error",
        (0x30, 0x00) => "incompatible medium installed",
        (0x30, 0x01) => "cannot read medium - unknown format",
        (0x30, 0x02) => "cannot read medium - incompatible format",
        (0x30, 0x05) => "cannot write medium - incompatible format",
        (0x30, 0x06) => "cannot format medium - incompatible medium",
        (0x31, 0x00) => "medium format corrupted",
        (0x3A, 0x00) => "medium not present",
        (0x3A, 0x01) => "medium not present - tray closed",
        (0x3A, 0x02) => "medium not present - tray open",
        (0x53, 0x02) => "medium removal prevented",
        (0x57, 0x00) => "unable to recover table-of-contents",
        (0x63, 0x00) => "end of user area encountered on this track",
        (0x64, 0x00) => "illegal mode for this track",
        (0x72, 0x00) => "session fixation error",
        (0x72, 0x03) => "session fixation error - incomplete track in session",
        (0x72, 0x05) => "no more track reservations allowed",
        (0x73, 0x00) => "CD control error",
        (0x73, 0x02) => "power calibration area almost full",
        (0x73, 0x03) => "power calibration area is full",
        (0x73, 0x05) => "program memory area is full",
        (0x73, 0x06) => "RMA/PMA is almost full",
        _ => "unknown ASC/ASCQ",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_format() {
        let s = SenseBuf::fixed(SenseKey::NotReady, 0x3A, 0x02).parse().unwrap();
        assert_eq!(s, Sense::new(SenseKey::NotReady, 0x3A, 0x02));
        assert_eq!(s.class(), SenseClass::NoMedium);
        assert_eq!(s.to_string(), "NOT READY 3A/02: medium not present - tray open");
    }

    #[test]
    fn fixed_progress() {
        let mut b = [0u8; 18];
        b[0] = 0xF0; // valid bit + 70h
        b[2] = 0x02;
        b[7] = 10;
        b[12] = 0x04;
        b[13] = 0x07;
        b[15] = 0x80;
        b[16] = 0x80;
        b[17] = 0x00;
        let s = Sense::parse(&b).unwrap();
        assert_eq!(s.progress, Some(0x8000));
        assert_eq!(s.class(), SenseClass::Busy);
        assert!(s.to_string().ends_with("(50.0%)"));
    }

    #[test]
    fn descriptor_format() {
        let b = [0x72, 0x05, 0x24, 0x00, 0, 0, 0, 8, 0x02, 6, 0, 0, 0x80, 0x40, 0x00, 0];
        let s = Sense::parse(&b).unwrap();
        assert_eq!((s.key, s.asc, s.ascq), (SenseKey::IllegalRequest, 0x24, 0));
        assert_eq!(s.progress, Some(0x4000));
        assert_eq!(s.class(), SenseClass::IllegalRequest);
    }

    #[test]
    fn truncated_and_garbage() {
        assert!(Sense::parse(&[]).is_none());
        assert!(Sense::parse(&[0x70]).is_none());
        assert!(Sense::parse(&[0x00, 0, 0x05]).is_none());
        let s = Sense::parse(&[0x70, 0, 0x06]).unwrap();
        assert_eq!(s.key, SenseKey::UnitAttention);
        assert_eq!(s.asc, 0);
        // descriptor with lying length
        let s = Sense::parse(&[0x72, 0x02, 0x04, 0x01, 0, 0, 0, 200, 0x02]).unwrap();
        assert_eq!(s.progress, None);
    }
}
