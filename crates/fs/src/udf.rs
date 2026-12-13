//! UDF 1.02 / 2.01 / 2.50 / 2.60 bridge (ECMA-167 + OSTA UDF) written alongside ISO 9660 in the same image.
//!
//! Fixed layout used by the builder (absolute sectors, relative to the session start):
//! VRS right after the ISO terminator (BEA01, NSR02/NSR03, TEA01) · main VDS 32–37 · reserve VDS
//! 48–53 · LVID 64 + TD 65 · AVDP 256 · partition from 257 to the sector before the final AVDP,
//! which is the image's last sector. Partition block 0 is the File Set Descriptor, block 1 its
//! terminator, then for each folder a File Entry plus its FID data, then one File Entry per file.
//! File data is shared with the ISO 9660 extents. UDF 1.02/2.01 use plain File Entries.
//!
//! UDF 2.50/2.60 (BD): the same layout, but the FSD, folders and file entries live in a
//! metadata partition (type 2 map over partition 0) whose content is stored twice (Metadata
//! File + Metadata Mirror File, both aligned to 32 sectors); entries are Extended File Entries
//! and file data is addressed with long_ads into partition 0. No metadata bitmap (read-only).

use crate::time::DateTime;

pub const AVDP_LBA: u32 = 256;
pub const PART_START: u32 = 257;
const MAIN_VDS: u32 = 32;
const RESERVE_VDS: u32 = 48;
const LVID: u32 = 64;
const VDS_LEN: u32 = 6;
/// Largest short_ad extent: multiple of 2048 below 2^30.
pub const MAX_AD: u64 = 0x3FFF_F800;
const FE_HDR: usize = 176;
const EFE_HDR: usize = 216;
/// Metadata partition allocation and alignment unit (32 blocks = one BD ECC cluster).
pub const META_ALIGN: u32 = 32;
const SECTOR: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UdfRev {
    V102,
    V201,
    /// Metadata partition (BD-ROM / BD-Video).
    V250,
    /// As 2.50, for pseudo-overwrite BD-R; written the same way for a closed disc.
    V260,
}

impl UdfRev {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim_start_matches('v') {
            "1.02" | "102" => Some(UdfRev::V102),
            "2.01" | "201" => Some(UdfRev::V201),
            "2.50" | "250" => Some(UdfRev::V250),
            "2.60" | "260" => Some(UdfRev::V260),
            _ => None,
        }
    }
    pub fn bcd(self) -> u16 {
        match self {
            UdfRev::V102 => 0x0102,
            UdfRev::V201 => 0x0201,
            UdfRev::V250 => 0x0250,
            UdfRev::V260 => 0x0260,
        }
    }
    /// Written with a metadata partition (and Extended File Entries).
    pub fn metadata(self) -> bool {
        matches!(self, UdfRev::V250 | UdfRev::V260)
    }
    fn desc_ver(self) -> u16 {
        match self {
            UdfRev::V102 => 2,
            _ => 3,
        }
    }
    fn nsr(self) -> &'static [u8; 5] {
        match self {
            UdfRev::V102 => b"NSR02",
            _ => b"NSR03",
        }
    }
}

// --------------------------------------------------------------------------------------------
// Primitives

/// CRC-ITU-T (poly 0x1021, init 0, MSB first), ECMA-167 7.2.6.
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

/// Fill in the 16-byte descriptor tag at the start of `d` (CRC over `d[16..]`).
pub fn tag(d: &mut [u8], id: u16, ver: u16, location: u32) {
    d[0..2].copy_from_slice(&id.to_le_bytes());
    d[2..4].copy_from_slice(&ver.to_le_bytes());
    d[6..8].copy_from_slice(&1u16.to_le_bytes()); // serial
    let crc_len = (d.len() - 16) as u16;
    let crc = crc16(&d[16..]);
    d[8..10].copy_from_slice(&crc.to_le_bytes());
    d[10..12].copy_from_slice(&crc_len.to_le_bytes());
    d[12..16].copy_from_slice(&location.to_le_bytes());
    d[4] = 0;
    d[4] = tag_checksum(&d[..16]);
}

