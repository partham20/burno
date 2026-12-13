//! M9: CD read side. READ CD (BEh), track layout with INDEX 00 detection from the Q sub-channel,
//! MCN/ISRC/CD-Text, audio extraction with read-offset correction and C2 re-reads, raw 2352+96 dumps.
//!
//! Offsets follow the AccurateRip convention: a drive with read offset `+N` returns audio `N`
//! samples late, so the ripper starts `N` samples further in. Lead-in/lead-out are never
//! over-read: samples outside the readable audio range are zero (as EAC without overread).

use crate::cdb;
use crate::cdtext::CdText;
use crate::drive::{Drive, SHORT_TIMEOUT};
use crate::error::MmcError;
use crate::job::{Ctx, Stage};
use crate::read::{is_media_error, READ_TIMEOUT};
use crate::sector::{self, SubQ, C2, RAW, SUB};
use crate::transport::ScsiTransport;

pub const SAMPLE: usize = 4;
pub const SAMPLES_PER_SECTOR: i64 = 588;

/// READ CD expected sector types (byte 1 bits 4:2).
pub mod ty {
    pub const ANY: u8 = 0;
    pub const CDDA: u8 = 1;
    pub const MODE1: u8 = 2;
    pub const MODE2: u8 = 3;
}

/// READ CD byte 9: sync + all headers + user data + EDC/ECC (2352 bytes).
pub const FULL: u8 = 0xF8;
/// READ CD byte 9: user data only.
pub const USER: u8 = 0x10;
/// READ CD byte 9 C2 field: 294 bytes of C2 error pointers.
pub const C2_PTRS: u8 = 0x02;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdTrackRead {
    pub number: u8,
    pub session: u16,
    /// INDEX 01.
    pub start: u32,
    /// Blocks from INDEX 01 to the next track's INDEX 00 (or the session's end).
    pub length: u32,
    pub audio: bool,
    /// Data mode for data tracks (1 or 2), 0 for audio.
    pub mode: u8,
    /// INDEX 00 when a pregap with index 0 precedes INDEX 01 (track 1: 150-block lead-in gap not listed).
    pub index0: Option<u32>,
    pub isrc: Option<String>,
    pub copy: bool,
    pub pre_emphasis: bool,
    pub four_channel: bool,
}

impl CdTrackRead {
    pub fn end(&self) -> u32 {
        self.start + self.length
    }
}

#[derive(Debug, Clone, Default)]
pub struct CdDisc {
    pub tracks: Vec<CdTrackRead>,
    /// Lead-out LBA of the last session.
    pub lead_out: u32,
    pub mcn: Option<String>,
    pub cd_text: Option<CdText>,
}

impl CdDisc {
    pub fn audio(&self) -> impl Iterator<Item = &CdTrackRead> {
        self.tracks.iter().filter(|t| t.audio)
    }
    pub fn track(&self, n: u8) -> Option<&CdTrackRead> {
        self.tracks.iter().find(|t| t.number == n)
    }
    /// Lead-out of the session that holds the first track (AccurateRip/CDDB use it for CD-Extra).
    pub fn first_session_end(&self) -> u32 {
        let s = self.tracks.first().map(|t| t.session).unwrap_or(1);
        self.tracks.iter().filter(|t| t.session == s).map(|t| t.end()).max().unwrap_or(self.lead_out)
    }
    pub fn title(&self, track: u8) -> Option<&str> {
        self.cd_text.as_ref().and_then(|c| c.get(crate::cdtext::TITLE, track))
    }
    pub fn performer(&self, track: u8) -> Option<&str> {
        self.cd_text.as_ref().and_then(|c| c.get(crate::cdtext::PERFORMER, track))
    }
}

