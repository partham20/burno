//! M9: raw CD sector building (sync, header, EDC/ECC) and the Q sub-channel (ECMA-130 §14, §22).
//!
//! Used by the simulator to answer READ CD with full 2352-byte sectors, by BIN dumps and by
//! image conversion (M10). ECC is the CIRC-independent Reed-Solomon product code of ECMA-130
//! Annex A (P: 86 × RS(26,24), Q: 52 × RS(45,43) over GF(2^8), x^8+x^4+x^3+x^2+1).

use crate::cdtext::crc16;
use crate::toc::Msf;

pub const RAW: usize = 2352;
pub const SUB: usize = 96;
pub const C2: usize = 294;
pub const SYNC: [u8; 12] = [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0];

struct Tables {
    f: [u8; 256],
    b: [u8; 256],
    edc: [u32; 256],
}

fn tables() -> &'static Tables {
    static T: std::sync::OnceLock<Tables> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = Tables { f: [0; 256], b: [0; 256], edc: [0; 256] };
        for i in 0..256u32 {
            let j = ((i << 1) ^ if i & 0x80 != 0 { 0x11D } else { 0 }) as u8;
            t.f[i as usize] = j;
            t.b[(i as u8 ^ j) as usize] = i as u8;
            let mut e = i;
            for _ in 0..8 {
                e = (e >> 1) ^ if e & 1 != 0 { 0xD801_8001 } else { 0 };
            }
            t.edc[i as usize] = e;
        }
        t
    })
}

/// CD-ROM EDC (CRC-32, polynomial (x^16+x^15+x^2+1)(x^16+x^2+x+1), LSB first).
pub fn edc(b: &[u8]) -> u32 {
    let t = tables();
    b.iter().fold(0u32, |e, &x| (e >> 8) ^ t.edc[((e ^ x as u32) & 0xFF) as usize])
}

fn ecc_block(s: &mut [u8], major_count: usize, minor_count: usize, major_mult: usize, minor_inc: usize, dest: usize) {
    let t = tables();
    let size = major_count * minor_count;
    for major in 0..major_count {
        let mut index = (major >> 1) * major_mult + (major & 1);
        let (mut a, mut b) = (0u8, 0u8);
        for _ in 0..minor_count {
            let x = s[12 + index];
            index += minor_inc;
            if index >= size {
                index -= size;
            }
            a ^= x;
            b ^= x;
            a = t.f[a as usize];
        }
        a = t.b[(t.f[a as usize] ^ b) as usize];
        s[dest + major] = a;
        s[dest + major + major_count] = a ^ b;
    }
}

/// P then Q parity over bytes 12..2076 (+P), written at 2076 and 2248.
pub fn ecc(s: &mut [u8]) {
    ecc_block(s, 86, 24, 2, 86, 0x81C);
    ecc_block(s, 52, 43, 86, 88, 0x8C8);
}

fn header(s: &mut [u8], lba: i32, mode: u8) {
    s[..12].copy_from_slice(&SYNC);
    let m = Msf::from_lba(lba);
    let bcd = |v: u8| ((v / 10) << 4) | (v % 10);
    s[12] = bcd(m.m);
    s[13] = bcd(m.s);
    s[14] = bcd(m.f);
    s[15] = mode;
}

/// Full Mode 1 sector from 2048 user bytes.
pub fn mode1(lba: i32, data: &[u8]) -> [u8; RAW] {
    let mut s = [0u8; RAW];
    header(&mut s, lba, 1);
    s[16..16 + 2048].copy_from_slice(&data[..2048]);
    let e = edc(&s[..0x810]);
    s[0x810..0x814].copy_from_slice(&e.to_le_bytes());
    ecc(&mut s);
    s
}

/// Mode 2 sector from 2336 bytes (formless, or XA with subheader already inside `data`).
/// When `data` starts with a Form 1 subheader, EDC/ECC are filled in.
pub fn mode2(lba: i32, data: &[u8]) -> [u8; RAW] {
    let mut s = [0u8; RAW];
    header(&mut s, lba, 2);
    s[16..RAW].copy_from_slice(&data[..2336]);
    s
}

/// User data of a raw sector by its mode byte: Mode 1 → 2048, Mode 2 → 2336, else (audio/unknown) whole.
pub fn user_data(s: &[u8]) -> &[u8] {
    if s[..12] != SYNC {
        return s;
    }
    match s[15] & 3 {
        1 => &s[16..16 + 2048],
        2 => &s[16..RAW],
        _ => s,
    }
}

/// True when a Mode 1 sector's EDC matches (cheap integrity check for dumps).
pub fn mode1_ok(s: &[u8]) -> bool {
    s[..12] == SYNC && s[15] & 3 == 1 && edc(&s[..0x810]).to_le_bytes() == s[0x810..0x814]
}

/// Formatted Q sub-channel (mode 1 position), 12 bytes with CRC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubQ {
    pub ctl: u8,
    pub adr: u8,
    pub track: u8,
    pub index: u8,
    /// Relative position inside the track (counts down in the pregap on real discs; we store absolute value).
    pub rel: u32,
    pub abs: i32,
}

fn bcd(v: u8) -> u8 {
    ((v / 10) << 4) | (v % 10)
}
fn unbcd(v: u8) -> u8 {
    (v >> 4) * 10 + (v & 0xF)
}

