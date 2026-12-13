//! M1: media information, tray control and events on [`Drive`].

use crate::bytes::be16;
use crate::cdb::{self, TocFormat, TrackAddr, INVISIBLE_TRACK};
use crate::config::{family, profile_name, Family};
use crate::drive::{Drive, SHORT_TIMEOUT};
use crate::error::MmcError;
use crate::events::MediaEvent;
use crate::media::{Capacity, DiscInfo, DiscStatus, FormatCapacities, TrackInfo};
use crate::modepage::{self, Capabilities};
use crate::perf::{self, WriteSpeed};
use crate::structure::{self, format, DvdPhysical, MediaId, MEDIA_BD, MEDIA_DVD};
use crate::toc::{Atip, RawToc, Toc};
use crate::transport::{DataDir, ScsiTransport};
use std::time::Duration;

/// Tray moves can take several seconds.
pub const TRAY_TIMEOUT: Duration = Duration::from_secs(60);

impl<T: ScsiTransport> Drive<T> {
    /// Two-step read for responses that start with a 16-bit length (+2): header first, then the whole thing.
    pub fn read_len16(&mut self, make: impl Fn(u16) -> Vec<u8>, hdr: usize) -> Result<Vec<u8>, MmcError> {
        let h = self.read_in(&make(hdr as u16), hdr, SHORT_TIMEOUT)?;
        if h.len() < 2 {
            return Err(MmcError::BadResponse("response shorter than its length field"));
        }
        let total = (be16(&h, 0) as usize + 2).min(0xFFFE).min(self.transport().max_transfer());
        if total <= h.len() {
            return Ok(h);
        }
        let want = (total + 1) & !1;
        self.read_in(&make(want as u16), want, SHORT_TIMEOUT)
    }

    pub fn read_disc_info(&mut self) -> Result<DiscInfo, MmcError> {
        let b = self.read_in(&cdb::read_disc_info(DiscInfo::MIN_LEN as u16), DiscInfo::MIN_LEN, SHORT_TIMEOUT)?;
        DiscInfo::parse(&b)
    }

    pub fn read_track_info(&mut self, addr: TrackAddr) -> Result<TrackInfo, MmcError> {
        let b = self.read_in(&cdb::read_track_info(addr, TrackInfo::LEN as u16), TrackInfo::LEN, SHORT_TIMEOUT)?;
        TrackInfo::parse(&b)
    }

    /// Every track, first to last of the last session (includes the invisible/incomplete track).
    pub fn tracks(&mut self, di: &DiscInfo) -> Result<Vec<TrackInfo>, MmcError> {
        (di.first_track..=di.last_track_last_session)
            .map(|n| self.read_track_info(TrackAddr::Track(n as u32)))
            .collect()
    }

    pub fn invisible_track(&mut self) -> Result<TrackInfo, MmcError> {
        self.read_track_info(TrackAddr::Track(INVISIBLE_TRACK))
    }

    pub fn read_toc_raw(&mut self, fmt: TocFormat, msf: bool, track: u8) -> Result<Vec<u8>, MmcError> {
        self.read_len16(|a| cdb::read_toc(fmt, msf, track, a).to_vec(), 4)
    }

    pub fn read_toc(&mut self) -> Result<Toc, MmcError> {
        Toc::parse(&self.read_toc_raw(TocFormat::Toc, false, 1)?)
    }

    pub fn read_full_toc(&mut self) -> Result<RawToc, MmcError> {
        RawToc::parse(&self.read_toc_raw(TocFormat::FullToc, true, 1)?)
    }

    pub fn read_atip(&mut self) -> Result<Atip, MmcError> {
        Atip::parse(&self.read_toc_raw(TocFormat::Atip, true, 0)?)
    }

    /// Raw CD-Text packs (18 bytes each, CRC included). Empty when the disc has none.
    pub fn read_cd_text(&mut self) -> Result<Vec<[u8; 18]>, MmcError> {
        crate::toc::cd_text_packs(&self.read_toc_raw(TocFormat::CdText, false, 0)?)
    }

    pub fn read_capacity(&mut self) -> Result<Capacity, MmcError> {
        let b = self.read_in(&cdb::read_capacity(), 8, SHORT_TIMEOUT)?;
        Capacity::parse(&b)
    }

    pub fn read_format_capacities(&mut self) -> Result<FormatCapacities, MmcError> {
        // header 4 + up to 31 descriptors of 8
        let n = 4 + 8 * 31;
        let b = self.read_in(&cdb::read_format_capacities(n as u16), n, SHORT_TIMEOUT)?;
        FormatCapacities::parse(&b)
    }

    pub fn read_disc_structure(&mut self, media: u8, layer: u8, fmt: u8) -> Result<Vec<u8>, MmcError> {
        self.read_len16(|a| cdb::read_disc_structure(media, 0, layer, fmt, a).to_vec(), 4)
    }

    pub fn dvd_physical(&mut self, layer: u8) -> Result<DvdPhysical, MmcError> {
        DvdPhysical::parse(&self.read_disc_structure(MEDIA_DVD, layer, format::PHYSICAL)?)
    }

