//! READ TOC/PMA/ATIP responses (MMC-6 §6.39): formatted TOC, full TOC, PMA, ATIP, CD-Text packs.

use crate::bytes::*;
use crate::error::MmcError;
use std::fmt;

/// CD minutes/seconds/frames (75 frames per second).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Msf {
    pub m: u8,
    pub s: u8,
    pub f: u8,
}

impl Msf {
    pub fn new(m: u8, s: u8, f: u8) -> Self {
        Self { m, s, f }
    }
    /// LBA per MMC: MSF 00:02:00 = LBA 0; lead-in MSF (M >= 90) maps to negative LBAs.
    pub fn to_lba(self) -> i32 {
        let frames = (self.m as i32 * 60 + self.s as i32) * 75 + self.f as i32;
        if self.m >= 90 {
            frames - 450_150
        } else {
            frames - 150
        }
    }
    pub fn from_lba(lba: i32) -> Self {
        let f = if lba < -150 { lba + 450_150 } else { lba + 150 };
        Self { m: (f / 4500) as u8, s: (f / 75 % 60) as u8, f: (f % 75) as u8 }
    }
    /// From a 4-byte field `00 MM SS FF`.
    pub fn from_packed(v: u32) -> Self {
        Self { m: (v >> 16) as u8, s: (v >> 8) as u8, f: v as u8 }
    }
}

impl fmt::Display for Msf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}:{:02}", self.m, self.s, self.f)
    }
}

/// Lead-out track number in formatted TOC.
pub const LEAD_OUT: u8 = 0xAA;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TocEntry {
    pub adr: u8,
    pub control: u8,
    pub track: u8,
    /// Start LBA (TOC requested with MSF=0).
    pub lba: u32,
}

impl TocEntry {
    /// CONTROL bit 2: data track.
    pub fn is_data(&self) -> bool {
        self.control & 0x04 != 0
    }
}

/// Format 0000b, LBA addressing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toc {
    pub first: u8,
    pub last: u8,
    pub entries: Vec<TocEntry>,
}

impl Toc {
    pub fn parse(b: &[u8]) -> Result<Self, MmcError> {
        if b.len() < 4 {
            return Err(MmcError::BadResponse("TOC shorter than 4 bytes"));
        }
        let end = (be16(b, 0) as usize + 2).min(b.len());
        let entries = b[4..end]
            .chunks_exact(8)
            .map(|c| TocEntry { adr: c[1] >> 4, control: c[1] & 0x0F, track: c[2], lba: be32(c, 4) })
            .collect();
        Ok(Toc { first: b[2], last: b[3], entries })
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut b = vec![0u8; 4];
        put16(&mut b, 0, (2 + 8 * self.entries.len()) as u16);
        (b[2], b[3]) = (self.first, self.last);
        for e in &self.entries {
            b.extend_from_slice(&[0, (e.adr << 4) | e.control, e.track, 0]);
            b.extend_from_slice(&e.lba.to_be_bytes());
        }
        b
    }
    pub fn lead_out(&self) -> Option<u32> {
        self.entries.iter().find(|e| e.track == LEAD_OUT).map(|e| e.lba)
    }
    /// Tracks without the lead-out entry.
    pub fn tracks(&self) -> impl Iterator<Item = &TocEntry> {
        self.entries.iter().filter(|e| e.track != LEAD_OUT)
    }
}

/// Format 0010b (full TOC) / 0011b (PMA): 11-byte descriptors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawTocEntry {
    pub session: u8,
    pub adr: u8,
    pub control: u8,
    pub tno: u8,
    pub point: u8,
    pub msf: Msf,
    pub pmsf: Msf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawToc {
    /// First/last session (full TOC); reserved for PMA.
    pub first: u8,
    pub last: u8,
    pub entries: Vec<RawTocEntry>,
}

impl RawToc {
    pub fn parse(b: &[u8]) -> Result<Self, MmcError> {
        if b.len() < 4 {
            return Err(MmcError::BadResponse("full TOC shorter than 4 bytes"));
        }
        let end = (be16(b, 0) as usize + 2).min(b.len());
        let entries = b[4..end]
            .chunks_exact(11)
            .map(|c| RawTocEntry {
                session: c[0],
                adr: c[1] >> 4,
                control: c[1] & 0x0F,
                tno: c[2],
                point: c[3],
                msf: Msf::new(c[4], c[5], c[6]),
                pmsf: Msf::new(c[8], c[9], c[10]),
            })
            .collect();
        Ok(RawToc { first: b[2], last: b[3], entries })
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut b = vec![0u8; 4];
        put16(&mut b, 0, (2 + 11 * self.entries.len()) as u16);
        (b[2], b[3]) = (self.first, self.last);
        for e in &self.entries {
            b.extend_from_slice(&[
                e.session,
                (e.adr << 4) | e.control,
                e.tno,
                e.point,
                e.msf.m,
                e.msf.s,
                e.msf.f,
                0,
                e.pmsf.m,
                e.pmsf.s,
                e.pmsf.f,
            ]);
        }
        b
    }
}

