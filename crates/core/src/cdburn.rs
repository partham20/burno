//! Audio, mixed-mode and multi-track CD writing (M8): SAO with a full cue sheet (ISRC, MCN,
//! CD-Text in the lead-in) and TAO track by track.
//!
//! SAO (blank disc): page 05h SAO → SEND CUE SHEET → [WRITE lead-in R-W from the ATIP lead-in
//! start to −151 when CD-Text] → WRITE every block from −150 to the lead-out in runs of one block
//! size → SYNCHRONIZE CACHE (drive writes the lead-out and closes the session).
//!
//! TAO (blank or appendable): per track page 05h TAO (track mode, data block type, ISRC, MCN on the
//! first) → WRITE at NWA → SYNCHRONIZE CACHE → CLOSE TRACK; then CLOSE SESSION. CD-Text is not
//! written in TAO (drives only take it in the SAO lead-in).
//!
//! All of it is checked against the simulator only (docs/milestones/M8.md lists what is
//! **HW-unverified**).

use crate::burn::{BurnOptions, Source};
use crate::cdb::{self, close, TrackAddr};
use crate::cdtext::CdText;
use crate::cue::{form, CueEntry, CueSheet, LEAD_OUT_TNO, PREGAP};
use crate::job::{Ctx, Stage};
use crate::media::DiscStatus;
use crate::modepage::{dbt, write_type};
use crate::read::Digests;
use crate::sense::SenseClass;
use crate::toc::Msf;
use crate::transport::{DataDir, ScsiTransport};
use crate::{Drive, MmcError};
use std::io::Read;
use std::time::{Duration, Instant};

/// Red Book minimum track length (4 s).
pub const MIN_TRACK: u32 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    /// CD-DA: 2352 bytes per block, 16-bit little-endian stereo, 44.1 kHz.
    Audio,
    /// Mode 1: 2048 bytes per block.
    Mode1,
    /// Mode 2 formless: 2336 bytes per block (XA sub-header + data + EDC/ECC as given).
    Mode2,
}

impl TrackKind {
    pub fn block(self) -> usize {
        match self {
            TrackKind::Audio => 2352,
            TrackKind::Mode1 => 2048,
            TrackKind::Mode2 => 2336,
        }
    }
    fn form(self) -> u8 {
        match self {
            TrackKind::Audio => form::CDDA,
            TrackKind::Mode1 => form::MODE1,
            TrackKind::Mode2 => form::MODE2,
        }
    }
    fn generated(self) -> u8 {
        match self {
            TrackKind::Audio => form::CDDA_GEN,
            TrackKind::Mode1 => form::MODE1_GEN,
            TrackKind::Mode2 => form::MODE2_GEN,
        }
    }
    fn dbt(self) -> u8 {
        match self {
            TrackKind::Audio => dbt::RAW_2352,
            TrackKind::Mode1 => dbt::MODE1,
            TrackKind::Mode2 => dbt::MODE2,
        }
    }
}

/// One track to write. `source` holds the track's blocks in its kind's size (the last block is
/// zero-padded); its first `pregap_in_source` blocks are pregap (index 0) content.
pub struct CdTrack {
    pub kind: TrackKind,
    pub source: Box<dyn Source>,
    /// Index 0 length in blocks (track 1 in SAO: at least 150).
    pub pregap: u32,
    pub pregap_in_source: u32,
    /// Zero blocks after the data, still part of this track.
    pub postgap: u32,
    pub isrc: Option<String>,
    /// Digital copy permitted (CTL bit 1).
    pub copy: bool,
    /// Pre-emphasis (audio, CTL bit 0).
    pub pre_emphasis: bool,
    /// Four-channel audio (CTL bit 3).
    pub four_channel: bool,
    /// Extra indexes (2, 3, …) as block offsets from index 1.
    pub indexes: Vec<u32>,
}

impl CdTrack {
    pub fn new(kind: TrackKind, source: Box<dyn Source>) -> Self {
        CdTrack {
            kind,
            source,
            pregap: 0,
            pregap_in_source: 0,
            postgap: 0,
            isrc: None,
            copy: false,
            pre_emphasis: false,
            four_channel: false,
            indexes: Vec::new(),
        }
    }
    /// Blocks of the source (pregap content included).
    pub fn source_blocks(&self) -> u32 {
        self.source.len_bytes().div_ceil(self.kind.block() as u64) as u32
    }
    /// Index 1 to the end of the track (postgap included).
    pub fn length(&self) -> u32 {
        self.source_blocks() - self.pregap_in_source.min(self.source_blocks()) + self.postgap
    }
    fn ctl(&self) -> u8 {
        let mut c = if self.kind == TrackKind::Audio { 0 } else { 4 };
        if self.copy {
            c |= 2;
        }
        if self.kind == TrackKind::Audio {
            c |= self.pre_emphasis as u8 | ((self.four_channel as u8) << 3);
        }
        c
    }
}