    /// Media manufacturer ID for the loaded profile; `Ok(None)` where the medium has none (CD, pressed).
    pub fn media_id(&mut self, profile: u16) -> Result<Option<MediaId>, MmcError> {
        Ok(match profile {
            0x11 | 0x13 | 0x14 | 0x15 | 0x16 | 0x17 => {
                structure::dvd_minus_mid(&self.read_disc_structure(MEDIA_DVD, 0, format::DVD_MINUS_PREPIT)?)
            }
            0x1A | 0x1B | 0x2A | 0x2B => {
                structure::dvd_plus_mid(&self.read_disc_structure(MEDIA_DVD, 0, format::DVD_PLUS_ADIP)?)
            }
            0x41..=0x43 => structure::bd_mid(&self.read_disc_structure(MEDIA_BD, 0, format::PHYSICAL)?),
            _ => None,
        })
    }

    pub fn write_speeds(&mut self) -> Result<Vec<WriteSpeed>, MmcError> {
        let n = 32u16;
        let len = 8 + 16 * n as usize;
        let b = self.read_in(&cdb::get_performance_write_speeds(n), len, SHORT_TIMEOUT)?;
        perf::parse_write_speeds(&b)
    }

    pub fn mode_sense(&mut self, page: u8, pc: u8) -> Result<Vec<u8>, MmcError> {
        let b = self.read_len16(|a| cdb::mode_sense10(page, pc, a).to_vec(), 8)?;
        Ok(modepage::page(&b)?.to_vec())
    }

    pub fn capabilities(&mut self) -> Result<Capabilities, MmcError> {
        Capabilities::parse(&self.mode_sense(modepage::PAGE_CAPABILITIES, 0)?)
    }

    pub fn eject(&mut self) -> Result<(), MmcError> {
        self.exec(&cdb::start_stop(false, true, false), DataDir::None, TRAY_TIMEOUT).map(|_| ())
    }

    pub fn load(&mut self) -> Result<(), MmcError> {
        self.exec(&cdb::start_stop(false, true, true), DataDir::None, TRAY_TIMEOUT).map(|_| ())
    }

    pub fn lock(&mut self, prevent: bool) -> Result<(), MmcError> {
        self.exec(&cdb::prevent_allow(prevent), DataDir::None, SHORT_TIMEOUT).map(|_| ())
    }

    pub fn media_event(&mut self) -> Result<Option<MediaEvent>, MmcError> {
        let b = self.read_in(&cdb::gesn_media(8), 8, SHORT_TIMEOUT)?;
        MediaEvent::parse(&b)
    }

    /// Everything we can learn about the loaded medium. Individual queries that the
    /// drive or medium rejects are left `None`; only "no medium" and transport errors fail.
    pub fn media_report(&mut self) -> Result<MediaReport, MmcError> {
        self.test_unit_ready()?;
        let profile = self.current_profile()?;
        let disc = self.read_disc_info().ok();
        let tracks = match &disc {
            Some(d) if d.status != DiscStatus::Other || d.sessions > 0 => self.tracks(d).unwrap_or_default(),
            _ => Vec::new(),
        };
        let fam = family(profile);
        let capacity = self.read_capacity().ok();
        let format_caps = self.read_format_capacities().ok();
        let toc = match &disc {
            Some(d) if d.status != DiscStatus::Empty => self.read_toc().ok(),
            _ => None,
        };
        let atip = if matches!(profile, 0x09 | 0x0A) { self.read_atip().ok() } else { None };
        let mid = self.media_id(profile).ok().flatten();
        let physical = if fam == Family::Dvd { self.dvd_physical(0).ok() } else { None };
        let speeds = self.write_speeds().unwrap_or_default();
        let layer = self.layer_boundary(profile).ok().flatten();
        Ok(MediaReport { profile, disc, tracks, capacity, format_caps, toc, atip, mid, physical, speeds, layer })
    }
}

#[derive(Debug, Clone)]
pub struct MediaReport {
    pub profile: u16,
    pub disc: Option<DiscInfo>,
    pub tracks: Vec<TrackInfo>,
    pub capacity: Option<Capacity>,
    pub format_caps: Option<FormatCapacities>,
    pub toc: Option<Toc>,
    pub atip: Option<Atip>,
    pub mid: Option<MediaId>,
    pub physical: Option<DvdPhysical>,
    pub speeds: Vec<WriteSpeed>,
    /// Double-layer DVD layer boundary.
    pub layer: Option<crate::layer::LayerBoundary>,
}

impl MediaReport {
    pub fn profile_name(&self) -> &'static str {
        profile_name(self.profile)
    }
    /// Free blocks for writing (sum of NWA-valid tracks), or formatted capacity on random-access media.
    pub fn free_blocks(&self) -> u64 {
        let t: u64 = self.tracks.iter().filter(|t| t.next_writable.is_some()).map(|t| t.free_blocks as u64).sum();
        if t > 0 {
            return t;
        }
        match &self.disc {
            Some(d) if d.status == DiscStatus::Other => self.capacity.map(|c| c.blocks()).unwrap_or(0),
            _ => 0,
        }
    }
    /// Distinct write speeds in x, highest first.
    pub fn speeds_x(&self) -> Vec<f64> {
        let mut v: Vec<f64> = self.speeds.iter().map(|s| perf::to_x(s.write_kbps, self.profile)).collect();
        v.sort_by(|a, b| b.partial_cmp(a).unwrap());
        v.dedup_by(|a, b| (*a - *b).abs() < 0.05);
        v
    }
}
