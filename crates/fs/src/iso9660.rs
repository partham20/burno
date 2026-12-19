//! Streaming ISO 9660 + Joliet image builder with El Torito boot entries.
//!
//! The layout is computed up front from the tree (names and sizes only); metadata is generated in
//! memory and file contents are streamed from their sources when the image is read, so a 25 GB
//! BD image needs no temporary file.
//!
//! Layout: 0–15 system area · 16 PVD · [17 El Torito boot record] · [Joliet SVD] · terminator ·
//! [boot catalog] · path tables (L, M per namespace) · directories (primary, then Joliet) · file data.
//!
//! Primary names: ISO 9660 Level 2 style (A–Z 0–9 _, ≤ 30 characters plus ";1"), files larger than
//! 4 GiB − 2 KiB use multi-extent records (Level 3). Joliet names: UCS-2, ≤ 64 characters.
//! Rock Ridge is not written.

use crate::time::DateTime;
use crate::tree::{Content, Dir, FileEntry, Node};
use crate::udf::{self, UdfRev};
use std::collections::{HashSet, VecDeque};
use std::io::{self, Read};
use std::sync::Arc;

pub const SECTOR: usize = 2048;
/// Largest extent: the biggest multiple of 2048 that fits a 32-bit length.
pub const MAX_EXTENT: u64 = 0xFFFF_F800;
/// Boot-info-table patching reads the boot file into memory; refuse bigger ones.
const MAX_PATCHED_BOOT: u64 = 64 << 20;

#[derive(Debug, Clone)]
pub struct BiosBoot {
    /// Path of the boot image inside the tree, e.g. `isolinux/isolinux.bin`.
    pub image: String,
    /// 512-byte sectors the BIOS loads (no-emulation); 4 is what isolinux/GRUB expect.
    pub load_sectors: u16,
    /// Patch an isolinux-style boot info table into bytes 8..64 of the boot image.
    pub info_table: bool,
}

#[derive(Debug, Clone, Default)]
pub struct BootOptions {
    pub bios: Option<BiosBoot>,
    /// Path of a FAT image (e.g. `boot/efiboot.img`) for a UEFI no-emulation entry.
    pub efi: Option<String>,
}

#[derive(Debug, Clone)]
pub struct IsoOptions {
    pub volume_id: String,
    pub joliet: bool,
    pub boot: Option<BootOptions>,
    /// Volume creation time (fixed in tests for reproducible images).
    pub now: DateTime,
    pub application: String,
    pub publisher: String,
    /// Add a UDF bridge (ISO 9660 + UDF in one image).
    pub udf: Option<UdfRev>,
    /// Absolute sector where this session starts (multisession); all addresses are offset by it.
    pub start_lba: u32,
    /// Files (paths with `/`) whose data is placed first, contiguously, in this order (DVD-Video,
    /// BD-Video); every other file follows.
    pub data_order: Vec<String>,
}