#[derive(Debug, Clone)]
pub struct RipOptions {
    /// Drive read offset in samples (AccurateRip drive database value).
    pub offset: i32,
    /// Ask for C2 error pointers and re-read flagged sectors.
    pub c2: bool,
    /// Re-reads per sector while C2 errors persist (or the read fails).
    pub retries: u8,
    /// Read speed in x; `None` = drive maximum.
    pub speed_x: Option<f64>,
}

impl Default for RipOptions {
    fn default() -> Self {
        Self { offset: 0, c2: true, retries: 8, speed_x: None }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RipStats {
    /// Sectors that needed re-reading and became clean.
    pub recovered: Vec<u32>,
    /// Sectors still C2-flagged or unreadable after all retries (best effort data kept).
    pub suspect: Vec<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DumpStats {
    pub blocks: u32,
    /// Unreadable sectors written as zeros.
    pub bad: Vec<u32>,
}

impl<T: ScsiTransport> Drive<T> {
    /// One READ CD command. Returns `n` blocks of main (2352 or user data) [+294 C2] [+96/16 sub].
    pub fn read_cd(&mut self, lba: u32, n: u32, sector_type: u8, flags: u8, sub: u8) -> Result<Vec<u8>, MmcError> {
        let main = if flags & 0xF8 == FULL {
            RAW
        } else if sector_type == ty::MODE1 {
            2048
        } else if sector_type == ty::MODE2 {
            2336
        } else {
            RAW
        };
        let per = main
            + if flags & 0x06 == C2_PTRS { C2 } else { 0 }
            + match sub {
                1 | 4 => SUB,
                2 => 16,
                _ => 0,
            };
        self.read_in(&cdb::read_cd(lba, n, sector_type, flags, sub), per * n as usize, READ_TIMEOUT)
    }

    /// Q sub-channel at `lba` (formatted Q). `None` when the CRC fails or the drive returns no mode-1 Q.
    pub fn subq_at(&mut self, lba: u32) -> Result<Option<SubQ>, MmcError> {
        let b = self.read_cd(lba, 1, ty::ANY, FULL, 2)?;
        Ok(SubQ::decode(&b[RAW..RAW + 12]))
    }

    fn sub_channel_code(&mut self, format: u8, track: u8) -> Result<Option<String>, MmcError> {
        let b = self.read_in(&cdb::read_sub_channel(format, track, 24), 24, SHORT_TIMEOUT)?;
        if b.len() < 24 || b[8] & 0x80 == 0 {
            return Ok(None);
        }
        let n = if format == 2 { 13 } else { 12 };
        let s: String = b[9..9 + n].iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
        Ok((!s.is_empty()).then_some(s))
    }

    /// Media Catalog Number (UPC/EAN) from the Q sub-channel.
    pub fn read_mcn(&mut self) -> Result<Option<String>, MmcError> {
        self.sub_channel_code(2, 0)
    }

    pub fn read_isrc(&mut self, track: u8) -> Result<Option<String>, MmcError> {
        self.sub_channel_code(3, track)
    }

    /// Track layout of a CD: TOC + track info, INDEX 00 by binary search on the Q sub-channel,
    /// MCN/ISRC and CD-Text. Q reads that fail leave the pregap undetected (warned).
    pub fn cd_disc(&mut self, ctx: &Ctx) -> Result<CdDisc, MmcError> {
        let toc = self.read_toc()?;
        let mut disc = CdDisc::default();
        let tracks: Vec<_> = toc.entries.iter().filter(|e| e.track != crate::toc::LEAD_OUT).cloned().collect();
        disc.lead_out = toc.entries.iter().find(|e| e.track == crate::toc::LEAD_OUT).map(|e| e.lba).unwrap_or(0);
        for e in &tracks {
            let ti = self.read_track_info(cdb::TrackAddr::Track(e.track as u32))?;
            let audio = e.control & 4 == 0;
            disc.tracks.push(CdTrackRead {
                number: e.track,
                session: ti.session,
                start: e.lba,
                length: ti.size,
                audio,
                mode: if audio {
                    0
                } else if ti.data_mode == 2 {
                    2
                } else {
                    1
                },
                index0: None,
                isrc: None,
                copy: e.control & 2 != 0,
                pre_emphasis: audio && e.control & 1 != 0,
                four_channel: audio && e.control & 8 != 0,
            });
        }
        for k in 1..disc.tracks.len() {
            let (a, b) = (&disc.tracks[k - 1], &disc.tracks[k]);
            if a.session == b.session && b.start > a.start {
                disc.tracks[k - 1].length = a.length.min(b.start - a.start);
            }
        }
        // INDEX 00: the last blocks of track n-1 may carry Q track = n, index 0.
        for k in 1..disc.tracks.len() {
            let (prev, cur) = (disc.tracks[k - 1].clone(), disc.tracks[k].clone());
            if prev.session != cur.session || cur.start == 0 {
                continue;
            }
            let probe = |d: &mut Self, l: u32| -> Result<Option<bool>, MmcError> {
                Ok(d.subq_at(l)?.map(|q| q.track == cur.number && q.index == 0))
            };
            match probe(self, cur.start - 1) {
                Ok(Some(true)) => {
                    let (mut lo, mut hi) = (prev.start, cur.start - 1); // hi is in the gap
                    while lo < hi {
                        let mid = lo + (hi - lo) / 2;
                        if probe(self, mid)?.unwrap_or(false) {
                            hi = mid;
                        } else {
                            lo = mid + 1;
                        }
                    }
                    disc.tracks[k].index0 = Some(hi);
                    disc.tracks[k - 1].length = hi - prev.start;
                }
                Ok(_) => {}
                Err(e) => ctx.warn(format!("track {}: pregap not detected ({e})", cur.number)),
            }
        }
        disc.mcn = self.read_mcn().unwrap_or(None);
        for t in disc.tracks.iter_mut().filter(|t| t.audio) {
            t.isrc = self.read_isrc(t.number).unwrap_or(None);
        }
        if let Ok(p) = self.read_cd_text() {
            if !p.is_empty() {
                disc.cd_text = Some(CdText::decode(&p));
            }
        }
        Ok(disc)
    }

    /// Read one audio sector with C2 checks and re-reads. Returns (data, recovered, suspect).
    fn audio_sector(
        &mut self,
        lba: u32,
        opts: &RipOptions,
        far: u32,
        ctx: &Ctx,
    ) -> Result<(Vec<u8>, bool, bool), MmcError> {
        let flags = FULL | if opts.c2 { C2_PTRS } else { 0 };
        let mut last: Option<Vec<u8>> = None;
        for attempt in 0..=opts.retries {
            ctx.check()?;
            if attempt > 0 {
                // defeat the drive cache before re-reading
                let _ = self.read_cd(far, 1, ty::ANY, FULL, 0);
            }
            match self.read_cd(lba, 1, ty::CDDA, flags, 0) {
                Ok(b) => {
                    let clean = !opts.c2 || b[RAW..RAW + C2].iter().all(|&x| x == 0);
                    if clean {
                        return Ok((b[..RAW].to_vec(), attempt > 0, false));
                    }
                    last = Some(b[..RAW].to_vec());
                }
                Err(e) if is_media_error(&e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok((last.unwrap_or_else(|| vec![0u8; RAW]), false, true))
    }

    /// Extract `[start, start+len)` sectors of audio with the read offset applied, `bounds` being the
    /// readable audio range (outside it reads as silence). `sink` gets exactly `len * 2352` bytes.
    pub fn rip_audio(
        &mut self,
        start: u32,
        len: u32,
        bounds: (u32, u32),
        opts: &RipOptions,
        ctx: &Ctx,
        mut sink: impl FnMut(&[u8]) -> Result<(), MmcError>,
    ) -> Result<RipStats, MmcError> {
        let mut o = opts.clone();
        if o.c2 && len > 0 {
            // Probe once: some drives reject the C2 field with ILLEGAL REQUEST.
            if let Err(MmcError::Check(s)) = self.read_cd(start, 1, ty::CDDA, FULL | C2_PTRS, 0) {
                if s.key == crate::sense::SenseKey::IllegalRequest {
                    ctx.warn("drive does not return C2 error pointers; ripping without C2 checks");
                    o.c2 = false;
                }
            }
        }
        let opts = &o;
        let per = (self.transport().max_transfer() / (RAW + C2)).clamp(1, 26) as u32;
        let first = start as i64 * RAW as i64 + opts.offset as i64 * SAMPLE as i64;
        let total = len as i64 * RAW as i64;
        let (s0, s1) = (first.div_euclid(RAW as i64), (first + total - 1).div_euclid(RAW as i64));
        let far = if start > 20_000 { 0 } else { bounds.1.saturating_sub(1) };
        let mut st = RipStats::default();
        let mut s = s0;
        let mut done = 0u64;
        while s <= s1 {
            ctx.check()?;
            let in_range = |l: i64| l >= bounds.0 as i64 && l < bounds.1 as i64;
            // chunk: run of in-range sectors, or a single silent one
            let n = if in_range(s) { (per as i64).min(s1 - s + 1).min(bounds.1 as i64 - s) } else { 1 };
            let mut buf = Vec::with_capacity(n as usize * RAW);
            if !in_range(s) {
                buf.resize(RAW, 0);
            } else {
                let flags = FULL | if opts.c2 { C2_PTRS } else { 0 };
                let stride = RAW + if opts.c2 { C2 } else { 0 };
                match self.read_cd(s as u32, n as u32, ty::CDDA, flags, 0) {
                    Ok(b) => {
                        for i in 0..n as usize {
                            let blk = &b[i * stride..(i + 1) * stride];
                            if opts.c2 && blk[RAW..].iter().any(|&x| x != 0) {
                                let (d, rec, sus) = self.audio_sector(s as u32 + i as u32, opts, far, ctx)?;
                                note(&mut st, s as u32 + i as u32, rec || sus, sus, ctx);
                                buf.extend_from_slice(&d);
                            } else {
                                buf.extend_from_slice(&blk[..RAW]);
                            }
                        }
                    }
                    Err(e) if is_media_error(&e) => {
                        for i in 0..n as u32 {
                            let (d, rec, sus) = self.audio_sector(s as u32 + i, opts, far, ctx)?;
                            note(&mut st, s as u32 + i, rec || sus, sus, ctx);
                            buf.extend_from_slice(&d);
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
            // cut to the requested byte window
            let base = s * RAW as i64;
            let a = (first - base).max(0) as usize;
            let b = ((first + total - base) as usize).min(buf.len());
            if a < b {
                sink(&buf[a..b])?;
                done += (b - a) as u64;
                ctx.progress(done / RAW as u64, len as u64, RAW);
            }
            s += n;
        }
        Ok(st)
    }

    /// Raw dump of `[start, end)`: 2352-byte sectors (+96-byte deinterleaved P-W when `sub`).
    /// Unreadable sectors are retried `retries` times, then zero-filled when `skip_errors`.
    #[allow(clippy::too_many_arguments)]
    pub fn dump_raw(
        &mut self,
        start: u32,
        end: u32,
        sub: bool,
        retries: u8,
        skip_errors: bool,
        ctx: &Ctx,
        mut sink: impl FnMut(u32, &[u8], Option<&[u8]>) -> Result<(), MmcError>,
    ) -> Result<DumpStats, MmcError> {
        ctx.stage(Stage::Reading);
        let stride = RAW + if sub { SUB } else { 0 };
        let per = (self.transport().max_transfer() / stride).clamp(1, 26) as u32;
        let sc = if sub { 1 } else { 0 };
        let mut st = DumpStats::default();
        let mut l = start;
        while l < end {
            ctx.check()?;
            let n = per.min(end - l);
            let out = match self.read_cd(l, n, ty::ANY, FULL, sc) {
                Ok(b) => b,
                Err(e) if is_media_error(&e) => {
                    let mut v = Vec::with_capacity(n as usize * stride);
                    for i in 0..n {
                        let mut got = None;
                        let mut err = None;
                        for _ in 0..=retries {
                            match self.read_cd(l + i, 1, ty::ANY, FULL, sc) {
                                Ok(b) => {
                                    got = Some(b);
                                    break;
                                }
                                Err(e) if is_media_error(&e) => err = Some(e),
                                Err(e) => return Err(e),
                            }
                        }
                        match got {
                            Some(b) => v.extend_from_slice(&b),
                            None if skip_errors => {
                                ctx.warn(format!("LBA {} unreadable, zero-filled", l + i));
                                st.bad.push(l + i);
                                v.extend(std::iter::repeat_n(0u8, stride));
                            }
                            None => return Err(err.unwrap()),
                        }
                    }
                    v
                }
                Err(e) => return Err(e),
            };
            for i in 0..n as usize {
                let blk = &out[i * stride..(i + 1) * stride];
                let s = sub.then(|| sector::deinterleave(&blk[RAW..]));
                sink(l + i as u32, &blk[..RAW], s.as_ref().map(|x| &x[..]))?;
            }
            l += n;
            st.blocks += n;
            ctx.progress(st.blocks as u64, (end - start) as u64, RAW);
        }
        Ok(st)
    }
}

fn note(st: &mut RipStats, lba: u32, retried: bool, suspect: bool, ctx: &Ctx) {
    if suspect {
        ctx.warn(format!("LBA {lba}: C2 errors persist after re-reads"));
        st.suspect.push(lba);
    } else if retried {
        st.recovered.push(lba);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::burn::{BurnOptions, MemSource};
    use crate::cdburn::{CdLayout, CdTrack, TrackKind};
    use crate::mock::MockSpec;
    use crate::sim::{SimDisc, SimDrive};
    use std::sync::Arc;

    fn tone(n: usize, seed: u8) -> Arc<Vec<u8>> {
        Arc::new((0..n * RAW).map(|i| (i as u32).wrapping_mul(31).wrapping_add(seed as u32) as u8).collect())
    }

    fn burned() -> (Drive<SimDrive>, Vec<Arc<Vec<u8>>>) {
        let mut d = Drive::new(SimDrive::new(MockSpec::bd_writer(None), Some(SimDisc::cd_r())));
        let srcs = vec![tone(400, 1), tone(500, 2), tone(320, 3)];
        let mut tracks: Vec<CdTrack> =
            srcs.iter().map(|s| CdTrack::new(TrackKind::Audio, Box::new(MemSource(s.clone())))).collect();
        tracks[1].pregap = 150;
        tracks[2].pregap = 75;
        tracks[1].isrc = Some("USABC2600001".into());
        let mut text = CdText::new(1);
        text.set(crate::cdtext::TITLE, 0, "Album");
        text.set(crate::cdtext::TITLE, 2, "Second");
        let layout = CdLayout { tracks, mcn: Some("0123456789012".into()), cd_text: Some(text) };
        let opts = BurnOptions { verify: false, ..Default::default() };
        d.burn_cd(&layout, &opts, &Ctx::default()).unwrap();
        (d, srcs)
    }

    #[test]
    fn layout_pregaps_codes_text() {
        let (mut d, _) = burned();
        let disc = d.cd_disc(&Ctx::default()).unwrap();
        let t: Vec<_> = disc.tracks.iter().map(|t| (t.number, t.start, t.length, t.index0)).collect();
        assert_eq!(t, vec![(1, 0, 400, None), (2, 550, 500, Some(400)), (3, 1125, 320, Some(1050))]);
        assert_eq!(disc.lead_out, 1445);
        assert_eq!(disc.mcn.as_deref(), Some("0123456789012"));
        assert_eq!(disc.track(2).unwrap().isrc.as_deref(), Some("USABC2600001"));
        assert_eq!(disc.title(0), Some("Album"));
        assert_eq!(disc.title(2), Some("Second"));
    }

    fn rip(d: &mut Drive<SimDrive>, t: &CdTrackRead, opts: &RipOptions, end: u32) -> (Vec<u8>, RipStats) {
        let mut v = Vec::new();
        let st = d
            .rip_audio(t.start, t.length, (0, end), opts, &Ctx::default(), |b| {
                v.extend_from_slice(b);
                Ok(())
            })
            .unwrap();
        (v, st)
    }

    #[test]
    fn rip_with_offset_and_c2_rereads() {
        let (mut d, srcs) = burned();
        let disc = d.cd_disc(&Ctx::default()).unwrap();
        let end = disc.lead_out;
        // drive returns audio 667 samples late; the ripper corrects it
        d.transport_mut().read_offset = 667;
        d.transport_mut().disc.as_mut().unwrap().bad.insert(600, 3);
        d.transport_mut().disc.as_mut().unwrap().bad.insert(700, 255);
        let opts = RipOptions { offset: 667, retries: 4, ..Default::default() };
        let t2 = disc.track(2).unwrap().clone();
        let (a, st) = rip(&mut d, &t2, &opts, end);
        assert_eq!(st.recovered, vec![600]);
        assert_eq!(st.suspect, vec![700]);
        // the corruption of read sector 700 lands 667 samples earlier in the corrected stream
        let c0 = 150 * RAW - 667 * 4 + 96;
        assert_eq!(a.len(), srcs[1].len());
        assert_eq!(a[..c0], srcs[1][..c0]);
        assert_ne!(a[c0..c0 + 40], srcs[1][c0..c0 + 40]);
        assert_eq!(a[c0 + 40..], srcs[1][c0 + 40..]);
        // negative offset on track 1: the first 30 samples sit in the unreadable lead-in
        d.transport_mut().read_offset = -30;
        let t1 = disc.track(1).unwrap().clone();
        let (b, _) = rip(&mut d, &t1, &RipOptions { offset: -30, ..Default::default() }, end);
        assert_eq!(b[..120], [0u8; 120]);
        assert_eq!(b[120..], srcs[0][120..]);
        // wrong offset is visibly wrong: the stream is 30 samples early
        let (c, _) = rip(&mut d, &t1, &RipOptions::default(), end);
        assert_eq!(c[..880], srcs[0][120..1000]);
        // drive without C2 support: falls back, bad sector goes through unflagged
        d.transport_mut().read_offset = 0;
        d.transport_mut().no_c2 = true;
        let (e, st) = rip(&mut d, &t1, &RipOptions::default(), end);
        assert!(e[..] == srcs[0][..]);
        assert!(st.recovered.is_empty() && st.suspect.is_empty());
    }

    #[test]
    fn raw_dump_with_subchannel() {
        let (mut d, srcs) = burned();
        let mut main = Vec::new();
        let mut q = Vec::new();
        let st = d
            .dump_raw(395, 560, true, 1, false, &Ctx::default(), |l, m, s| {
                main.push((l, m.to_vec()));
                q.push(SubQ::decode(&s.unwrap()[12..24]).unwrap());
                Ok(())
            })
            .unwrap();
        assert_eq!(st.blocks, 165);
        assert_eq!(main[0].1[..], srcs[0][395 * RAW..396 * RAW]);
        assert_eq!((q[0].track, q[0].index), (1, 1));
        assert_eq!((q[5].track, q[5].index, q[5].rel), (2, 0, 150));
        assert_eq!((q[155].track, q[155].index, q[155].rel), (2, 1, 0));
    }
}
