//! CD images that keep the track layout: BIN/CUE (write; read is in `burno-audio`), CloneCD
//! CCD/IMG/SUB, Alcohol MDS/MDF, Nero NRG (v1 and v2 read, v2 write), and plain ISO.
//!
//! Every format maps to one model: a [`CdDisc`] (tracks, indexes, flags, ISRC, MCN, CD-Text)
//! plus [`Extent`]s saying where each sector is stored. [`RawReader`] turns any LBA into a full
//! 2352-byte sector (+ 96-byte P-W in CloneCD linear layout) whatever the file stores, and
//! [`ImageWriter`] writes such a stream back out in any format. Sectors an image does not store
//! (track 1 lead-in gap, MDS pregaps) read as silence or as zero-filled data sectors.
//!
//! Byte layouts follow the structures documented by libmirage (CDEmu). They are not checked
//! against files written by Nero, Alcohol or CloneCD themselves.

use burno_core::burn::Source;
use burno_core::cdburn::{CdLayout, CdTrack, TrackKind};
use burno_core::cdtext::CdText;
use burno_core::rip::{CdDisc, CdTrackRead};
use burno_core::sector::{self, RAW, SUB};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn bad(m: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Cue,
    Ccd,
    Mds,
    Nrg,
    Iso,
}

impl Format {
    pub fn from_path(p: &Path) -> Option<Self> {
        match p.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "cue" => Some(Format::Cue),
            "ccd" => Some(Format::Ccd),
            "mds" => Some(Format::Mds),
            "nrg" => Some(Format::Nrg),
            "iso" => Some(Format::Iso),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Format::Cue => "BIN/CUE",
            Format::Ccd => "CloneCD",
            Format::Mds => "MDS/MDF",
            Format::Nrg => "NRG",
            Format::Iso => "ISO",
        }
    }
    /// Whether the format can carry sub-channel data.
    pub fn sub(self) -> bool {
        !matches!(self, Format::Iso)
    }
}

/// How the main channel of a stored sector looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Main {
    /// Full 2352 bytes (sync, header, EDC/ECC for data).
    Raw,
    /// User data only: 2048 (Mode 1 / Mode 2 Form 1) or 2336 (Mode 2).
    Cooked(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubData {
    None,
    /// 96 raw interleaved P-W bytes right after the main data of each sector.
    Interleaved,
    /// Separate file, 96 bytes per sector in CloneCD linear layout (P first), sector `first` at `offset`.
    Linear {
        file: PathBuf,
        offset: u64,
    },
}

/// A run of stored sectors: LBA `first + i` is at `offset + i * stride` in `file`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extent {
    pub file: PathBuf,
    pub offset: u64,
    pub first: i64,
    pub count: u32,
    pub stride: usize,
    pub main: Main,
    pub sub: SubData,
}

