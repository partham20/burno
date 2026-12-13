//! READ DISC STRUCTURE (MMC-6 §6.22): DVD physical format and media manufacturer IDs (MID).
//!
//! MID byte offsets follow dvd+rw-tools' dvd+rw-mediainfo (response offsets incl. 4-byte header):
//! DVD-R/-RW fmt 0Eh: 21..27 + 29..35 · DVD+R/+RW fmt 11h: 23..31 (mfr), 31..34 (type), 34 (rev) ·
//! BD fmt 00h (media type 1): 104..110 (mfr), 110..113 (type), 115 (rev). [HW-unverified]

use crate::bytes::*;
use crate::error::MmcError;
use crate::inquiry::ascii;
use std::fmt;

pub const MEDIA_DVD: u8 = 0;
pub const MEDIA_BD: u8 = 1;

pub mod format {
    pub const PHYSICAL: u8 = 0x00;
    pub const DVD_MINUS_PREPIT: u8 = 0x0E;
    pub const DVD_PLUS_ADIP: u8 = 0x11;
    pub const LAYER_BOUNDARY: u8 = 0x20;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DvdPhysical {
    pub book_type: u8,
    pub part_version: u8,
    pub disc_size: u8,
    pub max_rate: u8,
    pub layers: u8,
    pub opposite_track_path: bool,
    pub layer_type: u8,
    pub start_psn: u32,
    pub end_psn: u32,
    pub end_psn_l0: u32,
    pub bca: bool,
}

impl DvdPhysical {
    pub fn parse(b: &[u8]) -> Result<Self, MmcError> {
        if b.len() < 21 {
            return Err(MmcError::BadResponse("DVD physical format shorter than 21 bytes"));
        }
        Ok(DvdPhysical {
            book_type: b[4] >> 4,
            part_version: b[4] & 0x0F,
            disc_size: b[5] >> 4,
            max_rate: b[5] & 0x0F,
            layers: ((b[6] >> 5) & 3) + 1,
            opposite_track_path: b[6] & 0x10 != 0,
            layer_type: b[6] & 0x0F,
            start_psn: be32(b, 8) & 0x00FF_FFFF,
            end_psn: be32(b, 12) & 0x00FF_FFFF,
            end_psn_l0: be32(b, 16) & 0x00FF_FFFF,
            bca: b[20] & 0x80 != 0,
        })
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut b = vec![0u8; 4 + 2048];
        put16(&mut b, 0, 2050);
        b[4] = (self.book_type << 4) | (self.part_version & 0x0F);
        b[5] = (self.disc_size << 4) | (self.max_rate & 0x0F);
        b[6] = ((self.layers.saturating_sub(1) & 3) << 5) | ((self.opposite_track_path as u8) << 4) | self.layer_type;
        put32(&mut b, 8, self.start_psn);
        put32(&mut b, 12, self.end_psn);
        put32(&mut b, 16, self.end_psn_l0);
        b[20] = (self.bca as u8) << 7;
        b
    }
    pub fn book_name(&self) -> &'static str {
        match self.book_type {
            0 => "DVD-ROM",
            1 => "DVD-RAM",
            2 => "DVD-R",
            3 => "DVD-RW",
            4 => "HD DVD-ROM",
            5 => "HD DVD-RAM",
            6 => "HD DVD-R",
            9 => "DVD+RW",
            10 => "DVD+R",
            13 => "DVD+RW DL",
            14 => "DVD+R DL",
            _ => "unknown",
        }
    }
}

/// Media manufacturer identification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaId {
    pub manufacturer: String,
    pub media_type: String,
    pub revision: Option<u8>,
}

impl fmt::Display for MediaId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.manufacturer)?;
        if !self.media_type.is_empty() {
            write!(f, "/{}", self.media_type)?;
        }
        if let Some(r) = self.revision {
            write!(f, " rev {r}")?;
        }
        Ok(())
    }
}

impl MediaId {
    /// M-DISC media carry this manufacturer ID prefix.
    pub fn is_mdisc(&self) -> bool {
        self.manufacturer.starts_with("MILLENNI")
    }
}

fn field(b: &[u8], r: std::ops::Range<usize>) -> Option<String> {
    b.get(r).map(ascii).filter(|s| !s.is_empty())
}