pub fn tag_checksum(t: &[u8]) -> u8 {
    t[..16].iter().enumerate().filter(|(i, _)| *i != 4).fold(0u8, |s, (_, &b)| s.wrapping_add(b))
}

/// OSTA CS0 compressed unicode: 8-bit when every character fits, else 16-bit big endian.
pub fn cs0(s: &str, max_bytes: usize) -> Vec<u8> {
    if s.is_empty() {
        return Vec::new();
    }
    let narrow = s.chars().all(|c| (c as u32) < 0x100);
    let mut v = vec![if narrow { 8 } else { 16 }];
    for c in s.chars() {
        let need = if narrow { 1 } else { 2 };
        if v.len() + need > max_bytes {
            break;
        }
        if narrow {
            v.push(c as u32 as u8);
        } else {
            let u = u16::try_from(c as u32).unwrap_or(b'_' as u16);
            v.extend_from_slice(&u.to_be_bytes());
        }
    }
    v
}

pub fn decode_cs0(b: &[u8]) -> String {
    match b.first() {
        Some(8) => b[1..].iter().map(|&c| c as char).collect(),
        Some(16) => {
            let u: Vec<u16> = b[1..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&u)
        }
        _ => String::new(),
    }
}

/// dstring of `n` bytes: CS0 then the used length in the last byte.
fn dstring(s: &str, n: usize) -> Vec<u8> {
    let mut v = cs0(s, n - 1);
    let used = v.len() as u8;
    v.resize(n - 1, 0);
    v.push(used);
    v
}

fn charspec() -> [u8; 64] {
    let mut c = [0u8; 64];
    c[1..24].copy_from_slice(b"OSTA Compressed Unicode");
    c
}

fn regid(ident: &[u8], suffix: [u8; 8]) -> [u8; 32] {
    let mut r = [0u8; 32];
    r[1..1 + ident.len()].copy_from_slice(ident);
    r[24..32].copy_from_slice(&suffix);
    r
}

fn domain_id(rev: UdfRev) -> [u8; 32] {
    let b = rev.bcd().to_le_bytes();
    regid(b"*OSTA UDF Compliant", [b[0], b[1], 0, 0, 0, 0, 0, 0])
}

fn udf_id(ident: &[u8], rev: UdfRev) -> [u8; 32] {
    let b = rev.bcd().to_le_bytes();
    regid(ident, [b[0], b[1], 0, 0, 0, 0, 0, 0])
}

fn impl_id() -> [u8; 32] {
    regid(b"*BURNO", [0; 8])
}

pub fn timestamp(t: &DateTime) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[0..2].copy_from_slice(&0x1000u16.to_le_bytes()); // local time, offset 0 (UTC)
    b[2..4].copy_from_slice(&t.year.to_le_bytes());
    b[4] = t.month;
    b[5] = t.day;
    b[6] = t.hour;
    b[7] = t.min;
    b[8] = t.sec;
    b
}