impl Default for IsoOptions {
    fn default() -> Self {
        IsoOptions {
            volume_id: "BURNO".into(),
            joliet: true,
            boot: None,
            now: DateTime::now(),
            application: "BURNO".into(),
            publisher: String::new(),
            udf: None,
            start_lba: 0,
            data_order: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
enum Seg {
    Bytes(Arc<Vec<u8>>),
    File { content: Content, size: u64, padded: u64 },
}

impl Seg {
    fn len(&self) -> u64 {
        match self {
            Seg::Bytes(b) => b.len() as u64,
            Seg::File { padded, .. } => *padded,
        }
    }
}

/// A built image: metadata in memory, file data streamed on read.
#[derive(Debug, Clone)]
pub struct IsoImage {
    segs: Arc<Vec<Seg>>,
    /// Image length in sectors (from `start_lba`).
    pub sectors: u32,
    /// Absolute sector the image must be written at (session start; 0 for a new disc).
    pub start_lba: u32,
    pub has_udf: bool,
    /// UDF revision of the bridge, if any.
    pub udf: Option<UdfRev>,
    pub files: usize,
    pub dirs: usize,
    pub volume_id: String,
    /// Every file written in this session: (path, absolute first sector, size), in data order.
    pub layout: Vec<(String, u32, u64)>,
}

impl IsoImage {
    pub fn len_bytes(&self) -> u64 {
        self.sectors as u64 * SECTOR as u64
    }

    pub fn reader(&self) -> Box<dyn Read + Send> {
        Box::new(SegReader { segs: self.segs.clone(), i: 0, pos: 0, file: None })
    }

    /// Write the whole image (e.g. `burno mkiso`).
    pub fn write_to(&self, w: &mut dyn io::Write) -> io::Result<u64> {
        io::copy(&mut self.reader(), w)
    }
}

impl burno_core::burn::Source for IsoImage {
    fn len_bytes(&self) -> u64 {
        IsoImage::len_bytes(self)
    }
    fn open(&self) -> io::Result<Box<dyn Read + Send>> {
        Ok(self.reader())
    }
}

struct SegReader {
    segs: Arc<Vec<Seg>>,
    i: usize,
    pos: u64,
    file: Option<Box<dyn Read + Send>>,
}

impl Read for SegReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let Some(seg) = self.segs.get(self.i) else { return Ok(0) };
            if self.pos >= seg.len() || buf.is_empty() {
                if buf.is_empty() {
                    return Ok(0);
                }
                self.i += 1;
                self.pos = 0;
                self.file = None;
                continue;
            }
            let n = match seg {
                Seg::Bytes(b) => {
                    let s = &b[self.pos as usize..];
                    let n = s.len().min(buf.len());
                    buf[..n].copy_from_slice(&s[..n]);
                    n
                }
                Seg::File { content, size, .. } if self.pos < *size => {
                    if self.file.is_none() {
                        self.file = Some(match content {
                            Content::Host(p) => {
                                Box::new(io::BufReader::with_capacity(1 << 20, std::fs::File::open(p)?))
                            }
                            Content::Mem(m) => Box::new(io::Cursor::new(m.as_ref().clone())),
                            Content::Existing(_) => {
                                return Err(io::Error::other("file from an earlier session in the data stream"))
                            }
                        });
                    }
                    let want = (*size - self.pos).min(buf.len() as u64) as usize;
                    let n = self.file.as_mut().unwrap().read(&mut buf[..want])?;
                    if n == 0 {
                        let what = match content {
                            Content::Host(p) => p.display().to_string(),
                            Content::Mem(_) | Content::Existing(_) => "in-memory file".into(),
                        };
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            format!("{what} shrank while burning"),
                        ));
                    }
                    n
                }
                Seg::File { padded, .. } => {
                    let n = (*padded - self.pos).min(buf.len() as u64) as usize;
                    buf[..n].fill(0);
                    n
                }
            };
            self.pos += n as u64;
            return Ok(n);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Names

fn d_chars(s: &str, max: usize) -> String {
    let mut o: String = s
        .chars()
        .map(|c| c.to_ascii_uppercase())
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    o.truncate(max);
    o
}

/// Primary-volume identifier (without uniqueness): `NAME.EXT;1` for files, `NAME` for folders.
pub fn primary_ident(name: &str, dir: bool) -> String {
    if dir {
        let n = d_chars(name, 31);
        return if n.is_empty() { "_".into() } else { n };
    }
    let (base, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    };
    let ext = d_chars(ext, 8);
    let mut base = d_chars(base, 30 - ext.len() - 1);
    if base.is_empty() {
        base.push('_');
    }
    format!("{base}.{ext};1")
}

fn ucs2(s: &str) -> Vec<u16> {
    s.chars()
        .map(|c| {
            let c = if matches!(c, '*' | '/' | ':' | ';' | '?' | '\\') { '_' } else { c };
            u16::try_from(c as u32).unwrap_or(b'_' as u16)
        })
        .collect()
}

fn ucs2_bytes(v: &[u16]) -> Vec<u8> {
    v.iter().flat_map(|c| c.to_be_bytes()).collect()
}

/// Joliet identifier bytes (UCS-2 BE), files get ";1".
pub fn joliet_ident(name: &str, dir: bool) -> Vec<u8> {
    let mut v = ucs2(name);
    if v.len() > 64 {
        // Cut the base name, not the extension: players pick files by ".mp3", ".jpg" etc.
        let ext = if dir { None } else { joliet_ext(&v) };
        match ext {
            Some(i) => {
                let tail = v.split_off(i);
                v.truncate(64 - tail.len());
                v.extend(tail);
            }
            None => v.truncate(64),
        }
    }
    if !dir {
        v.extend(";1".encode_utf16());
    }
    ucs2_bytes(&v)
}

/// Index of the extension's dot, if the name has a short (1–16 char) extension after a non-empty base.
fn joliet_ext(v: &[u16]) -> Option<usize> {
    let i = v.iter().rposition(|&c| c == b'.' as u16)?;
    (i > 0 && (2..=17).contains(&(v.len() - i))).then_some(i)
}

/// Make `ident` unique in `used` by replacing its tail with `~N`.
fn unique(ident: Vec<u8>, used: &mut HashSet<Vec<u8>>, joliet: bool, dir: bool) -> Vec<u8> {
    let key = |v: &[u8]| v.to_ascii_uppercase();
    if used.insert(key(&ident)) {
        return ident;
    }
    // Split off ";1" and an extension so the suffix lands in the base name.
    let text: Vec<u16> = if joliet {
        ident.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect()
    } else {
        ident.iter().map(|&b| b as u16).collect()
    };
    let ver = if dir { 0 } else { 2 };
    let body = &text[..text.len() - ver];
    let dot = if joliet {
        if dir {
            None
        } else {
            joliet_ext(body)
        }
    } else {
        body.iter().rposition(|&c| c == b'.' as u16)
    };
    let (base, tail) = match dot {
        Some(i) => (&body[..i], &text[i..]),
        None => (body, &text[body.len()..]),
    };
    for n in 1u32.. {
        let suf: Vec<u16> = format!("~{n}").encode_utf16().collect();
        let limit = if joliet {
            64 - (tail.len() - ver)
        } else if dir {
            31
        } else {
            30 - (tail.len() - ver)
        };
        let keep = base.len().min(limit.saturating_sub(suf.len()));
        let mut v: Vec<u16> = base[..keep].to_vec();
        v.extend(&suf);
        v.extend(tail);
        let b: Vec<u8> = if joliet { ucs2_bytes(&v) } else { v.iter().map(|&c| c as u8).collect() };
        if used.insert(key(&b)) {
            return b;
        }
    }
    unreachable!()
}

// ---------------------------------------------------------------------------------------------
// Layout

#[derive(Debug, Clone, Copy)]
enum Child {
    Dir(usize),
    File(usize),
}

struct FDir<'a> {
    parent: usize,
    dir: &'a Dir,
    /// (user name, child) in tree order.
    children: Vec<(&'a str, Child)>,
}

struct FFile<'a> {
    path: String,
    entry: &'a FileEntry,
    lba: u32,
}

