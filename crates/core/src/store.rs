//! Block storage behind the simulated / virtual drive.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Fixed-size block store. `read` returns false when the block was never written
/// (caller decides what unwritten blocks look like).
pub trait BlockStore: Send {
    fn read(&mut self, lba: u32, out: &mut [u8]) -> io::Result<bool>;
    fn write(&mut self, lba: u32, data: &[u8]) -> io::Result<()>;
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// Highest written LBA + 1 (0 if empty).
    fn extent(&self) -> u32;
    /// Drop all content (blank/format).
    fn clear(&mut self) -> io::Result<()>;
}

#[derive(Default)]
pub struct MemStore {
    pub blocks: BTreeMap<u32, Vec<u8>>,
}

impl BlockStore for MemStore {
    fn read(&mut self, lba: u32, out: &mut [u8]) -> io::Result<bool> {
        match self.blocks.get(&lba) {
            Some(b) => {
                let n = out.len().min(b.len());
                out[..n].copy_from_slice(&b[..n]);
                out[n..].fill(0);
                Ok(true)
            }
            None => Ok(false),
        }
    }
    fn write(&mut self, lba: u32, data: &[u8]) -> io::Result<()> {
        self.blocks.insert(lba, data.to_vec());
        Ok(())
    }
    fn extent(&self) -> u32 {
        self.blocks.keys().next_back().map(|l| l + 1).unwrap_or(0)
    }
    fn clear(&mut self) -> io::Result<()> {
        self.blocks.clear();
        Ok(())
    }
}

/// Flat image file: block `lba` at offset `lba * block`. Blocks inside the file count as written.
pub struct FileStore {
    file: File,
    block: u64,
    len: u64,
}

impl FileStore {
    pub fn create(path: &Path, block: usize) -> io::Result<Self> {
        let file = File::options().read(true).write(true).create(true).truncate(true).open(path)?;
        Ok(Self { file, block: block as u64, len: 0 })
    }
    pub fn open(path: &Path, block: usize, writable: bool) -> io::Result<Self> {
        let file = File::options().read(true).write(writable).open(path)?;
        let len = file.metadata()?.len();
        Ok(Self { file, block: block as u64, len })
    }
    pub fn blocks(&self) -> u32 {
        (self.len / self.block) as u32
    }
}

fn read_at(f: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::read_at(f, buf, off)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::FileExt::seek_read(f, buf, off)
    }
}

fn write_at(f: &File, buf: &[u8], off: u64) -> io::Result<usize> {
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::write_at(f, buf, off)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::FileExt::seek_write(f, buf, off)
    }
}

impl BlockStore for FileStore {
    fn read(&mut self, lba: u32, out: &mut [u8]) -> io::Result<bool> {
        let off = lba as u64 * self.block;
        if off >= self.len {
            return Ok(false);
        }
        let mut done = 0;
        while done < out.len() {
            let n = read_at(&self.file, &mut out[done..], off + done as u64)?;
            if n == 0 {
                break;
            }
            done += n;
        }
        out[done..].fill(0);
        Ok(true)
    }
    fn write(&mut self, lba: u32, data: &[u8]) -> io::Result<()> {
        let off = lba as u64 * self.block;
        let mut done = 0;
        while done < data.len() {
            done += write_at(&self.file, &data[done..], off + done as u64)?;
        }
        self.len = self.len.max(off + data.len() as u64);
        Ok(())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.sync_data()
    }
    fn extent(&self) -> u32 {
        self.len.div_ceil(self.block) as u32
    }
    fn clear(&mut self) -> io::Result<()> {
        self.file.set_len(0)?;
        self.len = 0;
        Ok(())
    }
}

/// Shared handle so a disc model can be cloned while its content stays one object.
#[derive(Clone)]
pub struct Store(pub Arc<Mutex<dyn BlockStore>>);

impl Store {
    pub fn mem() -> Self {
        Store(Arc::new(Mutex::new(MemStore::default())))
    }
    pub fn new(s: impl BlockStore + 'static) -> Self {
        Store(Arc::new(Mutex::new(s)))
    }
    pub fn lock(&self) -> std::sync::MutexGuard<'_, dyn BlockStore + 'static> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Store(extent {})", self.lock().extent())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_and_file() {
        let mut m = MemStore::default();
        let mut b = [1u8; 4];
        assert!(!m.read(3, &mut b).unwrap());
        m.write(3, &[9, 9]).unwrap();
        assert!(m.read(3, &mut b).unwrap());
        assert_eq!(b, [9, 9, 0, 0]);
        assert_eq!(m.extent(), 4);

        let dir = std::env::temp_dir().join(format!("burno-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.img");
        let mut f = FileStore::create(&p, 4).unwrap();
        f.write(2, &[1, 2, 3, 4]).unwrap();
        assert_eq!(f.extent(), 3);
        let mut b = [7u8; 4];
        assert!(f.read(0, &mut b).unwrap());
        assert_eq!(b, [0; 4]);
        assert!(f.read(2, &mut b).unwrap());
        assert_eq!(b, [1, 2, 3, 4]);
        assert!(!f.read(3, &mut b).unwrap());
        drop(f);
        let f = FileStore::open(&p, 4, false).unwrap();
        assert_eq!(f.blocks(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
