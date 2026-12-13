//! Writing ripped CD-DA: WAV (with a LIST/INFO tag chunk) and FLAC (flacenc, Vorbis comments).

use crate::decode::{Tags, RATE};
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Wav,
    Flac,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Wav => "wav",
            Format::Flac => "flac",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "wav" => Some(Format::Wav),
            "flac" => Some(Format::Flac),
            _ => None,
        }
    }
}

/// Extra per-track fields for tags.
#[derive(Debug, Clone, Default)]
pub struct TrackTags {
    pub tags: Tags,
    pub track: u8,
    pub tracks: u8,
    pub isrc: Option<String>,
}

fn info_chunk(t: &TrackTags) -> Vec<u8> {
    let mut v = b"INFO".to_vec();
    let mut add = |id: &[u8; 4], s: &Option<String>| {
        if let Some(s) = s {
            let b = s.as_bytes();
            v.extend_from_slice(id);
            v.extend_from_slice(&(b.len() as u32).to_le_bytes());
            v.extend_from_slice(b);
            if b.len() % 2 == 1 {
                v.push(0);
            }
        }
    };
    add(b"INAM", &t.tags.title);
    add(b"IART", &t.tags.artist);
    add(b"IPRD", &t.tags.album);
    add(b"ITRK", &(t.track > 0).then(|| t.track.to_string()));
    v
}

/// Streaming WAV writer: header (+ LIST/INFO) first, sizes patched on [`WavWriter::finish`].
pub struct WavWriter {
    f: BufWriter<File>,
    data_at: u64,
    len: u64,
}

impl WavWriter {
    pub fn create(path: &Path, tags: &TrackTags) -> io::Result<Self> {
        let mut f = BufWriter::new(File::create(path)?);
        let info = info_chunk(tags);
        let mut h = Vec::new();
        h.extend_from_slice(b"RIFF\0\0\0\0WAVEfmt ");
        h.extend_from_slice(&16u32.to_le_bytes());
        h.extend_from_slice(&1u16.to_le_bytes());
        h.extend_from_slice(&2u16.to_le_bytes());
        h.extend_from_slice(&RATE.to_le_bytes());
        h.extend_from_slice(&(RATE * 4).to_le_bytes());
        h.extend_from_slice(&4u16.to_le_bytes());
        h.extend_from_slice(&16u16.to_le_bytes());
        if info.len() > 4 {
            h.extend_from_slice(b"LIST");
            h.extend_from_slice(&(info.len() as u32).to_le_bytes());
            h.extend_from_slice(&info);
        }
        h.extend_from_slice(b"data\0\0\0\0");
        f.write_all(&h)?;
        Ok(Self { f, data_at: h.len() as u64, len: 0 })
    }

    pub fn write(&mut self, b: &[u8]) -> io::Result<()> {
        self.len += b.len() as u64;
        self.f.write_all(b)
    }

    pub fn finish(mut self) -> io::Result<()> {
        let len = u32::try_from(self.len).map_err(|_| io::Error::other("WAV over 4 GiB"))?;
        self.f.seek(SeekFrom::Start(4))?;
        self.f.write_all(&(self.data_at as u32 - 8 + len).to_le_bytes())?;
        self.f.seek(SeekFrom::Start(self.data_at - 4))?;
        self.f.write_all(&len.to_le_bytes())?;
        self.f.flush()
    }
}

fn vorbis_comment(t: &TrackTags) -> Vec<u8> {
    let vendor = concat!("BurnO ", env!("CARGO_PKG_VERSION"));
    let mut c: Vec<String> = Vec::new();
    let mut add = |k: &str, v: &Option<String>| {
        if let Some(v) = v {
            c.push(format!("{k}={v}"));
        }
    };
    add("TITLE", &t.tags.title);
    add("ARTIST", &t.tags.artist);
    add("ALBUM", &t.tags.album);
    add("ALBUMARTIST", &t.tags.album_artist);
    add("ISRC", &t.isrc);
    if t.track > 0 {
        c.push(format!("TRACKNUMBER={}", t.track));
    }
    if t.tracks > 0 {
        c.push(format!("TRACKTOTAL={}", t.tracks));
    }
    let mut v = Vec::new();
    v.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    v.extend_from_slice(vendor.as_bytes());
    v.extend_from_slice(&(c.len() as u32).to_le_bytes());
    for s in c {
        v.extend_from_slice(&(s.len() as u32).to_le_bytes());
        v.extend_from_slice(s.as_bytes());
    }
    v
}

