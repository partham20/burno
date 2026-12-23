//! CDB builders. Pure functions: bytes in, bytes out, unit-tested against the spec layout.

pub mod op {
    pub const TEST_UNIT_READY: u8 = 0x00;
    pub const REQUEST_SENSE: u8 = 0x03;
    pub const INQUIRY: u8 = 0x12;
    pub const START_STOP_UNIT: u8 = 0x1B;
    pub const PREVENT_ALLOW: u8 = 0x1E;
    pub const READ_FORMAT_CAPACITIES: u8 = 0x23;
    pub const READ_CAPACITY: u8 = 0x25;
    pub const READ_TOC: u8 = 0x43;
    pub const GET_CONFIGURATION: u8 = 0x46;
    pub const GESN: u8 = 0x4A;
    pub const READ_DISC_INFO: u8 = 0x51;
    pub const READ_TRACK_INFO: u8 = 0x52;
    pub const MODE_SENSE_10: u8 = 0x5A;
    pub const GET_PERFORMANCE: u8 = 0xAC;
    pub const FORMAT_UNIT: u8 = 0x04;
    pub const BLANK: u8 = 0xA1;
    pub const READ_10: u8 = 0x28;
    pub const WRITE_10: u8 = 0x2A;
    pub const WRITE_12: u8 = 0xAA;
    pub const SYNC_CACHE: u8 = 0x35;
    pub const RESERVE_TRACK: u8 = 0x53;
    pub const SEND_OPC: u8 = 0x54;
    pub const MODE_SELECT_10: u8 = 0x55;
    pub const CLOSE_TRACK_SESSION: u8 = 0x5B;
    pub const READ_BUFFER_CAPACITY: u8 = 0x5C;
    pub const SEND_CUE_SHEET: u8 = 0x5D;
    pub const SET_CD_SPEED: u8 = 0xBB;
    pub const SET_STREAMING: u8 = 0xB6;
    pub const READ_12: u8 = 0xA8;
    pub const READ_DISC_STRUCTURE: u8 = 0xAD;
    pub const SEND_DISC_STRUCTURE: u8 = 0xBF;
    pub const READ_CD: u8 = 0xBE;
    pub const READ_SUB_CHANNEL: u8 = 0x42;
}

/// TEST UNIT READY (SPC): 6 bytes, no data.
pub fn test_unit_ready() -> [u8; 6] {
    [op::TEST_UNIT_READY, 0, 0, 0, 0, 0]
}

/// REQUEST SENSE (SPC), fixed format.
pub fn request_sense(alloc: u8) -> [u8; 6] {
    [op::REQUEST_SENSE, 0, 0, 0, alloc, 0]
}

/// Standard INQUIRY (EVPD=0). Allocation length in bytes 3..4 (SPC-3+);
/// we keep it < 256 so SPC-2 devices that only read byte 4 behave the same.
pub fn inquiry(alloc: u8) -> [u8; 6] {
    [op::INQUIRY, 0, 0, 0, alloc, 0]
}

/// GET CONFIGURATION RT field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rt {
    /// All features starting at `start`, current or not.
    All = 0,
    /// Only features with the Current bit set, starting at `start`.
    Current = 1,
    /// Exactly the feature `start`.
    One = 2,
}

/// GET CONFIGURATION (MMC 46h): 10 bytes.
pub fn get_configuration(rt: Rt, start: u16, alloc: u16) -> [u8; 10] {
    let s = start.to_be_bytes();
    let a = alloc.to_be_bytes();
    [op::GET_CONFIGURATION, rt as u8, s[0], s[1], 0, 0, 0, a[0], a[1], 0]
}

fn be16(v: u16) -> [u8; 2] {
    v.to_be_bytes()
}

/// START STOP UNIT: eject = (loej, !start), load = (loej, start).
pub fn start_stop(immed: bool, loej: bool, start: bool) -> [u8; 6] {
    [op::START_STOP_UNIT, immed as u8, 0, 0, ((loej as u8) << 1) | start as u8, 0]
}

/// PREVENT ALLOW MEDIUM REMOVAL (prevent = lock tray).
pub fn prevent_allow(prevent: bool) -> [u8; 6] {
    [op::PREVENT_ALLOW, 0, 0, 0, prevent as u8, 0]
}

/// READ CAPACITY(10): 8-byte response.
pub fn read_capacity() -> [u8; 10] {
    [op::READ_CAPACITY, 0, 0, 0, 0, 0, 0, 0, 0, 0]
}

