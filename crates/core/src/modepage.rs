//! MODE SENSE(10) parsing and the legacy CD/DVD Capabilities page 2Ah.

use crate::bytes::*;
use crate::error::MmcError;

pub const PAGE_WRITE_PARAMS: u8 = 0x05;
pub const PAGE_CAPABILITIES: u8 = 0x2A;

/// Extract the first mode page from a MODE SENSE(10) response (header 8 bytes + block descriptors).
pub fn page(b: &[u8]) -> Result<&[u8], MmcError> {
    if b.len() < 8 {
        return Err(MmcError::BadResponse("mode parameter header shorter than 8 bytes"));
    }
    let total = (be16(b, 0) as usize + 2).min(b.len());
    let p = 8 + be16(b, 6) as usize;
    if p + 2 > total {
        return Err(MmcError::BadResponse("mode page missing"));
    }
    let end = (p + 2 + b[p + 1] as usize).min(total);
    Ok(&b[p..end])
}

/// Wrap a page in a MODE SENSE(10) header (no block descriptors).
pub fn encode_sense10(page: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; 8];
    put16(&mut b, 0, (6 + page.len()) as u16);
    b.extend_from_slice(page);
    b
}

/// Write type (page 05h byte 2 bits 3:0).
pub mod write_type {
    pub const PACKET: u8 = 0; // incremental on DVD-R
    pub const TAO: u8 = 1;
    pub const SAO: u8 = 2; // DAO on DVD-R
    pub const RAW: u8 = 3;
}

/// Data block types (page 05h byte 4).
pub mod dbt {
    pub const RAW_2352: u8 = 0;
    pub const RAW_PQ: u8 = 1;
    pub const RAW_PW_PACKED: u8 = 2;
    pub const RAW_PW: u8 = 3;
    pub const MODE1: u8 = 8;
    /// Mode 2, 2336 bytes user data (formless).
    pub const MODE2: u8 = 9;
    pub const MODE2_F1: u8 = 10;
    pub const MODE2_F2: u8 = 12;
    pub const MODE2_MIXED: u8 = 13;
}

/// Write Parameters mode page 05h. Fields we touch; other bytes of the drive's page are preserved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteParams {
    pub raw: Vec<u8>,
}

impl WriteParams {
    pub const LEN: usize = 52;

