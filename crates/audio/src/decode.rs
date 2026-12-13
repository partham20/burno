//! Audio files to CD-DA (44.1 kHz, 16-bit, stereo, little-endian).
//!
//! 44.1 kHz/16-bit/stereo PCM WAV is burned straight from the file. Everything else (other WAV
//! layouts, FLAC, MP3, Ogg Vorbis) is decoded with Symphonia into a temporary file: mono is
//! duplicated to both channels, more than two channels keep the first two, other sample rates
//! are resampled linearly, and samples are rounded to 16 bits without dither.

use crate::slice::FileSlice;
use burno_core::burn::Source;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, StandardTagKey};
use symphonia::core::probe::Hint;

pub const RATE: u32 = 44_100;
/// Bytes per CD-DA frame of audio (one stereo 16-bit sample pair).
pub const FRAME: u64 = 4;
pub const SECTOR: u64 = 2352;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
}

/// An audio file ready to burn.
pub struct AudioFile {
    pub path: PathBuf,
    pub source: Box<dyn Source>,
    /// Stereo frames (1/44100 s each).
    pub frames: u64,
    pub tags: Tags,
    /// Burned without decoding.
    pub native: bool,
}

impl AudioFile {
    pub fn sectors(&self) -> u64 {
        (self.frames * FRAME).div_ceil(SECTOR)
    }
    pub fn seconds(&self) -> f64 {
        self.frames as f64 / RATE as f64
    }
}

fn bad(m: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m.into())
}

/// PCM layout of a WAV file and where its samples are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavInfo {
    pub format: u16,
    pub channels: u16,
    pub rate: u32,
    pub bits: u16,
    pub data_offset: u64,
    pub data_len: u64,
}

impl WavInfo {
    pub fn is_cdda(&self) -> bool {
        self.format == 1 && self.channels == 2 && self.rate == RATE && self.bits == 16
    }
}

/// Parse the RIFF/WAVE header (fmt and data chunks only).
pub fn wav_info(r: &mut (impl Read + Seek)) -> io::Result<WavInfo> {
    let mut h = [0u8; 12];
    r.read_exact(&mut h)?;
    if &h[..4] != b"RIFF" || &h[8..] != b"WAVE" {
        return Err(bad("not a RIFF/WAVE file"));
    }
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    let mut pos = 12u64;
    loop {
        let mut c = [0u8; 8];
        if r.read_exact(&mut c).is_err() {
            return Err(bad("WAV has no data chunk"));
        }
        let len = u32::from_le_bytes(c[4..].try_into().unwrap()) as u64;
        pos += 8;
        match &c[..4] {
            b"fmt " => {
                let mut f = vec![0u8; len.min(64) as usize];
                r.read_exact(&mut f)?;
                if f.len() < 16 {
                    return Err(bad("WAV fmt chunk too short"));
                }
                let mut format = u16::from_le_bytes([f[0], f[1]]);
                if format == 0xFFFE && f.len() >= 26 {
                    format = u16::from_le_bytes([f[24], f[25]]); // extensible: sub-format GUID starts with the tag
                }
                fmt = Some((
                    format,
                    u16::from_le_bytes([f[2], f[3]]),
                    u32::from_le_bytes(f[4..8].try_into().unwrap()),
                    u16::from_le_bytes([f[14], f[15]]),
                ));
            }
            b"data" => {
                let (format, channels, rate, bits) = fmt.ok_or_else(|| bad("WAV data before fmt"))?;
                let end = r.seek(SeekFrom::End(0))?;
                // Streams written on the fly may carry a 0 or FFFFFFFF size.
                let data_len = if len == 0 || len == 0xFFFF_FFFF { end - pos } else { len.min(end - pos) };
                return Ok(WavInfo { format, channels, rate, bits, data_offset: pos, data_len });
            }
            _ => {}
        }
        let skip = len + (len & 1);
        pos = r.seek(SeekFrom::Start(pos + skip))?;
    }
}

