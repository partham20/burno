//! DVD-Video and BD-Video disc layouts.
//!
//! * DVD-Video: `VIDEO_TS` (and an empty `AUDIO_TS`) at the root, ISO 9660 + UDF 1.02 bridge.
//!   The IFO files address the title sets by sector, assuming every file of the VMG and of each
//!   VTS lies contiguously in spec order (VIDEO_TS.IFO, .VOB, .BUP, then per title set
//!   VTS_nn_0.IFO, VTS_nn_0.VOB, VTS_nn_1..9.VOB, VTS_nn_0.BUP). [`dvd_video`] checks the tree,
//!   returns that order for [`crate::IsoOptions::data_order`] and fixes the title set start
//!   sectors in the VMG's TT_SRPT (IFO and BUP) when they do not match that layout.
//!   [`dvd_cell_starts`] lists the absolute sectors where cells start, for a double-layer break
//!   on a cell boundary.
//! * BD-Video: `BDMV` (+ `CERTIFICATE`) at the root, UDF 2.50 (with an ISO 9660 bridge).
//!   [`bd_video`] checks the required files.

use crate::tree::{Content, Dir, FileEntry, Node};
use std::io;
use std::sync::Arc;

const SECTOR: u64 = 2048;

fn bad(m: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, m.into())
}

fn read(e: &FileEntry) -> io::Result<Vec<u8>> {
    match &e.content {
        Content::Mem(m) => Ok(m.as_ref().clone()),
        Content::Host(p) => std::fs::read(p),
        Content::Existing(_) => Err(bad("video discs cannot reuse files from an earlier session")),
    }
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}
fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

/// Rename a root folder to its upper-case name if it is present in another case.
fn upper_root(root: &mut Dir, want: &str, notes: &mut Vec<String>) -> io::Result<bool> {
    if root.entries.contains_key(want) {
        return Ok(true);
    }
    let Some(k) = root.entries.keys().find(|k| k.eq_ignore_ascii_case(want)).cloned() else {
        return Ok(false);
    };
    let n = root.entries.remove(&k).unwrap();
    notes.push(format!("renamed {k} to {want}"));
    root.insert(want, n)?;
    Ok(true)
}

/// Result of preparing a video disc tree.
#[derive(Debug, Default)]
pub struct VideoPlan {
    /// File data order (paths) for the image builder.
    pub data_order: Vec<String>,
    /// What was changed or looks wrong (printed to the user).
    pub notes: Vec<String>,
}

fn vts_files(n: u32) -> Vec<String> {
    let mut v = vec![format!("VTS_{n:02}_0.IFO"), format!("VTS_{n:02}_0.VOB")];
    v.extend((1..=9).map(|k| format!("VTS_{n:02}_{k}.VOB")));
    v.push(format!("VTS_{n:02}_0.BUP"));
    v
}

