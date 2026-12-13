//! Virtual drive: the simulated MMC drive backed by an image file.
//!
//! - `rom`: an existing image becomes a pressed disc (read path, verify, hashing).
//! - `blank`: a fresh blank medium whose written blocks go to the file (burn tests, dry runs).

use burno_core::mock::MockSpec;
use burno_core::sim::{SimDisc, SimDrive};
use burno_core::store::{FileStore, Store};
use burno_core::{DriveId, Platform, TransportError};
use std::io;
use std::path::{Path, PathBuf};

/// Blank media the virtual drive can emulate.
/// Constructor of a blank simulated medium.
pub type MediaFn = fn() -> SimDisc;

pub const MEDIA: &[(&str, MediaFn)] = &[
    ("cd-r", SimDisc::cd_r),
    ("cd-rw", SimDisc::cd_rw),
    ("dvd-r", SimDisc::dvd_minus_r),
    ("dvd-rw", SimDisc::dvd_minus_rw),
    ("dvd+r", SimDisc::dvd_plus_r),
    ("dvd+r-dl", SimDisc::dvd_plus_r_dl),
    ("dvd-r-dl", SimDisc::dvd_minus_r_dl),
    ("dvd+r-mdisc", SimDisc::dvd_plus_r_mdisc),
    ("dvd+rw", SimDisc::dvd_plus_rw),
    ("bd-r", SimDisc::bd_r),
    ("bd-re", SimDisc::bd_re),
];

pub fn blank_media(name: &str) -> Option<SimDisc> {
    MEDIA.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, f)| f())
}

#[derive(Debug, Clone)]
pub enum VirtualSpec {
    /// Existing image file as a pressed disc.
    Rom(PathBuf),
    /// Blank medium of this kind, written to this file.
    Blank { media: String, path: PathBuf },
}

impl VirtualSpec {
    /// `file` → Rom; `media:file` (e.g. `dvd+r:out.img`) → Blank.
    pub fn parse(s: &str) -> Self {
        if let Some((m, p)) = s.split_once(':') {
            if blank_media(m).is_some() {
                return VirtualSpec::Blank { media: m.to_ascii_lowercase(), path: p.into() };
            }
        }
        VirtualSpec::Rom(s.into())
    }
}

/// Pressed disc from an image: CD-ROM up to 80 min, DVD-ROM up to 8.5 GB, else BD-ROM.
pub fn rom_disc(path: &Path) -> io::Result<SimDisc> {
    let st = FileStore::open(path, 2048, false)?;
    let blocks = st.blocks().max(1);
    let profile = match blocks {
        0..=359_999 => 0x08,
        360_000..=4_173_824 => 0x10,
        _ => 0x40,
    };
    let mut d = SimDisc::rom(profile, blocks);
    d.data = Store::new(st);
    d.zero_fill = true;
    if profile == 0x10 && blocks > 2_295_104 {
        d.layers = 2;
    }
    Ok(d)
}

pub fn blank_disc(media: &str, path: &Path) -> io::Result<SimDisc> {
    let mut d = blank_media(media).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unknown media"))?;
    d.data = Store::new(FileStore::create(path, 2048)?);
    d.zero_fill = true;
    Ok(d)
}

/// One virtual drive per spec, named VIRT0, VIRT1, ...
pub struct VirtualPlatform {
    drives: Vec<(DriveId, std::sync::Arc<std::sync::Mutex<SimDisc>>)>,
}

impl VirtualPlatform {
    pub fn new(specs: &[VirtualSpec]) -> io::Result<Self> {
        let mut drives = Vec::new();
        for (i, s) in specs.iter().enumerate() {
            let (disc, path) = match s {
                VirtualSpec::Rom(p) => (rom_disc(p)?, p),
                VirtualSpec::Blank { media, path } => (blank_disc(media, path)?, path),
            };
            let id = DriveId { name: format!("VIRT{i}"), path: path.display().to_string() };
            drives.push((id, std::sync::Arc::new(std::sync::Mutex::new(disc))));
        }
        Ok(Self { drives })
    }
}

impl Platform for VirtualPlatform {
    type Transport = SimDrive;
    fn enumerate(&self) -> Result<Vec<DriveId>, TransportError> {
        Ok(self.drives.iter().map(|(id, _)| id.clone()).collect())
    }
    fn open(&self, id: &DriveId) -> Result<SimDrive, TransportError> {
        let (_, disc) =
            self.drives.iter().find(|(d, _)| d == id).ok_or_else(|| TransportError::NotFound(id.name.clone()))?;
        let mut spec = MockSpec::bd_writer(None);
        spec.product = "VIRTUAL".into();
        let state = disc.lock().map_err(|_| TransportError::NotFound(id.name.clone()))?.clone();
        let mut d = SimDrive::new(spec, Some(state));
        d.keep = Some(disc.clone());
        Ok(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use burno_core::job::Ctx;
    use burno_core::read::ReadOptions;
    use burno_core::Drive;

    #[test]
    fn rom_roundtrip() {
        let dir = std::env::temp_dir().join(format!("burno-virt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("src.iso");
        let img: Vec<u8> = (0..300 * 2048u32).map(|i| (i * 7) as u8).collect();
        std::fs::write(&p, &img).unwrap();
        let vp = VirtualPlatform::new(&[VirtualSpec::parse(p.to_str().unwrap())]).unwrap();
        let ids = vp.enumerate().unwrap();
        let mut d = Drive::new(vp.open(&ids[0]).unwrap());
        assert_eq!(d.current_profile().unwrap(), 0x08);
        let mut out = Vec::new();
        let (r, _) = d.read_to_image(&mut out, &ReadOptions::default(), &Ctx::default()).unwrap();
        assert_eq!(r.blocks, 300);
        assert_eq!(out, img);
        assert!(matches!(VirtualSpec::parse("DVD+R:x.img"), VirtualSpec::Blank { .. }));
        assert!(matches!(VirtualSpec::parse("C:\\x.iso"), VirtualSpec::Rom(_)));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