/// 44-byte header of a CD-DA WAV with `data_len` bytes of samples.
pub fn wav_header(data_len: u32) -> [u8; 44] {
    let mut h = [0u8; 44];
    h[..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(data_len + 36).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes());
    h[22..24].copy_from_slice(&2u16.to_le_bytes());
    h[24..28].copy_from_slice(&RATE.to_le_bytes());
    h[28..32].copy_from_slice(&(RATE * 4).to_le_bytes());
    h[32..34].copy_from_slice(&4u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_len.to_le_bytes());
    h
}

fn probe(path: &Path) -> io::Result<(Box<dyn FormatReader>, Tags)> {
    let mss = MediaSourceStream::new(Box::new(File::open(path)?), Default::default());
    let mut hint = Hint::new();
    if let Some(e) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(e);
    }
    let mut p = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| bad(format!("{}: {e}", path.display())))?;
    let mut tags = Tags::default();
    let mut take = |rev: &symphonia::core::meta::MetadataRevision| {
        for t in rev.tags() {
            let v = || Some(t.value.to_string().trim().to_string()).filter(|s| !s.is_empty());
            match t.std_key {
                Some(StandardTagKey::TrackTitle) => tags.title = tags.title.take().or_else(v),
                Some(StandardTagKey::Artist) => tags.artist = tags.artist.take().or_else(v),
                Some(StandardTagKey::Album) => tags.album = tags.album.take().or_else(v),
                Some(StandardTagKey::AlbumArtist) => tags.album_artist = tags.album_artist.take().or_else(v),
                _ => {}
            }
        }
    };
    if let Some(m) = p.metadata.get() {
        if let Some(r) = m.current() {
            take(r);
        }
    }
    if let Some(r) = p.format.metadata().current() {
        take(r);
    }
    Ok((p.format, tags))
}

/// CD-DA samples of an audio file, in a file: the original (native WAV) or a decoded temporary.
pub struct Pcm {
    pub path: PathBuf,
    pub offset: u64,
    /// Whole frames only.
    pub bytes: u64,
    pub tags: Tags,
    pub native: bool,
    pub tmp: Option<Arc<TempPcm>>,
}

impl Pcm {
    pub fn frames(&self) -> u64 {
        self.bytes / FRAME
    }
    /// Samples from sector `start` for `bytes` bytes (clamped), as a burnable source.
    pub fn slice(&self, start: u64, bytes: Option<u64>) -> Box<dyn Source> {
        let off = (start * SECTOR).min(self.bytes);
        let len = bytes.unwrap_or(u64::MAX).min(self.bytes - off);
        let s = FileSlice::plain(self.path.clone(), self.offset + off, len, SECTOR as usize);
        Box::new(Keep { inner: s, len, _tmp: self.tmp.clone() })
    }
}

/// Native CD-DA WAV as is, anything else decoded to a temporary file.
pub fn pcm(path: &Path) -> io::Result<Pcm> {
    let mut f = File::open(path)?;
    if let Ok(w) = wav_info(&mut f) {
        if w.is_cdda() {
            let tags = probe(path).map(|p| p.1).unwrap_or_default();
            let bytes = w.data_len / FRAME * FRAME;
            return Ok(Pcm { path: path.to_path_buf(), offset: w.data_offset, bytes, tags, native: true, tmp: None });
        }
    }
    let tmp = TempPcm::new()?;
    let (frames, tags) = {
        let mut out = BufWriter::with_capacity(1 << 20, File::create(&tmp.0)?);
        let r = decode(path, &mut out)?;
        out.flush()?;
        r
    };
    if frames == 0 {
        return Err(bad(format!("{}: no audio", path.display())));
    }
    Ok(Pcm { path: tmp.0.clone(), offset: 0, bytes: frames * FRAME, tags, native: false, tmp: Some(Arc::new(tmp)) })
}

/// Open an audio file for burning as one track.
pub fn open(path: &Path) -> io::Result<AudioFile> {
    let p = pcm(path)?;
    Ok(AudioFile {
        path: path.to_path_buf(),
        source: p.slice(0, None),
        frames: p.frames(),
        tags: p.tags.clone(),
        native: p.native,
    })
}

