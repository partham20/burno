//! Writing a 2048-byte data image to CD (M4), DVD and BD media (M3). Audio CD comes in M8.
//!
//! Flows follow PLAN.md §3:
//! * DVD-R/-RW sequential, blank disc: page 05h DAO → RESERVE TRACK → WRITE → SYNC CACHE (drive closes).
//! * DVD-R/-RW sequential, appendable: page 05h incremental → WRITE at NWA → SYNC → CLOSE TRACK → CLOSE SESSION.
//! * DVD+R (DL), BD-R SRM: WRITE at NWA → SYNC → CLOSE TRACK → CLOSE SESSION (func 2) or finalize (func 6).
//! * CD-R/RW blank: page 05h SAO → SEND CUE SHEET → WRITE from −150 (pregap) → SYNC CACHE (drive writes lead-out).
//! * CD-R/RW appendable or TAO: page 05h TAO → WRITE at NWA → SYNC → CLOSE TRACK → CLOSE SESSION (per MultiSession).
//! * DVD+RW, BD-RE, DVD-RAM, restricted-overwrite DVD-RW: WRITE from LBA 0 → SYNC (DVD+RW: CLOSE func 2).
//!
//! Everything here is checked against the simulator only; see docs/milestones/M3.md for what is
//! **HW-unverified**.

use crate::bytes::be32;
use crate::cdb::{self, close, TrackAddr};
use crate::config::{family, Family};
use crate::drive::SHORT_TIMEOUT;
use crate::job::{spawn_source, Ctx, Event, Stage};
use crate::media::DiscStatus;
use crate::modepage::{self, write_type, WriteParams};
use crate::read::{Digests, BLOCK};
use crate::sense::SenseClass;
use crate::transport::{DataDir, ScsiTransport};
use crate::{Drive, MmcError};
use std::io::{self, Read};
use std::time::{Duration, Instant};

pub const WRITE_TIMEOUT: Duration = Duration::from_secs(60);
/// Longest we poll for an IMMED close / flush to finish (finalizing a DL disc can take minutes).
pub const CLOSE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long a WRITE may keep answering "long write in progress" before we give up.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(30);
/// Host ring: 32 × 1 MiB.
const RING_CHUNKS: usize = 32;
const RING_CHUNK: usize = 1 << 20;
/// Read the drive buffer level every this many WRITE commands.
const BUFFER_POLL: u32 = 32;

/// A re-openable image: burn reads it once, verify reads it again.
pub trait Source: Send + Sync {
    fn len_bytes(&self) -> u64;
    fn open(&self) -> io::Result<Box<dyn Read + Send>>;
}

/// In-memory source (tests, small images).
pub struct MemSource(pub std::sync::Arc<Vec<u8>>);

impl Source for MemSource {
    fn len_bytes(&self) -> u64 {
        self.0.len() as u64
    }
    fn open(&self) -> io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(io::Cursor::new(self.0.clone().to_vec())))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    /// CD Session-At-Once (blank disc): cue sheet, pregap from −150, drive closes.
    CdSao,
    /// CD Track-At-Once: write at NWA, close track and session.
    CdTao,
    /// DVD-R/-RW Disc-At-Once on a blank disc.
    DvdMinusDao,
    /// DVD-R/-RW incremental on an appendable disc.
    DvdMinusIncremental,
    /// DVD+R / DVD+R DL sequential.
    DvdPlus,
    /// BD-R Sequential Recording Mode.
    BdrSrm,
    /// Random-access overwrite from LBA 0.
    Overwrite,
}

#[derive(Debug, Clone)]
pub struct BurnOptions {
    /// Write speed in "x" of the media family; `None` = maximum.
    pub speed_x: Option<f64>,
    /// Simulation: laser off, nothing recorded (CD-R/RW and DVD-R/-RW only).
    pub test: bool,
    /// Read the disc back and compare after writing.
    pub verify: bool,
    /// Close the disc so nothing can be appended. `false` leaves it appendable (multisession).
    pub finalize: bool,
    /// Buffer underrun protection (page 05h BUFE; DVD-R/-RW only, others manage it themselves).
    pub bufe: bool,
    /// Ask the drive for power calibration before writing (SEND OPC, DoOPC=1).
    pub opc: bool,
    /// Blank CD or DVD-R/-RW: Track-At-Once / incremental instead of SAO / DAO.
    pub incremental: bool,
    /// Verify CD audio tracks too, reading with this combined (read + write) offset in samples.
    /// `None` skips audio verify: most drives place audio a few samples off.
    pub audio_offset: Option<i32>,
    /// DVD+R DL: L0 size in blocks; `None` = automatic (middle of the image when it does not fit on L0).
    pub layer_break: Option<u32>,
    /// CD SAO only: allow writing past the disc's nominal capacity (up to [`OVERBURN_MAX`]).
    pub overburn: bool,
    /// DVD+R DL automatic break: allowed L0 sizes (sorted), e.g. DVD-Video cell starts.
    pub layer_break_candidates: Vec<u32>,
}

/// Most blocks accepted past the nominal end of a CD with `overburn` (2 minutes).
pub const OVERBURN_MAX: u32 = 2 * 60 * 75;
/// Default write speed cap for DVD M-DISC (media rated 4x).
pub const MDISC_DVD_X: f64 = 4.0;

impl Default for BurnOptions {
    fn default() -> Self {
        Self {
            speed_x: None,
            test: false,
            verify: true,
            finalize: true,
            bufe: true,
            opc: true,
            incremental: false,
            audio_offset: None,
            layer_break: None,
            overburn: false,
            layer_break_candidates: Vec::new(),
        }
    }
}

