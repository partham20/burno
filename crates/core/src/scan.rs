//! M13: disc quality scan with standard MMC commands only.
//!
//! * CD: every sector from LBA 0 to the lead-out is read with READ CD, full 2352 bytes plus C2
//!   error pointers (when the drive gives them); C2-flagged bytes and sectors are counted per
//!   second of disc (75 sectors). C2 errors are what the drive could not correct after CIRC's
//!   second stage; C1 (and DVD/BD PI/PO) counters exist only behind vendor commands, which BurnO
//!   does not send (see docs/milestones/M13.md).
//! * DVD / BD: the recorded area is read with READ(12), 32 blocks at a time; a failing chunk is
//!   read again block by block to find the unreadable sectors.
//! * Both: read speed per sample (transfer rate curve).
//!
//! The scan never writes and never retries a block more than once: it reports what the drive
//! returns on a single pass.

use crate::cdb;
use crate::config::{family, Family};
use crate::drive::Drive;
use crate::error::MmcError;
use crate::job::{Ctx, Stage};
use crate::perf::one_x_kbps;
use crate::read::{is_media_error, BLOCK, READ_TIMEOUT};
use crate::rip::{ty, C2_PTRS, FULL};
use crate::sector::{C2, RAW};
use crate::sense::SenseClass;
use crate::transport::{DataDir, ScsiTransport};
use std::time::Instant;

/// CD sectors per sample: one second of disc.
pub const CD_SAMPLE: u32 = 75;
/// DVD/BD blocks per sample (32 MiB).
pub const DVD_SAMPLE: u32 = 16 * 1024;
const DVD_CHUNK: u32 = 32;

#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    /// Read speed in x; `None` = drive maximum.
    pub speed_x: Option<f64>,
    /// CD: skip C2 pointers (read speed and unreadable sectors only).
    pub no_c2: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sample {
    pub lba: u32,
    pub blocks: u32,
    /// CD: bytes flagged in the C2 pointers.
    pub c2_bytes: u32,
    /// CD: sectors with at least one C2-flagged byte.
    pub c2_sectors: u32,
    /// Sectors the drive could not read (medium error).
    pub unreadable: u32,
    /// Read speed over this sample, in x of the media family.
    pub speed_x: f64,
}

#[derive(Debug, Clone, Default)]
pub struct ScanReport {
    pub profile: u16,
    pub start: u32,
    pub end: u32,
    /// C2 pointers were read (CD and the drive accepted them).
    pub c2: bool,
    pub samples: Vec<Sample>,
    pub unreadable: Vec<u32>,
}

impl ScanReport {
    pub fn c2_bytes(&self) -> u64 {
        self.samples.iter().map(|s| s.c2_bytes as u64).sum()
    }
    pub fn c2_sectors(&self) -> u64 {
        self.samples.iter().map(|s| s.c2_sectors as u64).sum()
    }
    /// Most C2-flagged sectors in one sample (one second on CD).
    pub fn c2_max(&self) -> u32 {
        self.samples.iter().map(|s| s.c2_sectors).max().unwrap_or(0)
    }
    /// (average, minimum, maximum) read speed in x over full samples.
    pub fn speed(&self) -> (f64, f64, f64) {
        let v: Vec<f64> = self.samples.iter().map(|s| s.speed_x).filter(|x| x.is_finite() && *x > 0.0).collect();
        if v.is_empty() {
            return (0.0, 0.0, 0.0);
        }
        let avg = v.iter().sum::<f64>() / v.len() as f64;
        (avg, v.iter().cloned().fold(f64::MAX, f64::min), v.iter().cloned().fold(0.0, f64::max))
    }
    /// One-word verdict: GOOD, C2 (all readable, CD errors corrected only at C2 level), BAD.
    pub fn verdict(&self) -> &'static str {
        if !self.unreadable.is_empty() {
            "BAD"
        } else if self.c2_sectors() > 0 {
            "C2"
        } else {
            "GOOD"
        }
    }
    /// CSV: lba,blocks,c2_bytes,c2_sectors,unreadable,speed_x
    pub fn csv(&self) -> String {
        let mut s = String::from("lba,blocks,c2_bytes,c2_sectors,unreadable,speed_x\n");
        for x in &self.samples {
            s += &format!("{},{},{},{},{},{:.2}\n", x.lba, x.blocks, x.c2_bytes, x.c2_sectors, x.unreadable, x.speed_x);
        }
        s
    }
}

