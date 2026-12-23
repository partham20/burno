//! M2: speed control, data extent, reading the disc with retries, hashing and verify.

use crate::cdb;
use crate::config::{family, Family};
use crate::drive::{Drive, SHORT_TIMEOUT};
use crate::error::MmcError;
use crate::job::{Ctx, Stage};
use crate::media::DiscStatus;
use crate::perf::one_x_kbps;
use crate::sense::SenseClass;
use crate::transport::{DataDir, ScsiTransport};
use md5::{Digest, Md5};
use sha2::Sha256;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::time::Duration;

pub const BLOCK: usize = 2048;
/// Read timeout per command (drives retry internally before reporting).
pub const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// Blocks per READ command upper bound (64 KiB).
pub const MAX_READ_BLOCKS: usize = 32;

#[derive(Debug, Clone)]
pub struct ReadOptions {
    /// Per-block retries after a chunk fails.
    pub retries: u8,
    /// Replace unreadable blocks with zeros and continue (else fail).
    pub skip_errors: bool,
    /// Read speed in x; `None` = drive maximum.
    pub speed_x: Option<f64>,
    /// Never treat unreadable blocks at the end of a CD range as TAO run-out (verify: every block
    /// in the range belongs to the image).
    pub strict_end: bool,
}

impl Default for ReadOptions {
    fn default() -> Self {
        Self { retries: 3, skip_errors: false, speed_x: None, strict_end: false }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadReport {
    pub start: u32,
    pub blocks: u64,
    /// Blocks that stayed unreadable (zero-filled).
    pub bad: Vec<u32>,
    /// Blocks dropped from the end (CD TAO run-out).
    pub trimmed: u32,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Digests {
    pub md5: [u8; 16],
    pub sha256: [u8; 32],
}

pub fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

impl std::fmt::Debug for Digests {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "md5 {} sha256 {}", hex(&self.md5), hex(&self.sha256))
    }
}

#[derive(Default, Clone)]
pub struct Hasher {
    md5: Md5,
    sha: Sha256,
}

impl Hasher {
    pub fn update(&mut self, b: &[u8]) {
        self.md5.update(b);
        self.sha.update(b);
    }
    pub fn finish(self) -> Digests {
        Digests { md5: self.md5.finalize().into(), sha256: self.sha.finalize().into() }
    }
}

/// Hash a byte stream (an image file).
pub fn hash_reader(r: &mut dyn Read, ctx: &Ctx, total_bytes: u64) -> Result<Digests, MmcError> {
    let mut h = Hasher::default();
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        ctx.check()?;
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        done += n as u64;
        ctx.progress(done / BLOCK as u64, total_bytes / BLOCK as u64, BLOCK);
    }
    Ok(h.finish())
}

pub(crate) fn is_media_error(e: &MmcError) -> bool {
    matches!(e.class(), Some(SenseClass::Media) | Some(SenseClass::Hardware) | Some(SenseClass::Aborted))
}

impl<T: ScsiTransport> Drive<T> {
    /// Set read/write speed. `None` = maximum. CD: SET CD SPEED; DVD/BD: SET STREAMING (falls back to SET CD SPEED).
    pub fn set_speed(&mut self, profile: u16, read_x: Option<f64>, write_x: Option<f64>) -> Result<(), MmcError> {
        let one = one_x_kbps(profile);
        let kbps = |x: Option<f64>| x.map(|x| (x * one).round() as u32).unwrap_or(0xFFFF);
        let (r, w) = (kbps(read_x), kbps(write_x));
        if family(profile) != Family::Cd {
            // The speed applies up to End LBA. READ CAPACITY covers only what is recorded (0 on a
            // blank write-once disc), so also count the free space of the invisible track.
            let recorded = self.read_capacity().map(|c| c.last_lba).unwrap_or(0);
            let free_end = self
                .read_track_info(crate::cdb::TrackAddr::Track(crate::cdb::INVISIBLE_TRACK))
                .ok()
                .and_then(|t| t.next_writable.map(|n| n.saturating_add(t.free_blocks).saturating_sub(1)))
                .unwrap_or(0);
            let end = recorded.max(free_end);
            let restore = read_x.is_none() && write_x.is_none();
            let mx = |v: u32| if v == 0xFFFF { 0x7FFF_FFFF / 1000 } else { v };
            let d = cdb::performance_descriptor(restore, false, end, mx(r), mx(w));
            match self.exec(&cdb::set_streaming(28), DataDir::Out(&d), SHORT_TIMEOUT) {
                Ok(_) => return Ok(()),
                Err(e) if e.class() == Some(SenseClass::IllegalRequest) => {
                    log::debug!(target: "burno", "SET STREAMING rejected ({e}), trying SET CD SPEED");
                }
                Err(e) => return Err(e),
            }
        }
        let c = |v: u32| v.min(0xFFFF) as u16;
        self.exec(&cdb::set_cd_speed(c(r), c(w)), DataDir::None, SHORT_TIMEOUT).map(|_| ())
    }

