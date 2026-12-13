//! GET PERFORMANCE type 03h write speed descriptors and speed (x) conversion.

use crate::bytes::*;
use crate::config::{family, Family};
use crate::error::MmcError;

/// 1x in kB/s (1000 bytes): CD 176.4 (stored as 176), DVD 1385, BD 4495.
pub fn one_x_kbps(profile: u16) -> f64 {
    match family(profile) {
        Family::Cd => 176.4,
        Family::Bd => 4495.0,
        _ => 1385.0,
    }
}

pub fn to_x(kbps: u32, profile: u16) -> f64 {
    kbps as f64 / one_x_kbps(profile)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteSpeed {
    /// Write Rotation Control: 0 default (CLV), 1 CAV.
    pub wrc: u8,
    pub exact: bool,
    pub end_lba: u32,
    pub read_kbps: u32,
    pub write_kbps: u32,
}

pub fn parse_write_speeds(b: &[u8]) -> Result<Vec<WriteSpeed>, MmcError> {
    if b.len() < 8 {
        return Err(MmcError::BadResponse("GET PERFORMANCE header shorter than 8 bytes"));
    }
    let end = (be32(b, 0) as usize).saturating_add(4).min(b.len());
    Ok(b[8..end.max(8)]
        .chunks_exact(16)
        .map(|c| WriteSpeed {
            wrc: (c[0] >> 3) & 3,
            exact: c[0] & 2 != 0,
            end_lba: be32(c, 4),
            read_kbps: be32(c, 8),
            write_kbps: be32(c, 12),
        })
        .collect())
}

pub fn encode_write_speeds(v: &[WriteSpeed]) -> Vec<u8> {
    let mut b = vec![0u8; 8];
    put32(&mut b, 0, (4 + 16 * v.len()) as u32);
    for s in v {
        let mut d = [0u8; 16];
        d[0] = (s.wrc << 3) | ((s.exact as u8) << 1);
        put32(&mut d, 4, s.end_lba);
        put32(&mut d, 8, s.read_kbps);
        put32(&mut d, 12, s.write_kbps);
        b.extend_from_slice(&d);
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_x() {
        let v = vec![
            WriteSpeed { wrc: 0, exact: true, end_lba: 2_295_103, read_kbps: 22_160, write_kbps: 11_080 },
            WriteSpeed { wrc: 1, exact: false, end_lba: 2_295_103, read_kbps: 22_160, write_kbps: 22_160 },
        ];
        let b = encode_write_speeds(&v);
        assert_eq!(parse_write_speeds(&b).unwrap(), v);
        assert_eq!(to_x(11_080, 0x001B), 8.0);
        assert!((to_x(7056, 0x0009) - 40.0).abs() < 0.01);
        assert_eq!(to_x(26_970, 0x0041), 6.0);
        assert!(parse_write_speeds(&[0; 7]).is_err());
        assert!(parse_write_speeds(&[0, 0, 0, 0, 0, 0, 0, 0]).unwrap().is_empty());
    }
}