impl Extent {
    fn has(&self, lba: i64) -> bool {
        lba >= self.first && lba < self.first + self.count as i64
    }
    fn main_len(&self) -> usize {
        match self.main {
            Main::Raw => RAW,
            Main::Cooked(n) => n,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DiscImage {
    /// First session only; later sessions are reported in `warnings`.
    pub disc: CdDisc,
    pub extents: Vec<Extent>,
    pub warnings: Vec<String>,
}

impl DiscImage {
    /// Open a CCD, MDS, NRG or ISO image (CUE sheets are parsed by `burno-audio`).
    pub fn open(path: &Path) -> io::Result<Self> {
        match Format::from_path(path) {
            Some(Format::Ccd) => ccd::read(path),
            Some(Format::Mds) => mds::read(path),
            Some(Format::Nrg) => nrg::read(path),
            Some(Format::Iso) => iso(path),
            Some(Format::Cue) => Err(bad("CUE sheets are opened through burno-audio")),
            None => Err(bad(format!("{}: unknown image type (cue, ccd, mds, nrg, iso)", path.display()))),
        }
    }
    /// Every stored sector carries sub-channel data.
    pub fn has_sub(&self) -> bool {
        !self.extents.is_empty() && self.extents.iter().all(|e| e.sub != SubData::None)
    }
    /// End of the first session (the image's sectors are LBA 0..end).
    pub fn end(&self) -> u32 {
        self.disc.first_session_end()
    }
    fn track_at(&self, lba: i64) -> Option<&CdTrackRead> {
        let t = &self.disc.tracks;
        t.iter().rev().find(|t| t.index0.unwrap_or(t.start) as i64 <= lba).or(t.first())
    }
    /// Basic sanity checks: tracks ascending, stored sectors inside their files.
    pub fn check(&self) -> io::Result<()> {
        if self.disc.tracks.is_empty() {
            return Err(bad("image has no tracks"));
        }
        for w in self.disc.tracks.windows(2) {
            if w[1].start <= w[0].start {
                return Err(bad(format!("track {} starts before track {}", w[1].number, w[0].number)));
            }
        }
        for e in &self.extents {
            let need = e.offset + e.count as u64 * e.stride as u64;
            let have = std::fs::metadata(&e.file)?.len();
            if have < need {
                return Err(bad(format!("{} is {have} bytes, the layout needs {need}", e.file.display())));
            }
            if let SubData::Linear { file, offset } = &e.sub {
                let need = offset + e.count as u64 * SUB as u64;
                let have = std::fs::metadata(file)?.len();
                if have < need {
                    return Err(bad(format!("{} is {have} bytes, the layout needs {need}", file.display())));
                }
            }
        }
        Ok(())
    }

    /// Burnable layout of the first session (sub-channel data is not written: no RAW mode).
    pub fn layout(self: &Arc<Self>) -> io::Result<CdLayout> {
        let d = &self.disc;
        let mut out = CdLayout { mcn: d.mcn.clone(), cd_text: d.cd_text.clone(), ..Default::default() };
        for (i, t) in d.tracks.iter().enumerate() {
            let kind = match (t.audio, t.mode) {
                (true, _) => TrackKind::Audio,
                (false, 2) => TrackKind::Mode2,
                _ => TrackKind::Mode1,
            };
            let pre = if i == 0 { 0 } else { t.start - t.index0.unwrap_or(t.start) };
            let src =
                TrackSrc { img: self.clone(), from: t.start as i64 - pre as i64, count: (pre + t.length) as u64, kind };
            let mut ct = CdTrack::new(kind, Box::new(src));
            ct.pregap = pre;
            ct.pregap_in_source = pre;
            ct.isrc = t.isrc.clone();
            ct.copy = t.copy;
            ct.pre_emphasis = t.pre_emphasis;
            ct.four_channel = t.four_channel;
            out.tracks.push(ct);
        }
        Ok(out)
    }

    pub fn reader(self: &Arc<Self>) -> RawReader {
        RawReader { img: self.clone(), open: Vec::new() }
    }
}

fn iso(path: &Path) -> io::Result<DiscImage> {
    let len = std::fs::metadata(path)?.len();
    if len == 0 || len % 2048 != 0 {
        return Err(bad(format!("{}: size is not a multiple of 2048", path.display())));
    }
    let n = (len / 2048) as u32;
    Ok(DiscImage {
        disc: CdDisc {
            tracks: vec![CdTrackRead {
                number: 1,
                session: 1,
                start: 0,
                length: n,
                audio: false,
                mode: 1,
                index0: None,
                isrc: None,
                copy: false,
                pre_emphasis: false,
                four_channel: false,
            }],
            lead_out: n,
            mcn: None,
            cd_text: None,
        },
        extents: vec![Extent {
            file: path.to_path_buf(),
            offset: 0,
            first: 0,
            count: n,
            stride: 2048,
            main: Main::Cooked(2048),
            sub: SubData::None,
        }],
        warnings: Vec::new(),
    })
}

/// Reads full sectors from a [`DiscImage`].
pub struct RawReader {
    img: Arc<DiscImage>,
    open: Vec<(PathBuf, BufReader<File>, u64)>,
}

impl RawReader {
    fn read_at(&mut self, path: &Path, pos: u64, buf: &mut [u8]) -> io::Result<()> {
        let i = match self.open.iter().position(|o| o.0 == path) {
            Some(i) => i,
            None => {
                self.open.push((path.to_path_buf(), BufReader::with_capacity(1 << 20, File::open(path)?), 0));
                self.open.len() - 1
            }
        };
        let (_, r, cur) = &mut self.open[i];
        if *cur != pos {
            r.seek(SeekFrom::Start(pos))?;
        }
        r.read_exact(buf)?;
        *cur = pos + buf.len() as u64;
        Ok(())
    }

    /// Full 2352-byte sector at `lba` and its P-W sub-channel (linear layout) when stored.
    pub fn read(&mut self, lba: i64) -> io::Result<([u8; RAW], Option<[u8; SUB]>)> {
        let img = self.img.clone();
        let t = img.track_at(lba).ok_or_else(|| bad("image has no tracks"))?;
        let (audio, mode) = (t.audio, t.mode);
        let Some(e) = img.extents.iter().find(|e| e.has(lba)) else {
            // not stored: silence or an empty data sector
            let s = match (audio, mode) {
                (true, _) => [0u8; RAW],
                (false, 2) => sector::mode2(lba as i32, &[0u8; 2336]),
                _ => sector::mode1(lba as i32, &[0u8; 2048]),
            };
            return Ok((s, None));
        };
        let pos = e.offset + (lba - e.first) as u64 * e.stride as u64;
        let ml = e.main_len();
        let inline = e.sub == SubData::Interleaved;
        let mut buf = vec![0u8; ml + if inline { SUB } else { 0 }];
        self.read_at(&e.file, pos, &mut buf)?;
        let raw = match e.main {
            Main::Raw => buf[..RAW].try_into().unwrap(),
            Main::Cooked(2048) if !audio && mode == 2 => {
                // Mode 2 Form 1 user data: subheader + data, EDC/ECC left zero
                let mut d = [0u8; 2336];
                d[..8].copy_from_slice(&[0, 0, 8, 0, 0, 0, 8, 0]);
                d[8..8 + 2048].copy_from_slice(&buf[..2048]);
                sector::mode2(lba as i32, &d)
            }
            Main::Cooked(2048) if !audio => sector::mode1(lba as i32, &buf[..2048]),
            Main::Cooked(2336) if !audio => sector::mode2(lba as i32, &buf[..2336]),
            Main::Cooked(n) => return Err(bad(format!("{n}-byte sectors in an audio track"))),
        };
        let sub = match &e.sub {
            SubData::None => None,
            SubData::Interleaved => Some(sector::deinterleave(&buf[ml..])),
            SubData::Linear { file, offset } => {
                let mut s = [0u8; SUB];
                let f = file.clone();
                self.read_at(&f, offset + (lba - e.first) as u64 * SUB as u64, &mut s)?;
                Some(s)
            }
        };
        Ok((raw, sub))
    }
}

/// One track's blocks (pregap + data) in the burn engine's block size.
struct TrackSrc {
    img: Arc<DiscImage>,
    from: i64,
    count: u64,
    kind: TrackKind,
}

impl Source for TrackSrc {
    fn len_bytes(&self) -> u64 {
        self.count * self.kind.block() as u64
    }
    fn open(&self) -> io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(TrackRead {
            r: self.img.reader(),
            lba: self.from,
            left: self.count,
            kind: self.kind,
            buf: Vec::new(),
            pos: 0,
        }))
    }
}

struct TrackRead {
    r: RawReader,
    lba: i64,
    left: u64,
    kind: TrackKind,
    buf: Vec<u8>,
    pos: usize,
}

impl Read for TrackRead {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.buf.len() {
            if self.left == 0 {
                return Ok(0);
            }
            let (s, _) = self.r.read(self.lba)?;
            self.buf = match self.kind {
                TrackKind::Audio => s.to_vec(),
                TrackKind::Mode1 => s[16..16 + 2048].to_vec(),
                TrackKind::Mode2 => s[16..RAW].to_vec(),
            };
            self.pos = 0;
            self.lba += 1;
            self.left -= 1;
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

// ---------------------------------------------------------------------------------------------
// helpers

/// Q CONTROL nibble of a track: data 4, copy permitted 2, pre-emphasis 1, four channels 8.
pub fn ctl(t: &CdTrackRead) -> u8 {
    (if t.audio { 0 } else { 4 }) | (t.copy as u8) << 1 | t.pre_emphasis as u8 | (t.four_channel as u8) << 3
}

fn set_ctl(t: &mut CdTrackRead, c: u8) {
    t.copy = c & 2 != 0;
    t.pre_emphasis = t.audio && c & 1 != 0;
    t.four_channel = t.audio && c & 8 != 0;
}

/// LBA → (M, S, F) of the absolute time (LBA + 150), binary.
pub fn msf(lba: i64) -> (u8, u8, u8) {
    let a = (lba + 150).max(0) as u32;
    ((a / 4500) as u8, (a / 75 % 60) as u8, (a % 75) as u8)
}

fn bcd(v: u8) -> u8 {
    ((v / 10) << 4) | (v % 10)
}

fn unbcd(v: u8) -> u8 {
    (v >> 4) * 10 + (v & 15)
}

/// Fill each track's `length` from the next track's pregap start (or `lead_out`).
fn lengths(tracks: &mut [CdTrackRead], lead_out: u32) {
    for i in 0..tracks.len() {
        let end = tracks.get(i + 1).map(|n| n.index0.unwrap_or(n.start)).unwrap_or(lead_out);
        tracks[i].length = end.saturating_sub(tracks[i].start);
    }
}

fn track(number: u8, start: u32, audio: bool, mode: u8) -> CdTrackRead {
    CdTrackRead {
        number,
        session: 1,
        start,
        length: 0,
        audio,
        mode: if audio { 0 } else { mode },
        index0: None,
        isrc: None,
        copy: false,
        pre_emphasis: false,
        four_channel: false,
    }
}

fn disc_type(d: &CdDisc) -> u8 {
    if d.tracks.iter().any(|t| !t.audio && t.mode == 2) {
        0x20
    } else {
        0
    }
}

fn first_session(d: &CdDisc) -> Vec<&CdTrackRead> {
    let s0 = d.tracks.first().map(|t| t.session).unwrap_or(1);
    d.tracks.iter().filter(|t| t.session == s0).collect()
}

pub fn fmt_msf(b: u32) -> String {
    format!("{:02}:{:02}:{:02}", b / 4500, b / 75 % 60, b % 75)
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "'"))
}

/// CUE sheet for a single-file BIN of the first session of `disc` (LBA 0 = file start),
/// with CATALOG, ISRC, FLAGS, INDEX 00/01 and CD-Text TITLE/PERFORMER.
pub fn write_cue(disc: &CdDisc, bin: &str) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    if let Some(m) = &disc.mcn {
        let _ = writeln!(s, "CATALOG {m}");
    }
    if let Some(p) = disc.performer(0) {
        let _ = writeln!(s, "PERFORMER {}", quote(p));
    }
    if let Some(t) = disc.title(0) {
        let _ = writeln!(s, "TITLE {}", quote(t));
    }
    let _ = writeln!(s, "FILE {} BINARY", quote(bin));
    for t in first_session(disc) {
        let kind = match (t.audio, t.mode) {
            (true, _) => "AUDIO",
            (false, 2) => "MODE2/2352",
            _ => "MODE1/2352",
        };
        let _ = writeln!(s, "  TRACK {:02} {kind}", t.number);
        let mut flags = Vec::new();
        if t.copy {
            flags.push("DCP");
        }
        if t.pre_emphasis {
            flags.push("PRE");
        }
        if t.four_channel {
            flags.push("4CH");
        }
        if !flags.is_empty() {
            let _ = writeln!(s, "    FLAGS {}", flags.join(" "));
        }
        if let Some(i) = &t.isrc {
            let _ = writeln!(s, "    ISRC {i}");
        }
        if let Some(x) = disc.title(t.number) {
            let _ = writeln!(s, "    TITLE {}", quote(x));
        }
        if let Some(x) = disc.performer(t.number) {
            let _ = writeln!(s, "    PERFORMER {}", quote(x));
        }
        if let Some(i0) = t.index0 {
            let _ = writeln!(s, "    INDEX 00 {}", fmt_msf(i0));
        }
        let _ = writeln!(s, "    INDEX 01 {}", fmt_msf(t.start));
    }
    s
}