    /// READ(12) `n` blocks into `buf` (n * 2048 bytes).
    pub fn read_blocks(&mut self, lba: u32, n: u32, buf: &mut [u8]) -> Result<(), MmcError> {
        let len = n as usize * BLOCK;
        self.exec(&cdb::read12(lba, n, false), DataDir::In(&mut buf[..len]), READ_TIMEOUT)
            .map_err(|e| MmcError::At { lba, source: Box::new(e) })
            .map(|_| ())
    }

    /// The 2048-byte data area to image: first run of data tracks (CD) / recorded area (DVD/BD).
    /// Returns (start, end-exclusive).
    pub fn data_extent(&mut self) -> Result<(u32, u32), MmcError> {
        self.test_unit_ready()?;
        let di = self.read_disc_info()?;
        if di.status == DiscStatus::Empty {
            return Err(MmcError::Invalid("disc is blank".into()));
        }
        if di.status == DiscStatus::Other {
            let c = self.read_capacity()?;
            return Ok((0, c.blocks() as u32));
        }
        let mut start = None;
        let mut end = 0u32;
        let last = if di.status == DiscStatus::Finalized {
            di.last_track_last_session
        } else {
            // the last track of an appendable disc is the open/invisible one
            di.last_track_last_session.saturating_sub(1).max(1)
        };
        for n in di.first_track..=last {
            let t = self.read_track_info(cdb::TrackAddr::Track(n as u32))?;
            if t.track_mode & 4 == 0 || t.blank {
                if start.is_some() {
                    break;
                }
                continue;
            }
            let t_end = t.last_recorded.map(|l| l + 1).unwrap_or(t.start + t.size);
            start.get_or_insert(t.start);
            end = end.max(t_end);
        }
        match start {
            Some(s) if end > s => Ok((s, end)),
            _ => Err(MmcError::Invalid("no data track on this disc".into())),
        }
    }

    /// Read `[start, end)` and hand each chunk to `sink(lba, bytes)`. Retries, skip and CD run-out handling.
    pub fn read_range(
        &mut self,
        profile: u16,
        start: u32,
        end: u32,
        opts: &ReadOptions,
        ctx: &Ctx,
        mut sink: impl FnMut(u32, &[u8]) -> Result<(), MmcError>,
    ) -> Result<ReadReport, MmcError> {
        let per = (self.transport().max_transfer() / BLOCK).clamp(1, MAX_READ_BLOCKS) as u32;
        let mut buf = crate::buf::AlignedBuf::new(per as usize * BLOCK, self.transport().alignment());
        let mut rep = ReadReport { start, ..Default::default() };
        let total = (end - start) as u64;
        let mut end = end;
        let mut lba = start;
        while lba < end {
            ctx.check()?;
            let n = per.min(end - lba);
            let b = buf.as_mut_slice();
            match self.read_blocks(lba, n, b) {
                Ok(()) => sink(lba, &b[..n as usize * BLOCK])?,
                Err(e) if is_media_error(&e) => {
                    // slow path: block by block
                    for i in 0..n {
                        let l = lba + i;
                        let one = &mut buf.as_mut_slice()[..BLOCK];
                        let mut ok = false;
                        let mut last_err = None;
                        for _ in 0..=opts.retries {
                            ctx.check()?;
                            match self.read_blocks(l, 1, one) {
                                Ok(()) => {
                                    ok = true;
                                    break;
                                }
                                Err(e) if is_media_error(&e) => last_err = Some(e),
                                Err(e) => return Err(e),
                            }
                        }
                        if ok {
                            sink(l, one)?;
                            continue;
                        }
                        let e = last_err.unwrap();
                        // TAO data tracks end in 2 unreadable run-out blocks.
                        if !opts.strict_end && family(profile) == Family::Cd && end - l <= 2 {
                            ctx.warn(format!("LBA {l}..{end} unreadable at track end, treated as run-out"));
                            rep.trimmed = end - l;
                            end = l;
                            break;
                        }
                        if !opts.skip_errors {
                            return Err(e);
                        }
                        ctx.warn(format!("LBA {l} unreadable ({e}), zero-filled"));
                        one.fill(0);
                        sink(l, one)?;
                        rep.bad.push(l);
                    }
                }
                Err(e) => return Err(e),
            }
            lba += n.min(end.saturating_sub(lba));
            rep.blocks = (lba - start) as u64;
            ctx.progress(rep.blocks, total - rep.trimmed as u64, BLOCK);
        }
        Ok(rep)
    }