pub fn read_format_capacities(alloc: u16) -> [u8; 10] {
    let a = be16(alloc);
    [op::READ_FORMAT_CAPACITIES, 0, 0, 0, 0, 0, 0, a[0], a[1], 0]
}

/// READ DISC INFORMATION, data type 000b (standard).
pub fn read_disc_info(alloc: u16) -> [u8; 10] {
    let a = be16(alloc);
    [op::READ_DISC_INFO, 0, 0, 0, 0, 0, 0, a[0], a[1], 0]
}

/// Address/Number Type of READ TRACK INFORMATION.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackAddr {
    Lba(u32),
    Track(u32),
    Session(u32),
}

/// Track number FFh: the invisible/incomplete track (CD) or next open track.
pub const INVISIBLE_TRACK: u32 = 0xFF;

pub fn read_track_info(addr: TrackAddr, alloc: u16) -> [u8; 10] {
    let (ty, v) = match addr {
        TrackAddr::Lba(v) => (0u8, v),
        TrackAddr::Track(v) => (1, v),
        TrackAddr::Session(v) => (2, v),
    };
    let v = v.to_be_bytes();
    let a = be16(alloc);
    [op::READ_TRACK_INFO, ty, v[0], v[1], v[2], v[3], 0, a[0], a[1], 0]
}

/// READ TOC/PMA/ATIP format field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TocFormat {
    Toc = 0,
    SessionInfo = 1,
    FullToc = 2,
    Pma = 3,
    Atip = 4,
    CdText = 5,
}

pub fn read_toc(fmt: TocFormat, msf: bool, track: u8, alloc: u16) -> [u8; 10] {
    let a = be16(alloc);
    [op::READ_TOC, (msf as u8) << 1, fmt as u8, 0, 0, 0, track, a[0], a[1], 0]
}

/// GET EVENT STATUS NOTIFICATION, polled, media class only.
pub fn gesn_media(alloc: u16) -> [u8; 10] {
    let a = be16(alloc);
    [op::GESN, 1, 0, 0, 0x10, 0, 0, a[0], a[1], 0]
}

/// MODE SENSE(10) with DBD=1. `pc`: 0 current, 1 changeable, 2 default, 3 saved.
pub fn mode_sense10(page: u8, pc: u8, alloc: u16) -> [u8; 10] {
    let a = be16(alloc);
    [op::MODE_SENSE_10, 0x08, ((pc & 3) << 6) | (page & 0x3F), 0, 0, 0, 0, a[0], a[1], 0]
}

/// GET PERFORMANCE type 03h (write speed descriptors).
pub fn get_performance_write_speeds(max_desc: u16) -> [u8; 12] {
    let m = be16(max_desc);
    [op::GET_PERFORMANCE, 0, 0, 0, 0, 0, 0, 0, m[0], m[1], 0x03, 0]
}

/// READ DISC STRUCTURE. `media`: 0 DVD/HD DVD, 1 BD.
pub fn read_disc_structure(media: u8, addr: u32, layer: u8, format: u8, alloc: u16) -> [u8; 12] {
    let v = addr.to_be_bytes();
    let a = be16(alloc);
    [op::READ_DISC_STRUCTURE, media & 0x0F, v[0], v[1], v[2], v[3], layer, format, a[0], a[1], 0, 0]
}

/// SEND DISC STRUCTURE (BFh), DVD media type, `len` bytes of parameter data.
pub fn send_disc_structure(format: u8, len: u16) -> [u8; 12] {
    let l = be16(len);
    [op::SEND_DISC_STRUCTURE, 0, 0, 0, 0, 0, 0, format, l[0], l[1], 0, 0]
}

/// READ(10), 2048-byte blocks on data tracks.
pub fn read10(lba: u32, blocks: u16) -> [u8; 10] {
    let l = lba.to_be_bytes();
    let n = blocks.to_be_bytes();
    [op::READ_10, 0, l[0], l[1], l[2], l[3], 0, n[0], n[1], 0]
}

/// READ(12) with streaming bit (BD/DVD read without defect retries) when `streaming`.
pub fn read12(lba: u32, blocks: u32, streaming: bool) -> [u8; 12] {
    let l = lba.to_be_bytes();
    let n = blocks.to_be_bytes();
    [op::READ_12, 0, l[0], l[1], l[2], l[3], n[0], n[1], n[2], n[3], (streaming as u8) << 7, 0]
}