/// A source that keeps a temporary file alive; `len` is the exact byte length (last block padded by the burner).
struct Keep<S> {
    inner: S,
    len: u64,
    _tmp: Option<Arc<TempPcm>>,
}

impl<S: Source> Source for Keep<S> {
    fn len_bytes(&self) -> u64 {
        self.len
    }
    fn open(&self) -> io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(self.inner.open()?.take(self.len)))
    }
}

/// Decode `path` to interleaved 16-bit little-endian stereo at 44.1 kHz; returns frames written.
pub fn decode(path: &Path, out: &mut dyn Write) -> io::Result<(u64, Tags)> {
    let (mut format, tags) = probe(path)?;
    let track = format.default_track().ok_or_else(|| bad(format!("{}: no audio track", path.display())))?;
    let id = track.id;
    let mut dec = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| bad(format!("{}: {e}", path.display())))?;
    let mut rs: Option<Resampler> = None;
    let mut frames = 0u64;
    let mut pcm: Vec<[f32; 2]> = Vec::new();
    let mut outbuf: Vec<[f32; 2]> = Vec::new();
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => break,
            Err(e) => return Err(bad(format!("{}: {e}", path.display()))),
        };
        if packet.track_id() != id {
            continue;
        }
        let buf = match dec.decode(&packet) {
            Ok(b) => b,
            Err(SymError::DecodeError(e)) => {
                log::warn!(target: "burno", "{}: skipped a corrupt packet ({e})", path.display());
                continue;
            }
            Err(e) => return Err(bad(format!("{}: {e}", path.display()))),
        };
        let spec = *buf.spec();
        let ch = spec.channels.count().max(1);
        let rs = rs.get_or_insert_with(|| Resampler::new(spec.rate));
        let mut sb = SampleBuffer::<f32>::new(buf.capacity() as u64, spec);
        sb.copy_interleaved_ref(buf);
        pcm.clear();
        pcm.extend(sb.samples().chunks_exact(ch).map(|f| if ch == 1 { [f[0], f[0]] } else { [f[0], f[1]] }));
        outbuf.clear();
        rs.push(&pcm, &mut outbuf);
        frames += emit(&outbuf, &mut bytes, out)?;
    }
    if let Some(rs) = rs.as_mut() {
        outbuf.clear();
        rs.finish(&mut outbuf);
        frames += emit(&outbuf, &mut bytes, out)?;
    }
    Ok((frames, tags))
}