struct Ns {
    joliet: bool,
    /// Sorted (identifier, child) per directory id.
    idents: Vec<Vec<(Vec<u8>, Child)>>,
    /// Directory ids in path table order.
    order: Vec<usize>,
    number: Vec<u16>,
    dir_size: Vec<u32>,
    dir_lba: Vec<u32>,
    pt_size: u32,
    pt_l: u32,
    pt_m: u32,
}

fn extents(size: u64) -> u64 {
    size.div_ceil(MAX_EXTENT).max(1)
}

fn rec_len(ident_len: usize) -> usize {
    33 + ident_len + (ident_len + 1) % 2
}

fn sectors(bytes: u64) -> u32 {
    bytes.div_ceil(SECTOR as u64) as u32
}

fn both16(v: u16) -> [u8; 4] {
    let (l, b) = (v.to_le_bytes(), v.to_be_bytes());
    [l[0], l[1], b[0], b[1]]
}

fn both32(v: u32) -> [u8; 8] {
    let (l, b) = (v.to_le_bytes(), v.to_be_bytes());
    [l[0], l[1], l[2], l[3], b[0], b[1], b[2], b[3]]
}

fn dir_record(lba: u32, len: u32, flags: u8, date: [u8; 7], ident: &[u8]) -> Vec<u8> {
    let n = rec_len(ident.len());
    let mut r = vec![0u8; n];
    r[0] = n as u8;
    r[2..10].copy_from_slice(&both32(lba));
    r[10..18].copy_from_slice(&both32(len));
    r[18..25].copy_from_slice(&date);
    r[25] = flags;
    r[28..32].copy_from_slice(&both16(1));
    r[32] = ident.len() as u8;
    r[33..33 + ident.len()].copy_from_slice(ident);
    r
}

/// Place records in a directory extent: records never cross a sector boundary.
fn place(records: &[Vec<u8>]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    for r in records {
        let off = out.len() % SECTOR;
        if off + r.len() > SECTOR {
            out.resize(out.len() + SECTOR - off, 0);
        }
        out.extend_from_slice(r);
    }
    let len = out.len().div_ceil(SECTOR).max(1) * SECTOR;
    out.resize(len, 0);
    out
}

fn flatten<'a>(root: &'a Dir) -> (Vec<FDir<'a>>, Vec<FFile<'a>>) {
    let mut dirs = vec![FDir { parent: 0, dir: root, children: Vec::new() }];
    let mut files = Vec::new();
    let mut stack = vec![(0usize, String::new())];
    while let Some((id, path)) = stack.pop() {
        let d = dirs[id].dir;
        let mut children = Vec::new();
        for (name, node) in &d.entries {
            let p = if path.is_empty() { name.clone() } else { format!("{path}/{name}") };
            match node {
                Node::Dir(sub) => {
                    dirs.push(FDir { parent: id, dir: sub, children: Vec::new() });
                    let cid = dirs.len() - 1;
                    children.push((name.as_str(), Child::Dir(cid)));
                    stack.push((cid, p));
                }
                Node::File(f) => {
                    files.push(FFile { path: p, entry: f, lba: 0 });
                    children.push((name.as_str(), Child::File(files.len() - 1)));
                }
            }
        }
        dirs[id].children = children;
    }
    (dirs, files)
}