fn long_ad(len: u32, block: u32, part: u16, uid: Option<u64>) -> [u8; 16] {
    let mut a = [0u8; 16];
    a[0..4].copy_from_slice(&len.to_le_bytes());
    a[4..8].copy_from_slice(&block.to_le_bytes());
    a[8..10].copy_from_slice(&part.to_le_bytes());
    if let Some(u) = uid {
        a[12..16].copy_from_slice(&(u as u32).to_le_bytes()); // UDF 2.00 2.3.10.1: UDF unique id
    }
    a
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

// --------------------------------------------------------------------------------------------
// Input and layout

/// A folder as the UDF writer sees it.
pub struct UDir {
    pub parent: usize,
    pub mtime: DateTime,
    /// (name, is_dir, index into dirs or files)
    pub children: Vec<(String, bool, usize)>,
}

pub struct UFile {
    /// Absolute sector of the data (shared with ISO 9660).
    pub lba: u32,
    pub size: u64,
    pub mtime: DateTime,
}

pub struct Plan {
    pub dir_fe: Vec<u32>,
    pub dir_data: Vec<(u32, u32)>,
    pub file_fe: Vec<u32>,
    /// UDF 2.50/2.60 metadata partition.
    pub meta: Option<Meta>,
    /// First absolute sector after the UDF metadata.
    pub end: u32,
}

/// Where the metadata partition's content (main copy and mirror) sits, in absolute sectors.
pub struct Meta {
    pub start: u32,
    pub blocks: u32,
    pub mirror: u32,
}

fn fid_len(name: &str) -> usize {
    (38 + cs0(name, 255).len()).div_ceil(4) * 4
}

fn dir_bytes(d: &UDir) -> u32 {
    (40 + d.children.iter().map(|(n, _, _)| fid_len(n)).sum::<usize>()) as u32
}

/// Allocate UDF metadata starting at absolute `base + PART_START + 2`.
///
/// UDF 2.50/2.60: physical partition blocks 0 and 1 hold the Metadata File and Metadata Mirror
/// File entries; the metadata (FSD, folders, file entries) is laid out from the next sector that
/// is a multiple of [`META_ALIGN`] and copied once more right after it for the mirror. Both
/// copies are a whole number of allocation units long.
pub fn plan(dirs: &[UDir], files: usize, base: u32, rev: UdfRev) -> Plan {
    let pstart = base + PART_START;
    let meta_start = if rev.metadata() { (pstart + 2).div_ceil(META_ALIGN) * META_ALIGN } else { pstart };
    let mut lba = meta_start + 2;
    let mut dir_fe = Vec::with_capacity(dirs.len());
    let mut dir_data = Vec::with_capacity(dirs.len());
    for d in dirs {
        dir_fe.push(lba);
        lba += 1;
        let n = dir_bytes(d);
        dir_data.push((lba, n));
        lba += n.div_ceil(SECTOR as u32);
    }
    let file_fe: Vec<u32> = (0..files as u32).map(|i| lba + i).collect();
    lba += files as u32;
    let meta = rev.metadata().then(|| {
        let blocks = (lba - meta_start).div_ceil(META_ALIGN) * META_ALIGN;
        lba = meta_start + 2 * blocks;
        Meta { start: meta_start, blocks, mirror: meta_start + blocks }
    });
    Plan { dir_fe, dir_data, file_fe, meta, end: lba }
}

/// Bytes a File Entry needs for its allocation descriptors (data of `size` bytes, one extent
/// per [`MAX_AD`]).
pub fn too_many_extents(size: u64, rev: UdfRev) -> bool {
    let (hdr, ad) = if rev.metadata() { (EFE_HDR, 16) } else { (FE_HDR, 8) };
    size.div_ceil(MAX_AD) as usize * ad > SECTOR - hdr
}

pub struct Volume<'a> {
    pub rev: UdfRev,
    pub label: &'a str,
    pub now: DateTime,
    /// Session start (absolute sector of image sector 0).
    pub base: u32,
    /// Absolute sector of the final AVDP (image's last sector).
    pub last: u32,
}