#[derive(Default)]
pub struct CdLayout {
    pub tracks: Vec<CdTrack>,
    /// Media Catalog Number, 13 digits.
    pub mcn: Option<String>,
    pub cd_text: Option<CdText>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdTrackPlan {
    pub number: u8,
    pub kind: TrackKind,
    /// Index 0 (pregap start) LBA, equal to `start` when there is no pregap.
    pub pregap_start: i32,
    /// Index 1 LBA.
    pub start: i32,
    pub length: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdPlan {
    pub profile: u16,
    pub tao: bool,
    pub tracks: Vec<CdTrackPlan>,
    /// Lead-out LBA (SAO) / end of the last track (TAO estimate).
    pub lead_out: i32,
    pub free: u32,
    pub cd_text: bool,
}

#[derive(Debug, Clone)]
pub struct CdReport {
    pub plan: CdPlan,
    pub test: bool,
    /// Data (Mode 1) tracks read back and compared; audio is checked by `burno rip` (M9).
    pub verified: Vec<(u8, Digests)>,
    pub elapsed: Duration,
}

impl CdLayout {
    /// SAO cue sheet and track plan, with track 1 at `first` (1 on a blank disc).
    pub fn cue_sheet(&self, first: u8) -> Result<(CueSheet, Vec<CdTrackPlan>), MmcError> {
        let t = &self.tracks;
        if t.is_empty() {
            return Err(MmcError::Invalid("no tracks".into()));
        }
        if t.len() + first as usize - 1 > 99 {
            return Err(MmcError::Invalid("a CD holds at most 99 tracks".into()));
        }
        let mut cue = CueSheet::default();
        let e = |ctl: u8, tno, index, form, lba| CueEntry { ctl_adr: (ctl << 4) | 1, tno, index, form, scms: 0, lba };
        let leadin_form = if self.cd_text.as_ref().is_some_and(|c| !c.is_empty()) {
            form::LEAD_IN_CD_TEXT
        } else {
            t[0].kind.generated()
        };
        cue.entries.push(e(t[0].ctl(), 0, 0, leadin_form, -(PREGAP as i32)));
        if let Some(m) = &self.mcn {
            check_mcn(m)?;
            // Catalog number entries come first, before the lead-in entry (as cdrecord and cdrdao send them).
            for c in CueSheet::mcn_entries(t[0].ctl(), m) {
                cue.codes.push((0, c));
            }
        }
        let mut plans = Vec::new();
        let mut cur = -(PREGAP as i32);
        for (i, tr) in t.iter().enumerate() {
            let tno = first + i as u8;
            let pregap = if i == 0 { tr.pregap.max(PREGAP) } else { tr.pregap };
            if tr.pregap_in_source > pregap {
                return Err(MmcError::Invalid(format!("track {tno}: pregap data longer than the pregap")));
            }
            if let Some(isrc) = &tr.isrc {
                check_isrc(isrc)?;
                for c in CueSheet::isrc_entries(tr.ctl(), tno, isrc) {
                    cue.codes.push((cue.entries.len(), c));
                }
            }
            if pregap > 0 {
                cue.entries.push(e(tr.ctl(), tno, 0, tr.kind.form(), cur));
            }
            let start = cur + pregap as i32;
            cue.entries.push(e(tr.ctl(), tno, 1, tr.kind.form(), start));
            let len = tr.length();
            if len == 0 {
                return Err(MmcError::Invalid(format!("track {tno} is empty")));
            }
            for (k, &off) in tr.indexes.iter().enumerate() {
                if off == 0 || off >= len || k + 2 > 99 || (k > 0 && off <= tr.indexes[k - 1]) {
                    return Err(MmcError::Invalid(format!("track {tno}: bad index {}", k + 2)));
                }
                cue.entries.push(e(tr.ctl(), tno, k as u8 + 2, tr.kind.form(), start + off as i32));
            }
            plans.push(CdTrackPlan { number: tno, kind: tr.kind, pregap_start: cur, start, length: len });
            cur = start + len as i32;
        }
        let last = t.last().unwrap();
        cue.entries.push(e(last.ctl(), LEAD_OUT_TNO, 1, last.kind.generated(), cur));
        Ok((cue, plans))
    }

    fn session_format(&self) -> u8 {
        if self.tracks.iter().any(|t| t.kind == TrackKind::Mode2) {
            0x20
        } else {
            0x00
        }
    }
}

fn check_mcn(m: &str) -> Result<(), MmcError> {
    if m.len() == 13 && m.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(MmcError::Invalid(format!("catalog number must be 13 digits: {m:?}")))
    }
}

fn check_isrc(s: &str) -> Result<(), MmcError> {
    let b = s.as_bytes();
    let ok = b.len() == 12
        && b[..5].iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        && b[5..].iter().all(|c| c.is_ascii_digit());
    if ok {
        Ok(())
    } else {
        Err(MmcError::Invalid(format!("ISRC must be CCOOOYYSSSSS (12 characters): {s:?}")))
    }
}

impl<T: ScsiTransport> Drive<T> {
    /// Rip an audio track back with `offset` and compare with its source (index 1 onwards).
    fn verify_audio(
        &mut self,
        t: &CdTrack,
        p: &CdTrackPlan,
        end: u32,
        offset: i32,
        ctx: &Ctx,
    ) -> Result<Digests, MmcError> {
        ctx.stage(Stage::Verifying);
        let mut src = t.source.open()?;
        let skip = t.pregap_in_source as u64 * 2352;
        std::io::copy(&mut (&mut src).take(skip), &mut std::io::sink())?;
        let bytes = t.source.len_bytes().saturating_sub(skip);
        let mut left = bytes;
        let mut pos = 0u64;
        let mut h = crate::read::Hasher::default();
        let mut want = Vec::new();
        let opts = crate::rip::RipOptions { offset, c2: false, retries: 2, speed_x: None };
        let blocks = bytes.div_ceil(2352) as u32;
        self.rip_audio(p.start.max(0) as u32, blocks, (0, end), &opts, ctx, |got| {
            let n = left.min(got.len() as u64) as usize;
            want.resize(got.len(), 0);
            src.read_exact(&mut want[..n])?;
            want[n..].fill(0);
            if want[..] != *got {
                let i = want.iter().zip(got).position(|(a, b)| a != b).unwrap_or(0) as u64;
                return Err(MmcError::Mismatch { lba: p.start.max(0) as u32 + ((pos + i) / 2352) as u32 });
            }
            h.update(&got[..n]);
            left -= n as u64;
            pos += got.len() as u64;
            Ok(())
        })?;
        Ok(h.finish())
    }

