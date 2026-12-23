//! Stateful simulated MMC drive: a drive model plus a disc model that answers
//! the commands BurnO issues, computing every response from its state.
//!
//! Used by unit tests, `burno --mock`, and later as the backing store of the
//! virtual drive. Responses follow MMC-6; they are **synthetic** and do not
//! reproduce any real drive's quirks. Passing against the simulator proves
//! command sequencing and parsing, not hardware behaviour.

use crate::bytes::*;
use crate::cdb::op;
use crate::config::{family, is_rewritable, Family};
use crate::events::{MediaEvent, MediaEventCode};
use crate::media::{CapacityKind, DiscInfo, DiscStatus, FormatCapacities, FormatDescriptor, SessionState, TrackInfo};
use crate::mock::{respond_in, MockSpec};
use crate::modepage::{self, Capabilities, WriteParams};
use crate::perf::{encode_write_speeds, WriteSpeed};
use crate::sense::{SenseBuf, SenseKey};
use crate::store::Store;
use crate::structure::{encode as mid_enc, DvdPhysical, MediaId};
use crate::toc::{Atip, Msf, RawToc, RawTocEntry, Toc, TocEntry, LEAD_OUT};
use crate::transport::{status, DataDir, DriveId, Platform, ScsiReply, ScsiTransport, TransportError};
use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

pub const DATA_BLOCK: usize = 2048;
pub const CDDA_BLOCK: usize = 2352;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimTrack {
    pub number: u16,
    pub session: u16,
    pub start: u32,
    /// Reserved/fixed size in blocks (free space for the invisible track).
    pub size: u32,
    /// Blocks written so far; NWA = start + recorded.
    pub recorded: u32,
    pub audio: bool,
    /// No further writes (closed track / pressed disc).
    pub closed: bool,
    /// Track was explicitly reserved (RESERVE TRACK) rather than invisible.
    pub reserved: bool,
}

impl SimTrack {
    pub fn end(&self) -> u32 {
        self.start + self.size
    }
    pub fn nwa(&self) -> u32 {
        self.start + self.recorded
    }
}

#[derive(Debug, Clone)]
pub struct SimDisc {
    pub profile: u16,
    /// Total user blocks.
    pub capacity: u32,
    pub tracks: Vec<SimTrack>,
    pub finalized: bool,
    /// Random-access (overwrite) media: DVD+RW, DVD-RAM, BD-RE, formatted DVD-RW RO.
    pub random: bool,
    /// Unformatted random-access media (fresh DVD+RW / BD-RE).
    pub unformatted: bool,
    pub layers: u8,
    /// Double-layer DVD: L0 data zone capacity, and whether it is fixed (set by the host or by writing).
    pub l0: u32,
    pub l0_fixed: bool,
    /// Blocks past `capacity` the disc and drive accept in CD SAO (overburn); 0 = none.
    pub overburn: u32,
    pub mid: Option<MediaId>,
    pub atip: Option<Atip>,
    /// Raw CD-Text packs (18 bytes each).
    pub cd_text: Vec<[u8; 18]>,
    pub write_speeds_kbps: Vec<u32>,
    /// Written block payloads; unwritten recorded blocks read as [`pattern`].
    pub data: Store,
    /// When true, unwritten blocks read as zeros instead of [`pattern`] (image-backed discs).
    pub zero_fill: bool,
    /// LBA → remaining failures (MEDIUM ERROR 11/00 "unrecovered read error"); 255 = always.
    pub bad: BTreeMap<u32, u8>,
    /// Blocks written in a size other than 2048 (CD-DA 2352, Mode 2 2336), by LBA.
    pub raw: BTreeMap<u32, Vec<u8>>,
    /// Media Catalog Number and per-track ISRC recorded in the Q sub-channel.
    pub mcn: Option<String>,
    pub isrc: BTreeMap<u16, String>,
    /// Track → INDEX 00 (pregap start) LBA where a pregap precedes INDEX 01 (SAO only).
    pub index0: BTreeMap<u16, u32>,
}

/// Deterministic content of blocks that were never written explicitly (pressed discs).
pub fn pattern(lba: u32, len: usize) -> Vec<u8> {
    let mut v: Vec<u8> = (0..len).map(|i| (lba as usize).wrapping_mul(31).wrapping_add(i) as u8).collect();
    v[..4].copy_from_slice(&lba.to_be_bytes());
    v
}

impl SimDisc {
    fn blank(profile: u16, capacity: u32, speeds: &[u32]) -> Self {
        let random = matches!(profile, 0x12 | 0x1A | 0x2A | 0x43);
        let tracks = if random {
            vec![SimTrack {
                number: 1,
                session: 1,
                start: 0,
                size: capacity,
                recorded: capacity,
                audio: false,
                closed: false,
                reserved: false,
            }]
        } else {
            vec![SimTrack {
                number: 1,
                session: 1,
                start: 0,
                size: capacity,
                recorded: 0,
                audio: false,
                closed: false,
                reserved: false,
            }]
        };
        SimDisc {
            profile,
            capacity,
            tracks,
            finalized: false,
            random,
            unformatted: false,
            layers: 1,
            l0: 0,
            l0_fixed: false,
            overburn: 0,
            mid: None,
            atip: None,
            cd_text: Vec::new(),
            write_speeds_kbps: speeds.to_vec(),
            data: Store::mem(),
            zero_fill: false,
            bad: BTreeMap::new(),
            raw: BTreeMap::new(),
            mcn: None,
            isrc: BTreeMap::new(),
            index0: BTreeMap::new(),
        }
    }

    fn mid(m: &str, t: &str, r: u8) -> Option<MediaId> {
        Some(MediaId { manufacturer: m.into(), media_type: t.into(), revision: Some(r) })
    }

    /// Pressed CD: data track 1 (LBA 0..20000), audio track 2 (20000..30000).
    pub fn cd_rom() -> Self {
        let mut d = Self::blank(0x08, 30_000, &[]);
        d.tracks = vec![
            SimTrack {
                number: 1,
                session: 1,
                start: 0,
                size: 20_000,
                recorded: 20_000,
                audio: false,
                closed: true,
                reserved: false,
            },
            SimTrack {
                number: 2,
                session: 1,
                start: 20_000,
                size: 10_000,
                recorded: 10_000,
                audio: true,
                closed: true,
                reserved: false,
            },
        ];
        d.finalized = true;
        d
    }

    /// Pressed disc (CD-ROM 08h, DVD-ROM 10h, BD-ROM 40h) with one data track.
    pub fn rom(profile: u16, blocks: u32) -> Self {
        let mut d = Self::blank(profile, blocks, &[]);
        d.tracks[0].recorded = blocks;
        d.tracks[0].closed = true;
        d.finalized = true;
        d
    }

    /// Pressed single-layer DVD-ROM with one data track.
    pub fn dvd_rom(blocks: u32) -> Self {
        Self::rom(0x10, blocks)
    }

    /// Blank 80-minute CD-R.
    pub fn cd_r() -> Self {
        let atip = Atip {
            writing_power: 5,
            reference_speed: 1,
            unrestricted_use: true,
            rewritable: false,
            disc_subtype: 0,
            lead_in_start: Msf::new(97, 26, 66),
            last_lead_out_start: Msf::new(79, 59, 74),
        };
        let mut d = Self::blank(0x09, atip.capacity_sectors() as u32, &[1764, 2822, 4234, 5645, 7056, 8467]);
        d.atip = Some(atip);
        d
    }

    /// Blank CD-RW (erasable).
    pub fn cd_rw() -> Self {
        let mut d = Self::cd_r();
        d.profile = 0x0A;
        if let Some(a) = &mut d.atip {
            a.rewritable = true;
        }
        d.write_speeds_kbps = vec![1764, 3528, 5645];
        d
    }

    /// Blank DVD+R 4.7 GB.
    pub fn dvd_plus_r() -> Self {
        let mut d = Self::blank(0x1B, 2_295_104, &[3324, 5540, 11_080, 22_160]);
        d.mid = Self::mid("MKM", "003", 0);
        d
    }

    /// Blank DVD+R DL 8.5 GB.
    pub fn dvd_plus_r_dl() -> Self {
        let mut d = Self::blank(0x2B, 4_173_824, &[3324, 5540, 11_080]);
        d.mid = Self::mid("MKM", "001", 0);
        d.layers = 2;
        d.l0 = d.capacity / 2;
        d
    }

    /// Blank DVD-R DL 8.5 GB (sequential).
    pub fn dvd_minus_r_dl() -> Self {
        let mut d = Self::blank(0x15, 4_171_712, &[5540, 11_080]);
        d.mid = Some(MediaId { manufacturer: "MKM 03RD30".into(), media_type: String::new(), revision: None });
        d.layers = 2;
        d.l0 = d.capacity / 2;
        d
    }

    /// Blank DVD+R M-DISC 4.7 GB.
    pub fn dvd_plus_r_mdisc() -> Self {
        let mut d = Self::dvd_plus_r();
        d.mid = Self::mid("MILLENNI", "001", 0);
        d.write_speeds_kbps = vec![5540, 11_080, 22_160];
        d
    }

