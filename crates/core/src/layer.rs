//! Double-layer DVD layer break (MMC-6 READ/SEND DISC STRUCTURE format 20h, Layer Boundary
//! Information) and the layer-break choice for an image.
//!
//! Format 20h response (after the 4-byte header): byte 4 bit 7 = L0 capacity already set (cannot be
//! changed), bytes 8..11 = L0 data zone capacity in blocks. SEND takes the same layout. Only DVD+R DL
//! (profile 2Bh) lets the host set it; DVD-R DL uses jump/remapping structures (21h–24h) that burno
//! leaves to the drive, and BD layers are fixed by the disc. **HW-unverified.**

use crate::bytes::be32;
use crate::cdb;
use crate::drive::SHORT_TIMEOUT;
use crate::structure::format;
use crate::transport::{DataDir, ScsiTransport};
use crate::{Drive, MmcError};

/// ECC block: layer boundaries sit on 16-block (32 KiB) boundaries.
pub const ECC: u32 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayerBoundary {
    /// Current L0 data zone capacity (the maximum until the host or a burn sets it).
    pub l0: u32,
    /// The capacity was already set and can no longer change.
    pub fixed: bool,
}

impl LayerBoundary {
    pub fn parse(b: &[u8]) -> Result<Self, MmcError> {
        if b.len() < 12 {
            return Err(MmcError::BadResponse("layer boundary information too short"));
        }
        Ok(LayerBoundary { l0: be32(b, 8), fixed: b[4] & 0x80 != 0 })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut b = vec![0u8; 12];
        b[1] = 10;
        if self.fixed {
            b[4] = 0x80;
        }
        b[8..12].copy_from_slice(&self.l0.to_be_bytes());
        b
    }
}

/// Profiles whose layer break the host may set.
pub fn settable(profile: u16) -> bool {
    profile == 0x2B
}

/// Double-layer DVD profiles (DVD-R DL sequential / layer jump, DVD+R DL).
pub fn is_dl(profile: u16) -> bool {
    matches!(profile, 0x15 | 0x16 | 0x2B)
}

/// Where L0 should end for an image of `blocks`, or `None` to leave the drive's default.
///
/// * `requested`: a user break (L0 size in blocks) — must be ECC-aligned, at most the disc's L0,
///   and leave L1 no larger than L0 (`blocks - l0 <= l0`).
/// * auto: images that fit on L0 keep the default; larger ones are split in the middle, rounded up
///   to the ECC block (same rule as growisofs).
/// * `candidates` (sorted; e.g. DVD-Video cell starts): when not empty, the auto break is the first
///   ECC-aligned candidate that keeps L1 ≤ L0 and fits on L0; an error when none does.
pub fn choose_break(
    blocks: u32,
    lb: &LayerBoundary,
    requested: Option<u32>,
    candidates: &[u32],
) -> Result<Option<u32>, MmcError> {
    let bad = |m: String| Err(MmcError::Invalid(m));
    if let Some(r) = requested {
        if r == 0 || r % ECC != 0 {
            return bad(format!("layer break {r} must be a non-zero multiple of {ECC} blocks"));
        }
        if r > lb.l0 {
            return bad(format!("layer break {r} is past the end of layer 0 ({} blocks)", lb.l0));
        }
        if blocks > 2 * r {
            return bad(format!("layer break {r} leaves layer 1 larger than layer 0 ({blocks} blocks to write)"));
        }
        if lb.fixed && r != lb.l0 {
            return bad(format!("this disc's layer break is already set at {}", lb.l0));
        }
        return Ok(if lb.fixed { None } else { Some(r) });
    }
    if blocks <= lb.l0 || lb.fixed {
        return Ok(None);
    }
    if !candidates.is_empty() {
        let min = blocks.div_ceil(2);
        return match candidates.iter().find(|&&c| c % ECC == 0 && c >= min && c <= lb.l0) {
            Some(&c) => Ok(Some(c)),
            None => bad(format!(
                "no cell boundary between blocks {min} and {} is a multiple of {ECC}; give --layer-break to split \
                 inside a cell (playback may pause there)",
                lb.l0
            )),
        };
    }
    Ok(Some(blocks.div_ceil(2).div_ceil(ECC) * ECC))
}

impl<T: ScsiTransport> Drive<T> {
    /// Layer boundary of a double-layer DVD; `None` for other media.
    pub fn layer_boundary(&mut self, profile: u16) -> Result<Option<LayerBoundary>, MmcError> {
        if !is_dl(profile) {
            return Ok(None);
        }
        let b = self.read_disc_structure(crate::structure::MEDIA_DVD, 0, format::LAYER_BOUNDARY)?;
        LayerBoundary::parse(&b).map(Some)
    }

    /// Set L0's data zone capacity (DVD+R DL, blank disc, before the first WRITE).
    pub fn set_layer_break(&mut self, l0: u32) -> Result<(), MmcError> {
        let p = LayerBoundary { l0, fixed: false }.encode();
        let mut b = crate::buf::AlignedBuf::new(p.len(), self.transport().alignment());
        b.as_mut_slice().copy_from_slice(&p);
        self.exec(
            &cdb::send_disc_structure(format::LAYER_BOUNDARY, p.len() as u16),
            DataDir::Out(b.as_slice()),
            SHORT_TIMEOUT,
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose() {
        let lb = LayerBoundary { l0: 2_086_912, fixed: false };
        assert_eq!(choose_break(1_000_000, &lb, None, &[]).unwrap(), None);
        assert_eq!(choose_break(3_000_001, &lb, None, &[]).unwrap(), Some(1_500_016));
        assert_eq!(choose_break(3_000_000, &lb, Some(1_600_000), &[]).unwrap(), Some(1_600_000));
        assert!(choose_break(3_000_000, &lb, Some(1_400_000), &[]).is_err()); // L1 > L0
        assert!(choose_break(3_000_000, &lb, Some(1_600_001), &[]).is_err()); // not ECC aligned
        assert!(choose_break(3_000_000, &lb, Some(2_200_000), &[]).is_err()); // past L0
        let fixed = LayerBoundary { l0: 1_600_000, fixed: true };
        assert_eq!(choose_break(3_000_000, &fixed, None, &[]).unwrap(), None);
        assert!(choose_break(3_000_000, &fixed, Some(1_500_000), &[]).is_err());
        // Cell boundaries: first aligned one past the middle; none usable is an error.
        let cells = [1_000_000, 1_499_999, 1_500_007, 1_500_032, 1_600_000];
        assert_eq!(choose_break(3_000_000, &lb, None, &cells).unwrap(), Some(1_500_032));
        assert!(choose_break(3_000_000, &lb, None, &cells[..3]).is_err());
        assert_eq!(choose_break(1_000_000, &lb, None, &cells).unwrap(), None);
        assert_eq!(LayerBoundary::parse(&fixed.encode()).unwrap(), fixed);
    }
}