/// READ CD. `sector_type` bits 4:2 of byte 1 (0 any, 1 CD-DA, 2 Mode 1, 3 Mode 2 formless,
/// 4 Mode 2 Form 1, 5 Form 2); `flags` byte 9 (F8h = full 2352, 10h = user data, |02h = C2 pointers);
/// `sub` byte 10 (0 none, 1 raw P-W, 2 formatted Q).
pub fn read_cd(lba: u32, blocks: u32, sector_type: u8, flags: u8, sub: u8) -> [u8; 12] {
    let l = lba.to_be_bytes();
    let n = blocks.to_be_bytes();
    [op::READ_CD, sector_type << 2, l[0], l[1], l[2], l[3], n[1], n[2], n[3], flags, sub, 0]
}

/// READ SUB-CHANNEL, SubQ=1, `format` 02h MCN / 03h ISRC of `track`.
pub fn read_sub_channel(format: u8, track: u8, alloc: u16) -> [u8; 10] {
    let a = alloc.to_be_bytes();
    [op::READ_SUB_CHANNEL, 0, 0x40, format, 0, 0, track, a[0], a[1], 0]
}

/// SET CD SPEED. kB/s; FFFFh = maximum. Rotation control 0 (CLV).
pub fn set_cd_speed(read_kbps: u16, write_kbps: u16) -> [u8; 12] {
    let r = read_kbps.to_be_bytes();
    let w = write_kbps.to_be_bytes();
    [op::SET_CD_SPEED, 0, r[0], r[1], w[0], w[1], 0, 0, 0, 0, 0, 0]
}

/// SET STREAMING, type 0 (performance descriptor, 28 bytes data-out).
pub fn set_streaming(len: u16) -> [u8; 12] {
    let l = len.to_be_bytes();
    [op::SET_STREAMING, 0, 0, 0, 0, 0, 0, 0, 0, l[0], l[1], 0]
}

/// Performance descriptor for SET STREAMING. Sizes in kB per `ms` (1000 → kB/s).
pub fn performance_descriptor(restore: bool, exact: bool, end_lba: u32, read_kbps: u32, write_kbps: u32) -> [u8; 28] {
    let mut d = [0u8; 28];
    // Byte 0: RDD (restore drive defaults) bit 2, Exact bit 1, RA bit 0.
    d[0] = ((restore as u8) << 2) | ((exact as u8) << 1);
    d[8..12].copy_from_slice(&end_lba.to_be_bytes());
    d[12..16].copy_from_slice(&read_kbps.to_be_bytes());
    d[16..20].copy_from_slice(&1000u32.to_be_bytes());
    d[20..24].copy_from_slice(&write_kbps.to_be_bytes());
    d[24..28].copy_from_slice(&1000u32.to_be_bytes());
    d
}

pub fn write10(lba: u32, blocks: u16) -> [u8; 10] {
    let l = lba.to_be_bytes();
    let n = blocks.to_be_bytes();
    [op::WRITE_10, 0, l[0], l[1], l[2], l[3], 0, n[0], n[1], 0]
}

/// SYNCHRONIZE CACHE(10). IMMED returns before the flush completes.
pub fn sync_cache(immed: bool) -> [u8; 10] {
    [op::SYNC_CACHE, (immed as u8) << 1, 0, 0, 0, 0, 0, 0, 0, 0]
}

/// RESERVE TRACK by size (blocks).
pub fn reserve_track(blocks: u32) -> [u8; 10] {
    let b = blocks.to_be_bytes();
    [op::RESERVE_TRACK, 0, 0, 0, 0, b[0], b[1], b[2], b[3], 0]
}

/// SEND OPC INFORMATION with DoOPC=1 (drive performs power calibration).
pub fn send_opc() -> [u8; 10] {
    [op::SEND_OPC, 1, 0, 0, 0, 0, 0, 0, 0, 0]
}

/// MODE SELECT(10), PF=1.
pub fn mode_select10(len: u16) -> [u8; 10] {
    let l = len.to_be_bytes();
    [op::MODE_SELECT_10, 0x10, 0, 0, 0, 0, 0, l[0], l[1], 0]
}

/// CLOSE TRACK/SESSION function codes.
pub mod close {
    pub const TRACK: u8 = 1;
    pub const SESSION: u8 = 2;
    /// CD: close session and finalize (03h is "finalize" for DVD-R DL / -RW; CD uses page 05h multisession bits).
    pub const FINALIZE_MINIMAL: u8 = 5;
    pub const FINALIZE: u8 = 6;
}