    /// Blank DVD-R 4.7 GB.
    pub fn dvd_minus_r() -> Self {
        let mut d = Self::blank(0x11, 2_298_496, &[5540, 11_080, 22_160]);
        d.mid = Some(MediaId { manufacturer: "CMC MAG. AM3".into(), media_type: String::new(), revision: None });
        d
    }

    /// Blank (sequential) DVD-RW.
    pub fn dvd_minus_rw() -> Self {
        let mut d = Self::blank(0x14, 2_298_496, &[2770, 5540]);
        d.mid = Some(MediaId { manufacturer: "MKM 01RW6X01".into(), media_type: String::new(), revision: None });
        d
    }

    /// Formatted DVD+RW.
    pub fn dvd_plus_rw() -> Self {
        let mut d = Self::blank(0x1A, 2_295_104, &[3324, 5540, 11_080]);
        d.mid = Self::mid("RICOHJPN", "W11", 4);
        d
    }

    /// Blank BD-R 25 GB (SRM).
    pub fn bd_r() -> Self {
        let mut d = Self::blank(0x41, 12_219_392, &[8990, 17_980, 26_970]);
        d.mid = Self::mid("VERBAT", "IMe", 0);
        d
    }

    /// Formatted BD-RE 25 GB.
    pub fn bd_re() -> Self {
        let mut d = Self::blank(0x43, 11_826_176, &[8990]);
        d.mid = Self::mid("VERBAT", "IMf", 0);
        d
    }

    /// The same random-access disc, never formatted (fresh DVD+RW / BD-RE out of the box).
    pub fn unformatted(mut self) -> Self {
        if self.random {
            self.unformatted = true;
        }
        self
    }

    /// Last track (invisible / incomplete) if the disc is still writable.
    pub fn open_track(&self) -> Option<&SimTrack> {
        self.tracks.last().filter(|t| !t.closed && !self.finalized && !self.random)
    }

    pub fn session_count(&self) -> u16 {
        self.tracks.last().map(|t| t.session).unwrap_or(0)
    }

    pub fn status(&self) -> DiscStatus {
        if matches!(self.profile, 0x08 | 0x10 | 0x40) || self.finalized {
            DiscStatus::Finalized
        } else if self.random {
            DiscStatus::Other
        } else if self.tracks.iter().all(|t| t.recorded == 0 && !t.closed) {
            DiscStatus::Empty
        } else {
            DiscStatus::Appendable
        }
    }

    fn last_session_state(&self) -> SessionState {
        let s = self.session_count();
        let last: Vec<&SimTrack> = self.tracks.iter().filter(|t| t.session == s).collect();
        match self.status() {
            DiscStatus::Finalized | DiscStatus::Other => SessionState::Complete,
            _ if last.iter().all(|t| t.recorded == 0 && !t.closed && !t.reserved) => SessionState::Empty,
            _ => SessionState::Incomplete,
        }
    }

    pub fn disc_info(&self) -> DiscInfo {
        let s = self.session_count();
        let in_last = self.tracks.iter().filter(|t| t.session == s);
        let first_last = in_last.clone().map(|t| t.number).min().unwrap_or(1);
        let last_last = in_last.map(|t| t.number).max().unwrap_or(1);
        let (li, lo) = match (&self.atip, self.status()) {
            (Some(a), DiscStatus::Empty | DiscStatus::Appendable) => {
                let pack = |m: Msf| ((m.m as u32) << 16) | ((m.s as u32) << 8) | m.f as u32;
                (pack(a.lead_in_start), pack(a.last_lead_out_start))
            }
            (_, DiscStatus::Finalized) => (0xFFFF_FFFF, 0xFFFF_FFFF),
            _ => (0, 0),
        };
        DiscInfo {
            erasable: is_rewritable(self.profile),
            last_session_state: self.last_session_state(),
            status: self.status(),
            first_track: 1,
            sessions: s,
            first_track_last_session: first_last,
            last_track_last_session: last_last,
            unrestricted_use: true,
            bg_format: 0,
            disc_type: 0,
            disc_id: None,
            lead_in_start: li,
            last_lead_out_start: lo,
        }
    }

    pub fn track_info(&self, t: &SimTrack) -> TrackInfo {
        let writable = !t.closed && !self.finalized && !self.random && t.recorded < t.size;
        TrackInfo {
            track: t.number,
            session: t.session,
            damage: false,
            copy: false,
            track_mode: if t.audio { 0x00 } else { 0x04 },
            rt: false,
            blank: t.recorded == 0 && !t.closed,
            packet: false,
            fixed_packet: false,
            data_mode: if t.recorded == 0 { 0x0F } else { 0x01 },
            start: t.start,
            next_writable: writable.then(|| t.nwa()),
            free_blocks: if writable { t.size - t.recorded } else { 0 },
            packet_size: 0,
            size: if t.closed || t.reserved || self.random { t.size } else { t.size.max(t.recorded) },
            last_recorded: (t.recorded > 0).then(|| t.start + t.recorded - 1),
        }
    }

    /// Tracks that belong in the TOC: recorded and closed, or random-access.
    fn toc_tracks(&self) -> Vec<&SimTrack> {
        self.tracks.iter().filter(|t| t.recorded > 0 && (t.closed || self.random)).collect()
    }

    pub fn toc(&self) -> Option<Toc> {
        let t = self.toc_tracks();
        let last = t.last()?;
        let mut entries: Vec<TocEntry> = t
            .iter()
            .map(|x| TocEntry { adr: 1, control: if x.audio { 0 } else { 4 }, track: x.number as u8, lba: x.start })
            .collect();
        entries.push(TocEntry {
            adr: 1,
            control: if last.audio { 0 } else { 4 },
            track: LEAD_OUT,
            lba: last.start + last.recorded,
        });
        Some(Toc { first: t[0].number as u8, last: last.number as u8, entries })
    }

    pub fn full_toc(&self) -> Option<RawToc> {
        let t = self.toc_tracks();
        let first_s = t.first()?.session as u8;
        let last_s = t.last()?.session as u8;
        let mut entries = Vec::new();
        for s in first_s..=last_s {
            let st: Vec<&&SimTrack> = t.iter().filter(|x| x.session as u8 == s).collect();
            let (Some(a), Some(b)) = (st.first(), st.last()) else { continue };
            let ctl = |x: &SimTrack| if x.audio { 0 } else { 4 };
            let z = Msf::new(0, 0, 0);
            let e = |point: u8, control: u8, pmsf: Msf| RawTocEntry {
                session: s,
                adr: 1,
                control,
                tno: 0,
                point,
                msf: z,
                pmsf,
            };
            entries.push(e(0xA0, ctl(a), Msf::new(a.number as u8, 0, 0)));
            entries.push(e(0xA1, ctl(b), Msf::new(b.number as u8, 0, 0)));
            entries.push(e(0xA2, ctl(b), Msf::from_lba((b.start + b.recorded) as i32)));
            for x in &st {
                entries.push(e(x.number as u8, ctl(x), Msf::from_lba(x.start as i32)));
            }
        }
        Some(RawToc { first: first_s, last: last_s, entries })
    }

    /// End of readable area (exclusive).
    pub fn readable_end(&self) -> u32 {
        if self.random {
            return if self.unformatted { 0 } else { self.capacity };
        }
        self.tracks.iter().filter(|t| t.recorded > 0).map(|t| t.nwa()).max().unwrap_or(0)
    }

    pub fn track_at(&self, lba: u32) -> Option<&SimTrack> {
        self.tracks.iter().find(|t| lba >= t.start && lba < t.end())
    }

    /// True audio payload of one CD-DA sector (zeros outside audio tracks).
    pub fn audio_block(&self, lba: i64) -> Vec<u8> {
        if lba < 0 || !self.track_at(lba as u32).is_some_and(|t| t.audio) || lba as u32 >= self.readable_end() {
            return vec![0u8; CDDA_BLOCK];
        }
        match self.raw.get(&(lba as u32)) {
            Some(b) if b.len() == CDDA_BLOCK => b.clone(),
            _ => self.block(lba as u32, CDDA_BLOCK),
        }
    }

    /// Full 2352-byte sector as recorded (audio, Mode 1 with EDC/ECC, or Mode 2).
    pub fn raw_sector(&self, lba: u32) -> Vec<u8> {
        if self.track_at(lba).is_some_and(|t| t.audio) {
            return self.audio_block(lba as i64);
        }
        match self.raw.get(&lba) {
            Some(b) if b.len() == 2336 => crate::sector::mode2(lba as i32, b).to_vec(),
            Some(b) if b.len() == CDDA_BLOCK => b.clone(),
            _ => crate::sector::mode1(lba as i32, &self.block(lba, DATA_BLOCK)).to_vec(),
        }
    }