/// Encode `bytes` of 16-bit stereo PCM from `pcm` into a FLAC file with Vorbis comments.
/// Frames are built one by one so the last frame is exactly as long as the remaining audio;
/// total samples and MD5 are patched into STREAMINFO.
pub fn write_flac(path: &Path, mut pcm: impl Read, bytes: u64, tags: &TrackTags) -> io::Result<()> {
    use flacenc::component::{BitRepr, Stream};
    use flacenc::error::Verify;
    use flacenc::source::{Fill, FrameBuf};
    let e = |x: &dyn std::fmt::Debug| io::Error::other(format!("FLAC: {x:?}"));
    let cfg = flacenc::config::Encoder::default().into_verified().map_err(|x| e(&x.1))?;
    let bs = cfg.block_size;
    let mut stream = Stream::new(RATE as usize, 2, 16).map_err(|x| e(&x))?;
    let mut fb = FrameBuf::with_size(2, bs).map_err(|x| e(&x))?;
    let mut md5 = burno_core::read::Hasher::default();
    let total = bytes / 4;
    let mut left = total;
    let mut buf = vec![0u8; bs * 4];
    let mut n_frame = 0;
    while left > 0 {
        let n = (bs as u64).min(left) as usize;
        if n != fb.size() {
            fb = FrameBuf::with_size(2, n.max(16)).map_err(|x| e(&x))?;
            fb.resize(n);
        }
        pcm.read_exact(&mut buf[..n * 4])?;
        md5.update(&buf[..n * 4]);
        fb.fill_le_bytes(&buf[..n * 4], 2).map_err(|x| e(&x))?;
        let f = flacenc::encode_fixed_size_frame(&cfg, &fb, n_frame, stream.stream_info()).map_err(|x| e(&x))?;
        stream.add_frame(f);
        n_frame += 1;
        left -= n as u64;
    }
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream.write(&mut sink).map_err(|x| e(&x))?;
    let b = sink.as_slice();
    // "fLaC" + STREAMINFO (4 + 34); insert VORBIS_COMMENT after it.
    if b.len() < 42 || &b[..4] != b"fLaC" || b[4] & 0x7F != 0 {
        return Err(io::Error::other("FLAC encoder output not understood"));
    }
    let last = b[4] & 0x80 != 0;
    let mut si = b[4..42].to_vec();
    si[0] &= 0x7F;
    // STREAMINFO bytes 10..18 (after the 4-byte block header: 14..22): rate 20, ch 3, bps 5, samples 36 bits
    let mut w = u64::from_be_bytes(si[14..22].try_into().unwrap());
    w = (w & !0xF_FFFF_FFFF) | (total & 0xF_FFFF_FFFF);
    si[14..22].copy_from_slice(&w.to_be_bytes());
    si[22..38].copy_from_slice(&md5.finish().md5);
    // fixed-blocksize stream: min block = max block (the short last frame is allowed by the spec)
    let max = [si[6], si[7]];
    si[4..6].copy_from_slice(&max);
    let vc = vorbis_comment(tags);
    let mut out = BufWriter::new(File::create(path)?);
    out.write_all(b"fLaC")?;
    out.write_all(&si)?;
    let l = (vc.len() as u32).to_be_bytes();
    out.write_all(&[if last { 0x84 } else { 0x04 }, l[1], l[2], l[3]])?;
    out.write_all(&vc)?;
    out.write_all(&b[42..])?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm() -> Vec<u8> {
        (0..44100 * 4).map(|i: u32| ((i as f32 * 0.01).sin() * 120.0) as i8 as u8).collect()
    }

    fn tags() -> TrackTags {
        TrackTags {
            tags: Tags { title: Some("Song".into()), artist: Some("Band".into()), ..Default::default() },
            track: 3,
            tracks: 9,
            isrc: Some("USABC2600001".into()),
        }
    }

    #[test]
    fn wav_round_trip() {
        let dir = std::env::temp_dir().join(format!("burno-enc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.wav");
        let data = pcm();
        let mut w = WavWriter::create(&p, &tags()).unwrap();
        w.write(&data[..1000]).unwrap();
        w.write(&data[1000..]).unwrap();
        w.finish().unwrap();
        let a = crate::decode::open(&p).unwrap();
        let mut got = Vec::new();
        a.source.open().unwrap().read_to_end(&mut got).unwrap();
        assert_eq!(got, data);
        assert_eq!(a.tags.title.as_deref(), Some("Song"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn flac_round_trip() {
        let dir = std::env::temp_dir().join(format!("burno-flac-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.flac");
        let data = pcm();
        write_flac(&p, &data[..], data.len() as u64, &tags()).unwrap();
        assert!(std::fs::metadata(&p).unwrap().len() < data.len() as u64);
        let a = crate::decode::open(&p).unwrap();
        let mut got = Vec::new();
        a.source.open().unwrap().read_to_end(&mut got).unwrap();
        // decode pads to whole CD sectors; 44100 samples = exactly 75 sectors
        assert!(got == data, "FLAC round trip differs ({} vs {} bytes)", got.len(), data.len());
        assert_eq!(a.tags.title.as_deref(), Some("Song"));
        assert_eq!(a.tags.artist.as_deref(), Some("Band"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