/// Check and prepare a DVD-Video tree (in place): upper-case `VIDEO_TS`, add `AUDIO_TS`, order
/// the files and fix the title set start sectors in VIDEO_TS.IFO/.BUP if needed.
pub fn dvd_video(root: &mut Dir) -> io::Result<VideoPlan> {
    let mut plan = VideoPlan::default();
    if !upper_root(root, "VIDEO_TS", &mut plan.notes)? {
        return Err(bad("DVD-Video needs a VIDEO_TS folder at the disc root"));
    }
    if !upper_root(root, "AUDIO_TS", &mut plan.notes)? {
        root.insert("AUDIO_TS", Node::Dir(Dir::new()))?;
    }
    let Some(Node::Dir(vts)) = root.entries.get_mut("VIDEO_TS") else {
        return Err(bad("VIDEO_TS is not a folder"));
    };
    // Upper-case file names (players look for exact names).
    let lower: Vec<String> = vts.entries.keys().filter(|k| k.to_ascii_uppercase() != **k).cloned().collect();
    for k in lower {
        let up = k.to_ascii_uppercase();
        if vts.entries.contains_key(&up) {
            return Err(bad(format!("VIDEO_TS has both {k} and {up}")));
        }
        let n = vts.entries.remove(&k).unwrap();
        vts.entries.insert(up.clone(), n);
        plan.notes.push(format!("renamed VIDEO_TS/{k} to {up}"));
    }
    let file = |vts: &Dir, name: &str| -> Option<FileEntry> {
        match vts.entries.get(name) {
            Some(Node::File(f)) => Some(f.clone()),
            _ => None,
        }
    };
    for need in ["VIDEO_TS.IFO", "VIDEO_TS.BUP"] {
        if file(vts, need).is_none() {
            return Err(bad(format!("VIDEO_TS/{need} is missing")));
        }
    }
    // Spec order, with the sector each file would start at (relative to VIDEO_TS.IFO).
    let mut order: Vec<(String, u32)> = Vec::new();
    let mut at = 0u32;
    let mut sets: Vec<(u32, u32, u32)> = Vec::new(); // (vts, first sector, sectors)
    let push = |name: &str, f: &FileEntry, order: &mut Vec<(String, u32)>, at: &mut u32| -> io::Result<()> {
        if f.size % SECTOR != 0 {
            return Err(bad(format!("VIDEO_TS/{name} is not a whole number of 2048-byte sectors")));
        }
        order.push((name.to_string(), *at));
        *at = at.checked_add((f.size / SECTOR) as u32).ok_or_else(|| bad("DVD-Video larger than a DVD"))?;
        Ok(())
    };
    for name in ["VIDEO_TS.IFO", "VIDEO_TS.VOB", "VIDEO_TS.BUP"] {
        if let Some(f) = file(vts, name) {
            push(name, &f, &mut order, &mut at)?;
        }
    }
    let vmg_sectors = at;
    for n in 1..=99u32 {
        let names = vts_files(n);
        let (ifo, bup) = (file(vts, &names[0]), file(vts, &names[11]));
        let any = names.iter().any(|x| vts.entries.contains_key(x));
        if !any {
            continue;
        }
        if ifo.is_none() || bup.is_none() {
            return Err(bad(format!("title set {n:02} needs both {} and {}", names[0], names[11])));
        }
        let first = at;
        for name in &names {
            if let Some(f) = file(vts, name) {
                push(name, &f, &mut order, &mut at)?;
            }
        }
        sets.push((n, first, at - first));
    }
    if sets.is_empty() {
        return Err(bad("VIDEO_TS has no title set (VTS_01_0.IFO …)"));
    }
    for k in vts.entries.keys() {
        if !order.iter().any(|(n, _)| n == k) {
            plan.notes.push(format!("VIDEO_TS/{k} is not part of DVD-Video; written after the video files"));
        }
    }

    // VMG: check its size and the title set addresses; patch TT_SRPT if they are off.
    let ifo = file(vts, "VIDEO_TS.IFO").unwrap();
    let mut vmgi = read(&ifo)?;
    if vmgi.len() < 0x100 || &vmgi[0..12] != b"DVDVIDEO-VMG" {
        return Err(bad("VIDEO_TS/VIDEO_TS.IFO is not a DVD-Video VMG (no DVDVIDEO-VMG header)"));
    }
    if be32(&vmgi, 0x0C) + 1 != vmg_sectors {
        plan.notes.push(format!(
            "VIDEO_TS.IFO says the VMG is {} sectors, the files are {vmg_sectors}; menus may not play",
            be32(&vmgi, 0x0C) + 1
        ));
    }
    let srpt = be32(&vmgi, 0xC4) as usize * SECTOR as usize;
    if srpt + 8 > vmgi.len() {
        return Err(bad("VIDEO_TS.IFO: title search table outside the file"));
    }
    let titles = be16(&vmgi, srpt) as usize;
    let mut patched = 0;
    for t in 0..titles {
        let e = srpt + 8 + t * 12;
        if e + 12 > vmgi.len() {
            return Err(bad("VIDEO_TS.IFO: title search table truncated"));
        }
        let n = vmgi[e + 6] as u32;
        let Some(&(_, first, _)) = sets.iter().find(|s| s.0 == n) else {
            return Err(bad(format!("title {} points at title set {n:02}, which is missing", t + 1)));
        };
        if be32(&vmgi, e + 8) != first {
            vmgi[e + 8..e + 12].copy_from_slice(&first.to_be_bytes());
            patched += 1;
        }
    }
    if patched > 0 {
        plan.notes.push(format!("fixed the start sector of {patched} title(s) in VIDEO_TS.IFO and VIDEO_TS.BUP"));
        let bup = file(vts, "VIDEO_TS.BUP").unwrap();
        let mut b = read(&bup)?;
        if b.len() >= srpt + 8 + titles * 12 {
            b[srpt..srpt + 8 + titles * 12].copy_from_slice(&vmgi[srpt..srpt + 8 + titles * 12]);
        }
        let mem = |data: Vec<u8>, f: &FileEntry| {
            Node::File(FileEntry { size: data.len() as u64, content: Content::Mem(Arc::new(data)), mtime: f.mtime })
        };
        vts.entries.insert("VIDEO_TS.IFO".into(), mem(vmgi, &ifo));
        vts.entries.insert("VIDEO_TS.BUP".into(), mem(b, &bup));
    }
    // Each VTS: header and size.
    for &(n, _, len) in &sets {
        let f = file(vts, &format!("VTS_{n:02}_0.IFO")).unwrap();
        let v = read(&f)?;
        if v.len() < 0x100 || &v[0..12] != b"DVDVIDEO-VTS" {
            return Err(bad(format!("VTS_{n:02}_0.IFO is not a DVD-Video title set (no DVDVIDEO-VTS header)")));
        }
        if be32(&v, 0x0C) + 1 != len {
            plan.notes.push(format!(
                "VTS_{n:02}_0.IFO says the title set is {} sectors, the files are {len}; it may not play",
                be32(&v, 0x0C) + 1
            ));
        }
    }
    plan.data_order = order.into_iter().map(|(n, _)| format!("VIDEO_TS/{n}")).collect();
    Ok(plan)
}

