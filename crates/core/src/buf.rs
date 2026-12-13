//! Aligned data buffers without `unsafe`: over-allocate and slice.

/// A zeroed buffer whose usable slice starts on an `align`-byte boundary.
/// SPTI direct transfers require the adapter's alignment mask to be honoured.
pub struct AlignedBuf {
    raw: Vec<u8>,
    off: usize,
    len: usize,
}

impl AlignedBuf {
    pub fn new(len: usize, align: usize) -> Self {
        let align = align.max(1).next_power_of_two();
        let raw = vec![0u8; len + align];
        let addr = raw.as_ptr() as usize;
        let off = (align - (addr % align)) % align;
        Self { raw, off, len }
    }
    pub fn as_slice(&self) -> &[u8] {
        &self.raw[self.off..self.off + self.len]
    }
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.raw[self.off..self.off + self.len]
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[cfg(test)]
mod tests {
    use super::AlignedBuf;
    #[test]
    fn aligned() {
        for a in [1, 2, 4, 512, 4096] {
            let mut b = AlignedBuf::new(100, a);
            assert_eq!(b.as_slice().as_ptr() as usize % a, 0);
            assert_eq!(b.as_mut_slice().len(), 100);
        }
    }
}