    /// Read the data extent of the loaded disc into `out` (ISO image). Returns report and digests.
    pub fn read_to_image(
        &mut self,
        out: &mut dyn Write,
        opts: &ReadOptions,
        ctx: &Ctx,
    ) -> Result<(ReadReport, Digests), MmcError> {
        ctx.stage(Stage::Preparing);
        let profile = self.current_profile()?;
        let (start, end) = self.data_extent()?;
        if let Err(e) = self.set_speed(profile, opts.speed_x, None) {
            ctx.warn(format!("speed not set: {e}"));
        }
        ctx.info(format!("reading LBA {start}..{end} ({} blocks)", end - start));
        ctx.stage(Stage::Reading);
        let mut h = Hasher::default();
        let rep = self.read_range(profile, start, end, opts, ctx, |_, b| {
            h.update(b);
            out.write_all(b).map_err(MmcError::Io)
        })?;
        out.flush()?;
        Ok((rep, h.finish()))
    }

    /// Hash the disc's data extent.
    pub fn hash_disc(&mut self, opts: &ReadOptions, ctx: &Ctx) -> Result<(ReadReport, Digests), MmcError> {
        self.read_to_image(&mut std::io::sink(), opts, ctx)
    }

    /// Compare `src` (image bytes) with the disc starting at `start`. A short final block is zero-padded.
    /// Stops at the first mismatch. Returns digests of the disc data read.
    pub fn verify(&mut self, src: &mut dyn Read, start: u32, bytes: u64, ctx: &Ctx) -> Result<Digests, MmcError> {
        ctx.stage(Stage::Verifying);
        let profile = self.current_profile()?;
        let blocks = bytes.div_ceil(BLOCK as u64) as u32;
        let mut h = Hasher::default();
        let mut want = vec![0u8; MAX_READ_BLOCKS * BLOCK];
        let mut left = bytes;
        let opts = ReadOptions { skip_errors: false, strict_end: true, ..Default::default() };
        self.read_range(profile, start, start + blocks, &opts, ctx, |lba, got| {
            let w = &mut want[..got.len()];
            let n = (left.min(got.len() as u64)) as usize;
            src.read_exact(&mut w[..n])?;
            w[n..].fill(0);
            left -= n as u64;
            if w != got {
                let i = w.iter().zip(got).position(|(a, b)| a != b).unwrap_or(0);
                return Err(MmcError::Mismatch { lba: lba + (i / BLOCK) as u32 });
            }
            h.update(&got[..n]);
            Ok(())
        })?;
        if left != 0 {
            return Err(MmcError::Invalid(format!("verify read {} bytes less than the image", left)));
        }
        Ok(h.finish())
    }
}

impl<T: ScsiTransport> Drive<T> {
    /// Start of the last closed data session of an appendable disc (for multisession import).
    /// `None` for a blank disc or one with no data session yet.
    pub fn last_session_start(&mut self) -> Result<Option<u32>, MmcError> {
        self.test_unit_ready()?;
        let di = self.read_disc_info()?;
        if di.status != DiscStatus::Appendable {
            return Ok(None);
        }
        let last = if di.last_session_state == crate::media::SessionState::Empty {
            di.sessions.saturating_sub(1)
        } else {
            di.sessions
        };
        if last == 0 {
            return Ok(None);
        }
        let mut start = None;
        for n in di.first_track..=di.last_track_last_session {
            let t = self.read_track_info(cdb::TrackAddr::Track(n as u32))?;
            if t.session == last && !t.blank && t.track_mode & 4 != 0 {
                start = Some(start.map_or(t.start, |s: u32| s.min(t.start)));
            }
        }
        Ok(start)
    }