fn c2_count(p: &[u8]) -> u32 {
    p.iter().map(|b| b.count_ones()).sum()
}

impl<T: ScsiTransport> Drive<T> {
    /// Range to scan: CD from LBA 0 to the lead-out; DVD/BD the recorded data area.
    fn scan_extent(&mut self, profile: u16) -> Result<(u32, u32), MmcError> {
        if family(profile) == Family::Cd {
            let toc = self.read_toc()?;
            let end = toc.lead_out().ok_or(MmcError::BadResponse("TOC without lead-out"))?;
            let start = toc.tracks().map(|t| t.lba).min().unwrap_or(0);
            if end <= start {
                return Err(MmcError::Invalid("disc has no recorded tracks".into()));
            }
            return Ok((start, end));
        }
        self.data_extent()
    }

    /// Read the whole recorded disc once and report errors and speed per sample.
    pub fn quality_scan(&mut self, o: &ScanOptions, ctx: &Ctx) -> Result<ScanReport, MmcError> {
        self.test_unit_ready()?;
        let profile = self.current_profile()?;
        if profile == 0 {
            return Err(MmcError::Invalid("no disc".into()));
        }
        let cd = family(profile) == Family::Cd;
        let (start, end) = self.scan_extent(profile)?;
        if let Err(e) = self.set_speed(profile, o.speed_x, None) {
            ctx.warn(format!("could not set the read speed ({e}); scanning at the drive's choice"));
        }
        let mut rep = ScanReport { profile, start, end, c2: cd && !o.no_c2, ..Default::default() };
        let max = self.transport().max_transfer();
        let chunk =
            if cd { (max / (RAW + C2)).clamp(1, 25) as u32 } else { DVD_CHUNK.min((max / BLOCK).max(1) as u32) };
        let sample = if cd { CD_SAMPLE } else { DVD_SAMPLE };
        let one_x = one_x_kbps(profile);
        let total = (end - start) as u64;
        ctx.stage(Stage::Reading);
        let mut lba = start;
        while lba < end {
            ctx.check()?;
            let n = sample.min(end - lba);
            let mut s = Sample { lba, blocks: n, ..Default::default() };
            let t0 = Instant::now();
            let mut bytes = 0u64;
            let mut at = lba;
            while at < lba + n {
                let k = chunk.min(lba + n - at);
                bytes +=
                    if cd { self.scan_cd(at, k, &mut rep, &mut s)? } else { self.scan_data(at, k, &mut rep, &mut s)? };
                at += k;
                ctx.progress((at - start) as u64, total, if cd { RAW } else { BLOCK });
            }
            let secs = t0.elapsed().as_secs_f64();
            s.speed_x = if secs > 0.0 { bytes as f64 / 1000.0 / secs / one_x } else { f64::INFINITY };
            rep.samples.push(s);
            lba += n;
        }
        if o.speed_x.is_some() {
            let _ = self.set_speed(profile, None, None);
        }
        Ok(rep)
    }

    /// One READ CD chunk; falls back to block-by-block on a medium error. Returns bytes read.
    fn scan_cd(&mut self, lba: u32, n: u32, rep: &mut ScanReport, s: &mut Sample) -> Result<u64, MmcError> {
        let flags = if rep.c2 { FULL | C2_PTRS } else { FULL };
        let per = RAW + if rep.c2 { C2 } else { 0 };
        let r = match self.read_cd(lba, n, ty::ANY, flags, 0) {
            Err(e) if rep.c2 && e.class() == Some(SenseClass::IllegalRequest) => {
                // Drive does not return C2 pointers: carry on without them.
                rep.c2 = false;
                return self.scan_cd(lba, n, rep, s);
            }
            r => r,
        };
        match r {
            Ok(b) => {
                if rep.c2 {
                    for sec in b.chunks_exact(per) {
                        let c = c2_count(&sec[RAW..]);
                        s.c2_bytes += c;
                        s.c2_sectors += (c > 0) as u32;
                    }
                }
                Ok(b.len() as u64)
            }
            Err(e) if is_media_error(&e) && n > 1 => {
                let mut bytes = 0;
                for l in lba..lba + n {
                    bytes += self.scan_cd(l, 1, rep, s)?;
                }
                Ok(bytes)
            }
            Err(e) if is_media_error(&e) => {
                s.unreadable += 1;
                rep.unreadable.push(lba);
                Ok(0)
            }
            Err(e) => Err(e),
        }
    }

