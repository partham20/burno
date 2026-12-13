//! READ DISC INFORMATION, READ TRACK INFORMATION, READ CAPACITY, READ FORMAT CAPACITIES (MMC-6).

use crate::bytes::*;
use crate::error::MmcError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscStatus {
    Empty,
    Appendable,
    Finalized,
    /// Random-access media (DVD+RW, BD-RE, DVD-RAM, ...).
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Empty,
    Incomplete,
    Damaged,
    Complete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscInfo {
    pub erasable: bool,
    pub last_session_state: SessionState,
    pub status: DiscStatus,
    pub first_track: u16,
    pub sessions: u16,
    pub first_track_last_session: u16,
    pub last_track_last_session: u16,
    /// Unrestricted use (URU) bit.
    pub unrestricted_use: bool,
    /// Background format status (BG format), 0..=3.
    pub bg_format: u8,
    /// 00h CD-DA/CD-ROM, 10h CD-I, 20h CD-ROM XA, FFh undefined.
    pub disc_type: u8,
    pub disc_id: Option<u32>,
    /// CD only: last session lead-in start (MSF packed as 00 MM SS FF).
    pub lead_in_start: u32,
    /// CD only: last possible lead-out start (MSF packed as 00 MM SS FF).
    pub last_lead_out_start: u32,
}

impl DiscInfo {
    pub const MIN_LEN: usize = 34;

    pub fn parse(b: &[u8]) -> Result<Self, MmcError> {
        if b.len() < 12 {
            return Err(MmcError::BadResponse("disc information shorter than 12 bytes"));
        }
        let s = b[2];
        Ok(DiscInfo {
            erasable: s & 0x10 != 0,
            last_session_state: match (s >> 2) & 3 {
                0 => SessionState::Empty,
                1 => SessionState::Incomplete,
                2 => SessionState::Damaged,
                _ => SessionState::Complete,
            },
            status: match s & 3 {
                0 => DiscStatus::Empty,
                1 => DiscStatus::Appendable,
                2 => DiscStatus::Finalized,
                _ => DiscStatus::Other,
            },
            first_track: b[3] as u16,
            sessions: u16::from_be_bytes([b[9], b[4]]),
            first_track_last_session: u16::from_be_bytes([b[10], b[5]]),
            last_track_last_session: u16::from_be_bytes([b[11], b[6]]),
            unrestricted_use: b[7] & 0x20 != 0,
            bg_format: b[7] & 3,
            disc_type: b[8],
            disc_id: (b[7] & 0x80 != 0).then(|| be32(b, 12)),
            lead_in_start: be32(b, 16),
            last_lead_out_start: be32(b, 20),
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut b = vec![0u8; Self::MIN_LEN];
        put16(&mut b, 0, (Self::MIN_LEN - 2) as u16);
        let st = match self.last_session_state {
            SessionState::Empty => 0,
            SessionState::Incomplete => 1,
            SessionState::Damaged => 2,
            SessionState::Complete => 3,
        };
        let ds = match self.status {
            DiscStatus::Empty => 0,
            DiscStatus::Appendable => 1,
            DiscStatus::Finalized => 2,
            DiscStatus::Other => 3,
        };
        b[2] = ((self.erasable as u8) << 4) | (st << 2) | ds;
        b[3] = self.first_track as u8;
        let [sh, sl] = self.sessions.to_be_bytes();
        let [fh, fl] = self.first_track_last_session.to_be_bytes();
        let [lh, ll] = self.last_track_last_session.to_be_bytes();
        (b[4], b[5], b[6]) = (sl, fl, ll);
        (b[9], b[10], b[11]) = (sh, fh, lh);
        b[7] = ((self.disc_id.is_some() as u8) << 7) | ((self.unrestricted_use as u8) << 5) | (self.bg_format & 3);
        b[8] = self.disc_type;
        put32(&mut b, 12, self.disc_id.unwrap_or(0));
        put32(&mut b, 16, self.lead_in_start);
        put32(&mut b, 20, self.last_lead_out_start);
        b
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrackInfo {
    pub track: u16,
    pub session: u16,
    pub damage: bool,
    pub copy: bool,
    /// Track mode (CTL nibble semantics on CD).
    pub track_mode: u8,
    /// Reserved track.
    pub rt: bool,
    pub blank: bool,
    pub packet: bool,
    pub fixed_packet: bool,
    pub data_mode: u8,
    pub start: u32,
    pub next_writable: Option<u32>,
    pub free_blocks: u32,
    pub packet_size: u32,
    pub size: u32,
    pub last_recorded: Option<u32>,
}

impl TrackInfo {
    pub const LEN: usize = 48;

    pub fn parse(b: &[u8]) -> Result<Self, MmcError> {
        if b.len() < 28 {
            return Err(MmcError::BadResponse("track information shorter than 28 bytes"));
        }
        Ok(TrackInfo {
            track: u16::from_be_bytes([u8_at(b, 32), b[2]]),
            session: u16::from_be_bytes([u8_at(b, 33), b[3]]),
            damage: b[5] & 0x20 != 0,
            copy: b[5] & 0x10 != 0,
            track_mode: b[5] & 0x0F,
            rt: b[6] & 0x80 != 0,
            blank: b[6] & 0x40 != 0,
            packet: b[6] & 0x20 != 0,
            fixed_packet: b[6] & 0x10 != 0,
            data_mode: b[6] & 0x0F,
            start: be32(b, 8),
            next_writable: (b[7] & 1 != 0).then(|| be32(b, 12)),
            free_blocks: be32(b, 16),
            packet_size: be32(b, 20),
            size: be32(b, 24),
            last_recorded: (b[7] & 2 != 0 && b.len() >= 32).then(|| be32(b, 28)),
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut b = vec![0u8; Self::LEN];
        put16(&mut b, 0, (Self::LEN - 2) as u16);
        let [th, tl] = self.track.to_be_bytes();
        let [sh, sl] = self.session.to_be_bytes();
        (b[2], b[3], b[32], b[33]) = (tl, sl, th, sh);
        b[5] = ((self.damage as u8) << 5) | ((self.copy as u8) << 4) | (self.track_mode & 0x0F);
        b[6] = ((self.rt as u8) << 7)
            | ((self.blank as u8) << 6)
            | ((self.packet as u8) << 5)
            | ((self.fixed_packet as u8) << 4)
            | (self.data_mode & 0x0F);
        b[7] = ((self.last_recorded.is_some() as u8) << 1) | self.next_writable.is_some() as u8;
        put32(&mut b, 8, self.start);
        put32(&mut b, 12, self.next_writable.unwrap_or(0));
        put32(&mut b, 16, self.free_blocks);
        put32(&mut b, 20, self.packet_size);
        put32(&mut b, 24, self.size);
        put32(&mut b, 28, self.last_recorded.unwrap_or(0));
        b
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capacity {
    pub last_lba: u32,
    pub block_len: u32,
}

impl Capacity {
    pub fn parse(b: &[u8]) -> Result<Self, MmcError> {
        if b.len() < 8 {
            return Err(MmcError::BadResponse("READ CAPACITY data shorter than 8 bytes"));
        }
        Ok(Capacity { last_lba: be32(b, 0), block_len: be32(b, 4) })
    }
    pub fn blocks(&self) -> u64 {
        self.last_lba as u64 + 1
    }
    pub fn bytes(&self) -> u64 {
        self.blocks() * self.block_len as u64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapacityKind {
    Unformatted,
    Formatted,
    NoMedia,
    Reserved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatDescriptor {
    pub blocks: u32,
    /// Format type (6 bits) for formattable descriptors.
    pub format_type: u8,
    /// Type-dependent parameter (block length for the current descriptor).
    pub param: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatCapacities {
    pub current: FormatDescriptor,
    pub current_kind: CapacityKind,
    pub formattable: Vec<FormatDescriptor>,
}

impl FormatCapacities {
    pub fn parse(b: &[u8]) -> Result<Self, MmcError> {
        if b.len() < 12 {
            return Err(MmcError::BadResponse("format capacities shorter than 12 bytes"));
        }
        let list_len = (b[3] as usize).min(b.len() - 4);
        let desc =
            |o: usize| FormatDescriptor { blocks: be32(b, o), format_type: b[o + 4] >> 2, param: be24(b, o + 5) };
        let current = desc(4);
        let current_kind = match b[8] & 3 {
            1 => CapacityKind::Unformatted,
            2 => CapacityKind::Formatted,
            3 => CapacityKind::NoMedia,
            _ => CapacityKind::Reserved,
        };
        let formattable = (12..4 + list_len).step_by(8).filter(|o| o + 8 <= 4 + list_len).map(desc).collect();
        Ok(FormatCapacities { current, current_kind, formattable })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut b = vec![0u8; 4];
        b[3] = (8 * (1 + self.formattable.len())) as u8;
        let kind = match self.current_kind {
            CapacityKind::Reserved => 0,
            CapacityKind::Unformatted => 1,
            CapacityKind::Formatted => 2,
            CapacityKind::NoMedia => 3,
        };
        let mut push = |d: &FormatDescriptor, low: u8| {
            b.extend_from_slice(&d.blocks.to_be_bytes());
            b.push((d.format_type << 2) | low);
            b.extend_from_slice(&d.param.to_be_bytes()[1..]);
        };
        push(&self.current, kind);
        for d in &self.formattable {
            push(d, 0);
        }
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disc_info_roundtrip() {
        let d = DiscInfo {
            erasable: true,
            last_session_state: SessionState::Incomplete,
            status: DiscStatus::Appendable,
            first_track: 1,
            sessions: 0x0102,
            first_track_last_session: 0x0203,
            last_track_last_session: 0x0304,
            unrestricted_use: true,
            bg_format: 2,
            disc_type: 0x20,
            disc_id: Some(0xDEADBEEF),
            lead_in_start: 0x00_61_1A_00,
            last_lead_out_start: 0x00_4F_3B_47,
        };
        let b = d.encode();
        assert_eq!(b[2], 0x15);
        assert_eq!(DiscInfo::parse(&b).unwrap(), d);
        assert!(DiscInfo::parse(&b[..11]).is_err());
        // short-but-legal response (old drives): no DID fields
        let short = DiscInfo::parse(&b[..12]).unwrap();
        assert_eq!(short.lead_in_start, 0);
    }

    #[test]
    fn track_info_roundtrip() {
        let t = TrackInfo {
            track: 2,
            session: 1,
            track_mode: 4,
            blank: true,
            packet: true,
            data_mode: 1,
            start: 1000,
            next_writable: Some(1000),
            free_blocks: 359_000,
            packet_size: 16,
            size: 359_000,
            last_recorded: Some(999),
            ..Default::default()
        };
        assert_eq!(TrackInfo::parse(&t.encode()).unwrap(), t);
        let mut b = t.encode();
        b[7] = 0; // NWA_V / LRA_V cleared
        let p = TrackInfo::parse(&b[..28]).unwrap();
        assert_eq!((p.next_writable, p.last_recorded), (None, None));
        assert!(TrackInfo::parse(&b[..27]).is_err());
    }

    #[test]
    fn capacity() {
        let c = Capacity::parse(&[0, 0x23, 0x05, 0x3F, 0, 0, 8, 0]).unwrap();
        assert_eq!(c.blocks(), 2_295_104);
        assert_eq!(c.bytes(), 2_295_104 * 2048);
        assert!(Capacity::parse(&[0; 7]).is_err());
    }

    #[test]
    fn format_caps_roundtrip() {
        let f = FormatCapacities {
            current: FormatDescriptor { blocks: 12_219_392, format_type: 0, param: 2048 },
            current_kind: CapacityKind::Unformatted,
            formattable: vec![
                FormatDescriptor { blocks: 11_826_176, format_type: 0x30, param: 0x3000 },
                FormatDescriptor { blocks: 12_219_392, format_type: 0x31, param: 0 },
            ],
        };
        let b = f.encode();
        assert_eq!(b.len(), 28);
        assert_eq!(FormatCapacities::parse(&b).unwrap(), f);
        // list length lies past the buffer
        let mut l = b.clone();
        l[3] = 200;
        assert_eq!(FormatCapacities::parse(&l).unwrap().formattable.len(), 2);
    }
}