// ---------------------------------------------------------------------------------------------
// writer

/// Writes LBA 0..end of a CD (raw 2352 + optional linear P-W per sector, in order) as an image.
pub struct ImageWriter {
    fmt: Format,
    path: PathBuf,
    data_path: PathBuf,
    data: BufWriter<File>,
    sub_path: Option<PathBuf>,
    sub_file: Option<BufWriter<File>>,
    inline_sub: bool,
    sub: bool,
    lba: u32,
    iso: Option<(u32, u32)>,
}

impl ImageWriter {
    /// `path` is the descriptor (.cue/.ccd/.mds), the single file (.nrg/.iso).
    pub fn create(path: &Path, fmt: Format, disc: &CdDisc, sub: bool) -> io::Result<Self> {
        let tracks = first_session(disc);
        if tracks.is_empty() {
            return Err(bad("disc has no tracks"));
        }
        let sub = sub && fmt.sub();
        let iso = if fmt == Format::Iso {
            let t = tracks[0];
            if t.audio {
                return Err(bad("an ISO holds one data track; this disc starts with audio (use cue, ccd, mds or nrg)"));
            }
            Some((t.start, t.end()))
        } else {
            None
        };
        let data_path = match fmt {
            Format::Cue => path.with_extension("bin"),
            Format::Ccd => path.with_extension("img"),
            Format::Mds => path.with_extension("mdf"),
            Format::Nrg | Format::Iso => path.to_path_buf(),
        };
        let sub_path = match fmt {
            Format::Cue | Format::Ccd if sub => Some(path.with_extension("sub")),
            _ => None,
        };
        Ok(ImageWriter {
            fmt,
            path: path.to_path_buf(),
            data: BufWriter::with_capacity(1 << 20, File::create(&data_path)?),
            data_path,
            sub_file: match &sub_path {
                Some(p) => Some(BufWriter::new(File::create(p)?)),
                None => None,
            },
            sub_path,
            inline_sub: sub && matches!(fmt, Format::Mds | Format::Nrg),
            sub,
            lba: 0,
            iso,
        })
    }

    /// Next sector (LBA 0, 1, …). `sub` in CloneCD linear layout; missing sub-channel is written as zeros.
    pub fn write(&mut self, raw: &[u8], sub: Option<&[u8]>) -> io::Result<()> {
        let lba = self.lba;
        self.lba += 1;
        if let Some((a, b)) = self.iso {
            if lba >= a && lba < b {
                let d = match raw[15] & 3 {
                    2 => &raw[24..24 + 2048],
                    _ => &raw[16..16 + 2048],
                };
                self.data.write_all(d)?;
            }
            return Ok(());
        }
        self.data.write_all(&raw[..RAW])?;
        if self.sub {
            let z = [0u8; SUB];
            let s = sub.unwrap_or(&z);
            if self.inline_sub {
                self.data.write_all(&sector::interleave_pw(s))?;
            } else if let Some(w) = self.sub_file.as_mut() {
                w.write_all(&s[..SUB])?;
            }
        }
        Ok(())
    }