/// Every UDF sector to write: (absolute sector, bytes ≤ 2048 or a multi-sector run).
pub fn generate(v: &Volume, dirs: &[UDir], files: &[UFile], p: &Plan) -> Vec<(u32, Vec<u8>)> {
    let rev = v.rev;
    let ver = rev.desc_ver();
    let pstart = v.base + PART_START;
    let plen = v.last - pstart;
    // Physical partition (0) block of an absolute sector.
    let prel = |abs: u32| abs - pstart;
    // Block in the partition that holds the metadata: the metadata partition (1) for UDF 2.50+.
    let mstart = p.meta.as_ref().map_or(pstart, |m| m.start);
    let mrel = |abs: u32| abs - mstart;
    let mpart: u16 = if p.meta.is_some() { 1 } else { 0 };
    let mut out = Vec::new();
    // Metadata sectors go to the main copy and, for UDF 2.50+, to the mirror as well.
    let emit = |out: &mut Vec<(u32, Vec<u8>)>, abs: u32, b: Vec<u8>| {
        if let Some(m) = &p.meta {
            out.push((abs - m.start + m.mirror, b.clone()));
        }
        out.push((abs, b));
    };

    // Unique IDs: root 0, others from 16 (UDF 3.2.1.1).
    let mut uid = 16u64;
    let mut dir_uid = vec![0u64; dirs.len()];
    for u in dir_uid.iter_mut().skip(1) {
        *u = uid;
        uid += 1;
    }
    let file_uid: Vec<u64> = (0..files.len())
        .map(|_| {
            uid += 1;
            uid - 1
        })
        .collect();

    // Volume Recognition Sequence follows the ISO terminator; written by the caller at its own sectors.

    // Main and reserve VDS.
    let vsid = format!("{:08X}{:08X}BURNO", v.now.year as u32 * 10000 + v.now.month as u32 * 100 + v.now.day as u32, {
        let t = v.now;
        t.hour as u32 * 3600 + t.min as u32 * 60 + t.sec as u32
    });
    let maps: Vec<u8> = match &p.meta {
        None => vec![1, 6, 1, 0, 0, 0],
        Some(m) => {
            let mut b = vec![0u8; 70];
            b[0..6].copy_from_slice(&[1, 6, 1, 0, 0, 0]);
            let t = &mut b[6..];
            t[0] = 2;
            t[1] = 64;
            t[4..36].copy_from_slice(&udf_id(b"*UDF Metadata Partition", rev));
            put16(t, 36, 1); // volume sequence number
            put16(t, 38, 0); // partition number
            put32(t, 40, 0); // Metadata File entry: physical block 0
            put32(t, 44, 1); // Metadata Mirror File entry: physical block 1
            put32(t, 48, u32::MAX); // no Metadata Bitmap File (read-only)
            put32(t, 52, META_ALIGN); // allocation unit
            put16(t, 56, META_ALIGN as u16); // alignment unit
            t[58] = 1; // duplicate metadata: the mirror is a separate copy
            debug_assert!(m.blocks % META_ALIGN == 0);
            b
        }
    };
    for start in [MAIN_VDS, RESERVE_VDS] {
        let at = v.base + start;
        let mut pvd = vec![0u8; 512];
        put32(&mut pvd, 16, 1);
        put32(&mut pvd, 20, 0);
        pvd[24..56].copy_from_slice(&dstring(v.label, 32));
        put16(&mut pvd, 56, 1);
        put16(&mut pvd, 58, 1);
        put16(&mut pvd, 60, 2);
        put16(&mut pvd, 62, 2);
        put32(&mut pvd, 64, 1);
        put32(&mut pvd, 68, 1);
        pvd[72..200].copy_from_slice(&dstring(&vsid, 128));
        pvd[200..264].copy_from_slice(&charspec());
        pvd[264..328].copy_from_slice(&charspec());
        pvd[344..376].copy_from_slice(&impl_id());
        pvd[376..388].copy_from_slice(&timestamp(&v.now));
        pvd[388..420].copy_from_slice(&impl_id());
        tag(&mut pvd, 1, ver, at);

        let mut iuvd = vec![0u8; 512];
        put32(&mut iuvd, 16, 2);
        iuvd[20..52].copy_from_slice(&udf_id(b"*UDF LV Info", rev));
        iuvd[52..116].copy_from_slice(&charspec());
        iuvd[116..244].copy_from_slice(&dstring(v.label, 128));
        iuvd[352..384].copy_from_slice(&impl_id());
        tag(&mut iuvd, 4, ver, at + 1);

        let mut pd = vec![0u8; 512];
        put32(&mut pd, 16, 3);
        put16(&mut pd, 20, 1);
        put16(&mut pd, 22, 0);
        pd[24..56].copy_from_slice(&regid(&[b'+', b'N', b'S', b'R', b'0', rev.nsr()[4]], [0; 8]));
        put32(&mut pd, 184, 1); // read-only
        put32(&mut pd, 188, pstart);
        put32(&mut pd, 192, plen);
        pd[196..228].copy_from_slice(&impl_id());
        tag(&mut pd, 5, ver, at + 2);

        let mut lvd = vec![0u8; 440 + maps.len()];
        put32(&mut lvd, 16, 4);
        lvd[20..84].copy_from_slice(&charspec());
        lvd[84..212].copy_from_slice(&dstring(v.label, 128));
        put32(&mut lvd, 212, SECTOR as u32);
        lvd[216..248].copy_from_slice(&domain_id(rev));
        lvd[248..264].copy_from_slice(&long_ad(SECTOR as u32, 0, mpart, None));
        put32(&mut lvd, 264, maps.len() as u32);
        put32(&mut lvd, 268, if p.meta.is_some() { 2 } else { 1 });
        lvd[272..304].copy_from_slice(&impl_id());
        put32(&mut lvd, 432, 2 * SECTOR as u32);
        put32(&mut lvd, 436, v.base + LVID);
        lvd[440..].copy_from_slice(&maps);
        tag(&mut lvd, 6, ver, at + 3);

        let mut usd = vec![0u8; 24];
        put32(&mut usd, 16, 5);
        tag(&mut usd, 7, ver, at + 4);

        let mut td = vec![0u8; 512];
        tag(&mut td, 8, ver, at + 5);
        for (i, d) in [pvd, iuvd, pd, lvd, usd, td].into_iter().enumerate() {
            out.push((at + i as u32, d));
        }
    }

    // Logical Volume Integrity Descriptor (closed) + terminator. One free space / size entry per
    // partition map; the metadata partition's are 0xFFFFFFFF (UDF 2.50 2.2.6.2).
    let nparts = if p.meta.is_some() { 2 } else { 1 };
    let iu = 80 + 8 * nparts;
    let mut lvid = vec![0u8; iu + 46];
    lvid[16..28].copy_from_slice(&timestamp(&v.now));
    put32(&mut lvid, 28, 1);
    put64(&mut lvid, 40, uid);
    put32(&mut lvid, 72, nparts as u32);
    put32(&mut lvid, 76, 46);
    put32(&mut lvid, 80, 0);
    put32(&mut lvid, 80 + 4 * nparts, plen);
    if nparts == 2 {
        put32(&mut lvid, 84, u32::MAX);
        put32(&mut lvid, 92, u32::MAX);
    }
    lvid[iu..iu + 32].copy_from_slice(&impl_id());
    put32(&mut lvid, iu + 32, files.len() as u32);
    put32(&mut lvid, iu + 36, dirs.len() as u32 - 1);
    put16(&mut lvid, iu + 40, rev.bcd());
    put16(&mut lvid, iu + 42, rev.bcd());
    put16(&mut lvid, iu + 44, rev.bcd());
    tag(&mut lvid, 9, ver, v.base + LVID);
    out.push((v.base + LVID, lvid));
    let mut td = vec![0u8; 512];
    tag(&mut td, 8, ver, v.base + LVID + 1);
    out.push((v.base + LVID + 1, td));

    // Anchors.
    let avdp = |at: u32| {
        let mut a = vec![0u8; 512];
        put32(&mut a, 16, VDS_LEN * SECTOR as u32);
        put32(&mut a, 20, v.base + MAIN_VDS);
        put32(&mut a, 24, VDS_LEN * SECTOR as u32);
        put32(&mut a, 28, v.base + RESERVE_VDS);
        tag(&mut a, 2, ver, at);
        a
    };
    out.push((v.base + AVDP_LBA, avdp(v.base + AVDP_LBA)));
    out.push((v.last, avdp(v.last)));

    let efe = rev.metadata();
    // Metadata File and Metadata Mirror File (physical blocks 0 and 1).
    if let Some(m) = &p.meta {
        let len = m.blocks as u64 * SECTOR as u64;
        for (block, ftype, at) in [(0u32, 250u8, m.start), (1, 251, m.mirror)] {
            let fe = file_entry(&Fe {
                ver,
                efe,
                ftype,
                links: 1,
                size: len,
                ads: &[(prel(at), len)],
                long_part: None,
                uid: 0,
                t: &v.now,
                location: block,
            });
            out.push((pstart + block, fe));
        }
    }

    // File Set Descriptor + terminator.
    let fsd_at = mstart;
    let mut fsd = vec![0u8; 512];
    fsd[16..28].copy_from_slice(&timestamp(&v.now));
    put16(&mut fsd, 28, 3);
    put16(&mut fsd, 30, 3);
    put32(&mut fsd, 32, 1);
    put32(&mut fsd, 36, 1);
    fsd[48..112].copy_from_slice(&charspec());
    fsd[112..240].copy_from_slice(&dstring(v.label, 128));
    fsd[240..304].copy_from_slice(&charspec());
    fsd[304..336].copy_from_slice(&dstring(v.label, 32));
    fsd[400..416].copy_from_slice(&long_ad(SECTOR as u32, mrel(p.dir_fe[0]), mpart, None));
    fsd[416..448].copy_from_slice(&domain_id(rev));
    tag(&mut fsd, 256, ver, mrel(fsd_at));
    emit(&mut out, fsd_at, fsd);
    let mut td = vec![0u8; 512];
    tag(&mut td, 8, ver, mrel(fsd_at + 1));
    emit(&mut out, fsd_at + 1, td);

    // Folders: File Entry + FIDs.
    for (id, d) in dirs.iter().enumerate() {
        let (data_lba, data_len) = p.dir_data[id];
        let mut fids: Vec<u8> = Vec::with_capacity(data_len as usize);
        let fid = |fids: &mut Vec<u8>, chars: u8, icb_block: u32, icb_uid: u64, name: &str| {
            let ident = cs0(name, 255);
            let len = (38 + ident.len()).div_ceil(4) * 4;
            let mut f = vec![0u8; len];
            put16(&mut f, 16, 1);
            f[18] = chars;
            f[19] = ident.len() as u8;
            f[20..36].copy_from_slice(&long_ad(SECTOR as u32, icb_block, mpart, Some(icb_uid)));
            f[38..38 + ident.len()].copy_from_slice(&ident);
            let block = mrel(data_lba) + (fids.len() / SECTOR) as u32;
            tag(&mut f, 257, ver, block);
            fids.extend_from_slice(&f);
        };
        let parent = d.parent;
        fid(&mut fids, 0x0A, mrel(p.dir_fe[parent]), dir_uid[parent], "");
        let mut subdirs = 0u16;
        for (name, is_dir, idx) in &d.children {
            if *is_dir {
                subdirs += 1;
                fid(&mut fids, 0x02, mrel(p.dir_fe[*idx]), dir_uid[*idx], name);
            } else {
                fid(&mut fids, 0x00, mrel(p.file_fe[*idx]), file_uid[*idx], name);
            }
        }
        debug_assert_eq!(fids.len() as u32, data_len);
        let fe = file_entry(&Fe {
            ver,
            efe,
            ftype: 4,
            links: 1 + subdirs,
            size: fids.len() as u64,
            ads: &[(mrel(data_lba), fids.len() as u64)],
            long_part: None,
            uid: dir_uid[id],
            t: &d.mtime,
            location: mrel(p.dir_fe[id]),
        });
        emit(&mut out, p.dir_fe[id], fe);
        // Pad the FID run to whole sectors so the mirror copy is a plain sector copy.
        fids.resize(fids.len().div_ceil(SECTOR).max(1) * SECTOR, 0);
        emit(&mut out, data_lba, fids);
    }

    // Files. Their data lives in the physical partition; with a metadata partition the File
    // Entries point there with long_ads (partition 0).
    for (i, f) in files.iter().enumerate() {
        let mut ads = Vec::new();
        let mut off = 0u64;
        while off < f.size {
            let n = (f.size - off).min(MAX_AD);
            ads.push((prel(f.lba) + (off / SECTOR as u64) as u32, n));
            off += n;
        }
        let fe = file_entry(&Fe {
            ver,
            efe,
            ftype: 5,
            links: 1,
            size: f.size,
            ads: &ads,
            long_part: p.meta.as_ref().map(|_| 0),
            uid: file_uid[i],
            t: &f.mtime,
            location: mrel(p.file_fe[i]),
        });
        emit(&mut out, p.file_fe[i], fe);
    }
    out
}