    /// Work out where every track goes; fails if it does not fit.
    pub fn plan_cd(&mut self, layout: &CdLayout, opts: &BurnOptions) -> Result<CdPlan, MmcError> {
        self.test_unit_ready()?;
        let profile = self.current_profile()?;
        if !matches!(profile, 0x09 | 0x0A) {
            return Err(MmcError::Invalid(format!(
                "audio and multi-track CD need a CD-R or CD-RW (loaded: {})",
                crate::config::profile_name(profile)
            )));
        }
        let di = self.read_disc_info()?;
        match di.status {
            DiscStatus::Finalized => return Err(MmcError::Invalid("disc is finalized".into())),
            DiscStatus::Other => return Err(MmcError::Invalid("unexpected disc status".into())),
            _ => {}
        }
        let tao = opts.incremental || di.status != DiscStatus::Empty;
        let inv = self.read_track_info(TrackAddr::Track(cdb::INVISIBLE_TRACK))?;
        let nwa =
            inv.next_writable.ok_or_else(|| MmcError::Invalid("no writable track (disc full or closed)".into()))?;
        // SAO always starts a blank disc at LBA 0; a drive still in SAO mode from an earlier burn
        // may report the NWA as −150 (the pregap), which must not shift the plan.
        let nwa = if tao { nwa } else { 0 };
        let first = inv.track.min(99) as u8;
        let (_, mut tracks) = layout.cue_sheet(first)?;
        let cd_text = layout.cd_text.as_ref().is_some_and(|c| !c.is_empty());
        let lead_out = if tao {
            // TAO: the drive writes each track's 2-second pregap itself and the NWA is the track's
            // first block, so the host writes no pregap. Audio pregap content from the source is
            // kept as the start of the track (nothing lost); a data track's pregap is dropped so its
            // file system stays at the track start.
            let mut cur = nwa as i32;
            for (t, src) in tracks.iter_mut().zip(&layout.tracks) {
                t.pregap_start = cur;
                t.start = cur + tao_source_pregap(src) as i32;
                cur = t.start + t.length as i32;
            }
            cur
        } else {
            tracks.last().map(|t| t.start + t.length as i32).unwrap_or(0)
        };
        let used = (lead_out - nwa as i32).max(0) as u32;
        let flow = if tao { crate::burn::Flow::CdTao } else { crate::burn::Flow::CdSao };
        crate::burn::check_fit(used, inv.free_blocks, flow, opts).map_err(|_| {
            let extra = if opts.overburn { " (overburn: SAO only, at most 2 minutes over)" } else { "" };
            MmcError::Invalid(format!(
                "tracks need {used} blocks ({}), disc has {} free{extra}",
                Msf::from_lba(used as i32 - 150),
                inv.free_blocks
            ))
        })?;
        Ok(CdPlan { profile, tao, tracks, lead_out, free: inv.free_blocks, cd_text: cd_text && !tao })
    }