impl SubQ {
    pub fn encode(&self) -> [u8; 12] {
        let mut q = [0u8; 12];
        q[0] = self.ctl << 4 | self.adr;
        q[1] = bcd(self.track);
        q[2] = bcd(self.index);
        let r = self.rel;
        q[3] = bcd((r / 4500) as u8);
        q[4] = bcd((r / 75 % 60) as u8);
        q[5] = bcd((r % 75) as u8);
        let a = Msf::from_lba(self.abs);
        q[7] = bcd(a.m);
        q[8] = bcd(a.s);
        q[9] = bcd(a.f);
        let c = !crc16(&q[..10]);
        q[10..12].copy_from_slice(&c.to_be_bytes());
        q
    }

    /// Parse a mode 1 Q; `None` on CRC mismatch or other ADR.
    pub fn decode(q: &[u8]) -> Option<Self> {
        if (!crc16(&q[..10])).to_be_bytes() != [q[10], q[11]] || q[0] & 0xF != 1 {
            return None;
        }
        let msf = |b: &[u8]| unbcd(b[0]) as u32 * 4500 + unbcd(b[1]) as u32 * 75 + unbcd(b[2]) as u32;
        Some(Self {
            ctl: q[0] >> 4,
            adr: 1,
            track: unbcd(q[1]),
            index: unbcd(q[2]),
            rel: msf(&q[3..6]),
            abs: msf(&q[7..10]) as i32 - 150,
        })
    }
}

/// Raw interleaved P-W (96 bytes, bit 7 = P … bit 0 = W) from P flag and 12-byte Q.
pub fn interleave(p: bool, q: &[u8; 12]) -> [u8; SUB] {
    let mut s = [0u8; SUB];
    for (i, b) in s.iter_mut().enumerate() {
        if p {
            *b |= 0x80;
        }
        if q[i / 8] >> (7 - i % 8) & 1 != 0 {
            *b |= 0x40;
        }
    }
    s
}

/// Raw interleaved P-W → CloneCD/.sub layout (12 bytes per channel, P first).
pub fn deinterleave(raw: &[u8]) -> [u8; SUB] {
    let mut d = [0u8; SUB];
    for (i, &b) in raw.iter().take(SUB).enumerate() {
        for ch in 0..8 {
            if b >> (7 - ch) & 1 != 0 {
                d[ch * 12 + i / 8] |= 0x80 >> (i % 8);
            }
        }
    }
    d
}

/// CloneCD/.sub layout (12 bytes per channel, P first) → raw interleaved P-W. Inverse of [`deinterleave`].
pub fn interleave_pw(lin: &[u8]) -> [u8; SUB] {
    let mut r = [0u8; SUB];
    for (i, b) in r.iter_mut().enumerate() {
        for ch in 0..8 {
            if lin[ch * 12 + i / 8] & (0x80 >> (i % 8)) != 0 {
                *b |= 0x80 >> ch;
            }
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(x: u8) -> u8 {
        tables().f[x as usize]
    }

    /// Every P column and Q diagonal must be an RS codeword: syndromes S0 and S1 are zero.
    fn codewords_ok(s: &[u8]) -> bool {
        let syn = |v: &[u8]| {
            let s0 = v.iter().fold(0u8, |a, &b| a ^ b);
            let s1 = v.iter().fold(0u8, |a, &b| alpha(a) ^ b);
            s0 == 0 && s1 == 0
        };
        // P: 86 columns of 24 bytes + 2 parity
        let ok_p = (0..86).all(|m| {
            let mut v: Vec<u8> = (0..24).map(|k| s[12 + (m >> 1) * 2 + (m & 1) + k * 86]).collect();
            v.push(s[0x81C + m]);
            v.push(s[0x81C + m + 86]);
            syn(&v)
        });
        let ok_q = (0..52).all(|m| {
            let mut idx = (m >> 1) * 86 + (m & 1);
            let mut v = Vec::new();
            for _ in 0..43 {
                v.push(s[12 + idx]);
                idx = (idx + 88) % (52 * 43);
            }
            v.push(s[0x8C8 + m]);
            v.push(s[0x8C8 + m + 52]);
            syn(&v)
        });
        ok_p && ok_q
    }

    #[test]
    fn mode1_edc_ecc() {
        let data: Vec<u8> = (0..2048u32).map(|i| (i * 7 + 3) as u8).collect();
        let s = mode1(1234, &data);
        assert_eq!(&s[..12], &SYNC);
        assert_eq!(&s[12..16], &[0x00, 0x18, 0x34, 1]); // 1234+150 = 00:18:34
        assert!(mode1_ok(&s));
        assert_eq!(user_data(&s), &data[..]);
        assert!(codewords_ok(&s));
        let mut bad = s;
        bad[100] ^= 1;
        assert!(!mode1_ok(&bad));
        assert!(!codewords_ok(&bad));
    }

    #[test]
    fn subq_and_interleave() {
        let q = SubQ { ctl: 0, adr: 1, track: 2, index: 1, rel: 80, abs: 1000 };
        let e = q.encode();
        assert_eq!(SubQ::decode(&e), Some(q));
        let raw = interleave(true, &e);
        let d = deinterleave(&raw);
        assert_eq!(&d[..12], &[0xFF; 12]);
        assert_eq!(&d[12..24], &e);
        assert_eq!(&d[24..], &[0u8; 72]);
        let mut bad = e;
        bad[3] ^= 1;
        assert_eq!(SubQ::decode(&bad), None);
    }

    #[test]
    fn pw_round_trip() {
        let lin: Vec<u8> = (0..96u32).map(|i| (i.wrapping_mul(37) ^ 0x5A) as u8).collect();
        let raw = interleave_pw(&lin);
        assert_eq!(deinterleave(&raw)[..], lin[..]);
        let q = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        assert_eq!(interleave_pw(&deinterleave(&interleave(true, &q))), interleave(true, &q));
    }
}
