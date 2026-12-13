//! CUE sheet files (CDRWIN syntax) to a [`CdLayout`].
//!
//! Supported: FILE (BINARY, MOTOROLA, WAVE, MP3, AIFF, FLAC), TRACK AUDIO, MODE1/2048,
//! MODE1/2352 (user data taken from each raw sector), MODE2/2336, MODE2/2352 (sync and header
//! dropped, the drive rebuilds them), INDEX 00-99, PREGAP, POSTGAP, ISRC, CATALOG, FLAGS
//! (DCP, 4CH, PRE), TITLE, PERFORMER, SONGWRITER (become CD-Text). Not supported: CDG, CDI
//! tracks and CDTEXTFILE (reported as errors / warnings).

use crate::decode;
use crate::slice::FileSlice;
use burno_core::cdburn::{CdLayout, CdTrack, TrackKind};
use burno_core::cdtext::{self, CdText};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    Binary,
    Motorola,
    /// Any audio container (WAVE, MP3, AIFF, FLAC): decoded.
    Audio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Audio,
    Mode1_2048,
    Mode1_2352,
    Mode2_2336,
    Mode2_2352,
}

impl Mode {
    /// Sector size in the file.
    pub fn file_block(self) -> usize {
        match self {
            Mode::Mode1_2048 => 2048,
            Mode::Mode2_2336 => 2336,
            _ => 2352,
        }
    }
    pub fn kind(self) -> TrackKind {
        match self {
            Mode::Audio => TrackKind::Audio,
            Mode::Mode1_2048 | Mode::Mode1_2352 => TrackKind::Mode1,
            _ => TrackKind::Mode2,
        }
    }
    /// Bytes skipped at the start of each file sector.
    fn skip(self) -> usize {
        match self {
            Mode::Mode1_2352 | Mode::Mode2_2352 => 16,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Text {
    pub title: Option<String>,
    pub performer: Option<String>,
    pub songwriter: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueTrack {
    pub number: u8,
    pub file: usize,
    pub mode: Mode,
    pub indexes: Vec<(u8, u32)>,
    pub pregap: u32,
    pub postgap: u32,
    pub isrc: Option<String>,
    pub dcp: bool,
    pub four_ch: bool,
    pub pre: bool,
    pub text: Text,
}

impl CueTrack {
    fn index(&self, n: u8) -> Option<u32> {
        self.indexes.iter().find(|i| i.0 == n).map(|i| i.1)
    }
    /// First sector of the track in its file (index 0 if present).
    fn first(&self) -> u32 {
        self.indexes.first().map(|i| i.1).unwrap_or(0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CueFile {
    pub files: Vec<(PathBuf, FileType)>,
    pub tracks: Vec<CueTrack>,
    pub catalog: Option<String>,
    pub text: Text,
    pub warnings: Vec<String>,
}

fn bad(line: usize, m: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("cue line {line}: {m}"))
}

/// Split a line into words, honouring double quotes.
fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut q = false;
    let mut any = false;
    for c in s.chars() {
        match c {
            '"' => {
                q = !q;
                any = true;
            }
            c if c.is_whitespace() && !q => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// mm:ss:ff → sectors.
pub fn msf(s: &str) -> Option<u32> {
    let p: Vec<u32> = s.split(':').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    match p[..] {
        [m, s, f] if s < 60 && f < 75 => Some((m * 60 + s) * 75 + f),
        _ => None,
    }
}

impl CueFile {
    pub fn parse(text: &str) -> io::Result<Self> {
        let mut c = CueFile::default();
        for (ln, raw) in text.lines().enumerate() {
            let ln = ln + 1;
            let w = words(raw.trim_start_matches('\u{feff}'));
            let Some(cmd) = w.first() else { continue };
            let arg = |i: usize| w.get(i).cloned().ok_or_else(|| bad(ln, format!("{cmd} needs an argument")));
            let cur = c.tracks.last_mut();
            match cmd.to_ascii_uppercase().as_str() {
                "REM" => {}
                "CATALOG" => c.catalog = Some(arg(1)?),
                "CDTEXTFILE" => c.warnings.push("CDTEXTFILE is ignored; TITLE/PERFORMER lines are used".into()),
                "FILE" => {
                    let name = arg(1)?;
                    let ty = match w.get(2).map(|s| s.to_ascii_uppercase()).as_deref() {
                        Some("BINARY") | None => FileType::Binary,
                        Some("MOTOROLA") => FileType::Motorola,
                        Some("WAVE" | "MP3" | "AIFF" | "FLAC" | "OGG") => FileType::Audio,
                        Some(o) => return Err(bad(ln, format!("unknown file type {o}"))),
                    };
                    c.files.push((PathBuf::from(name), ty));
                }
                "TRACK" => {
                    if c.files.is_empty() {
                        return Err(bad(ln, "TRACK before FILE"));
                    }
                    let n: u8 = arg(1)?.parse().map_err(|_| bad(ln, "bad track number"))?;
                    let mode = match arg(2)?.to_ascii_uppercase().as_str() {
                        "AUDIO" => Mode::Audio,
                        "MODE1/2048" => Mode::Mode1_2048,
                        "MODE1/2352" => Mode::Mode1_2352,
                        "MODE2/2336" => Mode::Mode2_2336,
                        "MODE2/2352" => Mode::Mode2_2352,
                        o => return Err(bad(ln, format!("track mode {o} is not supported"))),
                    };
                    if !(1..=99).contains(&n) || c.tracks.last().map_or(n != 1, |t| t.number + 1 != n) {
                        return Err(bad(ln, "track numbers must run 1, 2, 3, … up to 99"));
                    }
                    c.tracks.push(CueTrack {
                        number: n,
                        file: c.files.len() - 1,
                        mode,
                        indexes: Vec::new(),
                        pregap: 0,
                        postgap: 0,
                        isrc: None,
                        dcp: false,
                        four_ch: false,
                        pre: false,
                        text: Text::default(),
                    });
                }
                "INDEX" => {
                    let t = cur.ok_or_else(|| bad(ln, "INDEX outside a track"))?;
                    let n: u8 = arg(1)?.parse().map_err(|_| bad(ln, "bad index number"))?;
                    let at = msf(&arg(2)?).ok_or_else(|| bad(ln, "bad time (mm:ss:ff)"))?;
                    if t.indexes.last().is_some_and(|l| l.0 + 1 != n || l.1 > at) || (t.indexes.is_empty() && n > 1) {
                        return Err(bad(ln, "indexes must start at 00 or 01 and increase"));
                    }
                    t.indexes.push((n, at));
                }
                "PREGAP" | "POSTGAP" => {
                    let t = cur.ok_or_else(|| bad(ln, format!("{cmd} outside a track")))?;
                    let v = msf(&arg(1)?).ok_or_else(|| bad(ln, "bad time (mm:ss:ff)"))?;
                    if cmd.eq_ignore_ascii_case("PREGAP") {
                        t.pregap = v
                    } else {
                        t.postgap = v
                    }
                }
                "ISRC" => cur.ok_or_else(|| bad(ln, "ISRC outside a track"))?.isrc = Some(arg(1)?),
                "FLAGS" => {
                    let t = cur.ok_or_else(|| bad(ln, "FLAGS outside a track"))?;
                    for f in &w[1..] {
                        match f.to_ascii_uppercase().as_str() {
                            "DCP" => t.dcp = true,
                            "4CH" => t.four_ch = true,
                            "PRE" => t.pre = true,
                            "SCMS" => {}
                            o => return Err(bad(ln, format!("unknown flag {o}"))),
                        }
                    }
                }
                k @ ("TITLE" | "PERFORMER" | "SONGWRITER") => {
                    let v = Some(arg(1)?);
                    let tx = match cur {
                        Some(t) => &mut t.text,
                        None => &mut c.text,
                    };
                    match k {
                        "TITLE" => tx.title = v,
                        "PERFORMER" => tx.performer = v,
                        _ => tx.songwriter = v,
                    }
                }
                o => c.warnings.push(format!("line {ln}: {o} ignored")),
            }
        }
        if c.tracks.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "cue sheet has no tracks"));
        }
        for t in &c.tracks {
            if t.index(1).is_none() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, format!("track {} has no INDEX 01", t.number)));
            }
        }
        Ok(c)
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let b = std::fs::read(path)?;
        // Cue files are often Latin-1; fall back byte by byte.
        let s = String::from_utf8(b.clone()).unwrap_or_else(|_| b.iter().map(|&c| c as char).collect());
        Self::parse(&s)
    }

    fn cd_text(&self) -> Option<CdText> {
        let mut t = CdText::new(self.tracks[0].number);
        let mut put = |tx: &Text, n: u8| {
            for (ty, v) in
                [(cdtext::TITLE, &tx.title), (cdtext::PERFORMER, &tx.performer), (cdtext::SONGWRITER, &tx.songwriter)]
            {
                if let Some(v) = v {
                    t.set(ty, n, v);
                }
            }
        };
        put(&self.text, 0);
        for tr in &self.tracks {
            put(&tr.text, tr.number);
        }
        (!t.is_empty()).then_some(t)
    }

    /// Resolve files relative to `dir` and build the burn layout.
    /// Sector-level view of a cue with BINARY files, for image conversion (LBA 0 = track 1 INDEX 01).
    /// A `.sub` file next to the cue (CloneCD layout) is picked up for single-file cues.
    pub fn disc_image(&self, cue: &Path) -> io::Result<burno_image::cd::DiscImage> {
        use burno_core::rip::{CdDisc, CdTrackRead};
        use burno_image::cd::{DiscImage, Extent, Main, SubData};
        let e = |m: String| io::Error::new(io::ErrorKind::InvalidData, m);
        if self.files.iter().any(|f| f.1 != FileType::Binary) {
            return Err(e("only cues with BINARY files can be converted (burn audio-file cues directly)".into()));
        }
        if self.tracks.iter().any(|t| t.pregap > 0 || t.postgap > 0) {
            return Err(e(
                "PREGAP/POSTGAP is not stored in the BIN; convert does not support it (burn the cue directly)".into(),
            ));
        }
        let first = self.tracks.first().ok_or_else(|| e("cue has no tracks".into()))?;
        let dir = cue.parent().unwrap_or(Path::new("."));
        let mut base = -(first.index(1).unwrap_or(0) as i64);
        let (mut tracks, mut extents) = (Vec::new(), Vec::new());
        for (fi, (name, _)) in self.files.iter().enumerate() {
            let path = find(&if name.is_absolute() { name.clone() } else { dir.join(name) })?;
            let file_len = std::fs::metadata(&path)?.len();
            let ts: Vec<&CueTrack> = self.tracks.iter().filter(|t| t.file == fi).collect();
            let mut byte = 0u64;
            let mut lba_end = base;
            for (k, t) in ts.iter().enumerate() {
                if k > 0 {
                    byte += (t.first() - ts[k - 1].first()) as u64 * ts[k - 1].mode.file_block() as u64;
                }
                let fb = t.mode.file_block() as u64;
                let end = match ts.get(k + 1) {
                    Some(n) => byte + (n.first() - t.first()) as u64 * fb,
                    None => file_len,
                };
                if end <= byte || end > file_len {
                    return Err(e(format!("track {} lies outside {}", t.number, path.display())));
                }
                let first_lba = base + t.first() as i64;
                let count = ((end - byte) / fb) as u32;
                let idx1 = base + t.index(1).unwrap_or(t.first()) as i64;
                extents.push(Extent {
                    file: path.clone(),
                    offset: byte,
                    first: first_lba,
                    count,
                    stride: fb as usize,
                    main: if fb == 2352 { Main::Raw } else { Main::Cooked(fb as usize) },
                    sub: SubData::None,
                });
                lba_end = first_lba + count as i64;
                let (audio, mode) = match t.mode {
                    Mode::Audio => (true, 0),
                    Mode::Mode1_2048 | Mode::Mode1_2352 => (false, 1),
                    _ => (false, 2),
                };
                tracks.push(CdTrackRead {
                    number: t.number,
                    session: 1,
                    start: idx1.max(0) as u32,
                    length: 0,
                    audio,
                    mode,
                    index0: t.index(0).map(|i| (base + i as i64).max(0) as u32).filter(|&i| i < idx1.max(0) as u32),
                    isrc: t.isrc.clone(),
                    copy: t.dcp,
                    pre_emphasis: t.pre,
                    four_channel: t.four_ch,
                });
            }
            base = lba_end;
        }
        let lead_out = base.max(0) as u32;
        for i in 0..tracks.len() {
            let end = tracks.get(i + 1).map(|n: &CdTrackRead| n.index0.unwrap_or(n.start)).unwrap_or(lead_out);
            tracks[i].length = end.saturating_sub(tracks[i].start);
        }
        let subp = cue.with_extension("sub");
        let first_lba = extents.first().map(|x| x.first).unwrap_or(0);
        let total: i64 = extents.iter().map(|x| x.count as i64).sum();
        if self.files.len() == 1 && std::fs::metadata(&subp).is_ok_and(|m| m.len() as i64 >= total * 96) {
            for x in &mut extents {
                x.sub = SubData::Linear { file: subp.clone(), offset: (x.first - first_lba) as u64 * 96 };
            }
        }
        Ok(DiscImage {
            disc: CdDisc { tracks, lead_out, mcn: self.catalog.clone(), cd_text: self.cd_text() },
            extents,
            warnings: self.warnings.clone(),
        })
    }

    pub fn layout(&self, dir: &Path) -> io::Result<CdLayout> {
        let mut out = CdLayout { mcn: self.catalog.clone(), cd_text: self.cd_text(), ..Default::default() };
        for (fi, (name, ty)) in self.files.iter().enumerate() {
            let path = if name.is_absolute() { name.clone() } else { dir.join(name) };
            let path = find(&path)?;
            let tracks: Vec<&CueTrack> = self.tracks.iter().filter(|t| t.file == fi).collect();
            if tracks.is_empty() {
                continue;
            }
            let pcm = if *ty == FileType::Audio { Some(decode::pcm(&path)?) } else { None };
            if pcm.is_some() && tracks.iter().any(|t| t.mode != Mode::Audio) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "audio files can only hold AUDIO tracks"));
            }
            let file_len = match &pcm {
                Some(p) => p.bytes,
                None => std::fs::metadata(&path)?.len(),
            };
            let mut byte = 0u64; // byte offset of tracks[k].first()
            for (k, t) in tracks.iter().enumerate() {
                if k > 0 {
                    let prev = tracks[k - 1];
                    byte += (t.first() - prev.first()) as u64 * prev.mode.file_block() as u64;
                }
                let fb = t.mode.file_block() as u64;
                let end_byte = match tracks.get(k + 1) {
                    Some(n) => byte + (n.first() - t.first()) as u64 * fb,
                    None => file_len,
                };
                if end_byte <= byte || byte >= file_len {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("track {} lies outside {}", t.number, path.display()),
                    ));
                }
                let bytes = end_byte.min(file_len) - byte;
                let source: Box<dyn burno_core::burn::Source> = match &pcm {
                    Some(p) => p.slice(byte / decode::SECTOR, Some(bytes)),
                    None => Box::new(FileSlice {
                        path: path.clone(),
                        offset: byte,
                        blocks: bytes.div_ceil(fb),
                        in_block: fb as usize,
                        skip: t.mode.skip(),
                        out_block: t.mode.kind().block(),
                        swap16: *ty == FileType::Motorola && t.mode == Mode::Audio,
                    }),
                };
                let idx1 = t.index(1).unwrap();
                let in_file_pregap = idx1 - t.first();
                let mut ct = CdTrack::new(t.mode.kind(), source);
                ct.pregap_in_source = in_file_pregap;
                ct.pregap = in_file_pregap + t.pregap;
                ct.postgap = t.postgap;
                ct.isrc = t.isrc.clone();
                ct.copy = t.dcp;
                ct.pre_emphasis = t.pre;
                ct.four_channel = t.four_ch;
                ct.indexes = t.indexes.iter().filter(|i| i.0 >= 2).map(|i| i.1 - idx1).collect();
                out.tracks.push(ct);
            }
        }
        Ok(out)
    }
}

