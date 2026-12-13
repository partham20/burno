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
    pub mtime: crate::time::DateTime,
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
    open_at(r, 0, prefer_joliet)
}

/// Same as [`open`] for a session that starts at absolute sector `base` (multisession).
pub fn open_at<R: Read + Seek>(r: &mut R, base: u32, prefer_joliet: bool) -> io::Result<Volume> {
    let mut pvd = None;
    let mut svd = None;
    let mut boot_catalog = None;
    for lba in base + 16..base + 64 {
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
            let mtime = crate::time::DateTime::from_dir_bytes(&rec[18..25]);
            let name = decode(ident, vol.joliet);
            let full = if path.is_empty() { name } else { format!("{path}/{name}") };
            let e = match pending.take() {
                Some(mut p) if p.path == full => {
                    p.extents.push(ext);
                    p
                }
                Some(p) => {
                    out.push(p);
                    Entry { path: full, is_dir: flags & 2 != 0, extents: vec![ext], mtime }
                }
                None => Entry { path: full, is_dir: flags & 2 != 0, extents: vec![ext], mtime },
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

// ---------------------------------------------------------------------------------------------
// UDF

fn udf_desc<R: Read + Seek>(r: &mut R, lba: u32, location: u32, want: u16) -> io::Result<Vec<u8>> {
    let d = read_at(r, lba, SECTOR as usize)?;
    check_tag(&d, location, want)?;
    Ok(d)
}

fn check_tag(d: &[u8], location: u32, want: u16) -> io::Result<()> {
    let id = u16::from_le_bytes([d[0], d[1]]);
    if id != want {
        return Err(bad(&format!("UDF: expected tag {want}, found {id} at block {location}")));
    }
    if d[4] != crate::udf::tag_checksum(d) {
        return Err(bad("UDF: tag checksum"));
    }
    let crc_len = u16::from_le_bytes([d[10], d[11]]) as usize;
    if 16 + crc_len > d.len() || crate::udf::crc16(&d[16..16 + crc_len]) != u16::from_le_bytes([d[8], d[9]]) {
        return Err(bad(&format!(
            "UDF: descriptor CRC (tag {}, block {location}, len {crc_len})",
            u16::from_le_bytes([d[0], d[1]])
        )));
    }
    if le32(&d[12..]) != location {
        return Err(bad("UDF: tag location"));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct UdfVolume {
    pub label: String,
    pub revision: u16,
    pub partition_start: u32,
    pub partition_len: u32,
    /// UDF 2.50+: extents (absolute sector, sectors) of the Metadata File, i.e. partition 1.
    pub metadata: Option<Vec<(u32, u32)>>,
    root: (u32, u16),
}

impl UdfVolume {
    /// Absolute sector of logical block `block` in partition reference `part`.
    fn map(&self, part: u16, block: u32) -> io::Result<u32> {
        match (part, &self.metadata) {
            (0, _) => Ok(self.partition_start + block),
            (1, Some(ext)) => {
                let mut b = block;
                for &(at, n) in ext {
                    if b < n {
                        return Ok(at + b);
                    }
                    b -= n;
                }
                Err(bad("UDF: block past the end of the metadata partition"))
            }
            _ => Err(bad(&format!("UDF: unknown partition reference {part}"))),
        }
    }
}

/// Find the UDF volume of the session at `base` (anchor at base+256).
pub fn udf_open<R: Read + Seek>(r: &mut R, base: u32) -> io::Result<UdfVolume> {
    let a = udf_desc(r, base + 256, base + 256, 2)?;
    let (vds_len, vds) = (le32(&a[16..]), le32(&a[20..]));
    let mut part = None;
    let mut lvd = None;
    for i in 0..vds_len / SECTOR as u32 {
        let d = read_at(r, vds + i, SECTOR as usize)?;
        match u16::from_le_bytes([d[0], d[1]]) {
            5 => {
                check_tag(&d, vds + i, 5)?;
                part = Some((le32(&d[188..]), le32(&d[192..])));
            }
            6 => {
                let mt_l = le32(&d[264..]) as usize;
                if 440 + mt_l > d.len() {
                    return Err(bad("UDF: partition map table too long"));
                }
                check_tag(&d[..440 + mt_l], vds + i, 6)?;
                lvd = Some(d);
            }
            8 => break,
            _ => {}
        }
    }
    let (ps, pl) = part.ok_or_else(|| bad("UDF: no partition descriptor"))?;
    let lvd = lvd.ok_or_else(|| bad("UDF: no logical volume descriptor"))?;
    let revision = u16::from_le_bytes([lvd[216 + 24], lvd[216 + 25]]);
    let mut v = UdfVolume {
        label: String::new(),
        revision,
        partition_start: ps,
        partition_len: pl,
        metadata: None,
        root: (0, 0),
    };
    // Partition maps: type 1 (this partition) and an optional type 2 metadata partition.
    let (n_maps, mt_l) = (le32(&lvd[268..]), le32(&lvd[264..]) as usize);
    let mut pos = 440;
    for _ in 0..n_maps {
        if pos + 2 > 440 + mt_l {
            return Err(bad("UDF: bad partition map"));
        }
        let (ty, len) = (lvd[pos], lvd[pos + 1] as usize);
        if ty == 2 && len == 64 && lvd[pos + 5..pos + 28].starts_with(b"*UDF Metadata Partition") {
            let fe = le32(&lvd[pos + 40..]);
            let (_, _, ads) = udf_fe(r, &v, 0, fe)?;
            v.metadata = Some(
                ads.iter()
                    .map(|&(p, b, n)| Ok((v.map(p, b)?, n.div_ceil(SECTOR as u32))))
                    .collect::<io::Result<_>>()?,
            );
        } else if ty != 1 {
            return Err(bad("UDF: unsupported partition map (only physical + metadata)"));
        }
        pos += len.max(2);
    }
    let (fsd_block, fsd_part) = (le32(&lvd[252..]), u16::from_le_bytes([lvd[256], lvd[257]]));
    let fsd = udf_desc(r, v.map(fsd_part, fsd_block)?, fsd_block, 256)?;
    v.label = crate::udf::decode_cs0(&fsd[112..112 + fsd[239] as usize]);
    v.root = (le32(&fsd[404..]), u16::from_le_bytes([fsd[408], fsd[409]]));
    Ok(v)
}

/// (file type, size, extents as (partition, block, bytes)) of the (Extended) File Entry at
/// block `b` of partition `part`.
type FeInfo = (u8, u64, Vec<(u16, u32, u32)>);

fn udf_fe<R: Read + Seek>(r: &mut R, v: &UdfVolume, part: u16, b: u32) -> io::Result<FeInfo> {
    let d = read_at(r, v.map(part, b)?, SECTOR as usize)?;
    let efe = u16::from_le_bytes([d[0], d[1]]) == 266;
    check_tag(&d, b, if efe { 266 } else { 261 })?;
    let size = u64::from_le_bytes(d[56..64].try_into().unwrap());
    let (hdr, l_ea, l_ad) = if efe {
        (216, le32(&d[208..]) as usize, le32(&d[212..]) as usize)
    } else {
        (176, le32(&d[168..]) as usize, le32(&d[172..]) as usize)
    };
    if hdr + l_ea + l_ad > d.len() {
        return Err(bad("UDF: allocation descriptors past the entry"));
    }
    let ads = &d[hdr + l_ea..hdr + l_ea + l_ad];
    let out = match d[34] & 7 {
        0 => ads.chunks_exact(8).map(|a| (part, le32(&a[4..]), le32(a) & 0x3FFF_FFFF)).collect(),
        1 => ads
            .chunks_exact(16)
            .map(|a| (u16::from_le_bytes([a[8], a[9]]), le32(&a[4..]), le32(a) & 0x3FFF_FFFF))
            .collect(),
        _ => return Err(bad("UDF: unsupported allocation descriptors")),
    };
    Ok((d[27], size, out))
}

/// Read `len` bytes starting at block `block` of partition `part`, sector by sector.
fn read_blocks<R: Read + Seek>(r: &mut R, v: &UdfVolume, part: u16, block: u32, len: u32) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len.div_ceil(SECTOR as u32) {
        out.extend(read_at(r, v.map(part, block + i)?, SECTOR as usize)?);
    }
    out.truncate(len as usize);
    Ok(out)
}

/// Walk a UDF tree written with short_ad/long_ad (Extended) File Entries (as BurnO writes it).
pub fn udf_walk<R: Read + Seek>(r: &mut R, v: &UdfVolume) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    let mut stack = vec![(String::new(), v.root)];
    while let Some((path, (fe, fe_part))) = stack.pop() {
        if out.len() > 10_000_000 {
            return Err(bad("UDF: directory loop"));
        }
        let (ty, size, ads) = udf_fe(r, v, fe_part, fe)?;
        if ty != 4 {
            return Err(bad("UDF: not a directory"));
        }
        let mut data = Vec::with_capacity(size as usize);
        let mut starts = Vec::new(); // (byte offset, partition, block) of each extent
        for &(p, b, len) in &ads {
            starts.push((data.len(), p, b));
            data.extend(read_blocks(r, v, p, b, len)?);
        }
        data.truncate(size as usize);
        let mut pos = 0;
        let mut subdirs = Vec::new();
        while pos + 38 <= data.len() {
            let l_fi = data[pos + 19] as usize;
            let l_iu = u16::from_le_bytes([data[pos + 36], data[pos + 37]]) as usize;
            let len = (38 + l_iu + l_fi).div_ceil(4) * 4;
            let f = &data[pos..(pos + len).min(data.len())];
            let &(off, _, b0) = starts.iter().rev().find(|s| s.0 <= pos).unwrap();
            check_tag(f, b0 + ((pos - off) as u64 / SECTOR) as u32, 257)?;
            pos += len;
            let chars = f[18];
            if chars & 0x08 != 0 || chars & 0x04 != 0 {
                continue; // parent / deleted
            }
            let name = crate::udf::decode_cs0(&f[38 + l_iu..38 + l_iu + l_fi]);
            let full = if path.is_empty() { name } else { format!("{path}/{name}") };
            let icb = (le32(&f[24..]), u16::from_le_bytes([f[28], f[29]]));
            if chars & 0x02 != 0 {
                out.push(Entry { path: full.clone(), is_dir: true, extents: Vec::new(), mtime: Default::default() });
                subdirs.push((full, icb));
            } else {
                let (_, size, ads) = udf_fe(r, v, icb.1, icb.0)?;
                let mut left = size;
                let mut extents = Vec::with_capacity(ads.len());
                for (p, b, n) in ads {
                    let n = (n as u64).min(left) as u32;
                    left -= n as u64;
                    extents.push((v.map(p, b)?, n));
                }
                out.push(Entry { path: full, is_dir: false, extents, mtime: Default::default() });
            }
        }
        stack.extend(subdirs.into_iter().rev());
    }
    Ok(out)
}

/// The previous session's tree as files already on the disc, ready to add new files to.
pub fn import<R: Read + Seek>(r: &mut R, base: u32) -> io::Result<(crate::tree::Dir, String)> {
    let vol = open_at(r, base, true)?;
    let mut root = crate::tree::Dir::new();
    for e in walk(r, &vol)? {
        let node = if e.is_dir {
            crate::tree::Node::Dir(crate::tree::Dir { entries: Default::default(), mtime: e.mtime })
        } else {
            crate::tree::Node::File(crate::tree::FileEntry {
                size: e.size(),
                content: crate::tree::Content::Existing(e.extents.clone()),
                mtime: e.mtime,
            })
        };
        root.insert_path(&e.path, node)?;
    }
    Ok((root, vol.volume_id))
}
