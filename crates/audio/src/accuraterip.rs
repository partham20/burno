//! AccurateRip: disc IDs, per-track v1/v2 checksums, database file parsing and matching.
//!
//! Checksums follow the published algorithm (sum of sample × position, positions 1-based; the
//! first 5 sectors of the first track and the last 5 of the last track are skipped). The
//! database answer `dBAR-NNN-id1-id2-cddb.bin` is a list of pressings, each 13-byte header
//! (count, id1, id2, cddb; LE) + 9 bytes per track (confidence, CRC, CRC of frame 450).

use burno_core::rip::CdDisc;

const SKIP: u32 = 5 * 588;

/// Track offsets used for the IDs: audio tracks of the first session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArToc {
    pub starts: Vec<u32>,
    pub lead_out: u32,
    /// All tracks + real lead-out for the CDDB/freedb ID.
    pub cddb_starts: Vec<u32>,
    pub cddb_lead_out: u32,
}

impl ArToc {
    /// CD-Extra (audio session then a data session): the AR lead-out is data start − 11400.
    pub fn from_disc(d: &CdDisc) -> Self {
        let s0 = d.tracks.first().map(|t| t.session).unwrap_or(1);
        let first: Vec<_> = d.tracks.iter().filter(|t| t.session == s0).collect();
        let lead_out = match d.tracks.iter().find(|t| t.session != s0 && !t.audio) {
            Some(data) => data.start.saturating_sub(11_400),
            None => d.lead_out,
        };
        Self {
            starts: first.iter().map(|t| t.start).collect(),
            lead_out,
            cddb_starts: d.tracks.iter().map(|t| t.start).collect(),
            cddb_lead_out: d.lead_out,
        }
    }

    pub fn id1(&self) -> u32 {
        self.starts.iter().fold(self.lead_out, |a, &s| a.wrapping_add(s))
    }

    pub fn id2(&self) -> u32 {
        let n = self.starts.len() as u32;
        self.starts
            .iter()
            .enumerate()
            .fold(self.lead_out.wrapping_mul(n + 1), |a, (i, &s)| a.wrapping_add(s.max(1).wrapping_mul(i as u32 + 1)))
    }

    pub fn cddb(&self) -> u32 {
        let digits = |mut v: u32| {
            let mut s = 0;
            while v > 0 {
                s += v % 10;
                v /= 10;
            }
            s
        };
        let n: u32 = self.cddb_starts.iter().map(|&s| digits((s + 150) / 75)).sum();
        let first = self.cddb_starts.first().copied().unwrap_or(0);
        let t = (self.cddb_lead_out + 150) / 75 - (first + 150) / 75;
        (n % 255) << 24 | t << 8 | self.cddb_starts.len() as u32
    }

    /// Path of the database file on the AccurateRip server.
    pub fn url(&self) -> String {
        let id1 = self.id1();
        format!(
            "http://www.accuraterip.com/accuraterip/{:x}/{:x}/{:x}/dBAR-{:03}-{:08x}-{:08x}-{:08x}.bin",
            id1 & 0xF,
            id1 >> 4 & 0xF,
            id1 >> 8 & 0xF,
            self.starts.len(),
            id1,
            self.id2(),
            self.cddb()
        )
    }
}

/// Incremental v1/v2 checksum of one track's PCM (16-bit LE stereo).
#[derive(Debug, Clone)]
pub struct ArCrc {
    pos: u32,
    from: u32,
    to: u32,
    pub v1: u32,
    pub v2: u32,
    rest: Vec<u8>,
}

impl ArCrc {
    /// `index` 1-based among `count` AR tracks; `samples` = track length in samples.
    pub fn new(index: usize, count: usize, samples: u32) -> Self {
        let from = if index == 1 { SKIP } else { 0 };
        let to = if index == count { samples.saturating_sub(SKIP) } else { samples };
        Self { pos: 1, from, to, v1: 0, v2: 0, rest: Vec::new() }
    }

