//! CD-Text (Red Book annex / MMC "CD-Text format in the lead-in"): pack encoder and decoder,
//! and the 6-bit R-W symbol layout written in the lead-in.
//!
//! One block (language) only, character code ISO 8859-1. Pack types written: 80h title,
//! 81h performer, 82h songwriter, 83h composer, 85h message, 8Fh size information.

use crate::error::MmcError;

pub const TITLE: u8 = 0x80;
pub const PERFORMER: u8 = 0x81;
pub const SONGWRITER: u8 = 0x82;
pub const COMPOSER: u8 = 0x83;
pub const MESSAGE: u8 = 0x85;
pub const SIZE_INFO: u8 = 0x8F;
const TEXT_TYPES: [u8; 5] = [TITLE, PERFORMER, SONGWRITER, COMPOSER, MESSAGE];

/// Text for the disc (index 0) and each track (index n).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CdText {
    pub first_track: u8,
    /// `items[i]` = (type, per-entry strings: [disc, track first, …]).
    pub items: Vec<(u8, Vec<String>)>,
}

impl CdText {
    pub fn new(first_track: u8) -> Self {
        CdText { first_track, items: Vec::new() }
    }

    /// Set `ty` for the disc (`track` = 0) or a track (absolute track number).
    pub fn set(&mut self, ty: u8, track: u8, text: &str) {
        let i = if track == 0 { 0 } else { (track - self.first_track + 1) as usize };
        let e = match self.items.iter_mut().find(|(t, _)| *t == ty) {
            Some(e) => e,
            None => {
                self.items.push((ty, Vec::new()));
                self.items.sort_by_key(|x| x.0);
                self.items.iter_mut().find(|(t, _)| *t == ty).unwrap()
            }
        };
        if e.1.len() <= i {
            e.1.resize(i + 1, String::new());
        }
        e.1[i] = text.to_string();
    }

    pub fn get(&self, ty: u8, track: u8) -> Option<&str> {
        let i = if track == 0 { 0 } else { (track.checked_sub(self.first_track)? + 1) as usize };
        self.items.iter().find(|(t, _)| *t == ty)?.1.get(i).map(|s| s.as_str()).filter(|s| !s.is_empty())
    }

    pub fn is_empty(&self) -> bool {
        self.items.iter().all(|(_, v)| v.iter().all(|s| s.is_empty()))
    }

    /// Encode to 18-byte packs (with CRC) for a disc with tracks `first_track..=last_track`.
    pub fn encode(&self, last_track: u8) -> Vec<[u8; 18]> {
        let n_entries = (last_track - self.first_track + 2) as usize;
        let mut packs: Vec<[u8; 16]> = Vec::new();
        let mut counts = [0u8; 16];
        for ty in TEXT_TYPES {
            let Some((_, v)) = self.items.iter().find(|(t, _)| *t == ty) else { continue };
            if v.iter().all(|s| s.is_empty()) {
                continue;
            }
            // Concatenated null-terminated strings with their entry (track) numbers.
            let mut chars: Vec<(u8, u8)> = Vec::new(); // (byte, track number)
            for e in 0..n_entries {
                let tno = if e == 0 { 0 } else { self.first_track + e as u8 - 1 };
                let s = v.get(e).map(|s| s.as_str()).unwrap_or("");
                for c in s.chars() {
                    chars.push((u32::from(c).try_into().unwrap_or(b'?'), tno));
                }
                chars.push((0, tno));
            }
            let mut pos_in_entry = 0usize;
            let mut entry_of_prev = 0u8;
            let mut i = 0;
            while i < chars.len() {
                let mut p = [0u8; 16];
                p[0] = ty;
                p[1] = chars[i].1;
                if chars[i].1 != entry_of_prev {
                    pos_in_entry = 0;
                    entry_of_prev = chars[i].1;
                }
                // Characters of this entry already output before this pack (0..15).
                p[3] = pos_in_entry.min(15) as u8;
                for k in 0..12 {
                    if let Some(&(b, t)) = chars.get(i + k) {
                        p[4 + k] = b;
                        if t != entry_of_prev {
                            entry_of_prev = t;
                            pos_in_entry = 0;
                        }
                        pos_in_entry += 1;
                    }
                }
                i += 12;
                packs.push(p);
                counts[(ty & 0x0F) as usize] += 1;
            }
        }
        // Size information: 3 packs.
        counts[0x0F] = 3;
        let total = packs.len() + 3;
        let mut info = [0u8; 36];
        info[0] = 0x00; // ISO 8859-1
        info[1] = self.first_track;
        info[2] = last_track;
        info[3] = 0;
        info[4..20].copy_from_slice(&counts);
        info[20] = (total - 1) as u8;
        info[28] = 0x09; // English
        for k in 0..3 {
            let mut p = [0u8; 16];
            p[0] = SIZE_INFO;
            p[1] = k as u8;
            p[4..16].copy_from_slice(&info[k * 12..k * 12 + 12]);
            packs.push(p);
        }
        packs
            .into_iter()
            .enumerate()
            .map(|(seq, mut p)| {
                p[2] = seq as u8;
                let crc = !crc16(&p);
                let mut o = [0u8; 18];
                o[..16].copy_from_slice(&p);
                o[16..].copy_from_slice(&crc.to_be_bytes());
                o
            })
            .collect()
    }

