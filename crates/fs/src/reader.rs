//! Minimal ISO 9660 / Joliet reader: volume descriptors, directory walk, multi-extent files.
//!
//! Used to check images BurnO builds, to verify discs file by file and (M7) to import the last
//! session of a multisession disc.

use std::io::{self, Read, Seek, SeekFrom};

const SECTOR: u64 = 2048;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Full path with `/` separators, no leading slash, version suffix removed.
    pub path: String,
    pub is_dir: bool,
    /// (lba, length) of each extent (several for multi-extent files).
    pub extents: Vec<(u32, u32)>,
}

impl Entry {
    pub fn size(&self) -> u64 {
        self.extents.iter().map(|e| e.1 as u64).sum()
    }
}

#[derive(Debug, Clone)]
pub struct Volume {
    pub volume_id: String,
    pub sectors: u32,
    pub joliet: bool,
    root: (u32, u32),
    /// El Torito boot catalog LBA, if a boot record is present.
    pub boot_catalog: Option<u32>,
}

fn bad(m: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m.to_string())
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}

fn read_at<R: Read + Seek>(r: &mut R, lba: u32, len: usize) -> io::Result<Vec<u8>> {
    r.seek(SeekFrom::Start(lba as u64 * SECTOR))?;
    let mut v = vec![0u8; len];
    r.read_exact(&mut v)?;
    Ok(v)
}

fn decode(ident: &[u8], joliet: bool) -> String {
    let s = if joliet {
        let u: Vec<u16> = ident.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&u)
    } else {
        String::from_utf8_lossy(ident).into_owned()
    };
    let s = s.split(';').next().unwrap_or("").to_string();
    if !joliet {
        s.strip_suffix('.').map(str::to_string).unwrap_or(s)
    } else {
        s
    }
}

/// Read the volume descriptors. `prefer_joliet` picks the Joliet tree when present.
pub fn open<R: Read + Seek>(r: &mut R, prefer_joliet: bool) -> io::Result<Volume> {
    let mut pvd = None;
    let mut svd = None;
    let mut boot_catalog = None;
    for lba in 16..64u32 {
        let d = read_at(r, lba, SECTOR as usize)?;
        if &d[1..6] != b"CD001" {
            return Err(bad("missing CD001 volume descriptor"));
        }
        match d[0] {
            0 if &d[7..30] == b"EL TORITO SPECIFICATION" => boot_catalog = Some(le32(&d[71..])),
            1 => pvd = Some(d),
            2 if &d[88..90] == b"%/" => svd = Some(d),
            255 => break,
            _ => {}
        }
    }
    let pvd = pvd.ok_or_else(|| bad("no primary volume descriptor"))?;
    let joliet = prefer_joliet && svd.is_some();
    let d = if joliet { svd.as_ref().unwrap() } else { &pvd };
    let root = (le32(&d[156 + 2..]), le32(&d[156 + 10..]));
    Ok(Volume {
        volume_id: String::from_utf8_lossy(&pvd[40..72]).trim_end().to_string(),
        sectors: le32(&pvd[80..]),
        joliet,
        root,
        boot_catalog,
    })
}

/// Walk the whole tree (depth first, directory order).
pub fn walk<R: Read + Seek>(r: &mut R, vol: &Volume) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    let mut stack = vec![(String::new(), vol.root)];
    let mut seen = 0usize;
    while let Some((path, (lba, len))) = stack.pop() {
        seen += 1;
        if seen > 1_000_000 {
            return Err(bad("directory loop"));
        }
        let data = read_at(r, lba, len as usize)?;
        let mut subdirs = Vec::new();
        let mut pos = 0usize;
        let mut pending: Option<Entry> = None;
        while pos < data.len() {
            let n = data[pos] as usize;
            if n == 0 {
                pos = (pos / SECTOR as usize + 1) * SECTOR as usize;
                continue;
            }
            if n < 34 || pos + n > data.len() {
                return Err(bad("bad directory record"));
            }
            let rec = &data[pos..pos + n];
            pos += n;
            let il = rec[32] as usize;
            let ident = &rec[33..33 + il.min(n - 33)];
            if il == 1 && (ident[0] == 0 || ident[0] == 1) {
                continue;
            }
            let flags = rec[25];
            let ext = (le32(&rec[2..]), le32(&rec[10..]));
            let name = decode(ident, vol.joliet);
            let full = if path.is_empty() { name } else { format!("{path}/{name}") };
            let e = match pending.take() {
                Some(mut p) if p.path == full => {
                    p.extents.push(ext);
                    p
                }
                Some(p) => {
                    out.push(p);
                    Entry { path: full, is_dir: flags & 2 != 0, extents: vec![ext] }
                }
                None => Entry { path: full, is_dir: flags & 2 != 0, extents: vec![ext] },
            };
            if flags & 0x80 != 0 {
                pending = Some(e);
            } else if e.is_dir {
                subdirs.push((e.path.clone(), ext));
                out.push(e);
            } else {
                out.push(e);
            }
        }
        if let Some(p) = pending {
            out.push(p);
        }
        stack.extend(subdirs.into_iter().rev());
    }
    Ok(out)
}

/// Read a whole file's contents.
pub fn read_file<R: Read + Seek>(r: &mut R, e: &Entry) -> io::Result<Vec<u8>> {
    let mut v = Vec::with_capacity(e.size() as usize);
    for &(lba, len) in &e.extents {
        v.extend(read_at(r, lba, len as usize)?);
    }
    Ok(v)
}