fn emit(frames: &[[f32; 2]], bytes: &mut Vec<u8>, out: &mut dyn Write) -> io::Result<u64> {
    bytes.clear();
    for f in frames {
        for s in f {
            // symphonia maps i16 to f32 as x / 32768: scale back by the same factor so 16-bit input is bit-exact
            let v = (s * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
            bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
    out.write_all(bytes)?;
    Ok(frames.len() as u64)
}

/// Linear-interpolation sample-rate converter to 44.1 kHz (pass-through at 44.1 kHz).
pub struct Resampler {
    step: f64,
    /// Next output position in input frames, absolute.
    pos: f64,
    /// Absolute index of `hist[0]`.
    base: u64,
    hist: Vec<[f32; 2]>,
}

impl Resampler {
    pub fn new(in_rate: u32) -> Self {
        Resampler { step: in_rate.max(1) as f64 / RATE as f64, pos: 0.0, base: 0, hist: Vec::new() }
    }
    pub fn push(&mut self, input: &[[f32; 2]], out: &mut Vec<[f32; 2]>) {
        if self.step == 1.0 {
            out.extend_from_slice(input);
            return;
        }
        self.hist.extend_from_slice(input);
        let end = self.base + self.hist.len() as u64;
        while (self.pos.floor() as u64) + 1 < end {
            let i = self.pos.floor() as u64;
            let t = (self.pos - i as f64) as f32;
            let (a, b) = (self.hist[(i - self.base) as usize], self.hist[(i + 1 - self.base) as usize]);
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
            self.pos += self.step;
        }
        let keep_from = (self.pos.floor() as u64).min(end.saturating_sub(1)).max(self.base);
        self.hist.drain(..(keep_from - self.base) as usize);
        self.base = keep_from;
    }
    pub fn finish(&mut self, out: &mut Vec<[f32; 2]>) {
        if self.step == 1.0 {
            return;
        }
        let end = self.base + self.hist.len() as u64;
        while (self.pos.floor() as u64) < end {
            out.push(self.hist[(self.pos.floor() as u64 - self.base) as usize]);
            self.pos += self.step;
        }
        self.hist.clear();
    }
}

/// Temporary decoded PCM, deleted when the last user goes away.
pub struct TempPcm(pub PathBuf);

impl TempPcm {
    pub fn new() -> io::Result<Self> {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "burno-{}-{}.pcm",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        File::create(&p)?;
        Ok(TempPcm(p))
    }
}

impl Drop for TempPcm {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_wav(path: &Path, rate: u32, ch: u16, samples: &[i16]) {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut h = wav_header(data.len() as u32).to_vec();
        h[22..24].copy_from_slice(&ch.to_le_bytes());
        h[24..28].copy_from_slice(&rate.to_le_bytes());
        h[28..32].copy_from_slice(&(rate * 2 * ch as u32).to_le_bytes());
        h[32..34].copy_from_slice(&(2 * ch).to_le_bytes());
        h[4..8].copy_from_slice(&(data.len() as u32 + 36 + 12).to_le_bytes());
        // A LIST chunk before data, to exercise chunk skipping.
        let mut v = h[..36].to_vec();
        v.extend_from_slice(b"LIST\x04\x00\x00\x00INFO");
        v.extend_from_slice(&h[36..]);
        v.extend_from_slice(&data);
        std::fs::write(path, v).unwrap();
    }

    #[test]
    fn native_wav_passes_through() {
        let dir = std::env::temp_dir().join(format!("burno-audio-t1-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.wav");
        let s: Vec<i16> = (0..2000).map(|i| (i * 7) as i16).collect();
        write_wav(&p, RATE, 2, &s);
        let a = open(&p).unwrap();
        assert!(a.native);
        assert_eq!(a.frames, 1000);
        assert_eq!(a.sectors(), 2);
        let mut got = Vec::new();
        a.source.open().unwrap().read_to_end(&mut got).unwrap();
        assert_eq!(got.len(), 4000);
        assert_eq!(&got[..4], &[0, 0, 7, 0]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mono_48k_is_converted() {
        let dir = std::env::temp_dir().join(format!("burno-audio-t2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("m.wav");
        let s: Vec<i16> = (0..48_000).map(|i| ((i as f32 / 48.0).sin() * 10000.0) as i16).collect();
        write_wav(&p, 48_000, 1, &s);
        let a = open(&p).unwrap();
        assert!(!a.native);
        assert!((a.frames as i64 - 44_100).abs() <= 2, "{}", a.frames);
        let mut got = Vec::new();
        a.source.open().unwrap().read_to_end(&mut got).unwrap();
        assert_eq!(got.len() as u64, a.frames * 4);
        // Left equals right for mono.
        assert!(got.chunks(4).all(|c| c[0..2] == c[2..4]));
        drop(a);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resampler_counts() {
        let mut r = Resampler::new(22_050);
        let mut out = Vec::new();
        for _ in 0..10 {
            r.push(&[[0.5, -0.5]; 2205], &mut out);
        }
        r.finish(&mut out);
        assert!((out.len() as i64 - 44_100).abs() <= 2);
        assert!(out.iter().all(|f| f == &[0.5, -0.5]));
    }

    #[test]
    fn not_audio() {
        let p = std::env::temp_dir().join(format!("burno-audio-t3-{}.wav", std::process::id()));
        std::fs::write(&p, b"hello").unwrap();
        assert!(open(&p).is_err());
        std::fs::remove_file(&p).unwrap();
    }
}