fn namespace(dirs: &[FDir], files: &[FFile], joliet: bool) -> Ns {
    let mut idents = Vec::with_capacity(dirs.len());
    for d in dirs {
        let mut used = HashSet::new();
        let mut v: Vec<(Vec<u8>, Child)> = d
            .children
            .iter()
            .map(|&(name, c)| {
                let is_dir = matches!(c, Child::Dir(_));
                let raw = if joliet { joliet_ident(name, is_dir) } else { primary_ident(name, is_dir).into_bytes() };
                (unique(raw, &mut used, joliet, is_dir), c)
            })
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        idents.push(v);
    }
    // BFS over sorted children = path table order (level, parent number, identifier).
    let mut order = Vec::new();
    let mut q = VecDeque::from([0usize]);
    while let Some(id) = q.pop_front() {
        order.push(id);
        for (_, c) in &idents[id] {
            if let Child::Dir(cid) = c {
                q.push_back(*cid);
            }
        }
    }
    let mut number = vec![0u16; dirs.len()];
    for (i, &id) in order.iter().enumerate() {
        number[id] = (i + 1).min(u16::MAX as usize) as u16;
    }
    let dir_size = (0..dirs.len())
        .map(|id| {
            let mut recs = vec![vec![0u8; 34], vec![0u8; 34]];
            for (ident, c) in &idents[id] {
                let n = match c {
                    Child::File(f) => match &files[*f].entry.content {
                        Content::Existing(x) => x.len().max(1) as u64,
                        _ => extents(files[*f].entry.size),
                    },
                    Child::Dir(_) => 1,
                };
                for _ in 0..n {
                    recs.push(vec![0u8; rec_len(ident.len())]);
                }
            }
            place(&recs).len() as u32
        })
        .collect();
    let pt_size = order
        .iter()
        .map(|&id| {
            let n = if id == 0 { 1 } else { path_ident(&idents, dirs, id).len() };
            8 + n + n % 2
        })
        .sum::<usize>() as u32;
    Ns { joliet, idents, order, number, dir_size, dir_lba: vec![0; dirs.len()], pt_size, pt_l: 0, pt_m: 0 }
}

fn path_ident(idents: &[Vec<(Vec<u8>, Child)>], dirs: &[FDir], id: usize) -> Vec<u8> {
    let p = dirs[id].parent;
    idents[p].iter().find(|(_, c)| matches!(c, Child::Dir(x) if *x == id)).map(|(i, _)| i.clone()).unwrap_or_default()
}

fn path_table(ns: &Ns, dirs: &[FDir], big: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for &id in &ns.order {
        let ident = if id == 0 { vec![0u8] } else { path_ident(&ns.idents, dirs, id) };
        out.push(ident.len() as u8);
        out.push(0);
        let lba = ns.dir_lba[id];
        out.extend_from_slice(&if big { lba.to_be_bytes() } else { lba.to_le_bytes() });
        let parent = ns.number[dirs[id].parent];
        out.extend_from_slice(&if big { parent.to_be_bytes() } else { parent.to_le_bytes() });
        out.extend_from_slice(&ident);
        if ident.len() % 2 == 1 {
            out.push(0);
        }
    }
    out
}

fn dir_extent(ns: &Ns, dirs: &[FDir], files: &[FFile], id: usize) -> Vec<u8> {
    let date = |d: &Dir| d.mtime.dir_bytes();
    let me = &dirs[id];
    let p = me.parent;
    let mut recs = vec![
        dir_record(ns.dir_lba[id], ns.dir_size[id], 2, date(me.dir), &[0]),
        dir_record(ns.dir_lba[p], ns.dir_size[p], 2, date(dirs[p].dir), &[1]),
    ];
    for (ident, c) in &ns.idents[id] {
        match *c {
            Child::Dir(cid) => recs.push(dir_record(ns.dir_lba[cid], ns.dir_size[cid], 2, date(dirs[cid].dir), ident)),
            Child::File(f) if matches!(files[f].entry.content, Content::Existing(_)) => {
                let ff = &files[f];
                let Content::Existing(x) = &ff.entry.content else { unreachable!() };
                let x: &[(u32, u32)] = if x.is_empty() { &[(0, 0)] } else { x };
                for (k, &(lba, len)) in x.iter().enumerate() {
                    let flags = if k + 1 < x.len() { 0x80 } else { 0 };
                    recs.push(dir_record(lba, len, flags, ff.entry.mtime.dir_bytes(), ident));
                }
            }
            Child::File(f) => {
                let ff = &files[f];
                let n = extents(ff.entry.size);
                for k in 0..n {
                    let off = k * MAX_EXTENT;
                    let len = (ff.entry.size - off.min(ff.entry.size)).min(MAX_EXTENT) as u32;
                    let flags = if k + 1 < n { 0x80 } else { 0 };
                    let lba = ff.lba + (off / SECTOR as u64) as u32;
                    recs.push(dir_record(lba, len, flags, ff.entry.mtime.dir_bytes(), ident));
                }
            }
        }
    }
    place(&recs)
}

