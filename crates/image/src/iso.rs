//! Plain 2048-byte-sector images (.iso, .img, .udf).

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Something that can be burned as a stream of 2048-byte user-data blocks.
pub trait ImageSource: Send + Sync {
    /// Size in bytes (last block may be partial; it is zero-padded when burned).
    fn len_bytes(&self) -> u64;
    fn blocks(&self) -> u64 {
        self.len_bytes().div_ceil(2048)
    }
    fn reader(&self) -> io::Result<Box<dyn Read + Send>>;
    fn label(&self) -> Option<String> {
        None
    }
    fn name(&self) -> String;
}

/// ISO 9660 / UDF / raw 2048-byte image file.
#[derive(Debug, Clone)]
pub struct Iso {
    pub path: PathBuf,
    pub len: u64,
    pub label: Option<String>,
}

impl Iso {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut f = File::open(path)?;
        let len = f.metadata()?.len();
        if len == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "image is empty"));
        }
        let label = if len >= 17 * 2048 {
            let mut pvd = [0u8; 2048];
            f.seek(SeekFrom::Start(16 * 2048))?;
            f.read_exact(&mut pvd)?;
            volume_label(&pvd)
        } else {
            None
        };
        Ok(Iso { path: path.to_path_buf(), len, label })
    }
}

impl burno_core::burn::Source for Iso {
    fn len_bytes(&self) -> u64 {
        self.len
    }
    fn open(&self) -> io::Result<Box<dyn Read + Send>> {
        self.reader()
    }
}

impl ImageSource for Iso {
    fn len_bytes(&self) -> u64 {
        self.len
    }
    fn reader(&self) -> io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(io::BufReader::with_capacity(1 << 20, File::open(&self.path)?)))
    }
    fn label(&self) -> Option<String> {
        self.label.clone()
    }
    fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

/// Volume identifier from an ISO 9660 Primary Volume Descriptor (sector 16).
pub fn volume_label(pvd: &[u8]) -> Option<String> {
    if pvd.len() < 72 || pvd[0] != 1 || &pvd[1..6] != b"CD001" {
        return None;
    }
    let s = String::from_utf8_lossy(&pvd[40..72]).trim_end_matches([' ', '\0']).to_string();
    (!s.is_empty()).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn tiny_iso(label: &str, blocks: usize) -> Vec<u8> {
        let mut v = vec![0u8; blocks * 2048];
        let p = &mut v[16 * 2048..17 * 2048];
        p[0] = 1;
        p[1..6].copy_from_slice(b"CD001");
        p[6] = 1;
        p[40..72].fill(b' ');
        p[40..40 + label.len()].copy_from_slice(label.as_bytes());
        v
    }

    #[test]
    fn label_and_len() {
        let dir = std::env::temp_dir().join(format!("burno-iso-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.iso");
        let mut img = tiny_iso("MY_DISC", 20);
        img.truncate(20 * 2048 - 100);
        std::fs::write(&p, &img).unwrap();
        let i = Iso::open(&p).unwrap();
        assert_eq!(i.label.as_deref(), Some("MY_DISC"));
        assert_eq!(i.blocks(), 20);
        let mut r = Vec::new();
        i.reader().unwrap().read_to_end(&mut r).unwrap();
        assert_eq!(r, img);
        std::fs::write(&p, b"").unwrap();
        assert!(Iso::open(&p).is_err());
        assert_eq!(volume_label(&[0; 2048]), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