    /// Write the descriptor / chunks. Returns the files written.
    pub fn finish(mut self, disc: &CdDisc) -> io::Result<Vec<PathBuf>> {
        let stride = (RAW + if self.inline_sub { SUB } else { 0 }) as u64;
        let mut files = vec![self.data_path.clone()];
        match self.fmt {
            Format::Iso => {}
            Format::Cue => {
                let name = self.data_path.file_name().unwrap().to_string_lossy().into_owned();
                std::fs::write(&self.path, write_cue(disc, &name))?;
            }
            Format::Ccd => std::fs::write(&self.path, ccd::text(disc))?,
            Format::Mds => {
                let name = self.data_path.file_name().unwrap().to_string_lossy().into_owned();
                std::fs::write(&self.path, mds::bytes(disc, &name, self.sub, self.lba))?;
            }
            Format::Nrg => {
                let at = self.lba as u64 * stride;
                let chunks = nrg::chunks(disc, self.sub, stride)?;
                self.data.write_all(&chunks)?;
                self.data.write_all(b"NER5")?;
                self.data.write_all(&at.to_be_bytes())?;
            }
        }
        self.data.flush()?;
        if let Some(mut w) = self.sub_file.take() {
            w.flush()?;
        }
        if self.path != self.data_path {
            files.insert(0, self.path.clone());
        }
        files.extend(self.sub_path.clone());
        Ok(files)
    }