struct Fe<'a> {
    ver: u16,
    /// Extended File Entry (ECMA-167 4/14.17), used for UDF 2.50+.
    efe: bool,
    ftype: u8,
    links: u16,
    size: u64,
    /// (block, length); blocks are in the FE's own partition unless `long_part` is set.
    ads: &'a [(u32, u64)],
    /// Write long_ads to this partition instead of short_ads.
    long_part: Option<u16>,
    uid: u64,
    t: &'a DateTime,
    location: u32,
}

fn file_entry(e: &Fe) -> Vec<u8> {
    let hdr = if e.efe { EFE_HDR } else { FE_HDR };
    let ad = if e.long_part.is_some() { 16 } else { 8 };
    let mut fe = vec![0u8; hdr + e.ads.len() * ad];
    // ICB tag
    put16(&mut fe, 20, 4); // strategy 4
    put16(&mut fe, 24, 1); // max entries
    fe[27] = e.ftype;
    put16(&mut fe, 34, if e.long_part.is_some() { 1 } else { 0 });
    put32(&mut fe, 36, u32::MAX); // uid
    put32(&mut fe, 40, u32::MAX); // gid
    put32(&mut fe, 44, 0x14A5); // r-x for owner, group, other
    put16(&mut fe, 48, e.links);
    put64(&mut fe, 56, e.size);
    let blocks = e.size.div_ceil(SECTOR as u64);
    let ts = timestamp(e.t);
    if e.efe {
        put64(&mut fe, 64, e.size); // object size
        put64(&mut fe, 72, blocks);
        for at in [80, 92, 104, 116] {
            fe[at..at + 12].copy_from_slice(&ts);
        }
        put32(&mut fe, 128, 1);
        fe[168..200].copy_from_slice(&impl_id());
        put64(&mut fe, 200, e.uid);
        put32(&mut fe, 212, (e.ads.len() * ad) as u32);
    } else {
        put64(&mut fe, 64, blocks);
        fe[72..84].copy_from_slice(&ts);
        fe[84..96].copy_from_slice(&ts);
        fe[96..108].copy_from_slice(&ts);
        put32(&mut fe, 108, 1);
        fe[128..160].copy_from_slice(&impl_id());
        put64(&mut fe, 160, e.uid);
        put32(&mut fe, 172, (e.ads.len() * ad) as u32);
    }
    for (k, (pos, len)) in e.ads.iter().enumerate() {
        let at = hdr + k * ad;
        match e.long_part {
            None => {
                put32(&mut fe, at, *len as u32);
                put32(&mut fe, at + 4, *pos);
            }
            Some(part) => fe[at..at + 16].copy_from_slice(&long_ad(*len as u32, *pos, part, None)),
        }
    }
    tag(&mut fe, if e.efe { 266 } else { 261 }, e.ver, e.location);
    fe
}