/// Absolute sectors where DVD-Video cells start (from each VTS_C_ADT), sorted; `layout` is
/// [`crate::IsoImage::layout`]. These are the places a double-layer break may go.
pub fn dvd_cell_starts(root: &Dir, layout: &[(String, u32, u64)]) -> io::Result<Vec<u32>> {
    let mut out = Vec::new();
    for n in 1..=99u32 {
        let path = format!("VIDEO_TS/VTS_{n:02}_0.IFO");
        let (Some(Node::File(f)), Some(&(_, lba, _))) = (root.get(&path), layout.iter().find(|l| l.0 == path)) else {
            continue;
        };
        let v = read(f)?;
        if v.len() < 0x100 {
            continue;
        }
        let vobs = be32(&v, 0xC4); // VTSTT_VOBS start, sectors from the IFO
        let cadt = be32(&v, 0xE0) as usize * SECTOR as usize;
        if vobs == 0 || cadt == 0 || cadt + 8 > v.len() {
            continue;
        }
        let end = (cadt + be32(&v, cadt + 4) as usize + 1).min(v.len());
        let mut e = cadt + 8;
        while e + 12 <= end {
            out.push(lba + vobs + be32(&v, e + 4));
            e += 12;
        }
    }
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

/// Check a BD-Video tree: upper-case `BDMV` with index.bdmv and MovieObject.bdmv; add an empty
/// `CERTIFICATE` folder when there is none.
pub fn bd_video(root: &mut Dir) -> io::Result<VideoPlan> {
    let mut plan = VideoPlan::default();
    if !upper_root(root, "BDMV", &mut plan.notes)? {
        return Err(bad("BD-Video needs a BDMV folder at the disc root"));
    }
    if !upper_root(root, "CERTIFICATE", &mut plan.notes)? {
        root.insert("CERTIFICATE", Node::Dir(Dir::new()))?;
    }
    for (name, magic) in [("index.bdmv", b"INDX"), ("MovieObject.bdmv", b"MOBJ")] {
        let Some(Node::File(f)) = root.get(&format!("BDMV/{name}")) else {
            return Err(bad(format!("BDMV/{name} is missing")));
        };
        let b = read(f)?;
        if b.len() < 8 || &b[0..4] != magic {
            return Err(bad(format!("BDMV/{name} is not a Blu-ray {} file", String::from_utf8_lossy(magic))));
        }
    }
    for d in ["PLAYLIST", "CLIPINF", "STREAM"] {
        if !matches!(root.get(&format!("BDMV/{d}")), Some(Node::Dir(_))) {
            plan.notes.push(format!("BDMV/{d} is missing; players may refuse the disc"));
        }
    }
    if root.get("BDMV/BACKUP").is_none() {
        plan.notes.push("BDMV/BACKUP is missing (optional, but most authoring tools write it)".into());
    }
    Ok(plan)
}

/// Test data: a tiny but well-formed DVD-Video tree: VMG with `titles` entries, one VTS per entry.
/// `wrong_start` writes bogus title set start sectors into TT_SRPT.
#[doc(hidden)]
pub fn sample_dvd(sets: u32, wrong_start: bool) -> Dir {
    let mut root = Dir::new();
    let vmg_ifo = 3u32; // sectors: MAT, TT_SRPT, padding
    let vmg_vob = 4u32;
    let mut sizes = vec![];
    for n in 1..=sets {
        // IFO 3 sectors (MAT, C_ADT, pad), menu VOB 2, title VOBs 5 + n, BUP 3
        sizes.push((n, 3u32, 2u32, 5 + n));
    }
    let vmg_total = vmg_ifo * 2 + vmg_vob;
    let mut ifo = vec![0u8; vmg_ifo as usize * 2048];
    ifo[0..12].copy_from_slice(b"DVDVIDEO-VMG");
    ifo[0x0C..0x10].copy_from_slice(&(vmg_total - 1).to_be_bytes());
    ifo[0xC4..0xC8].copy_from_slice(&1u32.to_be_bytes());
    let s = 2048;
    ifo[s..s + 2].copy_from_slice(&(sets as u16).to_be_bytes());
    let mut at = vmg_total;
    for (i, &(n, i_s, m_s, t_s)) in sizes.iter().enumerate() {
        let e = s + 8 + i * 12;
        ifo[e + 6] = n as u8;
        let v = if wrong_start { 7 } else { at };
        ifo[e + 8..e + 12].copy_from_slice(&v.to_be_bytes());
        at += i_s * 2 + m_s + t_s;
    }
    root.add_bytes("video_ts/VIDEO_TS.IFO", ifo.clone()).unwrap();
    root.add_bytes("video_ts/VIDEO_TS.VOB", vec![0xEE; vmg_vob as usize * 2048]).unwrap();
    root.add_bytes("video_ts/VIDEO_TS.BUP", ifo).unwrap();
    for (n, i_s, m_s, t_s) in sizes {
        let mut v = vec![0u8; i_s as usize * 2048];
        v[0..12].copy_from_slice(b"DVDVIDEO-VTS");
        v[0x0C..0x10].copy_from_slice(&(i_s * 2 + m_s + t_s - 1).to_be_bytes());
        v[0xC4..0xC8].copy_from_slice(&(i_s + m_s).to_be_bytes());
        v[0xE0..0xE4].copy_from_slice(&1u32.to_be_bytes());
        // C_ADT: one cell per title sector pair: cells start at 0, 2, 4…
        let c = 2048;
        let cells: Vec<u32> = (0..t_s).step_by(2).collect();
        v[c..c + 2].copy_from_slice(&1u16.to_be_bytes());
        v[c + 4..c + 8].copy_from_slice(&((8 + cells.len() * 12 - 1) as u32).to_be_bytes());
        for (k, &st) in cells.iter().enumerate() {
            let e = c + 8 + k * 12;
            v[e..e + 2].copy_from_slice(&1u16.to_be_bytes());
            v[e + 2] = k as u8 + 1;
            v[e + 4..e + 8].copy_from_slice(&st.to_be_bytes());
            v[e + 8..e + 12].copy_from_slice(&(st + 1).min(t_s - 1).to_be_bytes());
        }
        root.add_bytes(&format!("video_ts/VTS_{n:02}_0.IFO"), v.clone()).unwrap();
        root.add_bytes(&format!("video_ts/VTS_{n:02}_0.VOB"), vec![n as u8; m_s as usize * 2048]).unwrap();
        root.add_bytes(&format!("video_ts/vts_{n:02}_1.vob"), vec![0x10 + n as u8; t_s as usize * 2048]).unwrap();
        root.add_bytes(&format!("video_ts/VTS_{n:02}_0.BUP"), v).unwrap();
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dvd_order_and_checks() {
        let mut r = sample_dvd(2, false);
        let p = dvd_video(&mut r).unwrap();
        assert!(r.get("AUDIO_TS").is_some() && r.get("VIDEO_TS/VTS_01_1.VOB").is_some());
        assert_eq!(
            p.data_order,
            [
                "VIDEO_TS.IFO",
                "VIDEO_TS.VOB",
                "VIDEO_TS.BUP",
                "VTS_01_0.IFO",
                "VTS_01_0.VOB",
                "VTS_01_1.VOB",
                "VTS_01_0.BUP",
                "VTS_02_0.IFO",
                "VTS_02_0.VOB",
                "VTS_02_1.VOB",
                "VTS_02_0.BUP"
            ]
            .map(|n| format!("VIDEO_TS/{n}"))
        );
        assert!(!p.notes.iter().any(|n| n.contains("fixed") || n.contains("may not")), "{:?}", p.notes);

        let mut r = sample_dvd(2, true);
        let p = dvd_video(&mut r).unwrap();
        assert!(p.notes.iter().any(|n| n.contains("fixed the start sector of 2")), "{:?}", p.notes);
        let Some(Node::File(f)) = r.get("VIDEO_TS/VIDEO_TS.BUP") else { panic!() };
        let b = read(f).unwrap();
        assert_eq!(be32(&b, 2048 + 8 + 8), 10); // VMG is 3+4+3 sectors

        let mut r = Dir::new();
        r.add_bytes("VIDEO_TS/VIDEO_TS.IFO", vec![0; 2048]).unwrap();
        assert!(dvd_video(&mut r).unwrap_err().to_string().contains("VIDEO_TS.BUP"));
        let mut r = sample_dvd(1, false);
        r.add_bytes("video_ts/VTS_01_2.VOB", vec![0; 100]).unwrap();
        assert!(dvd_video(&mut r).unwrap_err().to_string().contains("whole number"));
    }

    #[test]
    fn bd_checks() {
        let mut r = Dir::new();
        r.add_bytes("bdmv/index.bdmv", b"INDX0200........".to_vec()).unwrap();
        assert!(bd_video(&mut r).unwrap_err().to_string().contains("MovieObject"));
        r.add_bytes("BDMV/MovieObject.bdmv", b"MOBJ0200........".to_vec()).unwrap();
        let p = bd_video(&mut r).unwrap();
        assert!(r.get("BDMV/index.bdmv").is_some() && matches!(r.get("CERTIFICATE"), Some(Node::Dir(_))));
        assert!(p.notes.iter().any(|n| n.contains("PLAYLIST")));
    }

    #[test]
    fn dvd_image_layout_and_cells() {
        let mut r = sample_dvd(2, true);
        let p = dvd_video(&mut r).unwrap();
        let o = crate::IsoOptions {
            volume_id: "MOVIE".into(),
            joliet: false,
            udf: Some(crate::UdfRev::V102),
            data_order: p.data_order.clone(),
            now: crate::time::DateTime::from_unix(1_765_000_000),
            ..Default::default()
        };
        let img = crate::iso9660::build(&r, &o).unwrap();
        // Contiguous, in spec order.
        let l = &img.layout;
        for w in l.windows(2).take(p.data_order.len() - 1) {
            assert_eq!(w[0].1 as u64 + w[0].2 / 2048, w[1].1 as u64, "{} -> {}", w[0].0, w[1].0);
        }
        assert_eq!(l.iter().map(|x| x.0.clone()).take(p.data_order.len()).collect::<Vec<_>>(), p.data_order);
        // TT_SRPT (patched) matches the real offsets from VIDEO_TS.IFO.
        let vmg = l[0].1;
        let vts2 = l.iter().find(|x| x.0 == "VIDEO_TS/VTS_02_0.IFO").unwrap().1;
        let Some(Node::File(f)) = r.get("VIDEO_TS/VIDEO_TS.IFO") else { panic!() };
        let ifo = read(f).unwrap();
        assert_eq!(be32(&ifo, 2048 + 8 + 12 + 8), vts2 - vmg);
        // Cells: VTS 1 title VOBs are 6 sectors (cells at 0,2,4), VTS 2 has 7 (0,2,4,6).
        let cells = dvd_cell_starts(&r, l).unwrap();
        let t1 = l.iter().find(|x| x.0 == "VIDEO_TS/VTS_01_1.VOB").unwrap().1;
        let t2 = l.iter().find(|x| x.0 == "VIDEO_TS/VTS_02_1.VOB").unwrap().1;
        assert_eq!(cells, vec![t1, t1 + 2, t1 + 4, t2, t2 + 2, t2 + 4, t2 + 6]);
        // Readable through UDF too.
        let mut v = Vec::new();
        img.write_to(&mut v).unwrap();
        let mut c = std::io::Cursor::new(&v);
        let u = crate::reader::udf_open(&mut c, 0).unwrap();
        let names: Vec<String> = crate::reader::udf_walk(&mut c, &u).unwrap().into_iter().map(|e| e.path).collect();
        assert!(names.contains(&"AUDIO_TS".to_string()) && names.contains(&"VIDEO_TS/VTS_02_1.VOB".to_string()));
    }
}