    /// Q sub-channel at `lba` from the track layout and INDEX 00 positions.
    pub fn subq(&self, lba: u32) -> crate::sector::SubQ {
        let ctl = |t: &SimTrack| if t.audio { 0 } else { 4 };
        let mut q = crate::sector::SubQ { ctl: 0, adr: 1, track: 1, index: 1, rel: 0, abs: lba as i32 };
        let Some(t) = self.track_at(lba) else { return q };
        let next = self.tracks.iter().find(|n| n.number == t.number + 1 && n.session == t.session);
        match next.and_then(|n| self.index0.get(&n.number).map(|&i0| (n, i0))) {
            Some((n, i0)) if lba >= i0 => {
                q.track = n.number as u8;
                q.index = 0;
                q.rel = n.start - lba;
                q.ctl = ctl(n);
            }
            _ => {
                q.track = t.number as u8;
                q.rel = lba - t.start;
                q.ctl = ctl(t);
            }
        }
        q
    }

    pub fn format_capacities(&self) -> FormatCapacities {
        let d = |blocks, format_type, param| FormatDescriptor { blocks, format_type, param };
        let (kind, formattable) = match self.profile {
            0x1A => (
                if self.unformatted { CapacityKind::Unformatted } else { CapacityKind::Formatted },
                vec![d(self.capacity, 0x26, 0)],
            ),
            0x43 => (
                if self.unformatted { CapacityKind::Unformatted } else { CapacityKind::Formatted },
                vec![d(self.capacity, 0x30, 393_216), d(12_219_392, 0x31, 0)],
            ),
            0x13 | 0x14 => (
                if self.profile == 0x13 { CapacityKind::Formatted } else { CapacityKind::Unformatted },
                vec![d(self.capacity, 0x10, 16), d(self.capacity, 0x15, 16)],
            ),
            0x0A => (CapacityKind::Unformatted, Vec::new()),
            0x08 | 0x10 | 0x40 => (CapacityKind::Formatted, Vec::new()),
            _ if self.status() == DiscStatus::Empty => (CapacityKind::Unformatted, Vec::new()),
            _ => (CapacityKind::Formatted, Vec::new()),
        };
        FormatCapacities { current: d(self.capacity, 0, DATA_BLOCK as u32), current_kind: kind, formattable }
    }

    pub fn physical(&self) -> Option<DvdPhysical> {
        let book = match self.profile {
            0x10 => 0,
            0x12 => 1,
            0x11 | 0x15 | 0x16 => 2,
            0x13 | 0x14 | 0x17 => 3,
            0x1A => 9,
            0x1B => 10,
            0x2A => 13,
            0x2B => 14,
            _ => return None,
        };
        let start = 0x30000;
        Some(DvdPhysical {
            book_type: book,
            part_version: 1,
            disc_size: 0,
            max_rate: 15,
            layers: self.layers,
            opposite_track_path: self.layers > 1,
            layer_type: if is_rewritable(self.profile) {
                4
            } else if book == 0 {
                1
            } else {
                2
            },
            start_psn: start,
            end_psn: start + self.capacity / self.layers as u32 - 1,
            end_psn_l0: if self.layers > 1 { start + self.capacity / 2 - 1 } else { 0 },
            bca: false,
        })
    }

    /// Payload of one block as read by READ(10)/(12) (2048) or READ CD (2352 audio).
    pub fn block(&self, lba: u32, len: usize) -> Vec<u8> {
        let mut v = vec![0u8; len];
        match self.data.lock().read(lba, &mut v) {
            Ok(true) => v,
            _ if self.zero_fill => vec![0u8; len],
            _ => pattern(lba, len),
        }
    }
}

pub fn sense(key: SenseKey, asc: u8, ascq: u8) -> ScsiReply {
    ScsiReply::check(SenseBuf::fixed(key, asc, ascq))
}
fn illegal(asc: u8, ascq: u8) -> ScsiReply {
    sense(SenseKey::IllegalRequest, asc, ascq)
}

/// A simulated drive.
pub struct SimDrive {
    pub spec: MockSpec,
    pub disc: Option<SimDisc>,
    /// Disc sitting on an open tray (put back by LOAD).
    pub tray: Option<SimDisc>,
    pub tray_open: bool,
    pub locked: bool,
    pub caps: Capabilities,
    pub history: Vec<Vec<u8>>,
    pub align: usize,
    pub max_xfer: usize,
    /// Last speeds requested by SET CD SPEED / SET STREAMING (kB/s, FFFFh = max).
    pub read_kbps: u32,
    /// End LBA of the last SET STREAMING performance descriptor.
    pub last_streaming_end: Option<u32>,
    pub write_kbps: u32,
    /// Write Parameters page 05h as last set by MODE SELECT.
    pub wparams: WriteParams,
    /// Bytes sitting in the drive buffer (drained by READ BUFFER CAPACITY polls and SYNC CACHE).
    pub pending: u32,
    /// Blocks "written" in test (simulation) mode past the real NWA; nothing reaches the disc.
    pub test_off: u32,
    /// TEST UNIT READY polls that still answer NOT READY 04/`busy_ascq` after an IMMED long operation.
    pub busy: u8,
    pub busy_total: u8,
    pub busy_ascq: u8,
    /// Number of SEND OPC commands accepted.
    pub opc_count: u32,
    /// Cue sheet from SEND CUE SHEET (CD SAO) and the next LBA the host must write.
    pub cue: Option<crate::cue::CueSheet>,
    pub sao_next: i32,
    /// CD-Text packs received in the SAO lead-in.
    pub lead_in: Vec<[u8; 18]>,
    /// Audio read offset in samples: READ CD returns the stream `read_offset` samples late
    /// (AccurateRip convention: the ripper adds this many samples to correct).
    pub read_offset: i32,
    /// Drive refuses C2 error pointers in READ CD (ILLEGAL REQUEST 24/00).
    pub no_c2: bool,
    /// Where the disc's state goes when this drive handle is dropped (virtual drives that
    /// outlive one command, e.g. a second multisession burn).
    pub keep: Option<std::sync::Arc<std::sync::Mutex<SimDisc>>>,
    events: VecDeque<MediaEventCode>,
    unit_attention: Option<SenseBuf>,
    injections: VecDeque<SenseBuf>,
}

impl Drop for SimDrive {
    fn drop(&mut self) {
        if let Some(k) = &self.keep {
            if let Some(d) = self.disc.take().or_else(|| self.tray.take()) {
                if let Ok(mut g) = k.lock() {
                    *g = d;
                }
            }
        }
    }
}

/// Session overhead (lead-out + next lead-in) in blocks when a session is closed and the disc stays appendable.
fn session_overhead(profile: u16, first: bool) -> u32 {
    match family(profile) {
        Family::Cd if first => 11_400,
        Family::Cd => 6_900,
        _ => 0,
    }
}

/// Write unit (ECC block / cluster) the drive pads to.
pub fn write_unit(profile: u16) -> u32 {
    match family(profile) {
        Family::Dvd | Family::HdDvd => 16,
        Family::Bd => 32,
        _ => 1,
    }
}

fn is_dvd_minus_seq(p: u16) -> bool {
    matches!(p, 0x11 | 0x14 | 0x15 | 0x16)
}

/// Media on which the simulated drive allows test (simulation) writes, as most real drives do.
pub fn test_write_ok(p: u16) -> bool {
    family(p) == Family::Cd || is_dvd_minus_seq(p)
}

impl SimDrive {
    pub fn new(spec: MockSpec, disc: Option<SimDisc>) -> Self {
        let caps = Capabilities {
            read_cdr: true,
            read_cdrw: true,
            read_dvdrom: true,
            read_dvdr: true,
            read_dvdram: true,
            write_cdr: true,
            write_cdrw: true,
            test_write: true,
            write_dvdr: true,
            write_dvdram: true,
            multisession: true,
            cdda: true,
            accurate_stream: true,
            rw_subcode: true,
            c2_pointers: true,
            isrc: true,
            upc: true,
            lock: true,
            eject: true,
            loading_mechanism: 1,
            buffer_kb: 2048,
            ..Default::default()
        };
        SimDrive {
            spec,
            disc,
            tray: None,
            tray_open: false,
            locked: false,
            caps,
            history: Vec::new(),
            align: 1,
            max_xfer: 64 * 1024,
            read_kbps: 0xFFFF,
            last_streaming_end: None,
            write_kbps: 0xFFFF,
            wparams: WriteParams::new(),
            pending: 0,
            test_off: 0,
            busy: 0,
            busy_total: 0,
            busy_ascq: 0x07,
            opc_count: 0,
            cue: None,
            sao_next: 0,
            lead_in: Vec::new(),
            read_offset: 0,
            no_c2: false,
            keep: None,
            events: VecDeque::new(),
            unit_attention: None,
            injections: VecDeque::new(),
        }
    }

    /// Fail the next command with this sense.
    pub fn inject_once(&mut self, s: SenseBuf) {
        self.injections.push_back(s);
    }

    pub fn current_profile(&self) -> u16 {
        self.disc.as_ref().map(|d| d.profile).unwrap_or(0)
    }

