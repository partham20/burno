//! A byte range of a file read as blocks, optionally cut out of larger raw blocks
//! (e.g. the 2048 user bytes of a 2352-byte Mode 1 sector).

use burno_core::burn::Source;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct FileSlice {
    pub path: PathBuf,
    /// Byte offset of the first block in the file.
    pub offset: u64,
    /// Blocks in the slice.
    pub blocks: u64,
    /// Block size in the file.
    pub in_block: usize,
    /// Bytes taken from each block, starting at `skip`.
    pub skip: usize,
    pub out_block: usize,
    /// Swap the bytes of every 16-bit sample (big-endian "MOTOROLA" audio).
    pub swap16: bool,
}

impl FileSlice {
    /// Whole blocks, no conversion.
    pub fn plain(path: PathBuf, offset: u64, bytes: u64, block: usize) -> Self {
        FileSlice {
            path,
            offset,
            blocks: bytes.div_ceil(block as u64),
            in_block: block,
            skip: 0,
            out_block: block,
            swap16: false,
        }
    }
}

impl Source for FileSlice {
    fn len_bytes(&self) -> u64 {
        self.blocks * self.out_block as u64
    }
    fn open(&self) -> io::Result<Box<dyn Read + Send>> {
        let mut f = File::open(&self.path)?;
        f.seek(SeekFrom::Start(self.offset))?;
        let r = BufReader::with_capacity(1 << 20, f);
        Ok(Box::new(SliceReader { r, s: self.clone(), left: self.blocks, buf: Vec::new(), pos: 0 }))
    }
}

struct SliceReader {
    r: BufReader<File>,
    s: FileSlice,
    left: u64,
    buf: Vec<u8>,
    pos: usize,
}

impl Read for SliceReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.buf.len() {
            if self.left == 0 {
                return Ok(0);
            }
            let mut blk = vec![0u8; self.s.in_block];
            // A short last block in the file reads as zeros.
            let mut got = 0;
            while got < blk.len() {
                let n = self.r.read(&mut blk[got..])?;
                if n == 0 {
                    break;
                }
                got += n;
            }
            self.left -= 1;
            self.buf = blk[self.s.skip..self.s.skip + self.s.out_block].to_vec();
            if self.s.swap16 {
                self.buf.chunks_exact_mut(2).for_each(|c| c.swap(0, 1));
            }
            self.pos = 0;
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}