/// The three VRS sectors (BEA01, NSR0x, TEA01).
pub fn vrs(rev: UdfRev) -> [Vec<u8>; 3] {
    let d = |id: &[u8; 5]| {
        let mut s = vec![0u8; SECTOR];
        s[1..6].copy_from_slice(id);
        s[6] = 1;
        s
    };
    [d(b"BEA01"), d(rev.nsr()), d(b"TEA01")]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_and_strings() {
        // CRC-ITU-T of "123456789" with init 0 (XMODEM) is 0x31C3.
        assert_eq!(crc16(b"123456789"), 0x31C3);
        assert_eq!(cs0("Ab", 255), vec![8, b'A', b'b']);
        assert_eq!(cs0("ä€", 255), vec![16, 0, 0xE4, 0x20, 0xAC]);
        assert_eq!(decode_cs0(&cs0("ä€x", 255)), "ä€x");
        let d = dstring("LABEL", 32);
        assert_eq!((d[0], d[31]), (8, 6));
        assert!(cs0(&"x".repeat(400), 255).len() <= 255);
        let mut t = vec![0u8; 64];
        tag(&mut t, 261, 2, 99);
        assert_eq!(t[4], tag_checksum(&t));
        assert_eq!(u16::from_le_bytes([t[8], t[9]]), crc16(&t[16..]));
    }
}
