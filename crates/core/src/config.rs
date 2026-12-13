//! GET CONFIGURATION response (MMC-6 §6.6): profiles and feature descriptors.

use crate::error::MmcError;

pub use crate::cdb::Rt;

/// No medium / no current profile.
pub const PROFILE_NONE: u16 = 0x0000;

pub mod feature {
    pub const PROFILE_LIST: u16 = 0x0000;
    pub const CORE: u16 = 0x0001;
    pub const REMOVABLE_MEDIUM: u16 = 0x0003;
    pub const CD_READ: u16 = 0x001E;
    pub const DVD_READ: u16 = 0x001F;
    pub const CD_TAO: u16 = 0x002D;
    pub const CD_MASTERING: u16 = 0x002E;
    pub const DVD_R_RW_WRITE: u16 = 0x002F;
    pub const BD_READ: u16 = 0x0040;
    pub const BD_WRITE: u16 = 0x0041;
    pub const DRIVE_SERIAL: u16 = 0x0108;
    pub const FIRMWARE_INFO: u16 = 0x010C;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureDescriptor {
    pub code: u16,
    pub version: u8,
    pub persistent: bool,
    pub current: bool,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileEntry {
    pub profile: u16,
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Configuration {
    /// Value of the Data Length field + 4: what the drive *has*, which may exceed what we read.
    pub total_len: usize,
    pub current_profile: u16,
    pub features: Vec<FeatureDescriptor>,
    /// True if the response was cut short by the allocation length.
    pub truncated: bool,
}

impl Configuration {
    pub const HEADER_LEN: usize = 8;

    /// Parse header + descriptors. Tolerates truncation (sets `truncated`) but
    /// rejects responses too short to hold the header.
    pub fn parse(b: &[u8]) -> Result<Self, MmcError> {
        if b.len() < Self::HEADER_LEN {
            return Err(MmcError::BadResponse("GET CONFIGURATION header shorter than 8 bytes"));
        }
        let data_len = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
        let total_len = data_len.saturating_add(4);
        if total_len < Self::HEADER_LEN {
            return Err(MmcError::BadResponse("GET CONFIGURATION data length < 4"));
        }
        let end = total_len.min(b.len());
        let mut truncated = total_len > b.len();
        let current_profile = u16::from_be_bytes([b[6], b[7]]);
        let mut features = Vec::new();
        let mut off = Self::HEADER_LEN;
        while off < end {
            if off + 4 > end {
                truncated = true;
                break;
            }
            let add = b[off + 3] as usize;
            if off + 4 + add > end {
                truncated = true;
                break;
            }
            features.push(FeatureDescriptor {
                code: u16::from_be_bytes([b[off], b[off + 1]]),
                version: (b[off + 2] >> 2) & 0x0F,
                persistent: b[off + 2] & 0x02 != 0,
                current: b[off + 2] & 0x01 != 0,
                data: b[off + 4..off + 4 + add].to_vec(),
            });
            off += 4 + add;
        }
        Ok(Configuration { total_len, current_profile, features, truncated })
    }

    pub fn feature(&self, code: u16) -> Option<&FeatureDescriptor> {
        self.features.iter().find(|f| f.code == code)
    }

    /// Profiles from the Profile List feature (0000h), in drive order.
    pub fn profiles(&self) -> Vec<ProfileEntry> {
        self.feature(feature::PROFILE_LIST)
            .map(|f| {
                f.data
                    .chunks_exact(4)
                    .map(|c| ProfileEntry { profile: u16::from_be_bytes([c[0], c[1]]), current: c[2] & 1 != 0 })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Physical interface from the Core feature (0001h).
    pub fn physical_interface(&self) -> Option<u32> {
        let d = &self.feature(feature::CORE)?.data;
        (d.len() >= 4).then(|| u32::from_be_bytes([d[0], d[1], d[2], d[3]]))
    }

    /// Drive serial number feature (0108h), ASCII.
    pub fn drive_serial(&self) -> Option<String> {
        let d = &self.feature(feature::DRIVE_SERIAL)?.data;
        let s = crate::inquiry::ascii(d);
        (!s.is_empty()).then_some(s)
    }

    /// Encode a response. Used by the mock drive and tests.
    pub fn encode(current_profile: u16, features: &[FeatureDescriptor]) -> Vec<u8> {
        let mut out = vec![0u8; Self::HEADER_LEN];
        out[6..8].copy_from_slice(&current_profile.to_be_bytes());
        for f in features {
            out.extend_from_slice(&f.code.to_be_bytes());
            out.push((f.version << 2) | ((f.persistent as u8) << 1) | f.current as u8);
            out.push(f.data.len() as u8);
            out.extend_from_slice(&f.data);
        }
        let dl = (out.len() - 4) as u32;
        out[0..4].copy_from_slice(&dl.to_be_bytes());
        out
    }
}

/// Media family of a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    None,
    Cd,
    Dvd,
    Bd,
    HdDvd,
    Other,
}

pub fn family(p: u16) -> Family {
    match p {
        0 => Family::None,
        0x08..=0x0A => Family::Cd,
        0x10..=0x2B => Family::Dvd,
        0x40..=0x43 => Family::Bd,
        0x50..=0x5A => Family::HdDvd,
        _ => Family::Other,
    }
}

/// Write-once profiles (sequential recording, no overwrite).
pub fn is_write_once(p: u16) -> bool {
    matches!(p, 0x09 | 0x11 | 0x15 | 0x16 | 0x1B | 0x2B | 0x41 | 0x42)
}

/// Rewritable profiles (erase/format/overwrite).
pub fn is_rewritable(p: u16) -> bool {
    matches!(p, 0x0A | 0x12 | 0x13 | 0x14 | 0x17 | 0x1A | 0x2A | 0x43)
}

pub fn profile_name(p: u16) -> &'static str {
    match p {
        0x0000 => "none",
        0x0001 => "Non-removable disk",
        0x0002 => "Removable disk",
        0x0003 => "MO erasable",
        0x0004 => "MO write once",
        0x0005 => "AS-MO",
        0x0008 => "CD-ROM",
        0x0009 => "CD-R",
        0x000A => "CD-RW",
        0x0010 => "DVD-ROM",
        0x0011 => "DVD-R Sequential",
        0x0012 => "DVD-RAM",
        0x0013 => "DVD-RW Restricted Overwrite",
        0x0014 => "DVD-RW Sequential",
        0x0015 => "DVD-R DL Sequential",
        0x0016 => "DVD-R DL Layer Jump",
        0x0017 => "DVD-RW DL",
        0x0018 => "DVD-Download",
        0x001A => "DVD+RW",
        0x001B => "DVD+R",
        0x002A => "DVD+RW DL",
        0x002B => "DVD+R DL",
        0x0040 => "BD-ROM",
        0x0041 => "BD-R SRM",
        0x0042 => "BD-R RRM",
        0x0043 => "BD-RE",
        0x0050 => "HD DVD-ROM",
        0x0051 => "HD DVD-R",
        0x0052 => "HD DVD-RAM",
        0x0053 => "HD DVD-RW",
        0x0058 => "HD DVD-R DL",
        0x005A => "HD DVD-RW DL",
        0xFFFF => "non-conforming",
        _ => "unknown profile",
    }
}

pub fn feature_name(f: u16) -> &'static str {
    match f {
        0x0000 => "Profile List",
        0x0001 => "Core",
        0x0002 => "Morphing",
        0x0003 => "Removable Medium",
        0x0004 => "Write Protect",
        0x0010 => "Random Readable",
        0x001D => "Multi-Read",
        0x001E => "CD Read",
        0x001F => "DVD Read",
        0x0020 => "Random Writable",
        0x0021 => "Incremental Streaming Writable",
        0x0022 => "Sector Erasable",
        0x0023 => "Formattable",
        0x0024 => "Hardware Defect Management",
        0x0025 => "Write Once",
        0x0026 => "Restricted Overwrite",
        0x0027 => "CD-RW CAV Write",
        0x0028 => "MRW",
        0x0029 => "Enhanced Defect Reporting",
        0x002A => "DVD+RW",
        0x002B => "DVD+R",
        0x002C => "Rigid Restricted Overwrite",
        0x002D => "CD Track at Once",
        0x002E => "CD Mastering (SAO/Raw)",
        0x002F => "DVD-R/-RW Write",
        0x0030 => "DDCD Read",
        0x0031 => "DDCD-R Write",
        0x0032 => "DDCD-RW Write",
        0x0033 => "Layer Jump Recording",
        0x0034 => "LJ Rigid Restricted Overwrite",
        0x0035 => "Stop Long Operation",
        0x0037 => "CD-RW Media Write Support",
        0x0038 => "BD-R POW",
        0x003A => "DVD+RW DL",
        0x003B => "DVD+R DL",
        0x0040 => "BD Read",
        0x0041 => "BD Write",
        0x0042 => "TSR",
        0x0050 => "HD DVD Read",
        0x0051 => "HD DVD Write",
        0x0052 => "HD DVD-RW Fragment Recording",
        0x0080 => "Hybrid Disc",
        0x0100 => "Power Management",
        0x0101 => "SMART",
        0x0102 => "Embedded Changer",
        0x0103 => "CD Audio External Play",
        0x0104 => "Microcode Upgrade",
        0x0105 => "Timeout",
        0x0106 => "DVD CSS",
        0x0107 => "Real Time Streaming",
        0x0108 => "Drive Serial Number",
        0x0109 => "Media Serial Number",
        0x010A => "Disc Control Blocks",
        0x010B => "DVD CPRM",
        0x010C => "Firmware Information",
        0x010D => "AACS",
        0x010E => "DVD CSS Managed Recording",
        0x0110 => "VCPS",
        0x0113 => "SecurDisc",
        0x0142 => "OSSC",
        0xFF00..=0xFFFF => "vendor specific",
        _ => "unknown feature",
    }
}

pub fn interface_name(i: u32) -> &'static str {
    match i {
        0 => "unspecified",
        1 => "SCSI",
        2 => "ATAPI",
        3 => "IEEE 1394-1995",
        4 => "IEEE 1394A",
        5 => "Fibre Channel",
        6 => "IEEE 1394B",
        7 => "Serial ATAPI",
        8 => "USB",
        0xFFFF => "vendor unique",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fd(code: u16, current: bool, data: &[u8]) -> FeatureDescriptor {
        FeatureDescriptor { code, version: 1, persistent: code < 2, current, data: data.to_vec() }
    }

    fn sample() -> Vec<u8> {
        Configuration::encode(
            0x0041,
            &[
                fd(0, true, &[0x00, 0x43, 0, 0, 0x00, 0x41, 1, 0, 0x00, 0x1B, 0, 0, 0x00, 0x08, 0, 0]),
                fd(1, true, &[0, 0, 0, 7, 1, 0, 0, 0]),
                fd(0x002D, false, &[0x40, 0, 0, 0]),
                fd(0x0108, true, b"SN123   "),
            ],
        )
    }

    #[test]
    fn roundtrip() {
        let b = sample();
        let c = Configuration::parse(&b).unwrap();
        assert!(!c.truncated);
        assert_eq!(c.total_len, b.len());
        assert_eq!(c.current_profile, 0x0041);
        assert_eq!(profile_name(c.current_profile), "BD-R SRM");
        assert_eq!(c.features.len(), 4);
        let p = c.profiles();
        assert_eq!(p.len(), 4);
        assert_eq!(p[1], ProfileEntry { profile: 0x0041, current: true });
        assert!(!p[0].current);
        assert_eq!(c.physical_interface(), Some(7));
        assert_eq!(interface_name(7), "Serial ATAPI");
        assert_eq!(c.drive_serial().as_deref(), Some("SN123"));
        let tao = c.feature(0x002D).unwrap();
        assert!(!tao.current);
        assert_eq!(tao.version, 1);
        assert_eq!(feature_name(tao.code), "CD Track at Once");
    }

    #[test]
    fn truncated_by_alloc() {
        let b = sample();
        let c = Configuration::parse(&b[..30]).unwrap();
        assert!(c.truncated);
        assert_eq!(c.total_len, b.len());
        assert_eq!(c.features.len(), 1); // profile list (20 B) fits, Core does not
    }

    #[test]
    fn hostile() {
        assert!(Configuration::parse(&[0; 7]).is_err());
        // data length 0 -> total 4 < header
        assert!(Configuration::parse(&[0, 0, 0, 0, 0, 0, 0, 0]).is_err());
        // header only, no features
        let c = Configuration::parse(&[0, 0, 0, 4, 0, 0, 0, 0x09]).unwrap();
        assert_eq!(c.current_profile, 9);
        assert!(c.features.is_empty() && !c.truncated);
        // descriptor additional length overruns
        let c = Configuration::parse(&[0, 0, 0, 12, 0, 0, 0, 0, 0, 1, 3, 200, 1, 2, 3, 4]).unwrap();
        assert!(c.truncated && c.features.is_empty());
        // profile list with odd data length ignores the tail
        let c = Configuration::parse(&Configuration::encode(0, &[fd(0, true, &[0, 9, 1, 0, 0, 10])])).unwrap();
        assert_eq!(c.profiles(), vec![ProfileEntry { profile: 9, current: true }]);
    }
}
