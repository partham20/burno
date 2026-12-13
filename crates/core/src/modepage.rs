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