    pub fn update(&mut self, b: &[u8]) {
        if self.rest.is_empty() {
            let whole = b.len() / 4 * 4;
            self.feed(&b[..whole]);
            self.rest = b[whole..].to_vec();
        } else {
            let mut buf = std::mem::take(&mut self.rest);
            buf.extend_from_slice(b);
            let whole = buf.len() / 4 * 4;
            self.feed(&buf[..whole]);
            self.rest = buf[whole..].to_vec();
        }
    }

    fn feed(&mut self, b: &[u8]) {
        for s in b.chunks_exact(4) {
            let v = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
            if self.pos >= self.from && self.pos <= self.to {
                self.v1 = self.v1.wrapping_add(v.wrapping_mul(self.pos));
                let p = v as u64 * self.pos as u64;
                self.v2 = self.v2.wrapping_add(p as u32).wrapping_add((p >> 32) as u32);
            }
            self.pos = self.pos.wrapping_add(1);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArPressing {
    pub id1: u32,
    pub id2: u32,
    pub cddb: u32,
    /// Per track: (confidence, CRC, CRC of frame 450).
    pub tracks: Vec<(u8, u32, u32)>,
}

pub fn parse_db(mut b: &[u8]) -> Vec<ArPressing> {
    let le = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let mut out = Vec::new();
    while b.len() >= 13 {
        let n = b[0] as usize;
        if b.len() < 13 + 9 * n {
            break;
        }
        let tracks = (0..n).map(|i| &b[13 + 9 * i..]).map(|t| (t[0], le(&t[1..]), le(&t[5..]))).collect();
        out.push(ArPressing { id1: le(&b[1..]), id2: le(&b[5..]), cddb: le(&b[9..]), tracks });
        b = &b[13 + 9 * n..];
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArResult {
    /// Matched with the highest confidence found and the algorithm version.
    Match {
        confidence: u32,
        version: u8,
    },
    /// Disc is in the database but this track's checksum is not.
    NoMatch {
        best_confidence: u32,
    },
    NotPresent,
}

/// Look up track `index` (1-based) of `toc` in the database answer.
pub fn check(db: &[ArPressing], toc: &ArToc, index: usize, crc: &ArCrc) -> ArResult {
    let mine: Vec<_> =
        db.iter().filter(|p| p.id1 == toc.id1() && p.id2 == toc.id2() && p.tracks.len() >= index).collect();
    if mine.is_empty() {
        return ArResult::NotPresent;
    }
    let mut best: Option<(u32, u8)> = None;
    let mut most = 0u32;
    for p in &mine {
        let (conf, c, _) = p.tracks[index - 1];
        most = most.max(conf as u32);
        let v = if c == crc.v2 && c != 0 {
            Some(2)
        } else if c == crc.v1 && c != 0 {
            Some(1)
        } else {
            None
        };
        if let Some(v) = v {
            if best.is_none_or(|b| conf as u32 > b.0) {
                best = Some((conf as u32, v));
            }
        }
    }
    match best {
        Some((confidence, version)) => ArResult::Match { confidence, version },
        None => ArResult::NoMatch { best_confidence: most },
    }
}

/// AccurateRip drive offset database (`DriveOffsets.bin`): records of 69 bytes, offset i16 LE
/// then the drive name (`VENDOR - MODEL`, 32 bytes). Remaining bytes (submission counts) ignored.
pub fn parse_offsets(b: &[u8]) -> Vec<(String, i32)> {
    b.chunks_exact(69)
        .map(|r| {
            let name: String = r[2..34].iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
            (name.trim().to_string(), i16::from_le_bytes([r[0], r[1]]) as i32)
        })
        .collect()
}

/// Offset for an INQUIRY vendor/product (compared without repeated spaces, case-insensitive).
pub fn find_offset(db: &[(String, i32)], vendor: &str, product: &str) -> Option<i32> {
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_uppercase();
    let want = norm(&format!("{} - {}", vendor.trim(), product.trim()));
    db.iter().find(|(n, _)| norm(n) == want).map(|&(_, o)| o)
}

#[cfg(feature = "net")]
/// HTTP GET; `Ok(None)` on 404 (disc or drive not in the database).
pub fn fetch(url: &str) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    match ureq::get(url).timeout(std::time::Duration::from_secs(20)).call() {
        Ok(r) => {
            let mut v = Vec::new();
            r.into_reader().take(16 << 20).read_to_end(&mut v)?;
            Ok(Some(v))
        }
        Err(ureq::Error::Status(404, _)) => Ok(None),
        Err(e) => Err(std::io::Error::other(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toc() -> ArToc {
        ArToc {
            starts: vec![0, 15000, 30000],
            lead_out: 45000,
            cddb_starts: vec![0, 15000, 30000],
            cddb_lead_out: 45000,
        }
    }

    #[test]
    fn ids() {
        let t = toc();
        assert_eq!(t.id1(), 90000);
        assert_eq!(t.id2(), 1 + 30000 + 90000 + 45000 * 4);
        // digits of 2, 202, 402 seconds = 2 + 4 + 6 = 12; length 600 s; 3 tracks
        assert_eq!(t.cddb(), 12 << 24 | 600 << 8 | 3);
        assert!(t.url().ends_with("/0/9/f/dBAR-003-00015f90-000493e1-0c025803.bin"), "{}", t.url());
    }

    #[test]
    fn checksums_and_match() {
        let samples = 20 * 588;
        let pcm: Vec<u8> = (0..samples * 4).map(|i| (i * 13 % 251) as u8).collect();
        let mut a = ArCrc::new(1, 3, samples as u32);
        for c in pcm.chunks(1001) {
            a.update(c);
        }
        let mut b = ArCrc::new(1, 3, samples as u32);
        b.update(&pcm);
        assert_eq!((a.v1, a.v2), (b.v1, b.v2));
        // reference: direct formula
        let (mut v1, mut v2) = (0u32, 0u32);
        for (i, s) in pcm.chunks(4).enumerate() {
            let p = i as u32 + 1;
            if p >= SKIP {
                let v = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                v1 = v1.wrapping_add(v.wrapping_mul(p));
                let m = v as u64 * p as u64;
                v2 = v2.wrapping_add(m as u32).wrapping_add((m >> 32) as u32);
            }
        }
        assert_eq!((a.v1, a.v2), (v1, v2));
        let t = toc();
        let mut db = vec![3u8];
        for x in [t.id1(), t.id2(), t.cddb()] {
            db.extend(x.to_le_bytes());
        }
        for (conf, crc) in [(7u8, a.v2), (5, 1), (9, 2)] {
            db.push(conf);
            db.extend(crc.to_le_bytes());
            db.extend(0u32.to_le_bytes());
        }
        let db = parse_db(&db);
        assert_eq!(check(&db, &t, 1, &a), ArResult::Match { confidence: 7, version: 2 });
        assert_eq!(check(&db, &t, 2, &a), ArResult::NoMatch { best_confidence: 5 });
        let other = ArToc { lead_out: 1, ..t.clone() };
        assert_eq!(check(&db, &other, 1, &a), ArResult::NotPresent);
    }

    #[test]
    fn offsets_db() {
        let mut r = vec![0u8; 69 * 2];
        r[..2].copy_from_slice(&6i16.to_le_bytes());
        r[2..2 + 25].copy_from_slice(b"PIONEER  - BD-RW  BDR-209");
        r[69..71].copy_from_slice(&(-472i16).to_le_bytes());
        r[71..71 + 15].copy_from_slice(b"HL-DT-ST - GH24");
        let db = parse_offsets(&r);
        assert_eq!(find_offset(&db, "PIONEER ", "BD-RW   BDR-209"), Some(6));
        assert_eq!(find_offset(&db, "HL-DT-ST", "GH24"), Some(-472));
        assert_eq!(find_offset(&db, "X", "Y"), None);
    }
}