    /// Medium present and tray closed, or the NOT READY reply.
    fn need_disc(&self) -> Result<&SimDisc, ScsiReply> {
        if self.tray_open {
            return Err(sense(SenseKey::NotReady, 0x3A, 0x02));
        }
        self.disc.as_ref().ok_or_else(|| sense(SenseKey::NotReady, 0x3A, 0x01))
    }

    fn dispatch(&mut self, cdb: &[u8], data: DataDir<'_>) -> ScsiReply {
        let alloc16 = |o: usize| be16(cdb, o) as usize;
        let send = |data: DataDir<'_>, resp: &[u8], alloc: usize| respond_in(data, &resp[..alloc.min(resp.len())]);
        macro_rules! disc {
            () => {
                match self.need_disc() {
                    Ok(d) => d,
                    Err(r) => return r,
                }
            };
        }
        match cdb[0] {
            op::TEST_UNIT_READY if self.busy > 0 => {
                self.busy -= 1;
                sense(SenseKey::NotReady, 0x04, self.busy_ascq)
            }
            op::TEST_UNIT_READY => match self.need_disc() {
                Ok(_) => ScsiReply::good(0),
                Err(r) => r,
            },
            op::REQUEST_SENSE => {
                let mut b = [0u8; 18];
                b[0] = 0x70;
                b[7] = 10;
                if self.busy > 0 {
                    b[2] = 0x02; // NOT READY
                    b[12] = 0x04;
                    b[13] = self.busy_ascq;
                    let total = self.busy_total.max(self.busy) as u32;
                    let p = ((total - self.busy as u32) * 65536 / total.max(1)).min(65535) as u16;
                    b[15] = 0x80;
                    put16(&mut b, 16, p);
                }
                send(data, &b, cdb[4] as usize)
            }
            op::BLANK => {
                let d = match self.need_disc() {
                    Ok(d) => d,
                    Err(r) => return r,
                };
                if !matches!(d.profile, 0x0A | 0x13 | 0x14) {
                    return illegal(0x30, 0x05);
                }
                let full = cdb[1] & 7 == 0;
                if !matches!(cdb[1] & 7, 0 | 1) {
                    return illegal(0x24, 0x00);
                }
                self.disc.as_mut().unwrap().blank_out();
                self.long_op(if full { 20 } else { 4 }, 0x07);
                ScsiReply::good(0)
            }
            op::FORMAT_UNIT => self.format(cdb, data),
            op::INQUIRY => self.spec.reply_inquiry(cdb, data),
            op::GET_CONFIGURATION => {
                let mut s = self.spec.clone();
                s.medium = (!self.tray_open && self.disc.is_some()).then(|| self.current_profile());
                s.reply_config(cdb, data)
            }
            op::START_STOP_UNIT => {
                let (loej, start) = (cdb[4] & 2 != 0, cdb[4] & 1 != 0);
                match (loej, start) {
                    (true, false) => {
                        if self.locked {
                            return illegal(0x53, 0x02);
                        }
                        if !self.tray_open {
                            self.tray = self.disc.take();
                            self.tray_open = true;
                            self.events.push_back(MediaEventCode::MediaRemoval);
                        }
                    }
                    (true, true) if self.tray_open => {
                        self.tray_open = false;
                        self.disc = self.tray.take();
                        if self.disc.is_some() {
                            self.events.push_back(MediaEventCode::NewMedia);
                            self.unit_attention = Some(SenseBuf::fixed(SenseKey::UnitAttention, 0x28, 0x00));
                        }
                    }
                    _ => {}
                }
                ScsiReply::good(0)
            }
            op::PREVENT_ALLOW => {
                self.locked = cdb[4] & 1 != 0;
                ScsiReply::good(0)
            }
            op::GESN => {
                if cdb[1] & 1 == 0 {
                    return illegal(0x24, 0x00);
                }
                let ev = MediaEvent {
                    event: self.events.pop_front().unwrap_or(MediaEventCode::NoChange),
                    present: self.disc.is_some() && !self.tray_open,
                    tray_open: self.tray_open,
                };
                send(data, &ev.encode(), alloc16(7))
            }
            op::READ_DISC_INFO => {
                let d = disc!();
                send(data, &d.disc_info().encode(), alloc16(7))
            }
            op::READ_TRACK_INFO => {
                let d = disc!();
                let v = be32(cdb, 2);
                let t = match cdb[1] & 3 {
                    0 => d.track_at(v),
                    1 if v == 0xFF => d.open_track(),
                    1 => d.tracks.iter().find(|t| t.number as u32 == v),
                    2 => d.tracks.iter().find(|t| t.session as u32 == v),
                    _ => None,
                };
                match t {
                    Some(t) => send(data, &d.track_info(t).encode(), alloc16(7)),
                    None => illegal(0x24, 0x00),
                }
            }
            op::READ_TOC => {
                let d = disc!();
                let alloc = alloc16(7);
                let is_cd = family(d.profile) == Family::Cd;
                match cdb[2] & 0x0F {
                    0 => match d.toc() {
                        Some(t) => send(data, &t.encode(), alloc),
                        None => illegal(0x24, 0x00),
                    },
                    1 => match d.toc() {
                        Some(t) => {
                            let last_s = d.toc_tracks().last().map(|x| x.session).unwrap_or(1);
                            let first = d.toc_tracks().into_iter().find(|x| x.session == last_s).unwrap();
                            let e = TocEntry {
                                adr: 1,
                                control: if first.audio { 0 } else { 4 },
                                track: first.number as u8,
                                lba: first.start,
                            };
                            let _ = t;
                            send(data, &Toc { first: 1, last: last_s as u8, entries: vec![e] }.encode(), alloc)
                        }
                        None => illegal(0x24, 0x00),
                    },
                    2 if is_cd => match d.full_toc() {
                        Some(t) => send(data, &t.encode(), alloc),
                        None => illegal(0x24, 0x00),
                    },
                    4 => match &d.atip {
                        Some(a) => send(data, &a.encode(), alloc),
                        None => illegal(0x24, 0x00),
                    },
                    5 if is_cd => {
                        let mut b = vec![0u8; 4];
                        put16(&mut b, 0, (2 + 18 * d.cd_text.len()) as u16);
                        for p in &d.cd_text {
                            b.extend_from_slice(p);
                        }
                        send(data, &b, alloc)
                    }
                    _ => illegal(0x24, 0x00),
                }
            }
            op::READ_CAPACITY => {
                let d = disc!();
                let mut b = [0u8; 8];
                put32(&mut b, 0, d.readable_end().saturating_sub(1));
                put32(&mut b, 4, DATA_BLOCK as u32);
                send(data, &b, 8)
            }
            op::READ_FORMAT_CAPACITIES => {
                let d = disc!();
                send(data, &d.format_capacities().encode(), alloc16(7))
            }
            op::READ_DISC_STRUCTURE => {
                let d = disc!();
                let (media, fmt, alloc) = (cdb[1] & 0x0F, cdb[7], alloc16(8));
                let fam = family(d.profile);
                let resp = match (media, fmt, fam) {
                    (0, 0x00, Family::Dvd) => d.physical().map(|p| p.encode()),
                    (0, 0x0E, Family::Dvd) if matches!(d.profile, 0x11 | 0x13..=0x17) => {
                        d.mid.as_ref().map(|m| mid_enc::dvd_minus(&m.manufacturer))
                    }
                    (0, 0x11, Family::Dvd) if matches!(d.profile, 0x1A | 0x1B | 0x2A | 0x2B) => {
                        d.mid.as_ref().map(mid_enc::dvd_plus)
                    }
                    (1, 0x00, Family::Bd) => d.mid.as_ref().map(mid_enc::bd),
                    (0, 0x20, Family::Dvd) if d.layers > 1 => {
                        Some(crate::layer::LayerBoundary { l0: d.l0, fixed: d.l0_fixed }.encode())
                    }
                    (_, _, Family::Cd) => return sense(SenseKey::IllegalRequest, 0x30, 0x02),
                    _ => None,
                };
                match resp {
                    Some(r) => send(data, &r, alloc),
                    None => illegal(0x24, 0x00),
                }
            }
            op::GET_PERFORMANCE => {
                if cdb[10] != 0x03 {
                    return illegal(0x24, 0x00);
                }
                let max = be16(cdb, 8) as usize;
                let v: Vec<WriteSpeed> = match &self.disc {
                    Some(d) if !self.tray_open => {
                        let read = d.write_speeds_kbps.iter().copied().max().unwrap_or(0);
                        d.write_speeds_kbps
                            .iter()
                            .rev()
                            .take(max)
                            .map(|&w| WriteSpeed {
                                wrc: 0,
                                exact: true,
                                end_lba: d.capacity - 1,
                                read_kbps: read,
                                write_kbps: w,
                            })
                            .collect()
                    }
                    _ => Vec::new(),
                };
                send(data, &encode_write_speeds(&v), 8 + 16 * max)
            }
            op::MODE_SENSE_10 => {
                let page = cdb[2] & 0x3F;
                let p = match page {
                    modepage::PAGE_CAPABILITIES => {
                        let mut c = self.caps.clone();
                        if let Some(d) = self.disc.as_ref().filter(|d| family(d.profile) == Family::Cd) {
                            c.write_speeds_kbps =
                                d.write_speeds_kbps.iter().rev().map(|&s| s.min(u16::MAX as u32) as u16).collect();
                            c.cur_write_kbps = c.write_speeds_kbps.first().copied().unwrap_or(0);
                        }
                        c.encode()
                    }
                    modepage::PAGE_WRITE_PARAMS => {
                        let mut p = self.wparams.raw.clone();
                        p[0] |= 0x80;
                        p
                    }
                    _ => return illegal(0x24, 0x00),
                };
                send(data, &modepage::encode_sense10(&p), alloc16(7))
            }
            op::MODE_SELECT_10 => {
                let DataDir::Out(p) = data else { return illegal(0x24, 0x00) };
                if cdb[1] & 0x10 == 0 || p.len() < 10 || be16(p, 6) != 0 {
                    return illegal(0x26, 0x00);
                }
                match WriteParams::parse(&p[8..]) {
                    Ok(w) if p[8] & 0x80 == 0 => {
                        if let Some(d) = &self.disc {
                            if is_dvd_minus_seq(d.profile) && !matches!(w.write_type(), 0 | 2) {
                                return illegal(0x26, 0x02);
                            }
                        }
                        self.wparams = w;
                        ScsiReply::good(0)
                    }
                    _ => illegal(0x26, 0x00),
                }
            }
            op::SEND_DISC_STRUCTURE => {
                let DataDir::Out(p) = data else { return illegal(0x24, 0x00) };
                disc!();
                let d = self.disc.as_mut().unwrap();
                if cdb[7] != 0x20 || d.profile != 0x2B {
                    return illegal(0x24, 0x00);
                }
                if d.l0_fixed || !d.open_track().is_some_and(|t| t.recorded == 0 && t.start == 0) {
                    return illegal(0x2C, 0x00);
                }
                let Ok(lb) = crate::layer::LayerBoundary::parse(p) else { return illegal(0x26, 0x00) };
                if lb.l0 == 0 || lb.l0 % 16 != 0 || lb.l0 > d.l0 {
                    return illegal(0x26, 0x00);
                }
                d.l0 = lb.l0;
                d.l0_fixed = true;
                d.capacity = 2 * lb.l0;
                if let Some(t) = d.tracks.last_mut() {
                    t.size = d.capacity;
                }
                ScsiReply::good(0)
            }
            op::WRITE_10 | op::WRITE_12 => self.write(cdb, data),
            op::RESERVE_TRACK => self.reserve(be32(cdb, 5)),
            op::SEND_CUE_SHEET => {
                let DataDir::Out(p) = data else { return illegal(0x24, 0x00) };
                let d = disc!();
                if family(d.profile) != Family::Cd || self.wparams.write_type() != 2 {
                    return illegal(0x2C, 0x00);
                }
                if !d.open_track().is_some_and(|t| t.recorded == 0 && t.start == 0) {
                    return illegal(0x2C, 0x00);
                }
                let free = (d.open_track().map(|t| t.size).unwrap_or(0) + d.overburn) as i32;
                match crate::cue::CueSheet::parse(p) {
                    Ok(c) if c.span().1 <= free => {
                        self.sao_next = match (c.entries[0].form, &d.atip) {
                            (crate::cue::form::LEAD_IN_CD_TEXT, Some(a)) => a.lead_in_start.to_lba(),
                            (crate::cue::form::LEAD_IN_CD_TEXT, None) => return illegal(0x26, 0x00),
                            _ => c.span().0,
                        };
                        self.lead_in.clear();
                        self.cue = Some(c);
                        ScsiReply::good(0)
                    }
                    Ok(_) => illegal(0x24, 0x00),
                    Err(_) => illegal(0x26, 0x00),
                }
            }
            op::SYNC_CACHE => {
                if let Err(r) = self.need_disc() {
                    return r;
                }
                self.sync();
                if cdb[1] & 2 != 0 {
                    self.long_op(2, 0x07);
                }
                ScsiReply::good(0)
            }
            op::CLOSE_TRACK_SESSION => {
                let r = self.close(cdb[2] & 7, be16(cdb, 4));
                if r.status == status::GOOD && cdb[1] & 1 != 0 {
                    self.long_op(3, 0x07);
                }
                r
            }
            op::SEND_OPC => {
                let d = disc!();
                if d.finalized || !(d.random || d.open_track().is_some()) {
                    return illegal(0x2C, 0x00);
                }
                self.opc_count += 1;
                ScsiReply::good(0)
            }
            op::READ_BUFFER_CAPACITY => {
                let len = self.caps.buffer_kb as u32 * 1024;
                let fill = self.pending.min(len);
                let mut r = vec![0u8; 12];
                put16(&mut r, 0, 10);
                put32(&mut r, 4, len);
                put32(&mut r, 8, len - fill);
                self.pending /= 2;
                send(data, &r, alloc16(7))
            }
            op::READ_10 | op::READ_12 => {
                if let Err(r) = self.need_disc() {
                    return r;
                }
                let d = self.disc.as_mut().unwrap();
                let lba = be32(cdb, 2);
                let n = if cdb[0] == op::READ_10 { be16(cdb, 7) as u32 } else { be32(cdb, 6) };
                if lba.checked_add(n).is_none_or(|e| e > d.readable_end()) {
                    return illegal(0x21, 0x00);
                }
                if (lba..lba + n).any(|l| d.track_at(l).is_some_and(|t| t.audio)) {
                    return illegal(0x64, 0x00);
                }
                let DataDir::In(b) = data else { return illegal(0x24, 0x00) };
                if b.len() < n as usize * DATA_BLOCK {
                    return illegal(0x24, 0x00);
                }
                for i in 0..n {
                    if let Some(c) = d.bad.get_mut(&(lba + i)) {
                        if *c != 255 {
                            *c -= 1;
                            if *c == 0 {
                                d.bad.remove(&(lba + i));
                            }
                        }
                        let mut r = sense(SenseKey::MediumError, 0x11, 0x00);
                        r.transferred = i as usize * DATA_BLOCK;
                        return r;
                    }
                    let o = i as usize * DATA_BLOCK;
                    b[o..o + DATA_BLOCK].copy_from_slice(&d.block(lba + i, DATA_BLOCK));
                }
                ScsiReply::good(n as usize * DATA_BLOCK)
            }
            op::READ_CD => self.read_cd(cdb, data),
            op::READ_SUB_CHANNEL => {
                let Some(d) = self.disc.as_ref() else { return sense(SenseKey::NotReady, 0x3A, 0x00) };
                let mut r = vec![0u8; 24];
                r[1] = 0x15;
                r[3] = 20;
                r[4] = cdb[3];
                let code = match cdb[3] {
                    2 => d.mcn.clone(),
                    3 => {
                        r[5] = 0x01;
                        r[6] = cdb[6];
                        d.isrc.get(&(cdb[6] as u16)).cloned()
                    }
                    _ => return illegal(0x24, 0x00),
                };
                if let Some(c) = code {
                    r[8] = 0x80;
                    let b = c.as_bytes();
                    let n = b.len().min(13);
                    r[9..9 + n].copy_from_slice(&b[..n]);
                }
                send(data, &r, alloc16(7))
            }
            op::SET_CD_SPEED => {
                self.read_kbps = be16(cdb, 2) as u32;
                self.write_kbps = be16(cdb, 4) as u32;
                ScsiReply::good(0)
            }
            op::SET_STREAMING => {
                let DataDir::Out(p) = data else { return illegal(0x24, 0x00) };
                if cdb[8] != 0 || p.len() < 28 {
                    return illegal(0x24, 0x00);
                }
                self.last_streaming_end = Some(be32(p, 8));
                // Byte 0 bit 2 = RDD (restore drive defaults).
                if p[0] & 0x04 != 0 {
                    self.read_kbps = 0xFFFF;
                    self.write_kbps = 0xFFFF;
                } else {
                    let rate = |size: u32, ms: u32| if ms == 0 { 0 } else { (size as u64 * 1000 / ms as u64) as u32 };
                    self.read_kbps = rate(be32(p, 12), be32(p, 16));
                    self.write_kbps = rate(be32(p, 20), be32(p, 24));
                }
                ScsiReply::good(0)
            }
            _ => illegal(0x20, 0x00),
        }
    }
}

