//! Erase (BLANK) CD-RW / DVD-RW and format DVD+RW, DVD-RW (restricted overwrite), DVD-RAM, BD-RE (M5).
//!
//! Both are IMMED long operations: the command returns at once and the drive answers NOT READY 04/04
//! (format) or 04/07 (operation in progress) with a progress indication in the sense-key-specific
//! bytes until it is done.

use crate::cdb::{self, blank};
use crate::drive::SHORT_TIMEOUT;
use crate::job::{Ctx, Stage};
use crate::media::{CapacityKind, FormatDescriptor};
use crate::sense::SenseClass;
use crate::transport::{DataDir, ScsiTransport};
use crate::{Drive, MmcError};
use std::time::{Duration, Instant};

/// Longest erase/format we wait for (full BD-RE certification of a 50 GB disc runs hours).
pub const FORMAT_TIMEOUT: Duration = Duration::from_secs(6 * 3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatKind {
    /// Fastest format that gives a usable disc.
    Quick,
    /// Full format / certification.
    Full,
}

/// Format descriptor to send: (format type, subtype, blocks, param) for this profile.
pub fn pick_format(
    profile: u16,
    kind: FormatKind,
    offered: &[FormatDescriptor],
    current: &FormatDescriptor,
) -> Result<(u8, u8, u32, u32), MmcError> {
    let find = |t: u8| offered.iter().find(|d| d.format_type == t);
    let want = |t: u8| find(t).ok_or(MmcError::Unsupported("drive does not offer the needed format type"));
    Ok(match (profile, kind) {
        // DVD+RW: one format type; the drive formats in the background.
        (0x1A | 0x2A, _) => {
            let d = want(0x26)?;
            (0x26, 0, d.blocks, 0)
        }
        // DVD-RW → restricted overwrite. 15h quick, 10h full.
        (0x13 | 0x14, FormatKind::Quick) => {
            let d = find(0x15).or_else(|| find(0x10)).ok_or(MmcError::Unsupported("no DVD-RW format offered"))?;
            (d.format_type, 0, d.blocks, d.param)
        }
        (0x13 | 0x14, FormatKind::Full) => {
            let d = want(0x10)?;
            (0x10, 0, d.blocks, d.param)
        }
        // BD-RE: 30h with spare areas; subtype 00b quick reformat, 10b full certification.
        (0x43, k) => {
            let d = want(0x30)?;
            (0x30, if k == FormatKind::Quick { 0 } else { 2 }, d.blocks, d.param)
        }
        // DVD-RAM: format type 00h, size from the current descriptor.
        (0x12, _) => (0x00, 0, current.blocks, current.param),
        _ => return Err(MmcError::Invalid(format!("this medium (profile {profile:04X}h) cannot be formatted"))),
    })
}

impl<T: ScsiTransport> Drive<T> {
    /// Poll an IMMED long operation, reporting the drive's progress (0..65536) as Progress events.
    pub fn wait_long_op(&mut self, timeout: Duration, ctx: &Ctx) -> Result<(), MmcError> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.test_unit_ready() {
                Ok(()) => {
                    ctx.progress(65536, 65536, 1);
                    return Ok(());
                }
                Err(e) if e.class() == Some(SenseClass::Busy) && Instant::now() < deadline => {
                    if let Ok(Some(s)) = self.request_sense() {
                        if let Some(p) = s.progress {
                            ctx.progress(p as u64, 65536, 1);
                        }
                    }
                    std::thread::sleep(Duration::from_millis(if cfg!(test) { 1 } else { 500 }));
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Erase a CD-RW or DVD-RW. `full` blanks the whole disc; otherwise minimal (TOC/PMA) blank.
    /// DVD-RW in restricted-overwrite mode returns to sequential recording.
    pub fn erase(&mut self, full: bool, ctx: &Ctx) -> Result<(), MmcError> {
        ctx.stage(Stage::Preparing);
        self.test_unit_ready()?;
        let p = self.current_profile()?;
        if !matches!(p, 0x0A | 0x13 | 0x14) {
            return Err(MmcError::Invalid(format!(
                "only CD-RW and DVD-RW can be erased (this is profile {p:04X}h; DVD+RW/BD-RE: use format)"
            )));
        }
        ctx.stage(Stage::Erasing);
        let kind = if full { blank::FULL } else { blank::MINIMAL };
        self.exec(&cdb::blank(kind), DataDir::None, SHORT_TIMEOUT)?;
        self.wait_long_op(FORMAT_TIMEOUT, ctx)?;
        ctx.stage(Stage::Done);
        Ok(())
    }

    /// Format DVD+RW, DVD-RW (to restricted overwrite), DVD-RAM or BD-RE.
    pub fn format(&mut self, kind: FormatKind, ctx: &Ctx) -> Result<(u8, u32), MmcError> {
        ctx.stage(Stage::Preparing);
        self.test_unit_ready()?;
        let p = self.current_profile()?;
        let caps = self.read_format_capacities()?;
        let (t, sub, blocks, param) = pick_format(p, kind, &caps.formattable, &caps.current)?;
        if p == 0x1A && caps.current_kind == CapacityKind::Formatted && kind == FormatKind::Quick {
            ctx.info("DVD+RW is already formatted; formatting again restarts background formatting");
        }
        ctx.stage(Stage::Formatting);
        let list = cdb::format_list(blocks, t, sub, param);
        let mut b = crate::buf::AlignedBuf::new(list.len(), self.transport().alignment());
        b.as_mut_slice().copy_from_slice(&list);
        self.exec(&cdb::format_unit(), DataDir::Out(b.as_slice()), SHORT_TIMEOUT)?;
        self.wait_long_op(FORMAT_TIMEOUT, ctx)?;
        // DVD+RW keeps formatting in the background and is writable at once.
        ctx.stage(Stage::Done);
        Ok((t, blocks))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::burn::{BurnOptions, MemSource};
    use crate::cdb::op;
    use crate::job::Event;
    use crate::media::DiscStatus;
    use crate::mock::MockSpec;
    use crate::sim::{SimDisc, SimDrive};
    use std::sync::Arc;

    fn drive(d: SimDisc) -> Drive<SimDrive> {
        Drive::new(SimDrive::new(MockSpec::bd_writer(None), Some(d)))
    }

    fn burn_some(d: &mut Drive<SimDrive>) {
        let src = MemSource(Arc::new(vec![7u8; 64 * 2048]));
        d.burn(&src, &BurnOptions::default(), &Ctx::default()).unwrap();
    }

    #[test]
    fn erase_cd_rw_quick_and_full_with_progress() {
        for full in [false, true] {
            let mut d = drive(SimDisc::cd_rw());
            burn_some(&mut d);
            assert_eq!(d.read_disc_info().unwrap().status, DiscStatus::Finalized);
            let (mut ctx, rx) = Ctx::channel();
            ctx.interval = Duration::ZERO;
            d.erase(full, &ctx).unwrap();
            drop(ctx);
            assert_eq!(d.read_disc_info().unwrap().status, DiscStatus::Empty);
            let blank = d.transport().history.iter().find(|c| c[0] == op::BLANK).unwrap().clone();
            assert_eq!(blank[1], 0x10 | if full { 0 } else { 1 });
            let ev: Vec<Event> = rx.iter().collect();
            let progs: Vec<u64> = ev
                .iter()
                .filter_map(|e| if let Event::Progress { done, .. } = e { Some(*done) } else { None })
                .collect();
            assert!(progs.len() >= 3 && progs.windows(2).all(|w| w[0] <= w[1]), "{progs:?}");
            assert_eq!(*progs.last().unwrap(), 65536);
            // burnable again
            burn_some(&mut d);
        }
    }

    #[test]
    fn erase_refuses_write_once_and_plus_rw() {
        for disc in [SimDisc::cd_r(), SimDisc::dvd_plus_rw(), SimDisc::dvd_rom(10)] {
            let mut d = drive(disc);
            assert!(matches!(d.erase(false, &Ctx::default()), Err(MmcError::Invalid(_))));
            assert!(!d.transport().history.iter().any(|c| c[0] == op::BLANK));
        }
    }

    #[test]
    fn format_fresh_dvd_plus_rw_then_burn() {
        let mut d = drive(SimDisc::dvd_plus_rw().unformatted());
        let e = d.plan_burn(2048, &BurnOptions::default()).unwrap_err();
        assert!(e.to_string().contains("format"), "{e}");
        let (t, blocks) = d.format(FormatKind::Quick, &Ctx::default()).unwrap();
        assert_eq!((t, blocks), (0x26, 2_295_104));
        let f = d.transport().history.iter().find(|c| c[0] == op::FORMAT_UNIT).unwrap().clone();
        assert_eq!(f[1], 0x11);
        burn_some(&mut d);
    }

    #[test]
    fn format_dvd_rw_to_restricted_overwrite_and_back() {
        let mut d = drive(SimDisc::dvd_minus_rw());
        d.format(FormatKind::Quick, &Ctx::default()).unwrap();
        assert_eq!(d.current_profile().unwrap(), 0x13);
        let r = d.burn(&MemSource(Arc::new(vec![3u8; 32 * 2048])), &BurnOptions::default(), &Ctx::default()).unwrap();
        assert_eq!(r.plan.flow, crate::burn::Flow::Overwrite);
        d.erase(false, &Ctx::default()).unwrap();
        assert_eq!(d.current_profile().unwrap(), 0x14);
        assert_eq!(d.read_disc_info().unwrap().status, DiscStatus::Empty);
    }

    #[test]
    fn format_bd_re_subtypes_and_refusals() {
        for (k, sub) in [(FormatKind::Quick, 0), (FormatKind::Full, 2)] {
            let mut d = drive(SimDisc::bd_re().unformatted());
            d.format(k, &Ctx::default()).unwrap();
            let caps = d.read_format_capacities().unwrap();
            assert_eq!(pick_format(0x43, k, &caps.formattable, &caps.current).unwrap().1, sub);
        }
        for disc in [SimDisc::cd_rw(), SimDisc::dvd_plus_r(), SimDisc::bd_r()] {
            let mut d = drive(disc);
            assert!(d.format(FormatKind::Quick, &Ctx::default()).is_err());
            assert!(!d.transport().history.iter().any(|c| c[0] == op::FORMAT_UNIT));
        }
    }

    #[test]
    fn format_list_bytes() {
        assert_eq!(cdb::format_list(0x0023_0540, 0x26, 0, 0), [0, 2, 0, 8, 0, 0x23, 0x05, 0x40, 0x98, 0, 0, 0]);
        assert_eq!(cdb::format_list(1, 0x30, 2, 0x060000)[8..], [0xC2, 0x06, 0, 0]);
    }
}