/// What will be written where, worked out before anything touches the disc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BurnPlan {
    pub profile: u16,
    pub flow: Flow,
    /// First LBA written (NWA, or 0 for overwrite).
    pub start: u32,
    /// Image blocks (2048 bytes, last one zero-padded).
    pub blocks: u32,
    /// Blocks actually written (DAO pads to the ECC block).
    pub write_blocks: u32,
    pub free: u32,
    /// Track that receives the data (sequential flows).
    pub track: u16,
    /// DVD+R DL: L0 size the burn will set before writing.
    pub layer_break: Option<u32>,
    /// Blocks written past the nominal capacity (CD overburn).
    pub overburn: u32,
    /// Millenniata M-DISC media (from the media ID).
    pub mdisc: bool,
}

#[derive(Debug, Clone)]
pub struct BurnReport {
    pub plan: BurnPlan,
    pub test: bool,
    /// Disc digests from verify (image bytes only, padding excluded).
    pub verified: Option<Digests>,
    pub elapsed: Duration,
}

/// Burn flow for a profile and disc state.
pub fn flow_for(profile: u16, status: DiscStatus, opts: &BurnOptions) -> Result<Flow, MmcError> {
    let bad = |m: &str| Err(MmcError::Invalid(m.into()));
    let flow = match profile {
        0x11 | 0x15 | 0x16 if status == DiscStatus::Empty && !opts.incremental => Flow::DvdMinusDao,
        0x14 if status == DiscStatus::Empty && !opts.incremental => Flow::DvdMinusDao,
        0x11 | 0x14 | 0x15 | 0x16 => Flow::DvdMinusIncremental,
        0x1B | 0x2B => Flow::DvdPlus,
        0x41 => Flow::BdrSrm,
        0x12 | 0x13 | 0x1A | 0x2A | 0x43 => Flow::Overwrite,
        0x42 => return bad("BD-R RRM is not supported; use SRM media/format"),
        0x09 | 0x0A if status == DiscStatus::Empty && !opts.incremental => Flow::CdSao,
        0x09 | 0x0A => Flow::CdTao,
        0 => return bad("no medium"),
        _ => return bad(&format!("medium (profile {profile:04X}h) is not writable")),
    };
    if flow != Flow::Overwrite {
        match status {
            DiscStatus::Finalized => return bad("disc is finalized"),
            DiscStatus::Other => return bad("unexpected disc status"),
            _ => {}
        }
    }
    if opts.test && !matches!(flow, Flow::DvdMinusDao | Flow::DvdMinusIncremental | Flow::CdSao | Flow::CdTao) {
        return bad("test write is only possible on CD-R/RW and DVD-R/-RW");
    }
    Ok(flow)
}

/// Fails when `need` blocks do not fit in `free`, unless CD SAO overburn allows it; returns the excess.
pub fn check_fit(need: u32, free: u32, flow: Flow, opts: &BurnOptions) -> Result<u32, MmcError> {
    if need <= free {
        return Ok(0);
    }
    let over = need - free;
    let msg = |extra: &str| Err(MmcError::Invalid(format!("image needs {need} blocks, disc has {free} free{extra}")));
    if !opts.overburn {
        return msg("");
    }
    if flow != Flow::CdSao {
        return msg(" (overburn works only for CD in SAO mode: blank disc, without --incremental)");
    }
    if over > OVERBURN_MAX {
        return msg(&format!(" ({over} over; overburn is limited to {OVERBURN_MAX} blocks)"));
    }
    Ok(over)
}

impl<T: ScsiTransport> Drive<T> {
    /// Decide flow, start LBA and size; fails if the image does not fit.
    pub fn plan_burn(&mut self, bytes: u64, opts: &BurnOptions) -> Result<BurnPlan, MmcError> {
        self.test_unit_ready()?;
        let profile = self.current_profile()?;
        let di = self.read_disc_info()?;
        let flow = flow_for(profile, di.status, opts)?;
        let blocks =
            u32::try_from(bytes.div_ceil(BLOCK as u64)).map_err(|_| MmcError::Invalid("image too large".into()))?;
        if blocks == 0 {
            return Err(MmcError::Invalid("image is empty".into()));
        }
        let unit = crate::sim::write_unit(profile);
        let (start, free, track) = if flow == Flow::Overwrite {
            if self.read_format_capacities().is_ok_and(|f| f.current_kind == crate::media::CapacityKind::Unformatted) {
                return Err(MmcError::Invalid("disc is not formatted; run `burno format` first".into()));
            }
            let cap = self.read_capacity()?;
            (0, cap.blocks() as u32, 1)
        } else {
            let t = self.read_track_info(TrackAddr::Track(cdb::INVISIBLE_TRACK))?;
            let nwa =
                t.next_writable.ok_or_else(|| MmcError::Invalid("no writable track (disc full or closed)".into()))?;
            // CD SAO on a blank disc starts at LBA 0. A drive left in SAO mode by an earlier burn
            // may report the NWA as −150 (the pregap) before page 05h is set.
            let nwa = if flow == Flow::CdSao { 0 } else { nwa };
            (nwa, t.free_blocks, t.track)
        };
        let write_blocks = if flow == Flow::DvdMinusDao { blocks.div_ceil(unit) * unit } else { blocks };
        let mut free = free;
        let mut layer_break = None;
        if let Some(lb) = self.layer_boundary(profile).ok().flatten() {
            if crate::layer::settable(profile) && start == 0 {
                layer_break =
                    crate::layer::choose_break(write_blocks, &lb, opts.layer_break, &opts.layer_break_candidates)?;
                if let Some(l0) = layer_break.or(lb.fixed.then_some(lb.l0)) {
                    // DVD+R DL is written opposite track path: L1 holds at most what L0 holds.
                    free = free.min(2 * l0);
                }
            } else if opts.layer_break.is_some() {
                return Err(MmcError::Invalid(
                    "the layer break can only be set on a blank DVD+R DL (DVD-R DL and BD choose their own)".into(),
                ));
            }
        } else if opts.layer_break.is_some() {
            return Err(MmcError::Invalid("--layer-break needs a double-layer DVD".into()));
        }
        let overburn = check_fit(write_blocks, free, flow, opts)?;
        let mdisc = self.media_id(profile).ok().flatten().is_some_and(|m| m.is_mdisc());
        Ok(BurnPlan { profile, flow, start, blocks, write_blocks, free, track, layer_break, overburn, mdisc })
    }

