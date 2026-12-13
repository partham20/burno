//! SG_IO pass-through (Linux SCSI generic v3 interface on the block device).

use crate::sysfs;
use burno_core::sense::{SenseBuf, SENSE_LEN};
use burno_core::{DataDir, DriveId, Platform, ScsiReply, ScsiTransport, TransportError};
use std::ffi::{c_void, CString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::time::Duration;

const SG_IO: libc::c_ulong = 0x2285;
const SG_DXFER_NONE: i32 = -1;
const SG_DXFER_TO_DEV: i32 = -2;
const SG_DXFER_FROM_DEV: i32 = -3;
const SG_INFO_OK_MASK: u32 = 0x1;

/// `struct sg_io_hdr` from `<scsi/sg.h>`.
#[repr(C)]
#[derive(Debug)]
pub(crate) struct SgIoHdr {
    pub interface_id: i32,
    pub dxfer_direction: i32,
    pub cmd_len: u8,
    pub mx_sb_len: u8,
    pub iovec_count: u16,
    pub dxfer_len: u32,
    pub dxferp: *mut c_void,
    pub cmdp: *const u8,
    pub sbp: *mut u8,
    pub timeout: u32,
    pub flags: u32,
    pub pack_id: i32,
    pub usr_ptr: *mut c_void,
    pub status: u8,
    pub masked_status: u8,
    pub msg_status: u8,
    pub sb_len_wr: u8,
    pub host_status: u16,
    pub driver_status: u16,
    pub resid: i32,
    pub duration: u32,
    pub info: u32,
}

impl SgIoHdr {
    fn zeroed() -> Self {
        // SAFETY: plain C struct; all-zero is a valid value (null pointers, zero ints).
        unsafe { std::mem::zeroed() }
    }
}

/// Host byte names (DID_*) for messages.
fn host_name(h: u16) -> &'static str {
    match h {
        0x01 => "no connect",
        0x02 => "bus busy",
        0x03 => "timeout",
        0x04 => "bad target",
        0x05 => "abort",
        0x06 => "parity error",
        0x07 => "host error",
        0x08 => "bus reset",
        0x0b => "soft error (retry)",
        0x0e => "transport disrupted",
        0x0f => "transport failfast",
        _ => "host adapter error",
    }
}

/// Turn a completed header into the engine's reply. A CHECK CONDITION is a reply, not an error;
/// a host-side failure (timeout, reset, disconnect) with no SCSI status is a transport error.
pub(crate) fn finish(h: &SgIoHdr, len: usize, sense: &[u8]) -> Result<ScsiReply, TransportError> {
    let status = h.status;
    if h.info & SG_INFO_OK_MASK != 0 && status == 0 && h.host_status != 0 {
        return Err(TransportError::Io(io::Error::other(format!(
            "SG_IO {} (host_status {:#04x}, driver_status {:#04x})",
            host_name(h.host_status),
            h.host_status,
            h.driver_status
        ))));
    }
    let transferred = len.saturating_sub(h.resid.max(0) as usize);
    let n = (h.sb_len_wr as usize).min(sense.len());
    let sense = if status != 0 && n > 0 { SenseBuf::from_slice(&sense[..n]) } else { SenseBuf::default() };
    Ok(ScsiReply { status, sense, transferred })
}