impl SimDrive {
    fn read_cd(&mut self, cdb: &[u8], data: DataDir<'_>) -> ScsiReply {
        if let Err(r) = self.need_disc() {
            return r;
        }
        let off = self.read_offset as i64;
        if self.no_c2 && cdb[9] & 0x06 != 0 {
            return illegal(0x24, 0x00);
        }
        let d = self.disc.as_mut().unwrap();
        let lba = be32(cdb, 2);
        let n = u32::from_be_bytes([0, cdb[6], cdb[7], cdb[8]]);
        let (ty, flags, sub) = ((cdb[1] >> 2) & 7, cdb[9], cdb[10] & 7);
        if lba.checked_add(n).is_none_or(|e| e > d.readable_end()) {
            return illegal(0x21, 0x00);
        }
        if !matches!(flags & 0xF8, 0xF8 | 0x10) || !matches!(sub, 0..=2) {
            return illegal(0x24, 0x00);
        }
        let c2 = flags & 0x06 == 0x02;
        let DataDir::In(b) = data else { return illegal(0x24, 0x00) };
        let mut out = Vec::with_capacity(n as usize * 2464);
        for i in 0..n {
            let l = lba + i;
            let audio = d.track_at(l).is_some_and(|t| t.audio);
            if (ty == 1 && !audio) || (matches!(ty, 2..=5) && audio) {
                return illegal(0x64, 0x00);
            }
            let mut bad = false;
            if let Some(c) = d.bad.get_mut(&l) {
                bad = true;
                if *c != 255 {
                    *c -= 1;
                    if *c == 0 {
                        d.bad.remove(&l);
                    }
                }
                if !audio {
                    let mut r = sense(SenseKey::MediumError, 0x11, 0x00);
                    r.transferred = out.len().min(b.len());
                    let k = r.transferred;
                    b[..k].copy_from_slice(&out[..k]);
                    return r;
                }
            }
            let mut main = if audio {
                let bytes_off = l as i64 * 2352 - off * 4;
                let first = bytes_off.div_euclid(2352);
                let skip = bytes_off.rem_euclid(2352) as usize;
                let mut v = d.audio_block(first);
                v.extend(d.audio_block(first + 1));
                v[skip..skip + 2352].to_vec()
            } else {
                d.raw_sector(l)
            };
            if bad {
                for x in &mut main[96..136] {
                    *x ^= 0x5A;
                }
            }
            if flags & 0xF8 == 0x10 {
                main = crate::sector::user_data(&main).to_vec();
            }
            out.extend_from_slice(&main);
            if c2 {
                let mut p = [0u8; crate::sector::C2];
                if bad {
                    p[12..17].fill(0xFF);
                }
                out.extend_from_slice(&p);
            }
            let q = d.subq(l);
            match sub {
                1 => out.extend_from_slice(&crate::sector::interleave(q.index == 0, &q.encode())),
                2 => {
                    out.extend_from_slice(&q.encode());
                    out.extend_from_slice(&[0; 4]);
                }
                _ => {}
            }
        }
        if b.len() < out.len() {
            return illegal(0x24, 0x00);
        }
        b[..out.len()].copy_from_slice(&out);
        ScsiReply::good(out.len())
    }