    /// One READ(12) chunk; falls back to block-by-block on a medium error. Returns bytes read.
    fn scan_data(&mut self, lba: u32, n: u32, rep: &mut ScanReport, s: &mut Sample) -> Result<u64, MmcError> {
        let mut buf = vec![0u8; n as usize * BLOCK];
        match self.exec(&cdb::read12(lba, n, false), DataDir::In(&mut buf), READ_TIMEOUT) {
            Ok(_) => Ok(buf.len() as u64),
            Err(e) if is_media_error(&e) && n > 1 => {
                let mut bytes = 0;
                for l in lba..lba + n {
                    bytes += self.scan_data(l, 1, rep, s)?;
                }
                Ok(bytes)
            }
            Err(e) if is_media_error(&e) => {
                s.unreadable += 1;
                rep.unreadable.push(lba);
                Ok(0)
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockSpec;
    use crate::sim::{SimDisc, SimDrive};

    fn drive(d: SimDisc) -> Drive<SimDrive> {
        Drive::new(SimDrive::new(MockSpec::dvd_writer(None), Some(d)))
    }

    /// Pressed CD: data track 0..300, audio track 300..500.
    fn small_cd() -> SimDisc {
        let mut d = SimDisc::cd_rom();
        d.tracks[0].size = 300;
        d.tracks[0].recorded = 300;
        d.tracks[1].start = 300;
        d.tracks[1].size = 200;
        d.tracks[1].recorded = 200;
        d
    }

    #[test]
    fn cd_c2_and_unreadable() {
        let mut disc = small_cd();
        disc.bad.insert(310, 255); // audio: C2-flagged, still returned
        disc.bad.insert(380, 255);
        disc.bad.insert(100, 255); // data: unreadable
        let mut d = drive(disc.clone());
        let r = d.quality_scan(&ScanOptions::default(), &Ctx::default()).unwrap();
        assert!(r.c2);
        assert_eq!((r.start, r.end), (0, 500));
        assert_eq!(r.samples.len(), 7); // 6 x 75 + 50
        assert_eq!(r.samples[4].c2_sectors, 1); // 300..375
        assert_eq!(r.samples[5].c2_sectors, 1); // 375..450
        assert_eq!((r.c2_sectors(), r.c2_bytes(), r.c2_max()), (2, 2 * 5 * 8, 1));
        assert_eq!(r.unreadable, vec![100]);
        assert_eq!(r.samples[1].unreadable, 1);
        assert_eq!(r.verdict(), "BAD");
        assert_eq!(r.csv().lines().count(), 8);
        assert!(r.csv().starts_with("lba,blocks,c2_bytes,c2_sectors,unreadable,speed_x\n0,75,"));

        // Drive without C2 pointers: the scan goes on without them.
        disc.bad.remove(&100);
        let mut d = drive(disc);
        d.transport_mut().no_c2 = true;
        let r = d.quality_scan(&ScanOptions::default(), &Ctx::default()).unwrap();
        assert!(!r.c2);
        assert_eq!((r.c2_sectors(), r.verdict()), (0, "GOOD"));

        // C2 only: readable, verdict C2.
        let mut disc = small_cd();
        disc.bad.insert(310, 255);
        let r = drive(disc).quality_scan(&ScanOptions::default(), &Ctx::default()).unwrap();
        assert_eq!(r.verdict(), "C2");
    }

    #[test]
    fn data_unreadable_located() {
        let mut disc = SimDisc::dvd_rom(1000);
        disc.bad.insert(500, 255);
        disc.bad.insert(501, 255);
        disc.bad.insert(900, 1); // fails once, reads on the block-by-block pass: not unreadable
        let mut d = drive(disc);
        let o = ScanOptions { speed_x: Some(4.0), ..Default::default() };
        let r = d.quality_scan(&o, &Ctx::default()).unwrap();
        assert_eq!((r.start, r.end), (0, 1000));
        assert_eq!(r.unreadable, vec![500, 501]);
        assert_eq!(r.verdict(), "BAD");
        assert_eq!(r.samples.len(), 1);
        assert_eq!(r.samples[0].unreadable, 2);
        assert!(r.samples[0].speed_x > 0.0);
        // speed set, then restored to max
        assert!(d.transport().history.iter().filter(|c| c[0] == 0xB6).count() >= 2);
    }

    #[test]
    fn blank_disc_refused() {
        let mut d = drive(SimDisc::dvd_plus_r());
        assert!(d.quality_scan(&ScanOptions::default(), &Ctx::default()).is_err());
    }
}