    /// Next writable address of the open track (the next session's start on write-once media).
    pub fn next_writable(&mut self) -> Result<Option<u32>, MmcError> {
        Ok(self.read_track_info(cdb::TrackAddr::Track(cdb::INVISIBLE_TRACK))?.next_writable)
    }

    /// `Read + Seek` over the disc's 2048-byte sectors (absolute LBAs), for file-system readers.
    pub fn reader(&mut self) -> DiscReader<'_, T> {
        DiscReader { d: self, pos: 0, cache: None }
    }
}

/// Byte-addressed reader over a disc; reads 16 sectors at a time.
pub struct DiscReader<'a, T: ScsiTransport> {
    d: &'a mut Drive<T>,
    pos: u64,
    cache: Option<(u32, Vec<u8>)>,
}

const CHUNK: u32 = 16;

impl<T: ScsiTransport> std::io::Read for DiscReader<'_, T> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let lba = (self.pos / BLOCK as u64) as u32;
        let first = lba - lba % CHUNK;
        if self.cache.as_ref().is_none_or(|c| c.0 != first) {
            let mut v = vec![0u8; CHUNK as usize * BLOCK];
            // Near the end of a session fewer sectors may be readable: fall back to one at a time.
            if self.d.read_blocks(first, CHUNK, &mut v).is_err() {
                v.clear();
                for l in first..first + CHUNK {
                    let mut s = vec![0u8; BLOCK];
                    match self.d.read_blocks(l, 1, &mut s) {
                        Ok(()) => v.extend_from_slice(&s),
                        Err(e) if l <= lba => return Err(std::io::Error::other(e.to_string())),
                        Err(_) => break,
                    }
                }
            }
            self.cache = Some((first, v));
        }
        let c = &self.cache.as_ref().unwrap().1;
        let off = (self.pos - first as u64 * BLOCK as u64) as usize;
        if off >= c.len() {
            return Ok(0);
        }
        let n = (c.len() - off).min(buf.len());
        buf[..n].copy_from_slice(&c[off..off + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl<T: ScsiTransport> std::io::Seek for DiscReader<'_, T> {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.pos = match to {
            std::io::SeekFrom::Start(p) => p,
            std::io::SeekFrom::Current(d) => self.pos.checked_add_signed(d).ok_or(std::io::ErrorKind::InvalidInput)?,
            std::io::SeekFrom::End(_) => return Err(std::io::ErrorKind::Unsupported.into()),
        };
        Ok(self.pos)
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

    #[test]
    fn read_cd_track1_to_image() {
        let mut d = drive(SimDisc::cd_rom());
        let mut out = Vec::new();
        let (r, dg) = d.read_to_image(&mut out, &ReadOptions::default(), &Ctx::default()).unwrap();
        assert_eq!((r.start, r.blocks), (0, 20_000));
        assert_eq!(out.len(), 20_000 * BLOCK);
        assert_eq!(&out[BLOCK * 7..BLOCK * 7 + 4], &7u32.to_be_bytes());
        let mut h = Hasher::default();
        h.update(&out);
        assert_eq!(h.finish(), dg);
        // speed restored to max on CD via SET CD SPEED
        assert!(d.transport().history.iter().any(|c| c[0] == 0xBB && c[2..4] == [0xFF, 0xFF]));
    }

    #[test]
    fn speed_dvd_uses_set_streaming() {
        let mut d = drive(SimDisc::dvd_rom(1000));
        d.set_speed(0x10, Some(8.0), None).unwrap();
        assert_eq!(d.transport().read_kbps, 11_080);
        assert!(d.transport().history.iter().any(|c| c[0] == 0xB6));
        d.set_speed(0x08, Some(24.0), None).unwrap();
        assert_eq!(d.transport().read_kbps, 4234);
    }

    #[test]
    fn retries_recover_and_skip() {
        let mut disc = SimDisc::dvd_rom(100);
        disc.bad.insert(40, 2); // recovers on 3rd attempt
        disc.bad.insert(70, 255); // never
        let mut d = drive(disc.clone());
        let e = d.read_to_image(&mut Vec::new(), &ReadOptions::default(), &Ctx::default()).unwrap_err();
        assert!(matches!(e, MmcError::At { lba: 70, .. }), "{e}");
        let mut d = drive(disc);
        let mut out = Vec::new();
        let (ctx, rx) = Ctx::channel();
        let o = ReadOptions { skip_errors: true, ..Default::default() };
        let (r, _) = d.read_to_image(&mut out, &o, &ctx).unwrap();
        assert_eq!(r.bad, vec![70]);
        assert_eq!(&out[40 * BLOCK..40 * BLOCK + 4], &40u32.to_be_bytes());
        assert!(out[70 * BLOCK..71 * BLOCK].iter().all(|&b| b == 0));
        assert!(rx.try_iter().any(|e| matches!(e, crate::job::Event::Warn(_))));
    }

    #[test]
    fn cd_runout_trimmed() {
        let mut disc = SimDisc::cd_rom();
        disc.bad.insert(19_998, 255);
        disc.bad.insert(19_999, 255);
        let mut d = drive(disc);
        let mut out = Vec::new();
        let (r, _) = d.read_to_image(&mut out, &ReadOptions::default(), &Ctx::default()).unwrap();
        assert_eq!((r.blocks, r.trimmed), (19_998, 2));
        assert_eq!(out.len(), 19_998 * BLOCK);
    }

    #[test]
    fn verify_matches_and_mismatches() {
        let mut d = drive(SimDisc::dvd_rom(50));
        let mut img = Vec::new();
        d.read_to_image(&mut img, &ReadOptions::default(), &Ctx::default()).unwrap();
        let dg = d.verify(&mut &img[..], 0, img.len() as u64, &Ctx::default()).unwrap();
        let mut h = Hasher::default();
        h.update(&img);
        assert_eq!(dg, h.finish());
        // short tail: image of 10.5 blocks still verifies against zero padding? (disc has pattern, so mismatch)
        img[33 * BLOCK + 5] ^= 1;
        let e = d.verify(&mut &img[..], 0, img.len() as u64, &Ctx::default()).unwrap_err();
        assert!(matches!(e, MmcError::Mismatch { lba: 33 }));
    }

    #[test]
    fn blank_and_cancel() {
        let mut d = drive(SimDisc::dvd_plus_r());
        assert!(matches!(d.data_extent(), Err(MmcError::Invalid(_))));
        let mut d = drive(SimDisc::dvd_rom(5000));
        let ctx = Ctx::default();
        ctx.cancel.cancel();
        assert!(matches!(d.read_to_image(&mut Vec::new(), &ReadOptions::default(), &ctx), Err(MmcError::Cancelled)));
    }

    #[test]
    fn verify_fails_on_unreadable_cd_tail() {
        // Read-back must not treat the image's last blocks as TAO run-out and pass.
        let mut d = drive(SimDisc::cd_rom());
        let mut img = vec![0u8; 10 * BLOCK];
        d.read_blocks(19_990, 10, &mut img).unwrap();
        d.verify(&mut &img[..], 19_990, img.len() as u64, &Ctx::default()).unwrap();
        d.transport_mut().disc.as_mut().unwrap().bad.insert(19_999, 255);
        let e = d.verify(&mut &img[..], 19_990, img.len() as u64, &Ctx::default()).unwrap_err();
        assert!(matches!(e, MmcError::At { lba: 19_999, .. }), "{e}");
    }

    #[test]
    fn write_speed_covers_blank_disc() {
        // A blank write-once disc has no recorded capacity; End LBA must reach the free space's end.
        let mut d = drive(SimDisc::dvd_plus_r());
        d.set_speed(0x1B, None, Some(4.0)).unwrap();
        let c = d.transport().history.iter().rposition(|c| c[0] == crate::cdb::op::SET_STREAMING);
        assert!(c.is_some());
        let free = d.read_track_info(crate::cdb::TrackAddr::Track(crate::cdb::INVISIBLE_TRACK)).unwrap().free_blocks;
        assert_eq!(d.transport().last_streaming_end, Some(free - 1));
    }
}
