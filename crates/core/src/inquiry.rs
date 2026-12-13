//! Standard INQUIRY data (SPC-4 §6.6.2).

use crate::error::MmcError;

/// Peripheral device type 05h = CD/DVD (MMC) device.
pub const DEVICE_TYPE_MMC: u8 = 0x05;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inquiry {
    pub qualifier: u8,
    pub device_type: u8,
    pub removable: bool,
    pub version: u8,
    pub response_format: u8,
    pub vendor: String,
    pub product: String,
    pub revision: String,
    /// Bytes 36..: vendor specific (often firmware date or serial).
    pub vendor_specific: String,
}

impl Inquiry {
    pub const MIN_LEN: usize = 36;

    pub fn parse(b: &[u8]) -> Result<Self, MmcError> {
        if b.len() < Self::MIN_LEN {
            return Err(MmcError::BadResponse("INQUIRY data shorter than 36 bytes"));
        }
        // Additional length (byte 4) tells how much is valid; never trust it past the buffer.
        let valid = (b[4] as usize + 5).min(b.len()).max(Self::MIN_LEN);
        Ok(Inquiry {
            qualifier: b[0] >> 5,
            device_type: b[0] & 0x1F,
            removable: b[1] & 0x80 != 0,
            version: b[2],
            response_format: b[3] & 0x0F,
            vendor: ascii(&b[8..16]),
            product: ascii(&b[16..32]),
            revision: ascii(&b[32..36]),
            vendor_specific: ascii(&b[36..valid.clamp(36, 56)]),
        })
    }

    pub fn is_mmc(&self) -> bool {
        self.device_type == DEVICE_TYPE_MMC && self.qualifier == 0
    }
}

/// Trim ASCII field; replace non-printables with '.'.
pub fn ascii(b: &[u8]) -> String {
    let pad = |c: &u8| *c == 0 || *c == b' ';
    let start = b.iter().position(|c| !pad(c)).unwrap_or(b.len());
    let end = b.iter().rposition(|c| !pad(c)).map_or(start, |e| e + 1);
    b[start..end].iter().map(|&c| if (0x20..0x7F).contains(&c) { c as char } else { '.' }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn sample() -> Vec<u8> {
        let mut b = vec![0u8; 96];
        b[0] = 0x05;
        b[1] = 0x80;
        b[2] = 0x00;
        b[3] = 0x32;
        b[4] = 91;
        b[8..16].copy_from_slice(b"ASUS    ");
        b[16..32].copy_from_slice(b"BW-16D1HT       ");
        b[32..36].copy_from_slice(b"3.10");
        b[36..44].copy_from_slice(b"KG2B1234");
        b
    }

    #[test]
    fn parse_sample() {
        let i = Inquiry::parse(&sample()).unwrap();
        assert!(i.is_mmc());
        assert!(i.removable);
        assert_eq!(i.response_format, 2);
        assert_eq!(i.vendor, "ASUS");
        assert_eq!(i.product, "BW-16D1HT");
        assert_eq!(i.revision, "3.10");
        assert_eq!(i.vendor_specific, "KG2B1234");
    }

    #[test]
    fn short_and_dirty() {
        assert!(Inquiry::parse(&[0; 35]).is_err());
        let mut b = sample();
        b[4] = 0; // lies: says only 5 bytes valid
        b[17] = 0x01;
        let i = Inquiry::parse(&b[..36]).unwrap();
        assert_eq!(i.product, "B.-16D1HT");
        assert_eq!(i.vendor_specific, "");
    }
}