fn pad_str(s: &str, n: usize) -> Vec<u8> {
    let mut v: Vec<u8> = s.bytes().take(n).collect();
    v.resize(n, b' ');
    v
}

fn pad_ucs2(s: &str, n: usize) -> Vec<u8> {
    let mut v = ucs2_bytes(&ucs2(s));
    v.truncate(n / 2 * 2);
    while v.len() < n {
        v.extend_from_slice(&[0, 0x20]);
    }
    v.truncate(n);
    v
}

fn volume_descriptor(ns: &Ns, dirs: &[FDir], total: u32, opts: &IsoOptions) -> Vec<u8> {
    let mut b = vec![0u8; SECTOR];
    b[0] = if ns.joliet { 2 } else { 1 };
    b[1..6].copy_from_slice(b"CD001");
    b[6] = 1;
    let text = |s: &str, n: usize| if ns.joliet { pad_ucs2(s, n) } else { pad_str(s, n) };
    b[8..40].copy_from_slice(&text("", 32));
    let vid = if ns.joliet { opts.volume_id.clone() } else { d_chars(&opts.volume_id, 32) };
    b[40..72].copy_from_slice(&text(&vid, 32));
    b[80..88].copy_from_slice(&both32(total));
    if ns.joliet {
        b[88..91].copy_from_slice(b"%/E"); // UCS-2 level 3
    }
    b[120..124].copy_from_slice(&both16(1));
    b[124..128].copy_from_slice(&both16(1));
    b[128..132].copy_from_slice(&both16(SECTOR as u16));
    b[132..140].copy_from_slice(&both32(ns.pt_size));
    b[140..144].copy_from_slice(&ns.pt_l.to_le_bytes());
    b[148..152].copy_from_slice(&ns.pt_m.to_be_bytes());
    let root = dir_record(ns.dir_lba[0], ns.dir_size[0], 2, dirs[0].dir.mtime.dir_bytes(), &[0]);
    b[156..190].copy_from_slice(&root);
    b[190..318].copy_from_slice(&text("", 128));
    b[318..446].copy_from_slice(&text(&opts.publisher, 128));
    b[446..574].copy_from_slice(&text("", 128));
    b[574..702].copy_from_slice(&text(&opts.application, 128));
    b[702..739].copy_from_slice(&text("", 37));
    b[739..776].copy_from_slice(&text("", 37));
    b[776..813].copy_from_slice(&text("", 37));
    b[813..830].copy_from_slice(&opts.now.vd_bytes());
    b[830..847].copy_from_slice(&opts.now.vd_bytes());
    b[847..864].copy_from_slice(&DateTime::vd_unset());
    b[864..881].copy_from_slice(&DateTime::vd_unset());
    b[881] = 1;
    b
}

fn boot_catalog(bios: Option<(u32, u16)>, efi: Option<(u32, u16)>) -> Vec<u8> {
    let mut c = vec![0u8; SECTOR];
    let entry = |c: &mut [u8], (rba, count): (u32, u16)| {
        c[0] = 0x88;
        c[1] = 0; // no emulation
        c[6..8].copy_from_slice(&count.to_le_bytes());
        c[8..12].copy_from_slice(&rba.to_le_bytes());
    };
    c[0] = 1;
    c[1] = if bios.is_some() { 0 } else { 0xEF };
    c[4..9].copy_from_slice(b"BURNO");
    c[30] = 0x55;
    c[31] = 0xAA;
    let sum = c[..32].chunks(2).fold(0u16, |s, w| s.wrapping_add(u16::from_le_bytes([w[0], w[1]])));
    c[28..30].copy_from_slice(&0u16.wrapping_sub(sum).to_le_bytes());
    match (bios, efi) {
        (Some(b), Some(e)) => {
            entry(&mut c[32..64], b);
            c[64] = 0x91; // final section header
            c[65] = 0xEF;
            c[66..68].copy_from_slice(&1u16.to_le_bytes());
            entry(&mut c[96..128], e);
        }
        (Some(b), None) => entry(&mut c[32..64], b),
        (None, Some(e)) => entry(&mut c[32..64], e),
        (None, None) => {}
    }
    c
}