    /// Remove what was written so far (after an error).
    pub fn discard(self) {
        let ImageWriter { path, data_path, sub_path, data, sub_file, .. } = self;
        drop(data);
        drop(sub_file);
        for p in [Some(path), Some(data_path), sub_path].into_iter().flatten() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Copy LBA 0..end of `img` into `out` as `fmt`. `progress(done, total)` is called every 1000 sectors.
pub fn convert(
    img: &Arc<DiscImage>,
    out: &Path,
    fmt: Format,
    sub: bool,
    mut progress: impl FnMut(u64, u64),
) -> io::Result<Vec<PathBuf>> {
    img.check()?;
    let end = img.end();
    let mut w = ImageWriter::create(out, fmt, &img.disc, sub && img.has_sub())?;
    let mut r = img.reader();
    let res = (|| {
        for lba in 0..end {
            let (s, q) = r.read(lba as i64)?;
            w.write(&s, q.as_ref().map(|q| &q[..]))?;
            if lba % 1000 == 0 {
                progress(lba as u64, end as u64);
            }
        }
        Ok::<_, io::Error>(())
    })();
    match res {
        Ok(()) => w.finish(&img.disc),
        Err(e) => {
            w.discard();
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// CloneCD

pub mod ccd {
    use super::*;
    use std::collections::BTreeMap;
    use std::fmt::Write as _;

    /// CCD text (CloneCD version 3) for an IMG holding LBA 0..end and a linear .sub.
    pub fn text(disc: &CdDisc) -> String {
        let tracks = first_session(disc);
        let end = disc.first_session_end();
        let mut s = String::new();
        let packs = disc.cd_text.as_ref().map(|c| c.encode(tracks.last().unwrap().number)).unwrap_or_default();
        let _ = writeln!(s, "[CloneCD]\r\nVersion=3\r\n[Disc]\r\nTocEntries={}\r\nSessions=1", tracks.len() + 3);
        let _ = writeln!(s, "DataTracksScrambled=0\r\nCDTextLength={}", packs.len() * 18);
        if let Some(m) = &disc.mcn {
            let _ = writeln!(s, "CATALOG={m}");
        }
        let _ = writeln!(s, "[Session 1]\r\nPreGapMode={}\r\nPreGapSubC=0", tracks[0].mode);
        let mut n = 0;
        let mut entry = |s: &mut String, point: u8, c: u8, (pm, ps, pf): (u8, u8, u8), plba: i64| {
            let _ = write!(
                s,
                "[Entry {n}]\r\nSession=1\r\nPoint=0x{point:02x}\r\nADR=0x01\r\nControl=0x{c:02x}\r\nTrackNo=0\r\n\
                 AMin=0\r\nASec=0\r\nAFrame=0\r\nALBA=-150\r\nZero=0\r\nPMin={pm}\r\nPSec={ps}\r\nPFrame={pf}\r\nPLBA={plba}\r\n"
            );
            n += 1;
        };
        let (f, l) = (tracks[0], *tracks.last().unwrap());
        let p = |m: u8, s: u8| (m as i64 * 60 + s as i64) * 75 - 150;
        entry(&mut s, 0xA0, ctl(f), (f.number, disc_type(disc), 0), p(f.number, disc_type(disc)));
        entry(&mut s, 0xA1, ctl(l), (l.number, 0, 0), p(l.number, 0));
        entry(&mut s, 0xA2, ctl(l), msf(end as i64), end as i64);
        for t in &tracks {
            entry(&mut s, t.number, ctl(t), msf(t.start as i64), t.start as i64);
        }
        if !packs.is_empty() {
            let _ = writeln!(s, "[CDText]\r\nEntries={}", packs.len());
            for (i, p) in packs.iter().enumerate() {
                let hex: Vec<String> = p.iter().map(|b| format!("{b:02x}")).collect();
                let _ = writeln!(s, "Entry {i}={}", hex.join(" "));
            }
        }
        for t in &tracks {
            let _ = writeln!(s, "[TRACK {}]\r\nMODE={}", t.number, t.mode);
            if let Some(i) = &t.isrc {
                let _ = writeln!(s, "ISRC={i}");
            }
            if let Some(i0) = t.index0 {
                let _ = writeln!(s, "INDEX 0={i0}");
            }
            let _ = writeln!(s, "INDEX 1={}", t.start);
        }
        s
    }

    fn num(v: &str) -> Option<i64> {
        let v = v.trim();
        match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
            Some(h) => i64::from_str_radix(h, 16).ok(),
            None => v.parse().ok(),
        }
    }

    pub fn read(path: &Path) -> io::Result<DiscImage> {
        let raw = std::fs::read(path)?;
        let text: String = raw.iter().map(|&b| b as char).collect();
        let mut sec: Vec<(String, BTreeMap<String, String>)> = Vec::new();
        for line in text.lines() {
            let l = line.trim();
            if l.starts_with('[') && l.ends_with(']') {
                sec.push((l[1..l.len() - 1].trim().to_ascii_uppercase(), BTreeMap::new()));
            } else if let (Some((k, v)), Some(s)) = (l.split_once('='), sec.last_mut()) {
                s.1.insert(k.trim().to_ascii_uppercase(), v.trim().to_string());
            }
        }
        let get = |m: &BTreeMap<String, String>, k: &str| m.get(k).and_then(|v| num(v));
        if !sec.iter().any(|s| s.0 == "CLONECD") {
            return Err(bad(format!("{}: no [CloneCD] section", path.display())));
        }
        let mut warnings = Vec::new();
        let disc = sec.iter().find(|s| s.0 == "DISC").map(|s| s.1.clone()).unwrap_or_default();
        if get(&disc, "DATATRACKSSCRAMBLED").unwrap_or(0) != 0 {
            return Err(bad("scrambled data tracks are not supported"));
        }
        if get(&disc, "SESSIONS").unwrap_or(1) > 1 {
            warnings.push("only session 1 of this CloneCD image is used".into());
        }
        let mut tracks = Vec::new();
        let mut lead_out = None;
        for (_, m) in sec.iter().filter(|s| s.0.starts_with("ENTRY")) {
            if get(m, "SESSION").unwrap_or(1) != 1 || get(m, "ADR").unwrap_or(1) != 1 {
                continue;
            }
            let (Some(point), Some(c)) = (get(m, "POINT"), get(m, "CONTROL")) else { continue };
            let plba = get(m, "PLBA").unwrap_or(0);
            match point {
                1..=99 => {
                    let mut t = track(point as u8, plba.max(0) as u32, c & 4 == 0, 1);
                    set_ctl(&mut t, c as u8);
                    tracks.push(t);
                }
                0xA2 => lead_out = Some(plba.max(0) as u32),
                _ => {}
            }
        }
        tracks.sort_by_key(|t| t.number);
        for t in tracks.iter_mut() {
            if let Some((_, m)) = sec.iter().find(|s| s.0 == format!("TRACK {}", t.number)) {
                if let Some(mode) = get(m, "MODE") {
                    t.audio = mode == 0;
                    t.mode = mode as u8;
                }
                if let Some(i1) = get(m, "INDEX 1") {
                    t.start = i1 as u32;
                }
                t.index0 = get(m, "INDEX 0").map(|v| v as u32).filter(|&v| v < t.start);
                t.isrc = m.get("ISRC").cloned().filter(|s| s.len() == 12);
            }
        }
        let mcn = disc.get("CATALOG").cloned().filter(|s| s.len() == 13);
        let mut cd_text = None;
        if let Some((_, m)) = sec.iter().find(|s| s.0 == "CDTEXT") {
            let mut packs = Vec::new();
            for i in 0..get(m, "ENTRIES").unwrap_or(0) {
                let Some(v) = m.get(&format!("ENTRY {i}")) else { break };
                let b: Vec<u8> = v.split_whitespace().filter_map(|x| u8::from_str_radix(x, 16).ok()).collect();
                if let Ok(p) = <[u8; 18]>::try_from(b.as_slice()) {
                    packs.push(p);
                }
            }
            if !packs.is_empty() {
                cd_text = Some(CdText::decode(&packs)).filter(|c| !c.is_empty());
            }
        }
        let img = path.with_extension("img");
        let len = std::fs::metadata(&img).map_err(|e| bad(format!("{}: {e}", img.display())))?.len();
        let count = (len / RAW as u64) as u32;
        let first = tracks.first().map(|t| t.index0.unwrap_or(t.start)).unwrap_or(0) as i64;
        let lead_out = lead_out.unwrap_or(first as u32 + count);
        if (count as i64) < lead_out as i64 - first {
            return Err(bad(format!(
                "{}: {count} sectors, the layout needs {}",
                img.display(),
                lead_out as i64 - first
            )));
        }
        lengths(&mut tracks, lead_out);
        let subp = path.with_extension("sub");
        let sub = match std::fs::metadata(&subp) {
            Ok(m) if m.len() >= count as u64 * SUB as u64 => SubData::Linear { file: subp, offset: 0 },
            _ => SubData::None,
        };
        Ok(DiscImage {
            disc: CdDisc { tracks, lead_out, mcn, cd_text },
            extents: vec![Extent { file: img, offset: 0, first, count, stride: RAW, main: Main::Raw, sub }],
            warnings,
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Alcohol 120% MDS/MDF (version 1.3)

pub mod mds {
    use super::*;

    const SIG: &[u8; 16] = b"MEDIA DESCRIPTOR";
    const HDR: usize = 88;
    const SESS: usize = 24;
    const TRK: usize = 80;

    fn le16(b: &[u8], o: usize) -> u16 {
        u16::from_le_bytes([b[o], b[o + 1]])
    }
    fn le32(b: &[u8], o: usize) -> u32 {
        u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
    }
    fn le64(b: &[u8], o: usize) -> u64 {
        u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
    }

    /// MDS for an MDF holding LBA 0..`sectors` (2352 or 2448 bytes each). Track 1's 150-block
    /// pregap is not stored. Later tracks' index 0 areas are stored between the tracks and
    /// declared as the track's pregap (readers that expect them unstored see silence there).
    pub fn bytes(disc: &CdDisc, mdf: &str, sub: bool, sectors: u32) -> Vec<u8> {
        let tracks = first_session(disc);
        let n = tracks.len();
        let end = disc.first_session_end();
        let stride = RAW + if sub { SUB } else { 0 };
        let tb = HDR + SESS;
        let extra = tb + (n + 3) * TRK;
        let footer = extra + n * 8;
        let name = footer + 16;
        let mut b = vec![0u8; name];
        b[..16].copy_from_slice(SIG);
        b[16..18].copy_from_slice(&[1, 3]);
        b[18..20].copy_from_slice(&0u16.to_le_bytes()); // CD-ROM
        b[20..22].copy_from_slice(&1u16.to_le_bytes());
        b[80..84].copy_from_slice(&(HDR as u32).to_le_bytes());
        // session
        let s = &mut b[HDR..HDR + SESS];
        s[0..4].copy_from_slice(&(-150i32).to_le_bytes());
        s[4..8].copy_from_slice(&(end as i32).to_le_bytes());
        s[8..10].copy_from_slice(&1u16.to_le_bytes());
        s[10] = (n + 3) as u8;
        s[11] = 3;
        s[12..14].copy_from_slice(&(tracks[0].number as u16).to_le_bytes());
        s[14..16].copy_from_slice(&(tracks[n - 1].number as u16).to_le_bytes());
        s[20..24].copy_from_slice(&(tb as u32).to_le_bytes());
        let (f, l) = (tracks[0], tracks[n - 1]);
        let (lm, ls, lf) = msf(end as i64);
        let points = [
            (0xA0, ctl(f), (f.number, disc_type(disc), 0)),
            (0xA1, ctl(l), (l.number, 0, 0)),
            (0xA2, ctl(l), (lm, ls, lf)),
        ];
        for (i, (p, c, (pm, ps, pf))) in points.into_iter().enumerate() {
            let t = &mut b[tb + i * TRK..tb + (i + 1) * TRK];
            t[2] = 0x10 | c;
            t[4] = p;
            t[9..12].copy_from_slice(&[pm, ps, pf]);
        }
        for (i, tr) in tracks.iter().enumerate() {
            let o = tb + (i + 3) * TRK;
            let t = &mut b[o..o + TRK];
            t[0] = match (tr.audio, tr.mode) {
                (true, _) => 0xA9,
                (false, 2) => 0xAB,
                _ => 0xAA,
            };
            t[1] = if sub { 0x08 } else { 0 };
            t[2] = 0x10 | ctl(tr);
            t[4] = tr.number;
            let (m, s, f) = msf(tr.start as i64);
            t[9..12].copy_from_slice(&[m, s, f]);
            t[12..16].copy_from_slice(&((extra + i * 8) as u32).to_le_bytes());
            t[16..18].copy_from_slice(&(stride as u16).to_le_bytes());
            t[36..40].copy_from_slice(&tr.start.to_le_bytes());
            t[40..48].copy_from_slice(&(tr.start as u64 * stride as u64).to_le_bytes());
            t[48..52].copy_from_slice(&1u32.to_le_bytes());
            t[52..56].copy_from_slice(&(footer as u32).to_le_bytes());
            let pregap: u32 = if i == 0 { 150 } else { tr.index0.map_or(0, |i0| tr.start - i0) };
            let next = tracks.get(i + 1).map(|t| t.index0.unwrap_or(t.start)).unwrap_or(end).min(sectors).max(tr.start);
            let x = &mut b[extra + i * 8..extra + i * 8 + 8];
            x[..4].copy_from_slice(&pregap.to_le_bytes());
            x[4..].copy_from_slice(&(next - tr.start).to_le_bytes());
        }
        b[footer..footer + 4].copy_from_slice(&(name as u32).to_le_bytes());
        // "*.mdf" = the MDS name with .mdf, as Alcohol writes it; anything else is stored by name
        if mdf.to_ascii_lowercase().ends_with(".mdf") {
            b.extend_from_slice(b"*.mdf\0");
        } else {
            b.extend_from_slice(mdf.as_bytes());
            b.push(0);
        }
        b
    }

    pub fn read(path: &Path) -> io::Result<DiscImage> {
        let b = std::fs::read(path)?;
        if b.len() < HDR || &b[..16] != SIG {
            return Err(bad(format!("{}: not an MDS file", path.display())));
        }
        if b[16] != 1 {
            return Err(bad(format!("MDS version {}.{} not supported (1.x only)", b[16], b[17])));
        }
        let mut warnings = Vec::new();
        if le16(&b, 18) >= 0x10 {
            return Err(bad("DVD MDS images are not supported yet"));
        }
        if le16(&b, 20) > 1 {
            warnings.push("only session 1 of this MDS image is used".into());
        }
        let so = le32(&b, 80) as usize;
        let need = |o: usize, n: usize| if o + n <= b.len() { Ok(()) } else { Err(bad("MDS file is truncated")) };
        need(so, SESS)?;
        let nblocks = b[so + 10] as usize;
        let to = le32(&b, so + 20) as usize;
        need(to, nblocks * TRK)?;
        let mut tracks = Vec::new();
        let mut extents = Vec::new();
        let mut lead_out = None;
        for i in 0..nblocks {
            let t = &b[to + i * TRK..to + (i + 1) * TRK];
            let point = t[4];
            if point == 0xA2 {
                let (m, s, f) = (t[9] as i64, t[10] as i64, t[11] as i64);
                lead_out = Some(((m * 60 + s) * 75 + f - 150).max(0) as u32);
            }
            if !(1..=99).contains(&point) {
                continue;
            }
            let (audio, mode, main) = match (t[0], le16(t, 16) as usize - if t[1] == 8 { SUB } else { 0 }) {
                (0xA9, _) => (true, 0, Main::Raw),
                (0xAA, RAW) => (false, 1, Main::Raw),
                (0xAA, n) => (false, 1, Main::Cooked(n)),
                (0xAC, RAW) => (false, 2, Main::Raw),
                (0xAC, n) => (false, 2, Main::Cooked(n)),
                (0xAB | 0xAD, RAW) => (false, 2, Main::Raw),
                (0xAB | 0xAD, n) => (false, 2, Main::Cooked(n)),
                (m, _) => return Err(bad(format!("track {point}: MDS track mode {m:#04x} not supported"))),
            };
            let start = le32(t, 36);
            let mut tr = track(point, start, audio, mode);
            set_ctl(&mut tr, t[2] & 0x0F);
            let xo = le32(t, 12) as usize;
            need(xo, 8)?;
            let (pregap, length) = (le32(&b, xo), le32(&b, xo + 4));
            if point > 1 && pregap > 0 {
                tr.index0 = Some(start - pregap);
            }
            let files = le32(t, 48);
            if files != 1 {
                return Err(bad(format!("track {point}: split MDF files are not supported")));
            }
            let fo = le32(t, 52) as usize;
            need(fo, 16)?;
            let no = le32(&b, fo) as usize;
            let wide = le32(&b, fo + 4) != 0;
            let name = if wide {
                let u: Vec<u16> =
                    b[no..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                String::from_utf16_lossy(&u)
            } else {
                b[no..].iter().take_while(|&&c| c != 0).map(|&c| c as char).collect()
            };
            let file = if name.eq_ignore_ascii_case("*.mdf") {
                path.with_extension("mdf")
            } else {
                path.parent().unwrap_or(Path::new(".")).join(name)
            };
            extents.push(Extent {
                file,
                offset: le64(t, 40),
                first: start as i64,
                count: length,
                stride: le16(t, 16) as usize,
                main,
                sub: if t[1] == 8 { SubData::Interleaved } else { SubData::None },
            });
            tracks.push(tr);
        }
        tracks.sort_by_key(|t| t.number);
        // A pregap whose data sits between two tracks in a contiguous MDF (as burno writes it) is read
        // from there; otherwise it is unstored and reads as silence (Alcohol / libmirage behaviour).
        extents.sort_by_key(|e| e.first);
        let mut gaps = Vec::new();
        for w in extents.windows(2) {
            let (p, x) = (&w[0], &w[1]);
            let gap = x.first - (p.first + p.count as i64);
            if gap > 0
                && p.file == x.file
                && p.stride == x.stride
                && x.offset == p.offset + (p.count as u64 + gap as u64) * p.stride as u64
            {
                gaps.push(Extent {
                    offset: p.offset + p.count as u64 * p.stride as u64,
                    first: p.first + p.count as i64,
                    count: gap as u32,
                    ..x.clone()
                });
            }
        }
        extents.extend(gaps);
        extents.sort_by_key(|e| e.first);
        let lead_out =
            lead_out.unwrap_or_else(|| extents.iter().map(|e| (e.first + e.count as i64) as u32).max().unwrap_or(0));
        lengths(&mut tracks, lead_out);
        Ok(DiscImage { disc: CdDisc { tracks, lead_out, mcn: None, cd_text: None }, extents, warnings })
    }
}

// ---------------------------------------------------------------------------------------------
// Nero NRG

pub mod nrg {
    use super::*;

    fn be16(b: &[u8], o: usize) -> u16 {
        u16::from_be_bytes([b[o], b[o + 1]])
    }
    fn be32(b: &[u8], o: usize) -> u32 {
        u32::from_be_bytes(b[o..o + 4].try_into().unwrap())
    }
    fn be64(b: &[u8], o: usize) -> u64 {
        u64::from_be_bytes(b[o..o + 8].try_into().unwrap())
    }

    /// Nero mode code → (audio, data mode, main bytes, sub-channel bytes).
    pub fn decode_mode(code: u8) -> Option<(bool, u8, usize, usize)> {
        Some(match code {
            0x00 => (false, 1, 2048, 0),
            0x02 => (false, 2, 2048, 0),
            0x03 => (false, 2, 2336, 0),
            0x05 => (false, 1, RAW, 0),
            0x06 => (false, 2, RAW, 0),
            0x07 => (true, 0, RAW, 0),
            0x0F => (false, 1, RAW, SUB),
            0x10 => (true, 0, RAW, SUB),
            0x11 => (false, 2, RAW, SUB),
            _ => return None,
        })
    }

    fn mode_code(t: &CdTrackRead, sub: bool) -> u8 {
        match (t.audio, t.mode, sub) {
            (true, _, false) => 0x07,
            (true, _, true) => 0x10,
            (false, 2, false) => 0x06,
            (false, 2, true) => 0x11,
            (false, _, false) => 0x05,
            (false, _, true) => 0x0F,
        }
    }

    fn chunk(out: &mut Vec<u8>, id: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(id);
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(data);
    }

    /// NRG v2 chunks (CUEX, DAOX, CDTX, SINF, MTYP, END!) for data stored from LBA 0 at `stride`.
    pub fn chunks(disc: &CdDisc, sub: bool, stride: u64) -> io::Result<Vec<u8>> {
        let tracks = first_session(disc);
        let end = disc.first_session_end() as i64;
        let pos = |lba: i64| lba.max(0) as u64 * stride;
        let mut cue = Vec::new();
        let mut ent = |ac: u8, t: u8, i: u8, lba: i64| {
            cue.extend_from_slice(&[ac, t, i, 0]);
            cue.extend_from_slice(&(lba as i32).to_be_bytes());
        };
        let ac = |t: &CdTrackRead| ctl(t) << 4 | 1;
        ent(ac(tracks[0]), 0, 0, -150);
        for (i, t) in tracks.iter().enumerate() {
            let i0 = if i == 0 { -150 } else { t.index0.unwrap_or(t.start) as i64 };
            ent(ac(t), bcd(t.number), 0, i0);
            ent(ac(t), bcd(t.number), 1, t.start as i64);
        }
        ent(ac(tracks[tracks.len() - 1]), 0xAA, 1, end);
        let mut dao = vec![0u8; 22];
        if let Some(m) = &disc.mcn {
            dao[4..4 + m.len().min(13)].copy_from_slice(&m.as_bytes()[..m.len().min(13)]);
        }
        dao[18] = disc_type(disc);
        dao[19] = 1;
        dao[20] = tracks[0].number;
        dao[21] = tracks[tracks.len() - 1].number;
        for (i, t) in tracks.iter().enumerate() {
            let mut blk = [0u8; 42];
            if let Some(isrc) = &t.isrc {
                blk[..isrc.len().min(12)].copy_from_slice(&isrc.as_bytes()[..isrc.len().min(12)]);
            }
            blk[12..14].copy_from_slice(&(stride as u16).to_be_bytes());
            blk[14] = mode_code(t, sub);
            let pre = if i == 0 { t.start as i64 } else { t.index0.unwrap_or(t.start) as i64 };
            let next = tracks.get(i + 1).map(|n| n.index0.unwrap_or(n.start) as i64).unwrap_or(end);
            blk[18..26].copy_from_slice(&pos(pre).to_be_bytes());
            blk[26..34].copy_from_slice(&pos(t.start as i64).to_be_bytes());
            blk[34..42].copy_from_slice(&pos(next).to_be_bytes());
            dao.extend_from_slice(&blk);
        }
        let len = (dao.len() as u32).to_be_bytes();
        dao[..4].copy_from_slice(&len);
        let mut out = Vec::new();
        chunk(&mut out, b"CUEX", &cue);
        chunk(&mut out, b"DAOX", &dao);
        if let Some(c) = &disc.cd_text {
            let packs = c.encode(tracks[tracks.len() - 1].number);
            chunk(&mut out, b"CDTX", &packs.concat());
        }
        chunk(&mut out, b"SINF", &(tracks.len() as u32).to_be_bytes());
        chunk(&mut out, b"MTYP", &1u32.to_be_bytes());
        chunk(&mut out, b"END!", &[]);
        Ok(out)
    }

    pub fn read(path: &Path) -> io::Result<DiscImage> {
        let mut f = File::open(path)?;
        let size = f.metadata()?.len();
        if size < 12 {
            return Err(bad("NRG file too short"));
        }
        let mut tail = [0u8; 12];
        f.seek(SeekFrom::End(-12))?;
        f.read_exact(&mut tail)?;
        let (v2, at) = if &tail[..4] == b"NER5" {
            (true, be64(&tail, 4))
        } else if &tail[4..8] == b"NERO" {
            (false, be32(&tail, 8) as u64)
        } else {
            return Err(bad(format!("{}: no NER5/NERO footer", path.display())));
        };
        let foot = if v2 { 12 } else { 8 };
        if at >= size - foot {
            return Err(bad("NRG footer points outside the file"));
        }
        let mut b = vec![0u8; (size - foot - at) as usize];
        f.seek(SeekFrom::Start(at))?;
        f.read_exact(&mut b)?;
        // chunk list
        let mut chunks: Vec<([u8; 4], &[u8])> = Vec::new();
        let mut o = 0;
        while o + 8 <= b.len() {
            let id: [u8; 4] = b[o..o + 4].try_into().unwrap();
            let len = be32(&b, o + 4) as usize;
            if &id == b"END!" {
                break;
            }
            let d = b.get(o + 8..o + 8 + len).ok_or_else(|| bad("NRG chunk runs past the file"))?;
            chunks.push((id, d));
            o += 8 + len;
        }
        let find = |id: &[u8; 4]| chunks.iter().find(|c| &c.0 == id).map(|c| c.1);
        let mut warnings = Vec::new();
        if chunks.iter().filter(|c| &c.0 == b"SINF").count() > 1 {
            warnings.push("only session 1 of this NRG image is used".into());
        }
        let file = path.to_path_buf();
        let cd_text = find(b"CDTX")
            .map(|d| d.chunks_exact(18).map(|p| <[u8; 18]>::try_from(p).unwrap()).collect::<Vec<_>>())
            .filter(|p| !p.is_empty())
            .map(|p| CdText::decode(&p))
            .filter(|c| !c.is_empty());
        let (dao_id, cue_id, blk) = if v2 { (b"DAOX", b"CUEX", 42) } else { (b"DAOI", b"CUES", 30) };
        if let Some(dao) = find(dao_id) {
            // DAO image
            let cue = find(cue_id).ok_or_else(|| bad("NRG: DAO chunk without cue chunk"))?;
            let mut idx1 = std::collections::BTreeMap::new();
            let mut lead_out = None;
            let mut ctls = std::collections::BTreeMap::new();
            for e in cue.chunks_exact(8) {
                let (tno, ix) = (e[1], e[2]);
                let lba = if v2 {
                    be32(e, 4) as i32 as i64
                } else {
                    let (m, s, f) = (e[5] as i64, e[6] as i64, e[7] as i64);
                    (m * 60 + s) * 75 + f - 150
                };
                if tno == 0xAA {
                    lead_out = Some(lba.max(0) as u32);
                } else if tno != 0 && ix == 1 {
                    idx1.insert(unbcd(tno), lba.max(0) as u32);
                    ctls.insert(unbcd(tno), e[0] >> 4);
                }
            }
            if dao.len() < 22 {
                return Err(bad("NRG DAO chunk too short"));
            }
            let mcn: String = dao[4..17].iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
            let first = dao[20];
            let mut tracks = Vec::new();
            let mut extents = Vec::new();
            for (i, k) in dao[22..].chunks_exact(blk).enumerate() {
                let n = first + i as u8;
                let ss = be16(k, 12) as usize;
                let (audio, mode, main, sub) = decode_mode(k[14])
                    .ok_or_else(|| bad(format!("track {n}: NRG mode {:#04x} not supported", k[14])))?;
                if ss != main + sub {
                    return Err(bad(format!("track {n}: sector size {ss} does not fit mode {:#04x}", k[14])));
                }
                let off = |j: usize| if v2 { be64(k, 18 + j * 8) } else { be32(k, 18 + j * 4) as u64 };
                let (p, s, e) = (off(0), off(1), off(2));
                let start = *idx1.get(&n).ok_or_else(|| bad(format!("track {n} missing in the cue chunk")))?;
                let pre = ((s - p) / ss as u64) as u32;
                let mut t = track(n, start, audio, mode);
                set_ctl(&mut t, ctls.get(&n).copied().unwrap_or(0));
                if i > 0 && pre > 0 {
                    t.index0 = Some(start - pre);
                }
                let isrc: String = k[..12].iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
                t.isrc = Some(isrc).filter(|s| s.len() == 12);
                extents.push(Extent {
                    file: file.clone(),
                    offset: p,
                    first: start as i64 - pre as i64,
                    count: ((e - p) / ss as u64) as u32,
                    stride: ss,
                    main: if main == RAW { Main::Raw } else { Main::Cooked(main) },
                    sub: if sub > 0 { SubData::Interleaved } else { SubData::None },
                });
                tracks.push(t);
            }
            let lead_out = lead_out
                .unwrap_or_else(|| extents.iter().map(|e| (e.first + e.count as i64) as u32).max().unwrap_or(0));
            lengths(&mut tracks, lead_out);
            let mcn = Some(mcn).filter(|m| m.len() == 13);
            return Ok(DiscImage { disc: CdDisc { tracks, lead_out, mcn, cd_text }, extents, warnings });
        }
        // TAO image
        let (etn, blk) = match (find(b"ETN2"), find(b"ETNF")) {
            (Some(d), _) => (d, 32),
            (None, Some(d)) => (d, 20),
            _ => return Err(bad("NRG has neither DAO nor TAO track chunks")),
        };
        let mut tracks = Vec::new();
        let mut extents = Vec::new();
        for (i, k) in etn.chunks_exact(blk).enumerate() {
            let (off, size, code, start) = if blk == 32 {
                (be64(k, 0), be64(k, 8), k[19], be32(k, 20))
            } else {
                (be32(k, 0) as u64, be32(k, 4) as u64, k[11], be32(k, 12))
            };
            let (audio, mode, main, sub) =
                decode_mode(code).ok_or_else(|| bad(format!("track {}: NRG mode {code:#04x} not supported", i + 1)))?;
            let ss = main + sub;
            let mut t = track(i as u8 + 1, start, audio, mode);
            t.copy = false;
            tracks.push(t);
            extents.push(Extent {
                file: file.clone(),
                offset: off,
                first: start as i64,
                count: (size / ss as u64) as u32,
                stride: ss,
                main: if main == RAW { Main::Raw } else { Main::Cooked(main) },
                sub: if sub > 0 { SubData::Interleaved } else { SubData::None },
            });
        }
        let lead_out = extents.iter().map(|e| (e.first + e.count as i64) as u32).max().unwrap_or(0);
        lengths(&mut tracks, lead_out);
        Ok(DiscImage { disc: CdDisc { tracks, lead_out, mcn: None, cd_text }, extents, warnings })
    }
}

#[cfg(test)]
mod tests;