    /// MODE SELECT(10) with PF=1 for one page (bytes as returned by [`Drive::mode_sense`]).
    pub fn mode_select(&mut self, select_data: &[u8]) -> Result<(), MmcError> {
        let mut b = crate::buf::AlignedBuf::new(select_data.len(), self.transport().alignment());
        b.as_mut_slice().copy_from_slice(select_data);
        self.exec(&cdb::mode_select10(select_data.len() as u16), DataDir::Out(b.as_slice()), SHORT_TIMEOUT).map(|_| ())
    }

    /// Read page 05h, apply `f`, write it back and confirm the drive kept the fields.
    pub fn set_write_params(&mut self, f: impl FnOnce(&mut WriteParams)) -> Result<WriteParams, MmcError> {
        let mut w = match self.mode_sense(modepage::PAGE_WRITE_PARAMS, 0) {
            Ok(p) => WriteParams::parse(&p)?,
            Err(e) if e.class() == Some(SenseClass::IllegalRequest) => WriteParams::new(),
            Err(e) => return Err(e),
        };
        f(&mut w);
        self.mode_select(&w.select_data())?;
        let back = WriteParams::parse(&self.mode_sense(modepage::PAGE_WRITE_PARAMS, 0)?)?;
        if back.key() != w.key() {
            return Err(MmcError::Unsupported("drive did not keep the requested write parameters"));
        }
        Ok(back)
    }

    /// WRITE(10) with retries while the drive reports "long write in progress" / becoming ready.
    pub fn write_blocks(&mut self, lba: u32, data: &[u8]) -> Result<(), MmcError> {
        debug_assert_eq!(data.len() % BLOCK, 0);
        let n = (data.len() / BLOCK) as u16;
        let deadline = Instant::now() + BUSY_TIMEOUT;
        loop {
            match self.exec(&cdb::write10(lba, n), DataDir::Out(data), WRITE_TIMEOUT) {
                Ok(_) => return Ok(()),
                Err(e) if e.class() == Some(SenseClass::Busy) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(MmcError::At { lba, source: Box::new(e) }),
            }
        }
    }

    /// Drive buffer fill in percent (READ BUFFER CAPACITY), `None` if unsupported.
    pub fn drive_buffer_pct(&mut self) -> Option<u8> {
        let b = self.read_in(&cdb::read_buffer_capacity(), 12, SHORT_TIMEOUT).ok()?;
        if b.len() < 12 {
            return None;
        }
        let (len, blank) = (be32(&b, 4) as u64, be32(&b, 8) as u64);
        (len > 0).then(|| (100 - blank.min(len) * 100 / len) as u8)
    }