    pub fn parse(p: &[u8]) -> Result<Self, MmcError> {
        if p.len() < 16 || p[0] & 0x3F != PAGE_WRITE_PARAMS {
            return Err(MmcError::BadResponse("write parameters page 05h missing or short"));
        }
        let mut raw = p.to_vec();
        raw.resize(Self::LEN.max(p.len()), 0);
        raw[0] &= 0x3F; // PS bit must be 0 in MODE SELECT
        raw[1] = (raw.len() - 2) as u8;
        Ok(Self { raw })
    }
    /// A zeroed page (for drives/simulators with no current page).
    pub fn new() -> Self {
        let mut raw = vec![0u8; Self::LEN];
        raw[0] = PAGE_WRITE_PARAMS;
        raw[1] = (Self::LEN - 2) as u8;
        Self { raw }
    }
    fn bits(&mut self, byte: usize, mask: u8, v: u8) {
        self.raw[byte] = (self.raw[byte] & !mask) | (v & mask);
    }
    pub fn set_bufe(&mut self, on: bool) {
        self.bits(2, 0x40, (on as u8) << 6);
    }
    pub fn set_test_write(&mut self, on: bool) {
        self.bits(2, 0x10, (on as u8) << 4);
    }
    pub fn set_write_type(&mut self, wt: u8) {
        self.bits(2, 0x0F, wt);
    }
    /// 00b: no more sessions, 01b: next session allowed (B0 = FF:FF:FF on CD), 11b: next session allowed.
    pub fn set_multisession(&mut self, ms: u8) {
        self.bits(3, 0xC0, ms << 6);
    }
    pub fn set_fixed_packet(&mut self, on: bool) {
        self.bits(3, 0x20, (on as u8) << 5);
    }
    pub fn set_track_mode(&mut self, tm: u8) {
        self.bits(3, 0x0F, tm);
    }
    pub fn set_data_block_type(&mut self, d: u8) {
        self.bits(4, 0x0F, d);
    }
    pub fn set_link_size(&mut self, ls: Option<u8>) {
        self.bits(2, 0x20, (ls.is_some() as u8) << 5);
        self.raw[5] = ls.unwrap_or(0);
    }
    /// 00h CD-DA/CD-ROM, 10h CD-I, 20h CD-ROM XA.
    pub fn set_session_format(&mut self, f: u8) {
        self.raw[8] = f;
    }
    pub fn set_packet_size(&mut self, n: u32) {
        put32(&mut self.raw, 10, n);
    }
    pub fn set_audio_pause(&mut self, frames: u16) {
        put16(&mut self.raw, 14, frames);
    }
    /// Media Catalog Number (13 digits, TAO): bytes 16-31, MCVAL in byte 16 bit 7. `None` clears it.
    pub fn set_mcn(&mut self, mcn: Option<&str>) {
        self.raw[16..32].fill(0);
        if let Some(m) = mcn {
            self.raw[16] = 0x80;
            for (i, b) in m.bytes().take(13).enumerate() {
                self.raw[17 + i] = b;
            }
        }
    }
    /// ISRC (12 characters, TAO, per track): bytes 32-47, TCVAL in byte 32 bit 7. `None` clears it.
    pub fn set_isrc(&mut self, isrc: Option<&str>) {
        self.raw[32..48].fill(0);
        if let Some(c) = isrc {
            self.raw[32] = 0x80;
            for (i, b) in c.bytes().take(12).enumerate() {
                self.raw[33 + i] = b;
            }
        }
    }
    pub fn mcn(&self) -> Option<String> {
        (self.raw[16] & 0x80 != 0).then(|| String::from_utf8_lossy(&self.raw[17..30]).into_owned())
    }
    pub fn isrc(&self) -> Option<String> {
        (self.raw[32] & 0x80 != 0).then(|| String::from_utf8_lossy(&self.raw[33..45]).into_owned())
    }
    pub fn bufe(&self) -> bool {
        self.raw[2] & 0x40 != 0
    }
    pub fn test_write(&self) -> bool {
        self.raw[2] & 0x10 != 0
    }
    pub fn write_type(&self) -> u8 {
        self.raw[2] & 0x0F
    }
    pub fn multisession(&self) -> u8 {
        self.raw[3] >> 6
    }
    pub fn track_mode(&self) -> u8 {
        self.raw[3] & 0x0F
    }
    pub fn data_block_type(&self) -> u8 {
        self.raw[4] & 0x0F
    }
    /// MODE SELECT(10) parameter list: 8-byte header (no block descriptors) + page.
    pub fn select_data(&self) -> Vec<u8> {
        let mut b = vec![0u8; 8];
        b.extend_from_slice(&self.raw);
        b
    }
    /// Fields that must read back unchanged after MODE SELECT.
    pub fn key(&self) -> [u8; 4] {
        [self.raw[2] & 0x5F, self.raw[3], self.raw[4] & 0x0F, self.raw[8]]
    }
}

impl Default for WriteParams {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Capabilities {
    pub read_cdr: bool,
    pub read_cdrw: bool,
    pub read_dvdrom: bool,
    pub read_dvdr: bool,
    pub read_dvdram: bool,
    pub write_cdr: bool,
    pub write_cdrw: bool,
    pub test_write: bool,
    pub write_dvdr: bool,
    pub write_dvdram: bool,
    pub multisession: bool,
    pub cdda: bool,
    pub accurate_stream: bool,
    pub rw_subcode: bool,
    pub c2_pointers: bool,
    pub isrc: bool,
    pub upc: bool,
    pub lock: bool,
    pub eject: bool,
    pub loading_mechanism: u8,
    pub buffer_kb: u16,
    pub cur_write_kbps: u16,
    pub write_speeds_kbps: Vec<u16>,
}

impl Capabilities {
    pub fn parse(p: &[u8]) -> Result<Self, MmcError> {
        if p.len() < 14 || p[0] & 0x3F != PAGE_CAPABILITIES {
            return Err(MmcError::BadResponse("capabilities page 2Ah missing or short"));
        }
        let bit = |o: usize, n: u8| u8_at(p, o) & (1 << n) != 0;
        let n_desc = be16(p, 30) as usize;
        let write_speeds_kbps =
            (0..n_desc).map(|i| 32 + 4 * i).take_while(|o| o + 4 <= p.len()).map(|o| be16(p, o + 2)).collect();
        Ok(Capabilities {
            read_cdr: bit(2, 0),
            read_cdrw: bit(2, 1),
            read_dvdrom: bit(2, 3),
            read_dvdr: bit(2, 4),
            read_dvdram: bit(2, 5),
            write_cdr: bit(3, 0),
            write_cdrw: bit(3, 1),
            test_write: bit(3, 2),
            write_dvdr: bit(3, 4),
            write_dvdram: bit(3, 5),
            multisession: bit(4, 6),
            cdda: bit(5, 0),
            accurate_stream: bit(5, 1),
            rw_subcode: bit(5, 2),
            c2_pointers: bit(5, 4),
            isrc: bit(5, 5),
            upc: bit(5, 6),
            lock: bit(6, 0),
            eject: bit(6, 3),
            loading_mechanism: u8_at(p, 6) >> 5,
            buffer_kb: be16(p, 12),
            cur_write_kbps: be16(p, 28),
            write_speeds_kbps,
        })
    }