    fn write(&mut self, cdb: &[u8], data: DataDir<'_>) -> ScsiReply {
        if let Err(r) = self.need_disc() {
            return r;
        }
        let lba = be32(cdb, 2);
        let n = if cdb[0] == op::WRITE_10 { be16(cdb, 7) as u32 } else { be32(cdb, 6) };
        let DataDir::Out(b) = data else { return illegal(0x24, 0x00) };
        let test = self.wparams.test_write();
        let buf_len = self.caps.buffer_kb as u32 * 1024;
        let d = self.disc.as_mut().unwrap();
        if matches!(d.profile, 0x08 | 0x10 | 0x40) {
            return sense(SenseKey::DataProtect, 0x27, 0x00);
        }
        if test && !test_write_ok(d.profile) {
            return illegal(0x30, 0x05);
        }
        let wt = self.wparams.write_type();
        let cd_seq = family(d.profile) == Family::Cd && !d.random;
        if cd_seq && wt == 2 {
            let Some(cue) = &self.cue else { return illegal(0x2C, 0x00) };
            let l = lba as i32;
            if l != self.sao_next || l + n as i32 > cue.span().1 || n == 0 {
                return illegal(0x21, 0x02);
            }
            // Block size from the cue sheet's data form; one size per WRITE, generated forms take no data.
            let bs = crate::cue::block_bytes(cue.form_at(l));
            if bs == 0 || (1..n as i32).any(|k| crate::cue::block_bytes(cue.form_at(l + k)) != bs) {
                return illegal(0x64, 0x00);
            }
            if b.len() != n as usize * bs {
                return illegal(0x24, 0x00);
            }
            self.sao_next += n as i32;
            if l < cue.span().0 {
                // Lead-in: packed R-W sub-channel carrying CD-Text.
                for blk in b.chunks(96) {
                    if let Ok(p) = crate::cdtext::rw_to_packs(blk) {
                        self.lead_in.extend(p);
                    }
                }
            } else if !test {
                let t = d.tracks.last_mut().unwrap();
                t.recorded = self.sao_next.max(0) as u32 - t.start;
                if let Err(r) = d.put(l, n, bs, b) {
                    return r;
                }
            }
            self.pending = (self.pending + b.len() as u32).min(buf_len);
            return ScsiReply::good(b.len());
        }
        if cd_seq && wt != 1 {
            return illegal(0x2C, 0x00);
        }
        let bs = if cd_seq {
            match self.wparams.data_block_type() {
                0 => CDDA_BLOCK,
                8 | 10 => DATA_BLOCK,
                9 => 2336,
                12 => 2324,
                13 => 2332,
                _ => return illegal(0x64, 0x00),
            }
        } else {
            DATA_BLOCK
        };
        if b.len() != n as usize * bs {
            return illegal(0x24, 0x00);
        }
        if d.random {
            if d.unformatted {
                return sense(SenseKey::MediumError, 0x31, 0x00);
            }
            if lba.checked_add(n).is_none_or(|e| e > d.capacity) {
                return illegal(0x21, 0x00);
            }
        } else {
            if d.finalized {
                return illegal(0x21, 0x02);
            }
            let off = if test { self.test_off } else { 0 };
            let audio = self.wparams.track_mode() & 4 == 0;
            let (isrc, mcn) = (self.wparams.isrc(), self.wparams.mcn());
            let Some(t) = d.tracks.iter_mut().find(|t| !t.closed && lba == t.nwa() + off) else {
                return illegal(0x21, 0x02);
            };
            if t.recorded + off + n > t.size {
                return illegal(0x21, 0x00);
            }
            if is_dvd_minus_seq(d.profile) {
                match self.wparams.write_type() {
                    2 if !t.reserved => return illegal(0x2C, 0x00),
                    0 | 2 => {}
                    _ => return illegal(0x2C, 0x00),
                }
            }
            if test {
                self.test_off += n;
            } else {
                if d.layers > 1 {
                    d.l0_fixed = true;
                }
                if cd_seq && t.recorded == 0 {
                    t.audio = audio;
                    if let Some(i) = isrc {
                        d.isrc.insert(t.number, i);
                    }
                    if mcn.is_some() {
                        d.mcn = mcn;
                    }
                }
                t.recorded += n;
            }
        }
        if !test {
            if let Err(r) = d.put(lba as i32, n, bs, b) {
                return r;
            }
        }
        self.pending = (self.pending + b.len() as u32).min(buf_len);
        ScsiReply::good(b.len())
    }

    fn long_op(&mut self, polls: u8, ascq: u8) {
        self.busy = polls;
        self.busy_total = polls;
        self.busy_ascq = ascq;
    }

    fn format(&mut self, cdb: &[u8], data: DataDir<'_>) -> ScsiReply {
        if let Err(r) = self.need_disc() {
            return r;
        }
        let DataDir::Out(p) = data else { return illegal(0x24, 0x00) };
        if cdb[1] & 0x17 != 0x11 || p.len() < 12 || be16(p, 2) != 8 {
            return illegal(0x24, 0x00);
        }
        let (blocks, ftype) = (be32(p, 4), p[8] >> 2);
        let d = self.disc.as_mut().unwrap();
        let allowed = d.format_capacities().formattable.iter().any(|f| f.format_type == ftype);
        let ok = match (d.profile, ftype) {
            (0x1A, 0x26) | (0x43, 0x30 | 0x31) | (0x12, 0x00) => {
                d.unformatted = false;
                true
            }
            (0x13 | 0x14, 0x10 | 0x15) => {
                d.blank_out();
                d.profile = 0x13;
                d.random = true;
                d.tracks = vec![SimTrack {
                    number: 1,
                    session: 1,
                    start: 0,
                    size: d.capacity,
                    recorded: d.capacity,
                    audio: false,
                    closed: false,
                    reserved: false,
                }];
                true
            }
            _ => false,
        };
        if !ok || !(allowed || d.profile == 0x12) || (blocks != 0 && blocks > d.capacity) {
            return illegal(0x26, 0x00);
        }
        let polls = if ftype == 0x15 || (ftype == 0x30 && p[8] & 3 == 0) || ftype == 0x26 { 3 } else { 12 };
        self.long_op(polls, 0x04);
        ScsiReply::good(0)
    }