    /// Poll TEST UNIT READY until the drive finishes an IMMED operation.
    pub fn wait_ready(&mut self, timeout: Duration, ctx: &Ctx) -> Result<(), MmcError> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.test_unit_ready() {
                Ok(()) => return Ok(()),
                Err(e) if e.class() == Some(SenseClass::Busy) && Instant::now() < deadline => {
                    if ctx.cancel.is_cancelled() {
                        // A close cannot be interrupted; keep waiting but say so once.
                        log::debug!(target: "burno", "cancel requested during close; waiting for the drive");
                    }
                    std::thread::sleep(Duration::from_millis(if cfg!(test) { 1 } else { 250 }));
                }
                Err(e) => return Err(e),
            }
        }
    }

    pub(crate) fn sync_cache(&mut self, ctx: &Ctx) -> Result<(), MmcError> {
        self.exec(&cdb::sync_cache(true), DataDir::None, SHORT_TIMEOUT)?;
        self.wait_ready(CLOSE_TIMEOUT, ctx)
    }

    pub(crate) fn close_cmd(&mut self, func: u8, number: u16, ctx: &Ctx) -> Result<(), MmcError> {
        self.exec(&cdb::close_track_session(true, func, number), DataDir::None, SHORT_TIMEOUT)?;
        self.wait_ready(CLOSE_TIMEOUT, ctx)
    }

    /// Burn `src` (2048-byte data image) to the loaded disc.
    pub fn burn(&mut self, src: &dyn Source, opts: &BurnOptions, ctx: &Ctx) -> Result<BurnReport, MmcError> {
        let t0 = Instant::now();
        ctx.stage(Stage::Preparing);
        let bytes = src.len_bytes();
        let plan = self.plan_burn(bytes, opts)?;
        ctx.info(format!(
            "{:?}: {} blocks at LBA {} ({} free){}",
            plan.flow,
            plan.blocks,
            plan.start,
            plan.free,
            if opts.test { ", TEST WRITE" } else { "" }
        ));
        let excl = self.transport_mut().exclusive(true).unwrap_or_else(|e| {
            ctx.warn(format!("could not lock the drive for exclusive access: {e}"));
            false
        });
        // Keep the tray shut while writing: the eject button would ruin a write-once disc.
        if let Err(e) = self.lock(true) {
            ctx.warn(format!("could not lock the tray: {e}"));
        }
        let r = self.burn_locked(&plan, src, opts, ctx);
        let _ = self.lock(false);
        if excl {
            let _ = self.transport_mut().exclusive(false);
        }
        let verified = r?;
        ctx.stage(Stage::Done);
        Ok(BurnReport { plan, test: opts.test, verified, elapsed: t0.elapsed() })
    }

    fn burn_locked(
        &mut self,
        plan: &BurnPlan,
        src: &dyn Source,
        opts: &BurnOptions,
        ctx: &Ctx,
    ) -> Result<Option<Digests>, MmcError> {
        let page05 = match plan.flow {
            Flow::DvdMinusDao | Flow::CdSao => Some(write_type::SAO),
            Flow::DvdMinusIncremental => Some(write_type::PACKET),
            Flow::CdTao => Some(write_type::TAO),
            _ => None,
        };
        let cd = matches!(plan.flow, Flow::CdSao | Flow::CdTao);
        if let Some(wt) = page05 {
            self.set_write_params(|w| {
                w.set_write_type(wt);
                w.set_test_write(opts.test);
                w.set_bufe(opts.bufe);
                w.set_multisession(if opts.finalize { 0 } else { 3 });
                w.set_fixed_packet(false);
                // CD: data, uninterrupted (4). DVD-R: data, incremental allowed (5).
                w.set_track_mode(if cd { 4 } else { 5 });
                w.set_data_block_type(modepage::dbt::MODE1);
                w.set_session_format(0x00);
                w.set_link_size(None);
            })?;
        } else if opts.bufe {
            log::debug!(target: "burno", "{:?}: underrun protection is managed by the drive", plan.flow);
        }
        let mut speed = opts.speed_x;
        if plan.mdisc && family(plan.profile) == Family::Dvd && speed.is_none() {
            ctx.info(format!("M-DISC DVD: writing at {MDISC_DVD_X}x (rated speed)"));
            speed = Some(MDISC_DVD_X);
        }
        if let Err(e) = self.set_speed(plan.profile, None, speed) {
            ctx.warn(format!("could not set write speed: {e}"));
        }
        if let Some(l0) = plan.layer_break {
            ctx.info(format!("layer break: L0 {l0} blocks, L1 {} blocks", plan.write_blocks.saturating_sub(l0)));
            if !opts.test {
                self.set_layer_break(l0)?;
            }
        }
        if plan.overburn > 0 {
            ctx.warn(format!(
                "overburning {} blocks past the disc's capacity; the drive may refuse or the end may not read back",
                plan.overburn
            ));
        }
        if opts.opc && plan.flow != Flow::Overwrite {
            ctx.stage(Stage::Calibrating);
            match self.exec(&cdb::send_opc(), DataDir::None, CLOSE_TIMEOUT) {
                Ok(_) => {}
                Err(e) if e.class() == Some(SenseClass::IllegalRequest) => {
                    log::debug!(target: "burno", "SEND OPC not accepted ({e}); drive calibrates on its own")
                }
                Err(e) => return Err(e),
            }
        }
        let mut start = plan.start;
        if plan.flow == Flow::DvdMinusDao {
            self.exec(&cdb::reserve_track(plan.write_blocks), DataDir::None, SHORT_TIMEOUT)?;
            let t = self.read_track_info(TrackAddr::Track(plan.track as u32))?;
            start = t.next_writable.unwrap_or(t.start);
        }

        if plan.flow == Flow::CdSao {
            let cue = crate::cue::CueSheet::data_track(plan.blocks).encode();
            let mut b = crate::buf::AlignedBuf::new(cue.len(), self.transport().alignment());
            b.as_mut_slice().copy_from_slice(&cue);
            self.exec(&cdb::send_cue_sheet(cue.len() as u32), DataDir::Out(b.as_slice()), SHORT_TIMEOUT)?;
        }

        ctx.stage(Stage::Writing);
        let mut r = Ok(());
        if plan.flow == Flow::CdSao {
            // Track 1 pregap, LBA −150..−1: Mode 1 zeros from the host as the cue sheet declares.
            let zeros = vec![0u8; 30 * BLOCK];
            let mut l = -(crate::cue::PREGAP as i32);
            while l < 0 && r.is_ok() {
                let n = (-l).min(30) as usize;
                r = self.write_blocks(l as u32, &zeros[..n * BLOCK]);
                l += n as i32;
            }
        }
        let r = r.and_then(|_| self.write_image(plan, start, src, ctx));
        if let Err(e) = r {
            // Flush what reached the drive so the disc is not left mid-write; never close on error.
            let _ = self.sync_cache(ctx);
            if matches!(e, MmcError::Cancelled) && !opts.test {
                ctx.warn("burn cancelled; a write-once disc may now be unusable");
            }
            return Err(e);
        }

        ctx.stage(Stage::Closing);
        self.sync_cache(ctx)?;
        if !opts.test {
            match plan.flow {
                Flow::DvdMinusDao | Flow::CdSao => {}
                Flow::DvdMinusIncremental | Flow::CdTao => {
                    self.close_cmd(close::TRACK, plan.track, ctx)?;
                    self.close_cmd(close::SESSION, 0, ctx)?;
                }
                Flow::DvdPlus | Flow::BdrSrm => {
                    self.close_cmd(close::TRACK, plan.track, ctx)?;
                    let f = if opts.finalize { close::FINALIZE } else { close::SESSION };
                    self.close_cmd(f, 0, ctx)?;
                }
                Flow::Overwrite if matches!(plan.profile, 0x1A | 0x2A) => {
                    // DVD+RW: stop background formatting so the disc is readable elsewhere.
                    self.close_cmd(close::SESSION, 0, ctx)?;
                }
                Flow::Overwrite => {}
            }
        }
        if opts.test {
            ctx.info("test write finished; nothing was recorded");
            return Ok(None);
        }
        if !opts.verify {
            return Ok(None);
        }
        let mut r = src.open()?;
        self.verify(&mut r, start, src.len_bytes(), ctx).map(Some)
    }

    fn write_image(&mut self, plan: &BurnPlan, start: u32, src: &dyn Source, ctx: &Ctx) -> Result<(), MmcError> {
        let per_cmd = (self.transport().max_transfer() / BLOCK).clamp(1, 32);
        let per_cmd = if family(plan.profile) == Family::Cd { per_cmd } else { per_cmd / 16 * 16 }.max(1);
        let (ring, reader) = spawn_source(src.open()?, RING_CHUNKS, RING_CHUNK, ctx.cancel.clone());
        let mut lba = start;
        let total = plan.write_blocks as u64;
        let mut done = 0u64;
        let mut cmds = 0u32;
        let mut buf = crate::buf::AlignedBuf::new(per_cmd * BLOCK, self.transport().alignment());
        let mut pending: Vec<u8> = Vec::new();
        let result = (|| -> Result<(), MmcError> {
            loop {
                ctx.check()?;
                let chunk = match ring.pop() {
                    Some(Ok(c)) => Some(c),
                    Some(Err(e)) => return Err(e.into()),
                    None => None,
                };
                let end = chunk.is_none();
                if let Some(c) = chunk {
                    pending.extend_from_slice(&c);
                    ring.recycle(c);
                }
                if end {
                    let image_blocks = pending.len().div_ceil(BLOCK);
                    pending.resize(image_blocks * BLOCK, 0);
                    // DAO: fill the reserved track with zeros up to the ECC block.
                    let left = total.saturating_sub(done) as usize;
                    if left > image_blocks {
                        pending.resize(left * BLOCK, 0);
                    }
                }
                let mut off = 0;
                while pending.len() - off >= BLOCK && (end || pending.len() - off >= per_cmd * BLOCK) {
                    let n = ((pending.len() - off) / BLOCK).min(per_cmd);
                    if done + n as u64 > total {
                        return Err(MmcError::Invalid("image grew while burning".into()));
                    }
                    let b = &mut buf.as_mut_slice()[..n * BLOCK];
                    b.copy_from_slice(&pending[off..off + n * BLOCK]);
                    self.write_blocks(lba, b)?;
                    off += n * BLOCK;
                    lba += n as u32;
                    done += n as u64;
                    cmds += 1;
                    ctx.progress(done, total, BLOCK);
                    if cmds % BUFFER_POLL == 0 {
                        let drive = self.drive_buffer_pct();
                        ctx.emit(Event::Buffer { host: ring.fill_pct(), drive });
                    }
                }
                pending.drain(..off);
                if end {
                    break;
                }
            }
            if done != total {
                return Err(MmcError::Invalid(format!("image ended early: wrote {done} of {total} blocks")));
            }
            Ok(())
        })();
        drop(ring);
        let _ = reader.join();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdb::op;
    use crate::mock::MockSpec;
    use crate::sim::{pattern, SimDisc, SimDrive};
    use std::sync::Arc;

    fn drive(d: SimDisc) -> Drive<SimDrive> {
        Drive::new(SimDrive::new(MockSpec::bd_writer(None), Some(d)))
    }

    fn image(blocks: u32, tail: usize) -> MemSource {
        let mut v = Vec::new();
        for l in 0..blocks {
            v.extend_from_slice(&pattern(l + 7, BLOCK));
        }
        v.truncate(v.len() - tail);
        MemSource(Arc::new(v))
    }

    fn ops(d: &Drive<SimDrive>) -> Vec<u8> {
        d.transport().history.iter().map(|c| c[0]).collect()
    }

    #[test]
    fn dvd_plus_r_burn_finalize_verify() {
        let mut d = drive(SimDisc::dvd_plus_r());
        let src = image(1000, 100);
        let r = d.burn(&src, &BurnOptions::default(), &Ctx::default()).unwrap();
        assert_eq!(r.plan.flow, Flow::DvdPlus);
        assert_eq!((r.plan.start, r.plan.blocks), (0, 1000));
        assert!(r.verified.is_some());
        let disc = d.transport().disc.clone().unwrap();
        assert!(disc.finalized);
        assert_eq!(disc.tracks.len(), 1);
        assert_eq!(disc.tracks[0].size, 1008); // padded to the ECC block on close
        let o = ops(&d);
        assert!(!o.contains(&op::MODE_SELECT_10), "no page 05h for DVD+R");
        assert!(o.contains(&op::SEND_OPC));
        let closes: Vec<u8> =
            d.transport().history.iter().filter(|c| c[0] == op::CLOSE_TRACK_SESSION).map(|c| c[2]).collect();
        assert_eq!(closes, vec![1, 6]);
        assert_eq!(d.media_report().unwrap().disc.unwrap().status, DiscStatus::Finalized);
    }

    #[test]
    fn dvd_plus_r_multisession_append() {
        let mut d = drive(SimDisc::dvd_plus_r());
        let opts = BurnOptions { finalize: false, ..Default::default() };
        d.burn(&image(100, 0), &opts, &Ctx::default()).unwrap();
        let di = d.read_disc_info().unwrap();
        assert_eq!(di.status, DiscStatus::Appendable);
        let r = d.burn(&image(50, 0), &BurnOptions::default(), &Ctx::default()).unwrap();
        assert_eq!(r.plan.start, 112);
        assert_eq!(r.plan.track, 2);
        let disc = d.transport().disc.clone().unwrap();
        assert!(disc.finalized);
        assert_eq!(disc.session_count(), 2);
    }

    #[test]
    fn dvd_minus_r_dao_pads_and_finalizes() {
        let mut d = drive(SimDisc::dvd_minus_r());
        let r = d.burn(&image(1001, 0), &BurnOptions::default(), &Ctx::default()).unwrap();
        assert_eq!(r.plan.flow, Flow::DvdMinusDao);
        assert_eq!(r.plan.write_blocks, 1008);
        let t = &d.transport();
        assert_eq!(t.wparams.write_type(), write_type::SAO);
        assert_eq!(t.wparams.multisession(), 0);
        assert!(t.wparams.bufe());
        assert!(t.history.iter().any(|c| c[0] == op::RESERVE_TRACK && c[5..9] == 1008u32.to_be_bytes()));
        assert!(!t.history.iter().any(|c| c[0] == op::CLOSE_TRACK_SESSION));
        let disc = t.disc.clone().unwrap();
        assert!(disc.finalized);
        assert_eq!(disc.tracks[0].recorded, 1008);
    }

    #[test]
    fn dvd_minus_rw_test_write_records_nothing() {
        let mut d = drive(SimDisc::dvd_minus_rw());
        let opts = BurnOptions { test: true, ..Default::default() };
        let r = d.burn(&image(64, 0), &opts, &Ctx::default()).unwrap();
        assert!(r.test && r.verified.is_none());
        assert!(d.transport().wparams.test_write());
        assert_eq!(d.read_disc_info().unwrap().status, DiscStatus::Empty);
    }

    #[test]
    fn test_write_refused_on_plus_r_and_bd() {
        for disc in [SimDisc::dvd_plus_r(), SimDisc::bd_r()] {
            let mut d = drive(disc);
            let opts = BurnOptions { test: true, ..Default::default() };
            assert!(matches!(d.burn(&image(8, 0), &opts, &Ctx::default()), Err(MmcError::Invalid(_))));
            assert!(!ops(&d).contains(&op::WRITE_10));
        }
    }

    #[test]
    fn bd_r_and_overwrite_media() {
        let mut d = drive(SimDisc::bd_r());
        let r = d.burn(&image(300, 1), &BurnOptions::default(), &Ctx::default()).unwrap();
        assert_eq!(r.plan.flow, Flow::BdrSrm);
        assert_eq!(d.transport().disc.as_ref().unwrap().tracks[0].size, 320);

        for disc in [SimDisc::dvd_plus_rw(), SimDisc::bd_re()] {
            let mut d = drive(disc);
            let r = d.burn(&image(200, 0), &BurnOptions::default(), &Ctx::default()).unwrap();
            assert_eq!((r.plan.flow, r.plan.start), (Flow::Overwrite, 0));
            assert!(r.verified.is_some());
            let stop_bg = d.transport().history.iter().any(|c| c[0] == op::CLOSE_TRACK_SESSION && c[2] == 2);
            assert_eq!(stop_bg, d.transport().disc.as_ref().unwrap().profile == 0x1A);
            assert!(!ops(&d).contains(&op::SEND_OPC));
        }
    }

    #[test]
    fn refuses_too_big_finalized_and_cd() {
        let mut d = drive(SimDisc::dvd_plus_r());
        let e = d.plan_burn(2_295_105 * 2048, &BurnOptions::default()).unwrap_err();
        assert!(e.to_string().contains("free"), "{e}");
        let mut d = drive(SimDisc::dvd_rom(100));
        assert!(d.plan_burn(2048, &BurnOptions::default()).is_err());
        let mut d = drive(SimDisc::dvd_plus_r());
        assert!(d.plan_burn(0, &BurnOptions::default()).is_err());
    }

    #[test]
    fn busy_writes_are_retried_and_media_errors_reported() {
        use crate::sense::{SenseBuf, SenseKey};
        let mut d = drive(SimDisc::dvd_plus_r());
        d.transport_mut().wparams = WriteParams::new();
        for _ in 0..3 {
            d.transport_mut().inject_once(SenseBuf::fixed(SenseKey::NotReady, 0x04, 0x08));
        }
        d.write_blocks(0, &vec![0u8; 16 * BLOCK]).unwrap();
        d.transport_mut().inject_once(SenseBuf::fixed(SenseKey::MediumError, 0x0C, 0x00));
        let e = d.write_blocks(16, &vec![0u8; 16 * BLOCK]).unwrap_err();
        assert!(matches!(e, MmcError::At { lba: 16, .. }));
        // NWA rule: writing anywhere but the NWA is refused by the drive
        let e = d.write_blocks(64, &vec![0u8; 16 * BLOCK]).unwrap_err();
        assert_eq!(e.sense().unwrap().asc, 0x21);
    }

    #[test]
    fn cancel_stops_without_closing() {
        let mut d = drive(SimDisc::dvd_plus_r());
        let ctx = Ctx::default();
        ctx.cancel.cancel();
        assert!(matches!(d.burn(&image(100, 0), &BurnOptions::default(), &ctx), Err(MmcError::Cancelled)));
        assert!(!ops(&d).contains(&op::CLOSE_TRACK_SESSION));
        assert!(ops(&d).contains(&op::SYNC_CACHE));
    }

    #[test]
    fn cd_r_sao_then_tao_second_session() {
        let mut d = drive(SimDisc::cd_r());
        let opts = BurnOptions { finalize: false, ..Default::default() };
        let r = d.burn(&image(500, 3), &opts, &Ctx::default()).unwrap();
        assert_eq!(r.plan.flow, Flow::CdSao);
        assert!(r.verified.is_some());
        let t = d.transport();
        let cue = t.history.iter().find(|c| c[0] == op::SEND_CUE_SHEET).unwrap();
        assert_eq!(cue[8], 32);
        assert_eq!(t.history.iter().find(|c| c[0] == op::WRITE_10).unwrap()[2..6], (-150i32).to_be_bytes());
        assert_eq!(t.wparams.write_type(), write_type::SAO);
        assert_eq!((t.wparams.multisession(), t.wparams.track_mode()), (3, 4));
        assert!(!t.history.iter().any(|c| c[0] == op::CLOSE_TRACK_SESSION));
        assert_eq!(d.read_disc_info().unwrap().status, DiscStatus::Appendable);

        let r2 = d.burn(&image(200, 0), &BurnOptions::default(), &Ctx::default()).unwrap();
        assert_eq!(r2.plan.flow, Flow::CdTao);
        assert_eq!((r2.plan.start, r2.plan.track), (500 + 11_400, 2));
        assert_eq!(d.transport().wparams.write_type(), write_type::TAO);
        let disc = d.transport().disc.clone().unwrap();
        assert!(disc.finalized);
        assert_eq!(disc.session_count(), 2);
        let toc = d.read_full_toc().unwrap();
        assert_eq!(toc.last, 2);
        // the second session is readable at its own start
        let mut buf = vec![0u8; BLOCK];
        d.read_blocks(11_900, 1, &mut buf).unwrap();
        assert_eq!(&buf[..4], &7u32.to_be_bytes());
    }

    #[test]
    fn cd_rw_test_write_and_cue_rules() {
        let mut d = drive(SimDisc::cd_rw());
        let opts = BurnOptions { test: true, ..Default::default() };
        d.burn(&image(100, 0), &opts, &Ctx::default()).unwrap();
        assert_eq!(d.read_disc_info().unwrap().status, DiscStatus::Empty);
        // image bigger than the ATIP capacity is refused before writing
        let e = d.plan_burn(360_000 * 2048, &BurnOptions::default()).unwrap_err();
        assert!(e.to_string().contains("free"), "{e}");
        // writing in SAO without a cue sheet is a sequence error
        let mut d = drive(SimDisc::cd_r());
        d.set_write_params(|w| w.set_write_type(write_type::SAO)).unwrap();
        let e = d.write_blocks(-150i32 as u32, &vec![0u8; BLOCK]).unwrap_err();
        assert_eq!(e.sense().unwrap().asc, 0x2C);
    }

    #[test]
    fn events_and_buffer() {
        let mut d = drive(SimDisc::dvd_plus_r());
        let (mut ctx, rx) = Ctx::channel();
        ctx.interval = Duration::ZERO;
        d.burn(&image(32 * 40, 0), &BurnOptions::default(), &ctx).unwrap();
        drop(ctx);
        let ev: Vec<Event> = rx.iter().collect();
        let stages: Vec<Stage> =
            ev.iter().filter_map(|e| if let Event::Stage(s) = e { Some(*s) } else { None }).collect();
        assert_eq!(
            stages,
            vec![Stage::Preparing, Stage::Calibrating, Stage::Writing, Stage::Closing, Stage::Verifying, Stage::Done]
        );
        assert!(ev.iter().any(|e| matches!(e, Event::Buffer { drive: Some(_), .. })));
        assert!(ev.iter().any(|e| matches!(e, Event::Progress { done: 1280, total: 1280 })));
    }

    fn small_dl(mut d: SimDisc, capacity: u32) -> SimDisc {
        d.capacity = capacity;
        d.l0 = capacity / 2;
        d.tracks[0].size = capacity;
        d
    }

    fn infos(f: impl FnOnce(&Ctx)) -> Vec<String> {
        let (ctx, rx) = Ctx::channel();
        f(&ctx);
        drop(ctx);
        rx.iter()
            .filter_map(|e| match e {
                Event::Info(m) | Event::Warn(m) => Some(m),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn dvd_plus_r_dl_layer_break() {
        // image larger than L0: split in the middle, ECC-aligned, set before the first WRITE
        let mut d = drive(small_dl(SimDisc::dvd_plus_r_dl(), 4000));
        let msgs = infos(|ctx| {
            let r = d.burn(&image(2500, 0), &BurnOptions::default(), ctx).unwrap();
            assert_eq!(r.plan.layer_break, Some(1264));
            assert!(r.verified.is_some());
        });
        assert!(msgs.iter().any(|m| m.contains("L0 1264 blocks, L1 1236")), "{msgs:?}");
        let h = &d.transport().history;
        let send = h.iter().position(|c| c[0] == op::SEND_DISC_STRUCTURE).unwrap();
        assert!(send < h.iter().position(|c| c[0] == op::WRITE_10 || c[0] == op::WRITE_12).unwrap());
        let disc = d.transport().disc.clone().unwrap();
        assert_eq!((disc.l0, disc.l0_fixed), (1264, true));
        let lb = d.layer_boundary(0x2B).unwrap().unwrap();
        assert!(lb.fixed);
        // image that fits on L0: drive default, nothing sent
        let mut d = drive(small_dl(SimDisc::dvd_plus_r_dl(), 4000));
        let r = d.burn(&image(1500, 0), &BurnOptions::default(), &Ctx::default()).unwrap();
        assert_eq!(r.plan.layer_break, None);
        assert!(!ops(&d).contains(&op::SEND_DISC_STRUCTURE));
        // requested break
        let mut d = drive(small_dl(SimDisc::dvd_plus_r_dl(), 4000));
        let o = BurnOptions { layer_break: Some(1600), ..Default::default() };
        assert_eq!(d.plan_burn(2500 * BLOCK as u64, &o).unwrap().layer_break, Some(1600));
        for bad in [1000, 1601, 2016] {
            let o = BurnOptions { layer_break: Some(bad), ..Default::default() };
            assert!(d.plan_burn(2500 * BLOCK as u64, &o).is_err(), "{bad}");
        }
        // too big for two layers
        assert!(d.plan_burn(4001 * BLOCK as u64, &BurnOptions::default()).is_err());
        // DVD-Video: first ECC-aligned cell start past the middle, none usable is an error
        let o = BurnOptions { layer_break_candidates: vec![1000, 1255, 1280, 1700], ..Default::default() };
        assert_eq!(d.plan_burn(2500 * BLOCK as u64, &o).unwrap().layer_break, Some(1280));
        let o = BurnOptions { layer_break_candidates: vec![1000, 1255, 2048], ..Default::default() };
        assert!(d.plan_burn(2500 * BLOCK as u64, &o).unwrap_err().to_string().contains("cell boundary"));
        // break only on DVD+R DL
        let o = BurnOptions { layer_break: Some(1600), ..Default::default() };
        assert!(drive(SimDisc::dvd_plus_r()).plan_burn(100 * BLOCK as u64, &o).is_err());
        let mut d = drive(small_dl(SimDisc::dvd_minus_r_dl(), 4000));
        assert!(d.plan_burn(2500 * BLOCK as u64, &o).is_err());
        let r = d.burn(&image(2500, 0), &BurnOptions::default(), &Ctx::default()).unwrap();
        assert_eq!(r.plan.layer_break, None);
        assert!(!ops(&d).contains(&op::SEND_DISC_STRUCTURE));
    }

    #[test]
    fn mdisc_dvd_speed_cap() {
        let mut d = drive(SimDisc::dvd_plus_r_mdisc());
        let msgs = infos(|ctx| {
            let r = d.burn(&image(200, 0), &BurnOptions::default(), ctx).unwrap();
            assert!(r.plan.mdisc);
        });
        assert!(msgs.iter().any(|m| m.contains("M-DISC")), "{msgs:?}");
        let mut d = drive(SimDisc::dvd_plus_r());
        assert!(!d.plan_burn(200 * BLOCK as u64, &BurnOptions::default()).unwrap().mdisc);
    }

    #[test]
    fn cd_overburn() {
        let mut disc = SimDisc::cd_r();
        disc.capacity = 3000;
        disc.tracks[0].size = 3000;
        disc.overburn = 500;
        let mut d = drive(disc.clone());
        let e = d.plan_burn(3200 * BLOCK as u64, &BurnOptions::default()).unwrap_err();
        assert!(e.to_string().contains("3000 free"), "{e}");
        let o = BurnOptions { overburn: true, ..Default::default() };
        let msgs = infos(|ctx| {
            let r = d.burn(&image(3200, 0), &o, ctx).unwrap();
            assert_eq!(r.plan.overburn, 200);
            assert!(r.verified.is_some());
        });
        assert!(msgs.iter().any(|m| m.contains("overburning 200 blocks")), "{msgs:?}");
        // the drive refuses more than the disc takes
        let mut d = drive(disc.clone());
        assert!(d.burn(&image(3600, 0), &o, &Ctx::default()).is_err());
        // TAO and DVD: no overburn
        let o2 = BurnOptions { overburn: true, incremental: true, ..Default::default() };
        let e = drive(disc).plan_burn(3200 * BLOCK as u64, &o2).unwrap_err();
        assert!(e.to_string().contains("SAO"), "{e}");
        assert!(check_fit(100 + OVERBURN_MAX + 1, 100, Flow::CdSao, &o).is_err());
        assert!(check_fit(10, 5, Flow::DvdPlus, &o).is_err());
    }

    #[test]
    fn tray_locked_while_writing() {
        let mut d = drive(SimDisc::dvd_plus_r());
        d.burn(&image(100, 0), &BurnOptions::default(), &Ctx::default()).unwrap();
        let h = &d.transport().history;
        let first_write = h.iter().position(|c| c[0] == op::WRITE_10 || c[0] == op::WRITE_12).unwrap();
        let lock = h.iter().position(|c| c[0] == op::PREVENT_ALLOW && c[4] == 1).unwrap();
        let unlock = h.iter().rposition(|c| c[0] == op::PREVENT_ALLOW && c[4] == 0).unwrap();
        assert!(lock < first_write && unlock > first_write);
        assert_eq!(h.iter().rposition(|c| c[0] == op::PREVENT_ALLOW), Some(unlock), "last tray command unlocks");
    }
}