/// The file as named, or (common with downloaded images) the same name in another case.
fn find(p: &Path) -> io::Result<PathBuf> {
    if p.exists() {
        return Ok(p.to_path_buf());
    }
    let (Some(dir), Some(name)) = (p.parent(), p.file_name()) else {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} not found", p.display())));
    };
    let want = name.to_string_lossy().to_lowercase();
    for e in std::fs::read_dir(if dir.as_os_str().is_empty() { Path::new(".") } else { dir })?.flatten() {
        if e.file_name().to_string_lossy().to_lowercase() == want {
            return Ok(e.path());
        }
    }
    Err(io::Error::new(io::ErrorKind::NotFound, format!("{} not found", p.display())))
}

/// `MM:SS:FF` for a block count.
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    const CUE: &str = r#"REM GENRE Test
CATALOG 1234567890123
PERFORMER "The Band"
TITLE "Mixed Disc"
FILE "image.bin" BINARY
  TRACK 01 MODE1/2352
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "Song"
    FLAGS DCP PRE
    ISRC USABC2600007
    INDEX 00 00:00:10
    INDEX 01 00:00:12
    INDEX 02 00:00:13
  TRACK 03 AUDIO
    PREGAP 00:02:00
    INDEX 01 00:00:20
    POSTGAP 00:00:05