/// Format 0100b ATIP (CD-R/RW only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Atip {
    pub writing_power: u8,
    pub reference_speed: u8,
    pub unrestricted_use: bool,
    /// false = CD-R, true = CD-RW.
    pub rewritable: bool,
    pub disc_subtype: u8,
    pub lead_in_start: Msf,
    pub last_lead_out_start: Msf,
}

impl Atip {
    pub fn parse(b: &[u8]) -> Result<Self, MmcError> {
        if b.len() < 15 {
            return Err(MmcError::BadResponse("ATIP shorter than 15 bytes"));
        }
        Ok(Atip {
            writing_power: (b[4] >> 4) & 7,
            reference_speed: b[4] & 7,
            unrestricted_use: b[5] & 0x40 != 0,
            rewritable: b[6] & 0x40 != 0,
            disc_subtype: (b[6] >> 3) & 7,
            lead_in_start: Msf::new(b[8], b[9], b[10]),
            last_lead_out_start: Msf::new(b[12], b[13], b[14]),
        })
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut b = vec![0u8; 28];
        put16(&mut b, 0, 26);
        b[4] = 0x80 | ((self.writing_power & 7) << 4) | (self.reference_speed & 7);
        b[5] = (self.unrestricted_use as u8) << 6;
        b[6] = 0x80 | ((self.rewritable as u8) << 6) | ((self.disc_subtype & 7) << 3);
        (b[8], b[9], b[10]) = (self.lead_in_start.m, self.lead_in_start.s, self.lead_in_start.f);
        (b[12], b[13], b[14]) = (self.last_lead_out_start.m, self.last_lead_out_start.s, self.last_lead_out_start.f);
        b
    }
    /// Nominal capacity in sectors: lead-out start LBA.
    pub fn capacity_sectors(&self) -> i32 {
        self.last_lead_out_start.to_lba()
    }
}

/// Format 0101b: number of 18-byte CD-Text packs (decoded in burno-audio).
pub fn cd_text_packs(b: &[u8]) -> Result<Vec<[u8; 18]>, MmcError> {
    if b.len() < 4 {
        return Err(MmcError::BadResponse("CD-Text response shorter than 4 bytes"));
    }
    let end = (be16(b, 0) as usize + 2).min(b.len());
    Ok(b[4..end].chunks_exact(18).map(|c| c.try_into().unwrap()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msf_lba() {
        assert_eq!(Msf::new(0, 2, 0).to_lba(), 0);
        assert_eq!(Msf::new(79, 59, 74).to_lba(), 359_849);
        assert_eq!(Msf::new(97, 26, 66).to_lba(), -11_634);
        for l in [-11_634, -150, 0, 1, 359_849] {
            assert_eq!(Msf::from_lba(l).to_lba(), l);
        }
        assert_eq!(Msf::from_packed(0x00_4F_3B_47).to_string(), "79:59:71");
    }

    #[test]
    fn toc_roundtrip() {
        let t = Toc {
            first: 1,
            last: 2,
            entries: vec![
                TocEntry { adr: 1, control: 4, track: 1, lba: 0 },
                TocEntry { adr: 1, control: 0, track: 2, lba: 20_000 },
                TocEntry { adr: 1, control: 0, track: LEAD_OUT, lba: 30_000 },
            ],
        };
        let b = t.encode();
        let p = Toc::parse(&b).unwrap();
        assert_eq!(p, t);
        assert_eq!(p.lead_out(), Some(30_000));
        assert!(p.entries[0].is_data() && !p.entries[1].is_data());
        assert_eq!(p.tracks().count(), 2);
        // truncated allocation: partial descriptor dropped
        assert_eq!(Toc::parse(&b[..15]).unwrap().entries.len(), 1);
    }

    #[test]
    fn raw_toc_roundtrip() {
        let e = |point, m, s, f| RawTocEntry {
            session: 1,
            adr: 1,
            control: 4,
            tno: 0,
            point,
            msf: Msf::new(0, 0, 0),
            pmsf: Msf::new(m, s, f),
        };
        let t = RawToc { first: 1, last: 1, entries: vec![e(0xA0, 1, 0, 0), e(0xA2, 6, 42, 50), e(1, 0, 2, 0)] };
        assert_eq!(RawToc::parse(&t.encode()).unwrap(), t);
    }

    #[test]
    fn atip_roundtrip() {
        let a = Atip {
            writing_power: 5,
            reference_speed: 2,
            unrestricted_use: false,
            rewritable: true,
            disc_subtype: 1,
            lead_in_start: Msf::new(97, 26, 66),
            last_lead_out_start: Msf::new(79, 59, 74),
        };
        let p = Atip::parse(&a.encode()).unwrap();
        assert_eq!(p, a);
        assert_eq!(p.capacity_sectors(), 359_849);
        assert!(Atip::parse(&[0; 14]).is_err());
    }

    #[test]
    fn cd_text() {
        let mut b = vec![0, 2 + 36 + 5, 0, 0];
        b.extend([0x80; 36]);
        b.extend([1; 5]);
        assert_eq!(cd_text_packs(&b).unwrap().len(), 2);
    }
}