    /// Burn `layout` to a CD-R/RW: SAO on a blank disc, TAO when appendable or `opts.incremental`.
    pub fn burn_cd(&mut self, layout: &CdLayout, opts: &BurnOptions, ctx: &Ctx) -> Result<CdReport, MmcError> {
        let t0 = Instant::now();
        ctx.stage(Stage::Preparing);
        let plan = self.plan_cd(layout, opts)?;
        for (t, p) in layout.tracks.iter().zip(&plan.tracks) {
            if t.kind == TrackKind::Audio && p.length < MIN_TRACK {
                ctx.warn(format!("track {} is shorter than 4 seconds (Red Book minimum)", p.number));
            }
        }
        if plan.tao {
            let custom_gap = layout.tracks.iter().enumerate().any(|(i, t)| {
                let default = if i == 0 { t.pregap <= PREGAP } else { t.pregap == 0 || t.pregap == PREGAP };
                !default || (t.kind != TrackKind::Audio && t.pregap_in_source > 0)
            });
            if custom_gap {
                ctx.warn("Track-At-Once: the drive writes a 2-second gap before each track; gap settings and data-track pregap content are ignored (use Session-At-Once on a blank disc to keep them)");
            }
        }
        if plan.tao && layout.cd_text.as_ref().is_some_and(|c| !c.is_empty()) {
            ctx.warn("CD-Text is only written in Session-At-Once; this burn uses Track-At-Once and leaves it out");
        }
        ctx.info(format!(
            "{}: {} tracks, lead-out at {} ({} free){}{}",
            if plan.tao { "CD TAO" } else { "CD SAO" },
            plan.tracks.len(),
            Msf::from_lba(plan.lead_out),
            plan.free,
            if plan.cd_text { ", CD-Text" } else { "" },
            if opts.test { ", TEST WRITE" } else { "" }
        ));
        let used = plan.lead_out.max(0) as u32; // SAO starts on a blank disc
        if !plan.tao && used > plan.free {
            ctx.warn(format!(
                "overburning {} blocks past the disc's capacity; the drive may refuse or the end may not read back",
                used - plan.free
            ));
        }
        let excl = self.transport_mut().exclusive(true).unwrap_or(false);
        // Keep the tray shut while writing: the eject button would ruin a write-once disc.
        if let Err(e) = self.lock(true) {
            ctx.warn(format!("could not lock the tray: {e}"));
        }
        let r = if plan.tao { self.cd_tao(layout, &plan, opts, ctx) } else { self.cd_sao(layout, &plan, opts, ctx) };
        let _ = self.lock(false);
        if excl {
            let _ = self.transport_mut().exclusive(false);
        }
        if let Err(e) = r {
            let _ = self.sync_cache(ctx);
            if matches!(e, MmcError::Cancelled) && !opts.test {
                ctx.warn("burn cancelled; a write-once disc may now be unusable");
            }
            return Err(e);
        }
        let mut verified = Vec::new();
        if !opts.test && opts.verify {
            for (t, p) in layout.tracks.iter().zip(&plan.tracks) {
                if t.kind == TrackKind::Mode1 {
                    let mut src = t.source.open()?;
                    // Skip pregap content, verify index 1 onwards.
                    let skip = t.pregap_in_source as u64 * 2048;
                    std::io::copy(&mut (&mut src).take(skip), &mut std::io::sink())?;
                    let bytes = t.source.len_bytes().saturating_sub(skip);
                    verified.push((p.number, self.verify(&mut src, p.start as u32, bytes, ctx)?));
                } else if let (TrackKind::Audio, Some(off)) = (t.kind, opts.audio_offset) {
                    verified.push((p.number, self.verify_audio(t, p, plan.lead_out.max(0) as u32, off, ctx)?));
                }
            }
            if opts.audio_offset.is_none() && layout.tracks.iter().any(|t| t.kind == TrackKind::Audio) {
                ctx.info("audio tracks not verified (no drive offset given)");
            }
        }
        if opts.test {
            ctx.info("test write finished; nothing was recorded");
        }
        ctx.stage(Stage::Done);
        Ok(CdReport { plan, test: opts.test, verified, elapsed: t0.elapsed() })
    }