    fn reserve(&mut self, size: u32) -> ScsiReply {
        if let Err(r) = self.need_disc() {
            return r;
        }
        let d = self.disc.as_mut().unwrap();
        let unit = write_unit(d.profile);
        let size = size.div_ceil(unit) * unit;
        if d.random || d.finalized || size == 0 {
            return illegal(0x2C, 0x00);
        }
        let Some(t) = d.tracks.last_mut().filter(|t| !t.closed && !t.reserved && t.recorded == 0) else {
            return illegal(0x2C, 0x00);
        };
        if size > t.size {
            return illegal(0x24, 0x00);
        }
        let rest = t.size - size;
        t.size = size;
        t.reserved = true;
        let next = SimTrack { number: t.number + 1, start: t.start + size, size: rest, reserved: false, ..t.clone() };
        if rest > 0 {
            d.tracks.push(next);
        }
        ScsiReply::good(0)
    }

    fn sync(&mut self) {
        self.pending = 0;
        let test = self.wparams.test_write();
        self.test_off = 0;
        let dao = self.wparams.write_type() == 2;
        let finalize = self.wparams.multisession() == 0;
        let cue = self.cue.take();
        let sao_next = self.sao_next;
        let lead_in = std::mem::take(&mut self.lead_in);
        let Some(d) = self.disc.as_mut() else { return };
        let _ = d.data.lock().flush();
        // CD SAO: the drive writes the lead-out and closes the session once the whole cue sheet was written.
        if let Some(c) = cue.filter(|c| !test && dao && sao_next == c.span().1 && family(d.profile) == Family::Cd) {
            d.finish_sao(&c, &lead_in, finalize);
        }
        // DVD-R DAO: the drive closes the reserved track and the session (finalizing per MultiSession) on flush.
        if !test && dao && is_dvd_minus_seq(d.profile) {
            if let Some(i) = d.tracks.iter().position(|t| t.reserved && !t.closed && t.recorded == t.size) {
                let n = d.tracks[i].number;
                d.close_track(n);
                d.close_session(finalize);
            }
        }
    }

    fn close(&mut self, func: u8, number: u16) -> ScsiReply {
        if let Err(r) = self.need_disc() {
            return r;
        }
        let ms_finalize = self.wparams.multisession() == 0;
        let d = self.disc.as_mut().unwrap();
        if d.random {
            return if matches!(func, 1 | 2) { ScsiReply::good(0) } else { illegal(0x24, 0x00) };
        }
        if d.finalized {
            return illegal(0x2C, 0x00);
        }
        let ok = match func {
            1 => d.close_track(number),
            2 => {
                // DVD+R / BD-R keep the disc appendable on func 2; CD and DVD-R follow page 05h MultiSession.
                let fin = ms_finalize && (family(d.profile) == Family::Cd || is_dvd_minus_seq(d.profile));
                d.close_session(fin)
            }
            5 | 6 if matches!(d.profile, 0x1B | 0x2B | 0x41) => d.close_session(true),
            _ => return illegal(0x24, 0x00),
        };
        if ok {
            ScsiReply::good(0)
        } else {
            illegal(0x2C, 0x00)
        }
    }
}

impl SimDisc {
    /// SAO complete: split the open track into the cue sheet's tracks, record MCN/ISRC/CD-Text, close the session.
    fn finish_sao(&mut self, c: &crate::cue::CueSheet, lead_in: &[[u8; 18]], finalize: bool) {
        let Some(i) = self.tracks.iter().position(|t| !t.closed) else { return };
        let open = self.tracks.remove(i);
        let lead_out = c.span().1.max(0) as u32;
        let ts = c.tracks();
        for (k, &(tno, lba, ctl)) in ts.iter().enumerate() {
            let start = if k == 0 { open.start } else { lba.max(0) as u32 };
            let end = ts.get(k + 1).map(|n| n.1.max(0) as u32).unwrap_or(lead_out);
            self.tracks.push(SimTrack {
                number: tno as u16,
                session: open.session,
                start,
                size: end - start,
                recorded: end - start,
                audio: ctl & 4 == 0,
                closed: true,
                reserved: false,
            });
        }
        if open.size > lead_out - open.start {
            self.tracks.push(SimTrack {
                number: ts.last().map(|t| t.0 as u16 + 1).unwrap_or(open.number + 1),
                start: lead_out,
                size: open.size - (lead_out - open.start),
                recorded: 0,
                closed: false,
                ..open
            });
        }
        for e in &c.entries {
            let idx1 = ts.iter().find(|t| t.0 == e.tno).map(|t| t.1);
            if e.index == 0 && e.lba >= 0 && idx1.is_some_and(|l| e.lba < l) {
                self.index0.insert(e.tno as u16, e.lba as u32);
            }
        }
        for (_, code) in &c.codes {
            let txt = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
            match code[0] & 0x0F {
                2 => {
                    let m = self.mcn.get_or_insert_with(String::new);
                    let take = 13usize.saturating_sub(m.len()).min(7);
                    m.push_str(&txt(&code[1..1 + take]));
                }
                3 => self.isrc.entry(code[1] as u16).or_default().push_str(&txt(&code[2..8])),
                _ => {}
            }
        }
        let mut packs: Vec<[u8; 18]> = Vec::new();
        for p in lead_in {
            if !packs.iter().any(|q| q[2] == p[2]) {
                packs.push(*p);
            }
        }
        packs.sort_by_key(|p| p[2]);
        self.cd_text = packs;
        self.close_session(finalize);
    }

    /// Store `n` blocks of `bs` bytes from LBA `l` (negative LBAs are pregap: not stored).
    fn put(&mut self, l: i32, n: u32, bs: usize, b: &[u8]) -> Result<(), ScsiReply> {
        let mut st = self.data.lock();
        for i in 0..n as i32 {
            if l + i < 0 {
                continue;
            }
            let blk = &b[i as usize * bs..(i as usize + 1) * bs];
            if bs == DATA_BLOCK {
                self.raw.remove(&((l + i) as u32));
                st.write((l + i) as u32, blk).map_err(|_| sense(SenseKey::MediumError, 0x0C, 0x00))?;
            } else {
                self.raw.insert((l + i) as u32, blk.to_vec());
            }
        }
        Ok(())
    }

    /// BLANK result: an empty sequential disc (DVD-RW restricted overwrite returns to sequential).
    pub fn blank_out(&mut self) {
        if self.profile == 0x13 {
            self.profile = 0x14;
        }
        self.random = false;
        self.finalized = false;
        self.tracks = vec![SimTrack {
            number: 1,
            session: 1,
            start: 0,
            size: self.capacity,
            recorded: 0,
            audio: false,
            closed: false,
            reserved: false,
        }];
        self.raw.clear();
        self.cd_text.clear();
        self.mcn = None;
        self.isrc.clear();
        self.index0.clear();
        let _ = self.data.lock().clear();
    }

    /// Close track `number`. Reserved tracks are padded to their size; an invisible track
    /// is cut at its NWA and a new invisible track takes the remaining space.
    pub fn close_track(&mut self, number: u16) -> bool {
        let Some(i) = self.tracks.iter().position(|t| t.number == number && !t.closed) else { return false };
        let t = &mut self.tracks[i];
        if t.reserved {
            t.recorded = t.size;
            t.closed = true;
            return true;
        }
        if t.recorded == 0 {
            return false;
        }
        let unit = write_unit(self.profile);
        let used = (t.recorded.div_ceil(unit) * unit).min(t.size);
        let rest = t.size - used;
        t.size = used;
        t.recorded = used;
        t.closed = true;
        let next = SimTrack {
            number: t.number + 1,
            start: t.start + used,
            size: rest,
            recorded: 0,
            closed: false,
            ..t.clone()
        };
        if rest > 0 {
            self.tracks.push(next);
        }
        true
    }

    /// Close the last session: any open track with data is closed; the invisible track
    /// moves to the next session, or the disc is finalized.
    pub fn close_session(&mut self, finalize: bool) -> bool {
        let s = self.session_count();
        let open: Vec<u16> = self
            .tracks
            .iter()
            .filter(|t| t.session == s && !t.closed && (t.recorded > 0 || t.reserved))
            .map(|t| t.number)
            .collect();
        for n in open {
            self.close_track(n);
        }
        if !self.tracks.iter().any(|t| t.session == s && t.closed) {
            return false;
        }
        let first = s == 1;
        let inv = self.tracks.last().filter(|t| !t.closed).map(|t| t.number);
        match inv {
            Some(_) if !finalize => {
                let oh = session_overhead(self.profile, first);
                let t = self.tracks.last_mut().unwrap();
                if t.size <= oh {
                    self.tracks.pop();
                    self.finalized = true;
                } else {
                    t.session = s + 1;
                    t.start += oh;
                    t.size -= oh;
                }
            }
            Some(_) => {
                self.tracks.pop();
                self.finalized = true;
            }
            None => self.finalized = true,
        }
        true
    }
}