    /// Decode packs (block 0, ISO 8859-1 text types only); packs with a bad CRC are skipped.
    pub fn decode(packs: &[[u8; 18]]) -> Self {
        let mut first = 1u8;
        if let Some(p) = packs.iter().find(|p| p[0] == SIZE_INFO && p[1] == 0 && pack_ok(p)) {
            first = p[5].max(1);
        }
        let mut out = CdText::new(first);
        for ty in TEXT_TYPES {
            let mut ps: Vec<&[u8; 18]> =
                packs.iter().filter(|p| p[0] == ty && p[3] & 0x70 == 0 && pack_ok(p)).collect();
            ps.sort_by_key(|p| p[2]);
            ps.dedup_by_key(|p| p[2]);
            let Some(start) = ps.first().map(|p| p[1]) else { continue };
            let mut tno = start;
            let mut cur = String::new();
            for p in ps {
                for &b in &p[4..16] {
                    if b == 0 {
                        out.set(ty, tno, &cur);
                        cur.clear();
                        tno = if tno == 0 { first } else { tno.saturating_add(1) };
                    } else {
                        cur.push(b as char);
                    }
                }
            }
        }
        out
    }
}

fn pack_ok(p: &[u8; 18]) -> bool {
    !crc16(&p[..16]) == u16::from_be_bytes([p[16], p[17]])
}

/// CRC-16/CCITT (poly 1021h, init 0); CD-Text stores its inverse.
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

/// Four packs as 96 R-W symbols, 6 bits each in the low bits of a byte (24 symbols per pack).
pub fn packs_to_rw(packs: &[[u8; 18]; 4]) -> [u8; 96] {
    let mut out = [0u8; 96];
    for (k, p) in packs.iter().enumerate() {
        for s in 0..24 {
            let bit = s * 6;
            let mut v = 0u8;
            for b in 0..6 {
                let i = bit + b;
                v = (v << 1) | ((p[i / 8] >> (7 - i % 8)) & 1);
            }
            out[k * 24 + s] = v;
        }
    }
    out
}

pub fn rw_to_packs(rw: &[u8]) -> Result<[[u8; 18]; 4], MmcError> {
    if rw.len() != 96 {
        return Err(MmcError::BadResponse("R-W block length"));
    }
    let mut out = [[0u8; 18]; 4];
    for (k, p) in out.iter_mut().enumerate() {
        for s in 0..24 {
            let v = rw[k * 24 + s] & 0x3F;
            for b in 0..6 {
                let i = s * 6 + b;
                if v >> (5 - b) & 1 != 0 {
                    p[i / 8] |= 1 << (7 - i % 8);
                }
            }
        }
    }
    Ok(out)
}

/// The lead-in blocks for `packs`, repeated to fill `blocks` blocks (4 packs per block).
pub fn lead_in(packs: &[[u8; 18]], blocks: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(blocks as usize * 96);
    let mut i = 0usize;
    for _ in 0..blocks {
        let four = [0, 1, 2, 3].map(|k| packs[(i + k) % packs.len()]);
        i += 4;
        v.extend_from_slice(&packs_to_rw(&four));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_round_trip() {
        let mut t = CdText::new(1);
        t.set(TITLE, 0, "Holiday Mix");
        t.set(PERFORMER, 0, "Various");
        t.set(TITLE, 1, "Beach");
        t.set(TITLE, 2, "A rather long song title that spans packs");
        t.set(TITLE, 3, "Café");
        t.set(PERFORMER, 2, "Someone");
        let packs = t.encode(3);
        assert!(packs.iter().all(pack_ok));
        assert_eq!(packs.iter().filter(|p| p[0] == SIZE_INFO).count(), 3);
        let seqs: Vec<u8> = packs.iter().map(|p| p[2]).collect();
        assert_eq!(seqs, (0..packs.len() as u8).collect::<Vec<_>>());
        // Size info: counts and last sequence number.
        let info: Vec<u8> = packs.iter().filter(|p| p[0] == SIZE_INFO).flat_map(|p| p[4..16].to_vec()).collect();
        assert_eq!((info[1], info[2]), (1, 3));
        assert_eq!(info[4] as usize, packs.iter().filter(|p| p[0] == TITLE).count());
        assert_eq!(info[20] as usize, packs.len() - 1);
        let d = CdText::decode(&packs);
        assert_eq!(d.get(TITLE, 0), Some("Holiday Mix"));
        assert_eq!(d.get(TITLE, 2), Some("A rather long song title that spans packs"));
        assert_eq!(d.get(TITLE, 3), Some("Café"));
        assert_eq!(d.get(PERFORMER, 1), None);
        assert_eq!(d.get(PERFORMER, 2), Some("Someone"));
        // First pack of track 2's title starts mid-pack: tno of the first char, char position.
        let p = packs.iter().find(|p| p[0] == TITLE && p[1] == 2).unwrap();
        assert!(p[3] <= 15);
    }

    #[test]
    fn rw_symbols() {
        let mut t = CdText::new(1);
        t.set(TITLE, 0, "X");
        let p = t.encode(1);
        let four = [p[0], p[1], p[2], p[3]];
        let rw = packs_to_rw(&four);
        assert!(rw.iter().all(|&b| b < 64));
        assert_eq!(rw_to_packs(&rw).unwrap(), four);
        assert_eq!(lead_in(&p, 10).len(), 960);
    }
}