    fn cd_prepare(&mut self, profile: u16, opts: &BurnOptions, ctx: &Ctx) -> Result<(), MmcError> {
        if let Err(e) = self.set_speed(profile, None, opts.speed_x) {
            ctx.warn(format!("could not set write speed: {e}"));
        }
        if opts.opc {
            ctx.stage(Stage::Calibrating);
            match self.exec(&cdb::send_opc(), DataDir::None, crate::burn::CLOSE_TIMEOUT) {
                Ok(_) => {}
                Err(e) if e.class() == Some(SenseClass::IllegalRequest) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn cd_sao(&mut self, layout: &CdLayout, plan: &CdPlan, opts: &BurnOptions, ctx: &Ctx) -> Result<(), MmcError> {
        let first = &layout.tracks[0];
        self.set_write_params(|w| {
            w.set_write_type(write_type::SAO);
            w.set_test_write(opts.test);
            w.set_bufe(opts.bufe);
            w.set_multisession(if opts.finalize { 0 } else { 3 });
            w.set_fixed_packet(false);
            w.set_track_mode(first.ctl() & 0x0F);
            w.set_data_block_type(first.kind.dbt());
            w.set_session_format(layout.session_format());
            w.set_link_size(None);
            w.set_mcn(None);
            w.set_isrc(None);
        })?;
        self.cd_prepare(plan.profile, opts, ctx)?;
        let (cue, _) = layout.cue_sheet(plan.tracks[0].number)?;
        let bytes = cue.encode();
        let mut b = crate::buf::AlignedBuf::new(bytes.len(), self.transport().alignment());
        b.as_mut_slice().copy_from_slice(&bytes);
        self.exec(&cdb::send_cue_sheet(bytes.len() as u32), DataDir::Out(b.as_slice()), crate::drive::SHORT_TIMEOUT)?;

        ctx.stage(Stage::Writing);
        let total: u64 = (plan.lead_out + PREGAP as i32) as u64;
        let mut prog = Progress { done: 0, total };
        if plan.cd_text {
            let text = layout.cd_text.as_ref().unwrap();
            let last = plan.tracks.last().unwrap().number;
            let packs = text.encode(last);
            let li = Msf::from_packed(self.read_disc_info()?.lead_in_start).to_lba();
            if li >= -(PREGAP as i32) {
                return Err(MmcError::Invalid("drive reports no lead-in start; cannot write CD-Text".into()));
            }
            let blocks = (-(PREGAP as i32) - li) as u32;
            let data = crate::cdtext::lead_in(&packs, blocks);
            self.write_run(li, 96, &mut std::io::Cursor::new(data), blocks, ctx, &mut Progress { done: 0, total: 0 })?;
        }
        for (t, p) in layout.tracks.iter().zip(&plan.tracks) {
            self.write_track(t, p, false, ctx, &mut prog)?;
        }
        ctx.stage(Stage::Closing);
        self.sync_cache(ctx)
    }

    fn cd_tao(&mut self, layout: &CdLayout, plan: &CdPlan, opts: &BurnOptions, ctx: &Ctx) -> Result<(), MmcError> {
        let total: u64 = plan.tracks.iter().map(|t| (t.start - t.pregap_start) as u64 + t.length as u64).sum();
        let mut prog = Progress { done: 0, total };
        let n = layout.tracks.len();
        for (i, (t, p)) in layout.tracks.iter().zip(&plan.tracks).enumerate() {
            self.set_write_params(|w| {
                w.set_write_type(write_type::TAO);
                w.set_test_write(opts.test);
                w.set_bufe(opts.bufe);
                w.set_multisession(if opts.finalize { 0 } else { 3 });
                w.set_fixed_packet(false);
                w.set_track_mode(t.ctl() & 0x0F);
                w.set_data_block_type(t.kind.dbt());
                w.set_session_format(layout.session_format());
                w.set_link_size(None);
                w.set_mcn(if i == 0 { layout.mcn.as_deref() } else { None });
                w.set_isrc(t.isrc.as_deref());
            })?;
            if i == 0 {
                self.cd_prepare(plan.profile, opts, ctx)?;
                ctx.stage(Stage::Writing);
            }
            // The drive's NWA is authoritative (run-in/run-out blocks between tracks).
            let inv = self.read_track_info(TrackAddr::Track(cdb::INVISIBLE_TRACK))?;
            let nwa = inv.next_writable.ok_or_else(|| MmcError::Invalid("no writable track".into()))?;
            let off = nwa as i32 - p.pregap_start;
            let p = CdTrackPlan { pregap_start: p.pregap_start + off, start: p.start + off, ..p.clone() };
            self.write_track(t, &p, true, ctx, &mut prog)?;
            self.sync_cache(ctx)?;
            if !opts.test {
                self.close_cmd(close::TRACK, inv.track, ctx)?;
            }
            log::debug!(target: "burno", "track {} of {n} written at {}", p.number, p.pregap_start);
        }
        ctx.stage(Stage::Closing);
        if !opts.test {
            self.close_cmd(close::SESSION, 0, ctx)?;
        }
        Ok(())
    }

    /// Pregap zeros, source blocks, postgap zeros — all in the track's block size.
    /// TAO (`tao`): no pregap zeros (the drive writes the pregap); source pregap blocks are written
    /// only as far as the plan placed them before index 1 (see [`tao_source_pregap`]).
    fn write_track(
        &mut self,
        t: &CdTrack,
        p: &CdTrackPlan,
        tao: bool,
        ctx: &Ctx,
        prog: &mut Progress,
    ) -> Result<(), MmcError> {
        let bs = t.kind.block();
        let before = (p.start - p.pregap_start) as u32;
        let src_pre = t.pregap_in_source.min(t.source_blocks());
        let (zero_pre, skip) = if tao { (0, src_pre.saturating_sub(before)) } else { (before - src_pre, 0) };
        let mut lba = p.pregap_start;
        if zero_pre > 0 {
            self.write_run(lba, bs, &mut std::io::repeat(0), zero_pre, ctx, prog)?;
            lba += zero_pre as i32;
        }
        let mut inner = t.source.open()?;
        if skip > 0 {
            std::io::copy(&mut (&mut inner).take(skip as u64 * bs as u64), &mut std::io::sink())?;
        }
        let n = t.source_blocks() - skip;
        let mut src = PadReader { inner, left: n as u64 * bs as u64 };
        self.write_run(lba, bs, &mut src, n, ctx, prog)?;
        lba += n as i32;
        if t.postgap > 0 {
            self.write_run(lba, bs, &mut std::io::repeat(0), t.postgap, ctx, prog)?;
        }
        Ok(())
    }

    /// WRITE(10) `blocks` blocks of `bs` bytes from `src` starting at `lba` (negative = lead-in / pregap).
    fn write_run(
        &mut self,
        mut lba: i32,
        bs: usize,
        src: &mut dyn Read,
        blocks: u32,
        ctx: &Ctx,
        prog: &mut Progress,
    ) -> Result<(), MmcError> {
        let per = (self.transport().max_transfer() / bs).clamp(1, 27) as u32;
        let mut buf = crate::buf::AlignedBuf::new(per as usize * bs, self.transport().alignment());
        let mut left = blocks;
        while left > 0 {
            ctx.check()?;
            let n = left.min(per);
            let b = &mut buf.as_mut_slice()[..n as usize * bs];
            src.read_exact(b)?;
            self.write_sized(lba, b, n as u16)?;
            lba += n as i32;
            left -= n;
            if prog.total > 0 {
                prog.done += n as u64;
                ctx.progress(prog.done, prog.total, bs);
            }
        }
        Ok(())
    }

    fn write_sized(&mut self, lba: i32, data: &[u8], n: u16) -> Result<(), MmcError> {
        let deadline = Instant::now() + crate::burn::BUSY_TIMEOUT;
        loop {
            match self.exec(&cdb::write10(lba as u32, n), DataDir::Out(data), crate::burn::WRITE_TIMEOUT) {
                Ok(_) => return Ok(()),
                Err(e) if e.class() == Some(SenseClass::Busy) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(MmcError::At { lba: lba as u32, source: Box::new(e) }),
            }
        }
    }
}

struct Progress {
    done: u64,
    total: u64,
}

/// Reads `left` bytes, zero-filling after the source ends.
struct PadReader {
    inner: Box<dyn Read + Send>,
    left: u64,
}

impl Read for PadReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let want = (buf.len() as u64).min(self.left) as usize;
        if want == 0 {
            return Ok(0);
        }
        let mut n = self.inner.read(&mut buf[..want])?;
        if n == 0 {
            buf[..want].fill(0);
            n = want;
        }
        self.left -= n as u64;
        Ok(n)
    }
}

/// Source pregap blocks a TAO burn writes before index 1: audio keeps them (they become the start
/// of the track), data tracks drop them.
fn tao_source_pregap(t: &CdTrack) -> u32 {
    if t.kind == TrackKind::Audio {
        t.pregap_in_source.min(t.source_blocks())
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::burn::MemSource;
    use crate::bytes::be32;
    use std::sync::Arc;

    use crate::mock::MockSpec;
    use crate::sim::{SimDisc, SimDrive};

    fn drive(d: SimDisc) -> Drive<SimDrive> {
        Drive::new(SimDrive::new(MockSpec::bd_writer(None), Some(d)))
    }

    fn audio(blocks: usize, seed: u8) -> Box<dyn Source> {
        let v: Vec<u8> = (0..blocks * 2352).map(|i| (i as u8).wrapping_mul(seed)).collect();
        Box::new(MemSource(Arc::new(v)))
    }

    #[test]
    fn sao_mixed_mode_with_cd_text() {
        let mut d = drive(SimDisc::cd_r());
        let mut t1 = CdTrack::new(TrackKind::Mode1, src(2048 * 400, 9));
        t1.pregap = 150;
        let mut t2 = CdTrack::new(TrackKind::Audio, audio(320, 3));
        t2.pregap = 150;
        t2.isrc = Some("GBXYZ2600042".into());
        let mut t3 = CdTrack::new(TrackKind::Audio, audio(300, 5));
        t3.pregap = 75;
        let mut text = CdText::new(1);
        text.set(crate::cdtext::TITLE, 0, "Mixed");
        text.set(crate::cdtext::TITLE, 2, "Song two");
        text.set(crate::cdtext::PERFORMER, 3, "Band");
        let layout =
            CdLayout { tracks: vec![t1, t2, t3], mcn: Some("0123456789012".into()), cd_text: Some(text.clone()) };
        let r =
            d.burn_cd(&layout, &BurnOptions { audio_offset: Some(0), ..Default::default() }, &Ctx::default()).unwrap();
        assert!(!r.plan.tao && r.plan.cd_text);
        assert_eq!(r.verified.len(), 3);
        let toc = d.read_toc().unwrap();
        let starts: Vec<(u8, u32, u8)> = toc.tracks().map(|e| (e.track, e.lba, e.control)).collect();
        assert_eq!(&starts[..3], &[(1, 0, 4), (2, 550, 0), (3, 945, 0)]);
        assert_eq!(toc.lead_out(), Some(1245));
        let disc = d.transport().disc.as_ref().unwrap();
        assert!(disc.finalized);
        assert_eq!(disc.mcn.as_deref(), Some("0123456789012"));
        assert_eq!(disc.isrc.get(&2).map(|s| s.as_str()), Some("GBXYZ2600042"));
        // Audio blocks landed byte-exact; the track 3 pregap is zeros.
        let want: Vec<u8> = (0..2352).map(|i| (i as u8).wrapping_mul(3)).collect();
        assert_eq!(disc.raw.get(&550), Some(&want));
        assert_eq!(disc.raw.get(&900), Some(&vec![0u8; 2352]));
        let packs = d.read_cd_text().unwrap();
        let back = CdText::decode(&packs);
        assert_eq!(back.get(crate::cdtext::TITLE, 0), Some("Mixed"));
        assert_eq!(back.get(crate::cdtext::TITLE, 2), Some("Song two"));
        assert_eq!(back.get(crate::cdtext::PERFORMER, 3), Some("Band"));
    }

    #[test]
    fn tao_audio_then_append() {
        let mut d = drive(SimDisc::cd_r());
        let mut t1 = CdTrack::new(TrackKind::Audio, audio(300, 7));
        t1.isrc = Some("USABC2600001".into());
        let t2 = CdTrack::new(TrackKind::Audio, audio(310, 11));
        let mut text = CdText::new(1);
        text.set(crate::cdtext::TITLE, 0, "dropped in TAO");
        let layout = CdLayout { tracks: vec![t1, t2], mcn: None, cd_text: Some(text) };
        let opts = BurnOptions { incremental: true, finalize: false, ..Default::default() };
        let r = d.burn_cd(&layout, &opts, &Ctx::default()).unwrap();
        assert!(r.plan.tao && !r.plan.cd_text);
        let disc = d.transport().disc.as_ref().unwrap();
        assert!(!disc.finalized);
        assert!(disc.tracks[0].audio && disc.tracks[1].audio);
        assert_eq!(disc.isrc.get(&1).map(|s| s.as_str()), Some("USABC2600001"));
        assert!(disc.cd_text.is_empty());
        // Second session: one more track via TAO (disc is appendable).
        let layout = CdLayout { tracks: vec![CdTrack::new(TrackKind::Mode1, src(2048 * 50, 1))], ..Default::default() };
        let r = d.burn_cd(&layout, &BurnOptions::default(), &Ctx::default()).unwrap();
        assert!(r.plan.tao);
        assert_eq!(r.plan.tracks[0].number, 3);
        assert_eq!(d.read_disc_info().unwrap().sessions, 2);
    }

    #[test]
    fn sao_test_write_records_nothing_and_rejects_dvd() {
        let mut d = drive(SimDisc::cd_r());
        let layout = CdLayout { tracks: vec![CdTrack::new(TrackKind::Audio, audio(300, 1))], ..Default::default() };
        let opts = BurnOptions { test: true, ..Default::default() };
        d.burn_cd(&layout, &opts, &Ctx::default()).unwrap();
        assert_eq!(d.read_disc_info().unwrap().status, DiscStatus::Empty);
        let mut d = drive(SimDisc::dvd_plus_r());
        assert!(d.burn_cd(&layout, &BurnOptions::default(), &Ctx::default()).is_err());
    }

    fn src(bytes: usize, fill: u8) -> Box<dyn Source> {
        Box::new(MemSource(Arc::new(vec![fill; bytes])))
    }

    #[test]
    fn cue_sheet_layout() {
        let mut a = CdTrack::new(TrackKind::Audio, src(2352 * 400, 1));
        a.isrc = Some("USABC2600001".into());
        let mut b = CdTrack::new(TrackKind::Audio, src(2352 * 300 + 5, 2));
        b.pregap = 150;
        b.indexes = vec![100];
        let mut c = CdTrack::new(TrackKind::Mode1, src(2048 * 500, 3));
        c.pregap = 150;
        let mut text = CdText::new(1);
        text.set(crate::cdtext::TITLE, 0, "Disc");
        let l = CdLayout { tracks: vec![a, b, c], mcn: Some("1234567890123".into()), cd_text: Some(text) };
        let (cue, plans) = l.cue_sheet(1).unwrap();
        let starts: Vec<i32> = plans.iter().map(|p| p.start).collect();
        assert_eq!(starts, vec![0, 550, 1001]);
        assert_eq!(plans[1].length, 301);
        assert_eq!(cue.entries[0].form, form::LEAD_IN_CD_TEXT);
        assert_eq!(cue.entries.last().unwrap().lba, 1501);
        assert_eq!(cue.entries.last().unwrap().form, form::MODE1_GEN);
        assert_eq!(cue.entries.last().unwrap().ctl_adr, 0x41);
        assert_eq!(cue.codes.len(), 4);
        let enc = cue.encode();
        let back = CueSheet::parse(&enc).unwrap();
        assert_eq!(back, cue);
        assert_eq!(back.tracks().len(), 3);
        assert_eq!(back.form_at(-1), form::CDDA);
        assert_eq!(back.form_at(1000), form::MODE1);
        // MCN first (two entries), then the lead-in, then ISRC before track 1's index 0.
        assert_eq!(enc[0] & 0x0F, 2);
        assert_eq!(enc[8] & 0x0F, 2);
        assert_eq!((enc[16] & 0x0F, enc[17]), (1, 0));
        assert_eq!(enc[24] & 0x0F, 3);
        assert_eq!(enc[25], 1);
        assert!(CdLayout { tracks: vec![], ..Default::default() }.cue_sheet(1).is_err());
    }

    #[test]
    fn code_checks() {
        assert!(check_isrc("USABC2600001").is_ok());
        assert!(check_isrc("usabc2600001").is_err());
        assert!(check_mcn("123").is_err());
    }

    #[test]
    fn tao_data_track_starts_at_track_start() {
        // In TAO the drive writes the pregap; the data (and its file system) must begin at the
        // track start the TOC reports, not 150 blocks later.
        let mut d = drive(SimDisc::cd_r());
        let mut data = vec![0xEEu8; 2048 * 2]; // pregap content in the source (dropped in TAO)
        data.extend(vec![0x01u8; 2048 * 60]);
        let mut t = CdTrack::new(TrackKind::Mode1, Box::new(MemSource(Arc::new(data))));
        t.pregap = 150;
        t.pregap_in_source = 2;
        let layout = CdLayout { tracks: vec![t], ..Default::default() };
        let opts = BurnOptions { incremental: true, ..Default::default() };
        let r = d.burn_cd(&layout, &opts, &Ctx::default()).unwrap();
        assert!(r.plan.tao);
        let start = d.read_toc().unwrap().tracks().next().unwrap().lba;
        assert_eq!(r.plan.tracks[0].start as u32, start);
        let mut buf = vec![0u8; 2048];
        d.read_blocks(start, 1, &mut buf).unwrap();
        assert!(buf.iter().all(|&b| b == 0x01), "first block at the track start is the first data block");
        assert_eq!(r.verified.len(), 1);
        // No zero pregap blocks were written by the host.
        let first = d.transport().history.iter().find(|c| c[0] == crate::cdb::op::WRITE_10).unwrap();
        assert_eq!(be32(first, 2), start);
    }

    #[test]
    fn tao_audio_keeps_source_pregap_and_no_zero_gap() {
        let mut d = drive(SimDisc::cd_r());
        let mut t1 = CdTrack::new(TrackKind::Audio, audio(300, 3));
        t1.pregap_in_source = 10;
        let mut t2 = CdTrack::new(TrackKind::Audio, audio(300, 5));
        t2.pregap = 150;
        let layout = CdLayout { tracks: vec![t1, t2], ..Default::default() };
        let opts = BurnOptions { incremental: true, ..Default::default() };
        let r = d.burn_cd(&layout, &opts, &Ctx::default()).unwrap();
        let p = &r.plan.tracks;
        assert_eq!(p[0].start - p[0].pregap_start, 10);
        assert_eq!(p[1].start, p[1].pregap_start);
        // Track 2's first block on disc is its first source sample block, not silence.
        let want: Vec<u8> = (0..2352).map(|i| (i as u8).wrapping_mul(5)).collect();
        let disc = d.transport().disc.as_ref().unwrap();
        assert_eq!(disc.raw.get(&(p[1].start as u32)), Some(&want));
    }
}