impl ScsiTransport for SimDrive {
    fn execute(&mut self, cdb: &[u8], data: DataDir<'_>, _timeout: Duration) -> Result<ScsiReply, TransportError> {
        if cdb.is_empty() || cdb.len() > 16 {
            return Err(TransportError::InvalidCdb("length must be 1..=16"));
        }
        let ptr = match &data {
            DataDir::In(b) => b.as_ptr() as usize,
            DataDir::Out(b) => b.as_ptr() as usize,
            DataDir::None => 0,
        };
        if self.align > 1 && ptr % self.align != 0 {
            return Err(TransportError::Io(std::io::Error::other("sim: misaligned data buffer")));
        }
        if data.len() > self.max_xfer {
            return Err(TransportError::Io(std::io::Error::other("sim: transfer exceeds max_transfer")));
        }
        self.history.push(cdb.to_vec());
        if let Some(s) = self.injections.pop_front() {
            return Ok(ScsiReply::check(s));
        }
        if !matches!(cdb[0], op::INQUIRY | op::REQUEST_SENSE | op::GESN | op::GET_CONFIGURATION) {
            if let Some(ua) = self.unit_attention.take() {
                return Ok(ScsiReply::check(ua));
            }
        }
        let r = self.dispatch(cdb, data);
        debug_assert!(r.status == status::GOOD || r.status == status::CHECK_CONDITION);
        Ok(r)
    }
    fn max_transfer(&self) -> usize {
        self.max_xfer
    }
    fn alignment(&self) -> usize {
        self.align
    }
}

/// Synthetic drives for `burno --mock`, CLI and GUI tests.
pub struct SimPlatform {
    pub drives: Vec<(DriveId, MockSpec, Option<SimDisc>)>,
}

impl Default for SimPlatform {
    fn default() -> Self {
        let id = |n: usize| DriveId { name: format!("MOCK{n}"), path: format!("mock:{n}") };
        Self {
            drives: vec![
                (id(0), MockSpec::bd_writer(None), Some(SimDisc::bd_r())),
                (id(1), MockSpec::dvd_writer(None), None),
                (id(2), MockSpec::dvd_writer(None), Some(SimDisc::cd_rom())),
                (id(3), MockSpec::dvd_writer(None), Some(SimDisc::dvd_plus_r())),
            ],
        }
    }
}

impl Platform for SimPlatform {
    type Transport = SimDrive;
    fn enumerate(&self) -> Result<Vec<DriveId>, TransportError> {
        Ok(self.drives.iter().map(|(id, ..)| id.clone()).collect())
    }
    fn open(&self, id: &DriveId) -> Result<SimDrive, TransportError> {
        self.drives
            .iter()
            .find(|(d, ..)| d == id)
            .map(|(_, s, disc)| SimDrive::new(s.clone(), disc.clone()))
            .ok_or_else(|| TransportError::NotFound(id.name.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdb::{self, TrackAddr};
    use crate::sense::SenseClass;
    use crate::Drive;

    fn drive(disc: Option<SimDisc>) -> Drive<SimDrive> {
        Drive::new(SimDrive::new(MockSpec::bd_writer(None), disc))
    }

    #[test]
    fn blank_dvd_plus_r_report() {
        let mut d = drive(Some(SimDisc::dvd_plus_r()));
        let r = d.media_report().unwrap();
        assert_eq!(r.profile, 0x1B);
        let di = r.disc.as_ref().unwrap();
        assert_eq!(di.status, DiscStatus::Empty);
        assert_eq!(di.last_session_state, SessionState::Empty);
        assert_eq!(r.tracks.len(), 1);
        assert_eq!(r.tracks[0].next_writable, Some(0));
        assert_eq!(r.free_blocks(), 2_295_104);
        assert!(r.toc.is_none());
        assert_eq!(r.mid.as_ref().unwrap().to_string(), "MKM/003 rev 0");
        assert_eq!(r.physical.unwrap().book_name(), "DVD+R");
        assert_eq!(r.speeds_x(), vec![16.0, 8.0, 4.0, 2.4]);
        assert_eq!(r.format_caps.unwrap().current_kind, CapacityKind::Unformatted);
    }

    #[test]
    fn cd_rom_report_and_toc() {
        let mut d = drive(Some(SimDisc::cd_rom()));
        let r = d.media_report().unwrap();
        assert_eq!(r.disc.unwrap().status, DiscStatus::Finalized);
        let toc = r.toc.unwrap();
        assert_eq!((toc.first, toc.last), (1, 2));
        assert_eq!(toc.lead_out(), Some(30_000));
        assert!(toc.entries[0].is_data());
        assert!(!toc.entries[1].is_data());
        let full = d.read_full_toc().unwrap();
        assert!(full.entries.iter().any(|e| e.point == 0xA2 && e.pmsf.to_lba() == 30_000));
        assert_eq!(r.capacity.unwrap().blocks(), 30_000);
        assert!(r.mid.is_none());
        assert!(d.read_atip().is_err());
        assert!(d.read_cd_text().unwrap().is_empty());
    }

    #[test]
    fn cd_r_atip() {
        let mut d = drive(Some(SimDisc::cd_r()));
        let r = d.media_report().unwrap();
        let a = r.atip.unwrap();
        assert_eq!(a.capacity_sectors(), 359_849);
        assert_eq!(r.free_blocks(), 359_849);
        assert!((r.speeds_x()[0] - 48.0).abs() < 0.1);
        let caps = d.capabilities().unwrap();
        assert_eq!(caps.write_speeds_kbps.first(), Some(&8467));
        assert!(caps.c2_pointers);
    }

    #[test]
    fn bd_and_plus_rw() {
        let mut d = drive(Some(SimDisc::bd_r()));
        let r = d.media_report().unwrap();
        assert_eq!(r.mid.unwrap().manufacturer, "VERBAT");
        assert!(r.physical.is_none());
        let mut d = drive(Some(SimDisc::dvd_plus_rw()));
        let r = d.media_report().unwrap();
        assert_eq!(r.disc.as_ref().unwrap().status, DiscStatus::Other);
        assert!(r.disc.as_ref().unwrap().erasable);
        assert_eq!(r.free_blocks(), 2_295_104);
        assert_eq!(r.format_caps.unwrap().formattable[0].format_type, 0x26);
    }

    #[test]
    fn eject_lock_load_events() {
        let mut d = drive(Some(SimDisc::dvd_plus_r()));
        assert_eq!(d.media_event().unwrap().unwrap().event, MediaEventCode::NoChange);
        d.lock(true).unwrap();
        assert_eq!(d.eject().unwrap_err().sense().unwrap().asc, 0x53);
        d.lock(false).unwrap();
        d.eject().unwrap();
        let e = d.media_event().unwrap().unwrap();
        assert_eq!((e.event, e.present, e.tray_open), (MediaEventCode::MediaRemoval, false, true));
        assert_eq!(d.test_unit_ready().unwrap_err().class(), Some(SenseClass::NoMedium));
        assert_eq!(d.current_profile().unwrap(), 0);
        d.load().unwrap();
        assert_eq!(d.media_event().unwrap().unwrap().event, MediaEventCode::NewMedia);
        // UNIT ATTENTION 28/00 after load is retried transparently
        d.test_unit_ready().unwrap();
        assert_eq!(d.current_profile().unwrap(), 0x1B);
        d.ua_retries = 0;
        d.eject().unwrap();
        d.load().unwrap();
        assert_eq!(d.test_unit_ready().unwrap_err().class(), Some(SenseClass::UnitAttention));
    }

    #[test]
    fn no_disc() {
        let mut d = drive(None);
        assert_eq!(d.media_report().unwrap_err().class(), Some(SenseClass::NoMedium));
        assert!(d.write_speeds().unwrap().is_empty());
    }

    #[test]
    fn reads() {
        let mut d = drive(Some(SimDisc::cd_rom()));
        let b = d.read_in(&cdb::read10(5, 2), 2 * DATA_BLOCK, crate::drive::SHORT_TIMEOUT).unwrap();
        assert_eq!(&b[..4], &5u32.to_be_bytes());
        assert_eq!(&b[DATA_BLOCK..DATA_BLOCK + 4], &6u32.to_be_bytes());
        // audio track via READ(10): illegal mode
        let e = d.read_in(&cdb::read10(20_000, 1), DATA_BLOCK, crate::drive::SHORT_TIMEOUT).unwrap_err();
        assert_eq!(e.sense().unwrap().asc, 0x64);
        let e = d.read_in(&cdb::read12(30_000, 1, false), DATA_BLOCK, crate::drive::SHORT_TIMEOUT).unwrap_err();
        assert_eq!(e.sense().unwrap().asc, 0x21);
    }

    #[test]
    fn track_info_addressing() {
        let mut d = drive(Some(SimDisc::cd_rom()));
        assert_eq!(d.read_track_info(TrackAddr::Lba(25_000)).unwrap().track, 2);
        assert_eq!(d.read_track_info(TrackAddr::Session(1)).unwrap().track, 1);
        assert!(d.invisible_track().is_err());
        let t = d.read_track_info(TrackAddr::Track(2)).unwrap();
        assert_eq!((t.start, t.size, t.next_writable), (20_000, 10_000, None));
    }
}