fn open_dev(path: &str, excl: bool) -> Result<OwnedFd, TransportError> {
    let c = CString::new(path).map_err(|_| TransportError::NotFound(path.into()))?;
    // O_NONBLOCK: open succeeds with the tray open or no disc, as for every burning tool.
    let flags = libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC | if excl { libc::O_EXCL } else { 0 };
    // SAFETY: NUL-terminated path; the returned fd is owned below.
    let fd = unsafe { libc::open(c.as_ptr(), flags) };
    if fd < 0 {
        let e = io::Error::last_os_error();
        return Err(match e.raw_os_error() {
            Some(libc::ENOENT) | Some(libc::ENXIO) | Some(libc::ENODEV) => TransportError::NotFound(path.into()),
            Some(libc::EACCES) => TransportError::Io(io::Error::new(
                e.kind(),
                format!("{path}: permission denied; add your user to the group that owns it (usually 'cdrom' or 'optical') and log in again"),
            )),
            Some(libc::EBUSY) if excl => {
                let mi = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
                let at = sysfs::mount_point(&mi, path).map(|m| format!(" (mounted at {m}; unmount it first)")).unwrap_or_default();
                TransportError::Io(io::Error::new(e.kind(), format!("{path} is in use{at}")))
            }
            _ => TransportError::Io(io::Error::new(e.kind(), format!("{path}: {e}"))),
        });
    }
    // SAFETY: fd was just returned by open() and is not owned elsewhere.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// One `/dev/srN` opened read/write for SG_IO.
pub struct SgTransport {
    fd: OwnedFd,
    path: String,
    max_xfer: usize,
    /// Second, O_EXCL descriptor held during a burn: the kernel then refuses mounts of the drive.
    lock: Option<OwnedFd>,
}

impl SgTransport {
    pub fn open(path: &str) -> Result<Self, TransportError> {
        let fd = open_dev(path, false)?;
        let name = Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or("");
        let kb = std::fs::read_to_string(format!("/sys/class/block/{name}/queue/max_sectors_kb")).ok();
        Ok(Self { fd, path: path.into(), max_xfer: sysfs::max_transfer_from_kb(kb.as_deref()), lock: None })
    }
}

impl ScsiTransport for SgTransport {
    fn execute(&mut self, cdb: &[u8], mut data: DataDir<'_>, timeout: Duration) -> Result<ScsiReply, TransportError> {
        if cdb.is_empty() || cdb.len() > 16 {
            return Err(TransportError::InvalidCdb("length must be 1..=16"));
        }
        let len = data.len();
        if len > u32::MAX as usize {
            return Err(TransportError::InvalidCdb("data phase larger than 4 GiB"));
        }
        let (dir, ptr) = match &mut data {
            DataDir::None => (SG_DXFER_NONE, std::ptr::null_mut()),
            DataDir::In(b) => (SG_DXFER_FROM_DEV, b.as_mut_ptr() as *mut c_void),
            DataDir::Out(b) => (SG_DXFER_TO_DEV, b.as_ptr() as *mut c_void),
        };
        let mut sense = [0u8; SENSE_LEN];
        let mut h = SgIoHdr::zeroed();
        h.interface_id = b'S' as i32;
        h.dxfer_direction = dir;
        h.cmd_len = cdb.len() as u8;
        h.mx_sb_len = SENSE_LEN as u8;
        h.dxfer_len = len as u32;
        h.dxferp = ptr;
        h.cmdp = cdb.as_ptr();
        h.sbp = sense.as_mut_ptr();
        h.timeout = timeout.as_millis().clamp(1000, u32::MAX as u128) as u32;
        // SAFETY: h points to live cdb, sense and data buffers (data mutably borrowed through
        // `data` for the whole synchronous call); the kernel writes only within the given lengths.
        let r = unsafe { libc::ioctl(self.fd.as_raw_fd(), SG_IO as _, &mut h as *mut SgIoHdr) };
        if r < 0 {
            let e = io::Error::last_os_error();
            return Err(TransportError::Io(match e.raw_os_error() {
                Some(libc::EPERM) => io::Error::new(
                    e.kind(),
                    format!(
                        "{}: the kernel refused SCSI command {:#04x} for this user; run as root or give burno CAP_SYS_RAWIO",
                        self.path, cdb[0]
                    ),
                ),
                _ => io::Error::new(e.kind(), format!("{}: SG_IO: {e}", self.path)),
            }));
        }
        finish(&h, len, &sense)
    }

    fn max_transfer(&self) -> usize {
        self.max_xfer
    }

    /// Hold an O_EXCL descriptor: fails if the disc is mounted (the message says where), and keeps
    /// automounters off the drive until released. **HW-unverified.**
    fn exclusive(&mut self, on: bool) -> Result<bool, TransportError> {
        if on {
            self.lock = Some(open_dev(&self.path, true)?);
        } else {
            self.lock = None;
        }
        Ok(true)
    }
}

/// `/dev/srN` for every `srN` in sysfs.
pub struct LinuxPlatform;

impl Platform for LinuxPlatform {
    type Transport = SgTransport;

    fn enumerate(&self) -> Result<Vec<DriveId>, TransportError> {
        Ok(sysfs::list_sr(Path::new("/sys/class/block"))
            .into_iter()
            .map(|n| DriveId { path: format!("/dev/{n}"), name: n })
            .collect())
    }

    fn open(&self, id: &DriveId) -> Result<SgTransport, TransportError> {
        SgTransport::open(&id.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_layout_matches_sg_h() {
        // Checked against gcc on x86_64 <scsi/sg.h>: size 88, dxferp 16, timeout 40, status 64, resid 72.
        if cfg!(target_pointer_width = "64") {
            assert_eq!(std::mem::size_of::<SgIoHdr>(), 88);
            assert_eq!(std::mem::offset_of!(SgIoHdr, dxferp), 16);
            assert_eq!(std::mem::offset_of!(SgIoHdr, timeout), 40);
            assert_eq!(std::mem::offset_of!(SgIoHdr, status), 64);
            assert_eq!(std::mem::offset_of!(SgIoHdr, resid), 72);
        }
    }

    #[test]
    fn replies() {
        let mut h = SgIoHdr::zeroed();
        h.resid = 2048;
        let r = finish(&h, 8192, &[]).unwrap();
        assert_eq!((r.status, r.transferred), (0, 6144));

        let mut sense = [0u8; SENSE_LEN];
        sense[..3].copy_from_slice(&[0x70, 0, 0x02]);
        let mut h = SgIoHdr::zeroed();
        h.status = 0x02;
        h.sb_len_wr = 18;
        h.info = SG_INFO_OK_MASK;
        h.driver_status = 0x08;
        let r = finish(&h, 0, &sense).unwrap();
        assert_eq!(r.status, 0x02);
        assert_eq!(r.sense.bytes[2], 0x02);
        assert_eq!(r.sense.len, 18);

        let mut h = SgIoHdr::zeroed();
        h.info = SG_INFO_OK_MASK;
        h.host_status = 0x03;
        let e = finish(&h, 2048, &[]).unwrap_err().to_string();
        assert!(e.contains("timeout"), "{e}");
    }

    #[test]
    fn open_errors_are_clear() {
        assert!(matches!(SgTransport::open("/dev/burno-no-such-sr"), Err(TransportError::NotFound(_))));
        // A file that is not a SCSI device: open works, SG_IO fails as a transport error.
        let p = std::env::temp_dir().join(format!("burno-sg-{}", std::process::id()));
        std::fs::write(&p, b"x").unwrap();
        let mut t = SgTransport::open(p.to_str().unwrap()).unwrap();
        let mut buf = [0u8; 36];
        let e = t.execute(&[0x12, 0, 0, 0, 36, 0], DataDir::In(&mut buf), Duration::from_secs(5)).unwrap_err();
        assert!(matches!(e, TransportError::Io(_)), "{e}");
        std::fs::remove_file(&p).unwrap();
    }
}