"#;

    #[test]
    fn parse_and_layout() {
        let c = CueFile::parse(CUE).unwrap();
        assert_eq!(c.tracks.len(), 3);
        assert_eq!(c.tracks[1].indexes, vec![(0, 10), (1, 12), (2, 13)]);
        assert_eq!(c.tracks[2].pregap, 150);
        assert_eq!(c.text.title.as_deref(), Some("Mixed Disc"));
        let dir = std::env::temp_dir().join(format!("burno-cue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut bin = Vec::new();
        for s in 0..25u32 {
            let mut sec = vec![(s % 251) as u8; 2352];
            sec[..16].fill(0xEE); // sync + header, dropped for MODE1/2352
            bin.extend_from_slice(&sec);
        }
        std::fs::write(dir.join("IMAGE.BIN"), &bin).unwrap();
        let l = c.layout(&dir).unwrap();
        assert_eq!(l.mcn.as_deref(), Some("1234567890123"));
        assert_eq!(l.tracks.len(), 3);
        let (t1, t2, t3) = (&l.tracks[0], &l.tracks[1], &l.tracks[2]);
        assert_eq!((t1.kind, t1.source.len_bytes()), (TrackKind::Mode1, 10 * 2048));
        let mut d = Vec::new();
        t1.source.open().unwrap().read_to_end(&mut d).unwrap();
        assert_eq!(&d[..2048], &[0u8; 2048][..]);
        assert_eq!(d[2048], 1);
        assert_eq!((t2.pregap, t2.pregap_in_source, t2.length()), (2, 2, 8));
        assert_eq!(t2.indexes, vec![1]);
        assert!(t2.copy && t2.pre_emphasis);
        assert_eq!((t3.pregap, t3.pregap_in_source, t3.length()), (150, 0, 10));
        let mut a = Vec::new();
        t3.source.open().unwrap().read_to_end(&mut a).unwrap();
        assert_eq!(a[16], 20);
        let text = l.cd_text.unwrap();
        assert_eq!(text.get(cdtext::TITLE, 2), Some("Song"));
        assert_eq!(text.get(cdtext::PERFORMER, 0), Some("The Band"));
        let (cue, plan) = c.layout(&dir).unwrap().cue_sheet(1).unwrap();
        assert_eq!(plan[1].start, 12);
        assert_eq!(cue.tracks().len(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn errors() {
        assert!(CueFile::parse("TRACK 01 AUDIO").is_err());
        assert!(CueFile::parse("FILE a BINARY\nTRACK 01 CDG\nINDEX 01 00:00:00").is_err());
        assert!(CueFile::parse("FILE a BINARY\nTRACK 01 AUDIO\nINDEX 01 00:00:75").is_err());
        assert!(CueFile::parse("FILE a BINARY\nTRACK 01 AUDIO\nINDEX 00 00:00:00").is_err());
        assert!(CueFile::parse("FILE a BINARY\nTRACK 02 AUDIO\nINDEX 01 00:00:00").is_err());
        assert_eq!(words(r#"FILE "a b.bin" BINARY"#), vec!["FILE", "a b.bin", "BINARY"]);
        assert_eq!(msf("01:02:03"), Some(4653));
    }
}