    /// Build a page 2Ah (for the mock drive).
    pub fn encode(&self) -> Vec<u8> {
        let mut p = vec![0u8; 32 + 4 * self.write_speeds_kbps.len()];
        p[0] = PAGE_CAPABILITIES;
        p[1] = (p.len() - 2) as u8;
        let set = |p: &mut Vec<u8>, o: usize, n: u8, v: bool| p[o] |= (v as u8) << n;
        set(&mut p, 2, 0, self.read_cdr);
        set(&mut p, 2, 1, self.read_cdrw);
        set(&mut p, 2, 3, self.read_dvdrom);
        set(&mut p, 2, 4, self.read_dvdr);
        set(&mut p, 2, 5, self.read_dvdram);
        set(&mut p, 3, 0, self.write_cdr);
        set(&mut p, 3, 1, self.write_cdrw);
        set(&mut p, 3, 2, self.test_write);
        set(&mut p, 3, 4, self.write_dvdr);
        set(&mut p, 3, 5, self.write_dvdram);
        set(&mut p, 4, 6, self.multisession);
        set(&mut p, 5, 0, self.cdda);
        set(&mut p, 5, 1, self.accurate_stream);
        set(&mut p, 5, 2, self.rw_subcode);
        set(&mut p, 5, 4, self.c2_pointers);
        set(&mut p, 5, 5, self.isrc);
        set(&mut p, 5, 6, self.upc);
        set(&mut p, 6, 0, self.lock);
        set(&mut p, 6, 3, self.eject);
        p[6] |= self.loading_mechanism << 5;
        put16(&mut p, 12, self.buffer_kb);
        put16(&mut p, 28, self.cur_write_kbps);
        put16(&mut p, 30, self.write_speeds_kbps.len() as u16);
        for (i, s) in self.write_speeds_kbps.iter().enumerate() {
            put16(&mut p, 32 + 4 * i + 2, *s);
        }
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_roundtrip() {
        let c = Capabilities {
            read_cdr: true,
            write_cdr: true,
            write_dvdr: true,
            test_write: true,
            cdda: true,
            accurate_stream: true,
            c2_pointers: true,
            eject: true,
            lock: true,
            loading_mechanism: 1,
            buffer_kb: 2048,
            cur_write_kbps: 7056,
            write_speeds_kbps: vec![7056, 5645, 2822],
            ..Default::default()
        };
        let b = encode_sense10(&c.encode());
        let p = page(&b).unwrap();
        assert_eq!(Capabilities::parse(p).unwrap(), c);
    }

    #[test]
    fn write_params() {
        let mut w = WriteParams::new();
        w.set_write_type(write_type::TAO);
        w.set_test_write(true);
        w.set_bufe(true);
        w.set_multisession(3);
        w.set_track_mode(4);
        w.set_data_block_type(dbt::MODE1);
        assert_eq!(w.raw[2], 0x51);
        assert_eq!(w.raw[3], 0xC4);
        assert_eq!(w.raw[4], 8);
        let b = encode_sense10(&w.raw);
        let mut p = page(&b).unwrap().to_vec();
        p[0] |= 0x80; // PS from drive
        let w2 = WriteParams::parse(&p).unwrap();
        assert_eq!(w2.raw[0], 0x05);
        assert_eq!(w2.key(), w.key());
        assert!(w2.test_write() && w2.bufe());
        assert_eq!(w.select_data().len(), 60);
        assert!(WriteParams::parse(&[0x2A, 10]).is_err());
    }

    #[test]
    fn hostile() {
        assert!(page(&[0; 7]).is_err());
        // block descriptor length points past data
        assert!(page(&[0, 10, 0, 0, 0, 0, 0, 200, 0x2A, 2, 0, 0]).is_err());
        assert!(Capabilities::parse(&[0x05, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).is_err());
        // descriptor count lies
        let mut p = Capabilities::default().encode();
        p[31] = 50;
        assert!(Capabilities::parse(&p).unwrap().write_speeds_kbps.is_empty());
    }
}