/// DVD-R/-RW, format 0Eh.
pub fn dvd_minus_mid(b: &[u8]) -> Option<MediaId> {
    let a = field(b, 21..27)?;
    let c = field(b, 29..35).unwrap_or_default();
    Some(MediaId { manufacturer: format!("{a}{c}"), media_type: String::new(), revision: None })
}

/// DVD+R/+RW, format 11h.
pub fn dvd_plus_mid(b: &[u8]) -> Option<MediaId> {
    Some(MediaId {
        manufacturer: field(b, 23..31)?,
        media_type: field(b, 31..34).unwrap_or_default(),
        revision: b.get(34).copied(),
    })
}

/// BD, media type 1 format 00h (first Disc Information unit).
pub fn bd_mid(b: &[u8]) -> Option<MediaId> {
    if b.get(4..6)? != b"DI" {
        return None;
    }
    Some(MediaId {
        manufacturer: field(b, 104..110)?,
        media_type: field(b, 110..113).unwrap_or_default(),
        revision: b.get(115).copied(),
    })
}

/// Encoders for mock/virtual drives (inverse of the parsers above).
pub mod encode {
    use super::*;
    fn put_str(b: &mut [u8], r: std::ops::Range<usize>, s: &str) {
        let d = &mut b[r];
        d.fill(b' ');
        let n = d.len().min(s.len());
        d[..n].copy_from_slice(&s.as_bytes()[..n]);
    }
    pub fn dvd_minus(id: &str) -> Vec<u8> {
        let mut b = vec![0u8; 4 + 64];
        put16(&mut b, 0, 66);
        put_str(&mut b, 21..27, id.get(..6.min(id.len())).unwrap_or(""));
        put_str(&mut b, 29..35, id.get(6.min(id.len())..).unwrap_or(""));
        b
    }
    pub fn dvd_plus(m: &MediaId) -> Vec<u8> {
        let mut b = vec![0u8; 4 + 256];
        put16(&mut b, 0, 258);
        put_str(&mut b, 23..31, &m.manufacturer);
        put_str(&mut b, 31..34, &m.media_type);
        b[34] = m.revision.unwrap_or(0);
        b
    }
    pub fn bd(m: &MediaId) -> Vec<u8> {
        let mut b = vec![0u8; 4 + 112];
        put16(&mut b, 0, 114);
        b[4..6].copy_from_slice(b"DI");
        put_str(&mut b, 104..110, &m.manufacturer);
        put_str(&mut b, 110..113, &m.media_type);
        b[115] = m.revision.unwrap_or(0);
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_roundtrip() {
        let p = DvdPhysical {
            book_type: 14,
            part_version: 1,
            disc_size: 0,
            max_rate: 15,
            layers: 2,
            opposite_track_path: true,
            layer_type: 2,
            start_psn: 0x30000,
            end_psn: 0xFC_FFFF,
            end_psn_l0: 0x20_FFFF,
            bca: false,
        };
        let q = DvdPhysical::parse(&p.encode()).unwrap();
        assert_eq!(q, p);
        assert_eq!(q.book_name(), "DVD+R DL");
        assert!(DvdPhysical::parse(&[0; 20]).is_err());
    }

    #[test]
    fn mids() {
        let m = MediaId { manufacturer: "MKM".into(), media_type: "003".into(), revision: Some(0) };
        assert_eq!(dvd_plus_mid(&encode::dvd_plus(&m)).unwrap(), m);
        assert_eq!(m.to_string(), "MKM/003 rev 0");
        let d = dvd_minus_mid(&encode::dvd_minus("CMC MAG. AM3")).unwrap();
        assert_eq!(d.manufacturer, "CMC MAG. AM3");
        let b = MediaId { manufacturer: "MILLEN".into(), media_type: "OM2".into(), revision: Some(1) };
        assert_eq!(bd_mid(&encode::bd(&b)).unwrap(), b);
        assert!(MediaId { manufacturer: "MILLENNIATA".into(), media_type: String::new(), revision: None }.is_mdisc());
        assert!(bd_mid(&[0; 120]).is_none());
        assert!(dvd_plus_mid(&[0; 10]).is_none());
    }
}