fn read_content(e: &FileEntry) -> io::Result<Vec<u8>> {
    match &e.content {
        Content::Mem(m) => Ok(m.as_ref().clone()),
        Content::Host(p) => std::fs::read(p),
        Content::Existing(_) => Err(bad("file is on the disc already")),
    }
}

/// Isolinux boot info table: PVD LBA, boot file LBA, length, checksum of 32-bit words from offset 64.
pub fn patch_boot_info(img: &mut [u8], pvd: u32, lba: u32) {
    if img.len() < 64 {
        return;
    }
    let len = img.len() as u32;
    let sum = img[64..].chunks(4).fold(0u32, |s, w| {
        let mut x = [0u8; 4];
        x[..w.len()].copy_from_slice(w);
        s.wrapping_add(u32::from_le_bytes(x))
    });
    img[8..12].copy_from_slice(&pvd.to_le_bytes());
    img[12..16].copy_from_slice(&lba.to_le_bytes());
    img[16..20].copy_from_slice(&len.to_le_bytes());
    img[20..24].copy_from_slice(&sum.to_le_bytes());
    img[24..64].fill(0);
}

fn bad(m: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, m.into())
}

/// Lay out and build the image for `root`.
pub fn build(root: &Dir, opts: &IsoOptions) -> io::Result<IsoImage> {
    let (dirs, mut files) = flatten(root);
    let mut nss = vec![namespace(&dirs, &files, false)];
    if opts.joliet {
        nss.push(namespace(&dirs, &files, true));
    }
    let base = opts.start_lba;
    let has_existing = files.iter().any(|f| matches!(f.entry.content, Content::Existing(_)));
    if let Some(rev) = opts.udf {
        if base != 0 || has_existing {
            return Err(bad("UDF cannot be added to a multisession disc (needs a VAT); use ISO 9660 + Joliet"));
        }
        if let Some(f) = files.iter().find(|f| udf::too_many_extents(f.entry.size, rev)) {
            return Err(bad(format!("{}: too large for one UDF file entry", f.path)));
        }
    }
    let boot = opts.boot.as_ref().filter(|b| b.bios.is_some() || b.efi.is_some());
    let find = |path: &str| -> io::Result<usize> {
        let p = path.trim_start_matches('/');
        files
            .iter()
            .position(|f| f.path == p)
            .ok_or_else(|| bad(format!("boot image {path:?} is not in the file list")))
    };
    let bios_file = boot.and_then(|b| b.bios.as_ref()).map(|b| find(&b.image)).transpose()?;
    let efi_file = boot.and_then(|b| b.efi.as_ref()).map(|e| find(e)).transpose()?;

    // Allocation (absolute sectors; the image itself starts at `base`).
    let mut lba = base + 17;
    let mut next = |n: u32| {
        lba += n;
        lba - n
    };
    let br = boot.map(|_| next(1));
    let svd = opts.joliet.then(|| next(1));
    let term = next(1);
    let vrs_at = opts.udf.map(|_| next(3));
    // UDF: VDS/LVID/AVDP at fixed places, partition from PART_START.
    let udf_dirs: Vec<udf::UDir>;
    let udf_plan = if let Some(rev) = opts.udf {
        udf_dirs = dirs
            .iter()
            .map(|d| udf::UDir {
                parent: d.parent,
                mtime: d.dir.mtime,
                children: d
                    .children
                    .iter()
                    .map(|(n, c)| match *c {
                        Child::Dir(i) => (n.to_string(), true, i),
                        Child::File(i) => (n.to_string(), false, i),
                    })
                    .collect(),
            })
            .collect();
        let p = udf::plan(&udf_dirs, files.len(), base, rev);
        lba = p.end;
        Some(p)
    } else {
        udf_dirs = Vec::new();
        None
    };
    let catalog = boot.map(|_| {
        lba += 1;
        lba - 1
    });
    for ns in &mut nss {
        ns.pt_l = lba;
        lba += sectors(ns.pt_size as u64);
        ns.pt_m = lba;
        lba += sectors(ns.pt_size as u64);
    }
    for ns in &mut nss {
        for &id in &ns.order {
            ns.dir_lba[id] = lba;
            lba += ns.dir_size[id] / SECTOR as u32;
        }
    }
    let meta_end = lba;
    // Data order: `opts.data_order` first, then the rest in tree order.
    let mut order: Vec<usize> = Vec::with_capacity(files.len());
    {
        let mut taken = vec![false; files.len()];
        for want in &opts.data_order {
            let w = want.trim_start_matches('/');
            let i = files
                .iter()
                .position(|f| f.path == w)
                .ok_or_else(|| bad(format!("{want}: not in the file list (data order)")))?;
            if !taken[i] {
                taken[i] = true;
                order.push(i);
            }
        }
        order.extend((0..files.len()).filter(|&i| !taken[i]));
    }
    for &i in &order {
        let f = &mut files[i];
        if let Content::Existing(x) = &f.entry.content {
            f.lba = x.first().map_or(0, |e| e.0);
            continue;
        }
        f.lba = lba;
        let s = sectors(f.entry.size) as u64;
        lba = u32::try_from(lba as u64 + s).map_err(|_| bad("image larger than 8 TiB"))?;
    }
    let udf_last = udf_plan.as_ref().map(|_| {
        lba += 1;
        lba - 1
    });
    let end = lba;

    // Metadata.
    let mut meta = vec![0u8; (meta_end - base) as usize * SECTOR];
    let put = |meta: &mut Vec<u8>, at: u32, b: &[u8]| {
        let o = (at - base) as usize * SECTOR;
        meta[o..o + b.len()].copy_from_slice(b);
    };
    put(&mut meta, base + 16, &volume_descriptor(&nss[0], &dirs, end, opts));
    if let (Some(at), Some(cat)) = (br, catalog) {
        let mut b = vec![0u8; SECTOR];
        b[1..6].copy_from_slice(b"CD001");
        b[6] = 1;
        b[7..30].copy_from_slice(b"EL TORITO SPECIFICATION");
        b[71..75].copy_from_slice(&cat.to_le_bytes());
        put(&mut meta, at, &b);
    }
    if let Some(at) = svd {
        put(&mut meta, at, &volume_descriptor(&nss[1], &dirs, end, opts));
    }
    let mut t = vec![0u8; SECTOR];
    t[0] = 255;
    t[1..6].copy_from_slice(b"CD001");
    t[6] = 1;
    put(&mut meta, term, &t);
    if let Some(at) = catalog {
        let b = bios_file.map(|f| (files[f].lba, opts.boot.as_ref().unwrap().bios.as_ref().unwrap().load_sectors));
        let e = efi_file.map(|f| (files[f].lba, files[f].entry.size.div_ceil(512).clamp(1, 0xFFFF) as u16));
        put(&mut meta, at, &boot_catalog(b, e));
    }
    for ns in &nss {
        put(&mut meta, ns.pt_l, &path_table(ns, &dirs, false));
        put(&mut meta, ns.pt_m, &path_table(ns, &dirs, true));
        for &id in &ns.order {
            put(&mut meta, ns.dir_lba[id], &dir_extent(ns, &dirs, &files, id));
        }
    }
    let mut tail = None;
    if let (Some(rev), Some(p), Some(at), Some(last)) = (opts.udf, &udf_plan, vrs_at, udf_last) {
        for (i, s) in udf::vrs(rev).iter().enumerate() {
            put(&mut meta, at + i as u32, s);
        }
        let ufiles: Vec<udf::UFile> =
            files.iter().map(|f| udf::UFile { lba: f.lba, size: f.entry.size, mtime: f.entry.mtime }).collect();
        let v = udf::Volume { rev, label: &opts.volume_id, now: opts.now, base, last };
        for (at, b) in udf::generate(&v, &udf_dirs, &ufiles, p) {
            if at == last {
                let mut s = b;
                s.resize(SECTOR, 0);
                tail = Some(s);
            } else {
                put(&mut meta, at, &b);
            }
        }
    }

    let mut segs = vec![Seg::Bytes(Arc::new(meta))];
    let info_table = boot.and_then(|b| b.bios.as_ref()).is_some_and(|b| b.info_table);
    let mut layout = Vec::with_capacity(files.len());
    for &i in &order {
        let f = &files[i];
        if matches!(f.entry.content, Content::Existing(_)) {
            if Some(i) == bios_file && info_table {
                return Err(bad("boot info table cannot be patched into a file from an earlier session"));
            }
            continue;
        }
        layout.push((f.path.clone(), f.lba, f.entry.size));
        let padded = sectors(f.entry.size) as u64 * SECTOR as u64;
        if info_table && Some(i) == bios_file {
            if f.entry.size > MAX_PATCHED_BOOT {
                return Err(bad("boot image too large for a boot info table"));
            }
            let mut b = read_content(f.entry)?;
            if b.len() as u64 != f.entry.size {
                return Err(bad("boot image changed size"));
            }
            patch_boot_info(&mut b, base + 16, f.lba);
            b.resize(padded as usize, 0);
            segs.push(Seg::Bytes(Arc::new(b)));
        } else if padded > 0 {
            segs.push(Seg::File { content: f.entry.content.clone(), size: f.entry.size, padded });
        }
    }
    if let Some(t) = tail {
        segs.push(Seg::Bytes(Arc::new(t)));
    }
    Ok(IsoImage {
        segs: Arc::new(segs),
        sectors: end - base,
        start_lba: base,
        has_udf: opts.udf.is_some(),
        udf: opts.udf,
        files: files.len(),
        dirs: dirs.len(),
        volume_id: d_chars(&opts.volume_id, 32),
        layout,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(primary_ident("readme.txt", false), "README.TXT;1");
        assert_eq!(primary_ident("Makefile", false), "MAKEFILE.;1");
        assert_eq!(primary_ident("my file-v2.tar.gz", false), "MY_FILE_V2_TAR.GZ;1");
        assert_eq!(primary_ident(".bashrc", false), "_BASHRC.;1");
        assert_eq!(primary_ident("Program Files", true), "PROGRAM_FILES");
        assert_eq!(primary_ident(&"x".repeat(50), false).len(), 30 + 2);
        // Long names keep their extension.
        let long = format!("{}.mp3", "x".repeat(80));
        let j = joliet_ident(&long, false);
        let t: String =
            char::decode_utf16(j.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]]))).map(|c| c.unwrap()).collect();
        assert_eq!(t.len(), 66);
        assert!(t.ends_with(".mp3;1"));
        let mut used = HashSet::new();
        let a = unique(joliet_ident(&long, false), &mut used, true, false);
        let b = unique(joliet_ident(&format!("{}y.mp3", "x".repeat(80)), false), &mut used, true, false);
        assert_ne!(a, b);
        assert!(b.ends_with(&ucs2_bytes(&".mp3;1".encode_utf16().collect::<Vec<_>>())));
        assert_eq!(b.len(), 132);
        assert_eq!(joliet_ident("a:b", false), vec![0, b'a', 0, b'_', 0, b'b', 0, b';', 0, b'1']);
        let mut used = HashSet::new();
        let a = unique(primary_ident("a-b.txt", false).into_bytes(), &mut used, false, false);
        let b = unique(primary_ident("a_b.txt", false).into_bytes(), &mut used, false, false);
        assert_eq!((a.as_slice(), b.as_slice()), (&b"A_B.TXT;1"[..], &b"A_B~1.TXT;1"[..]));
        let mut used = HashSet::new();
        let x = unique(joliet_ident("Q", false), &mut used, true, false);
        let y = unique(joliet_ident("q", false), &mut used, true, false);
        assert_ne!(x, y);
        assert!(y.ends_with(&[0, b'~', 0, b'1', 0, b';', 0, b'1']));
    }

    #[test]
    fn placement_never_crosses_sectors() {
        let recs: Vec<Vec<u8>> = (0..100).map(|_| vec![1u8; 100]).collect();
        let out = place(&recs);
        assert_eq!(out.len() % SECTOR, 0);
        for s in out.chunks(SECTOR) {
            assert!(s.iter().filter(|&&b| b == 1).count() % 100 == 0);
        }
    }

    #[test]
    fn boot_catalog_checksum() {
        let c = boot_catalog(Some((40, 4)), Some((41, 2880)));
        let sum = c[..32].chunks(2).fold(0u16, |s, w| s.wrapping_add(u16::from_le_bytes([w[0], w[1]])));
        assert_eq!(sum, 0);
        assert_eq!(&c[32..34], &[0x88, 0]);
        assert_eq!(u16::from_le_bytes([c[38], c[39]]), 4);
        assert_eq!(u32::from_le_bytes(c[40..44].try_into().unwrap()), 40);
        assert_eq!((c[64], c[65]), (0x91, 0xEF));
        assert_eq!(u32::from_le_bytes(c[104..108].try_into().unwrap()), 41);
    }

    #[test]
    fn boot_info_table() {
        let mut img: Vec<u8> = (0..2048u32).map(|i| i as u8).collect();
        patch_boot_info(&mut img, 16, 33);
        assert_eq!(u32::from_le_bytes(img[8..12].try_into().unwrap()), 16);
        assert_eq!(u32::from_le_bytes(img[12..16].try_into().unwrap()), 33);
        assert_eq!(u32::from_le_bytes(img[16..20].try_into().unwrap()), 2048);
        assert!(img[24..64].iter().all(|&b| b == 0));
    }
}