pub fn close_track_session(immed: bool, func: u8, number: u16) -> [u8; 10] {
    let n = number.to_be_bytes();
    [op::CLOSE_TRACK_SESSION, immed as u8, func & 7, 0, n[0], n[1], 0, 0, 0, 0]
}

/// BLANK types.
pub mod blank {
    /// Whole disc (slow).
    pub const FULL: u8 = 0;
    /// PMA, TOC and first track pregap only (quick).
    pub const MINIMAL: u8 = 1;
}

/// BLANK with IMMED.
pub fn blank(kind: u8) -> [u8; 12] {
    [op::BLANK, 0x10 | (kind & 7), 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
}

/// FORMAT UNIT with FmtData=1, Format Code 001b; the parameter list follows (see [`format_list`]).
pub fn format_unit() -> [u8; 6] {
    [op::FORMAT_UNIT, 0x11, 0, 0, 0, 0]
}

/// FORMAT UNIT parameter list: header (IMMED) + one format descriptor.
pub fn format_list(blocks: u32, format_type: u8, subtype: u8, param: u32) -> [u8; 12] {
    let b = blocks.to_be_bytes();
    let p = param.to_be_bytes();
    [0, 0x02, 0, 8, b[0], b[1], b[2], b[3], (format_type << 2) | (subtype & 3), p[1], p[2], p[3]]
}

/// SEND CUE SHEET with `len` bytes of cue entries.
pub fn send_cue_sheet(len: u32) -> [u8; 10] {
    let l = len.to_be_bytes();
    [op::SEND_CUE_SHEET, 0, 0, 0, 0, 0, l[1], l[2], l[3], 0]
}

/// READ BUFFER CAPACITY (byte form), 12 bytes.
pub fn read_buffer_capacity() -> [u8; 10] {
    [op::READ_BUFFER_CAPACITY, 0, 0, 0, 0, 0, 0, 0, 12, 0]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn m1_layouts() {
        assert_eq!(start_stop(false, true, false), [0x1B, 0, 0, 0, 0x02, 0]);
        assert_eq!(start_stop(true, true, true), [0x1B, 1, 0, 0, 0x03, 0]);
        assert_eq!(prevent_allow(true), [0x1E, 0, 0, 0, 1, 0]);
        assert_eq!(read_disc_info(34), [0x51, 0, 0, 0, 0, 0, 0, 0, 34, 0]);
        assert_eq!(read_track_info(TrackAddr::Track(0xFF), 48), [0x52, 1, 0, 0, 0, 0xFF, 0, 0, 48, 0]);
        assert_eq!(read_track_info(TrackAddr::Lba(0x01020304), 48)[..6], [0x52, 0, 1, 2, 3, 4]);
        assert_eq!(read_toc(TocFormat::Atip, true, 0, 0x100), [0x43, 2, 4, 0, 0, 0, 0, 1, 0, 0]);
        assert_eq!(gesn_media(8), [0x4A, 1, 0, 0, 0x10, 0, 0, 0, 8, 0]);
        assert_eq!(mode_sense10(0x2A, 0, 0x100), [0x5A, 0x08, 0x2A, 0, 0, 0, 0, 1, 0, 0]);
        assert_eq!(get_performance_write_speeds(32), [0xAC, 0, 0, 0, 0, 0, 0, 0, 0, 32, 3, 0]);
        assert_eq!(read_disc_structure(1, 0, 0, 0, 0x1004), [0xAD, 1, 0, 0, 0, 0, 0, 0, 0x10, 4, 0, 0]);
    }

    #[test]
    fn layouts() {
        assert_eq!(test_unit_ready(), [0; 6]);
        assert_eq!(request_sense(18), [0x03, 0, 0, 0, 18, 0]);
        assert_eq!(inquiry(96), [0x12, 0, 0, 0, 96, 0]);
        assert_eq!(get_configuration(Rt::One, 0x002D, 0x1234), [0x46, 2, 0x00, 0x2D, 0, 0, 0, 0x12, 0x34, 0]);
    }

    #[test]
    fn performance_descriptor_flags() {
        // Byte 0: RDD bit 2, Exact bit 1, RA (random access) bit 0 must stay clear.
        assert_eq!(performance_descriptor(true, false, 0, 0, 0)[0], 0b100);
        assert_eq!(performance_descriptor(false, true, 0, 0, 0)[0], 0b010);
        assert_eq!(performance_descriptor(false, false, 0x1234, 0, 0)[8..12], 0x1234u32.to_be_bytes());
    }
}
