//! SCSI Pass-Through Direct (IOCTL_SCSI_PASS_THROUGH_DIRECT).

use burno_core::buf::AlignedBuf;
use burno_core::sense::{SenseBuf, SENSE_LEN};
use burno_core::{DataDir, DriveId, Platform, ScsiReply, ScsiTransport, TransportError};
use std::ffi::{c_void, OsStr};
use std::mem::{offset_of, size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetDriveTypeW, GetLogicalDrives, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows_sys::Win32::Storage::IscsiDisc::{
    IOCTL_SCSI_PASS_THROUGH_DIRECT, SCSI_IOCTL_DATA_IN, SCSI_IOCTL_DATA_OUT, SCSI_IOCTL_DATA_UNSPECIFIED,
    SCSI_PASS_THROUGH_DIRECT,
};
use windows_sys::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageAdapterProperty, IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY,
    STORAGE_ADAPTER_DESCRIPTOR, STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_QUERY,
};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_CDROM;
use windows_sys::Win32::System::IO::DeviceIoControl;

/// SPTD followed by our sense buffer, as the classic SPTI samples lay it out.
#[repr(C)]
struct SptdWithSense {
    sptd: SCSI_PASS_THROUGH_DIRECT,
    filler: u32,
    sense: [u8; SENSE_LEN],
}

/// Clamp for the adapter's MaximumTransferLength.
const MIN_XFER: usize = 2048;
const MAX_XFER: usize = 1 << 20;
const DEFAULT_XFER: usize = 64 * 1024;

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn last_err() -> TransportError {
    TransportError::Io(std::io::Error::last_os_error())
}

pub struct SptiTransport {
    h: HANDLE,
    max_xfer: usize,
    align: usize,
}

// SAFETY: a Win32 file handle can be used from any thread. SptiTransport is
// not Sync, so at most one thread issues IOCTLs on it at a time.
unsafe impl Send for SptiTransport {}

impl SptiTransport {
    /// Open e.g. `\\.\E:`. SPTI needs read+write access on the handle.
    pub fn open(path: &str) -> Result<Self, TransportError> {
        let p = wide(path);
        // SAFETY: `p` is NUL-terminated and outlives the call; the remaining
        // arguments are plain flags or null pointers allowed by the API.
        let h = unsafe {
            CreateFileW(
                p.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(last_err());
        }
        let mut t = Self { h, max_xfer: DEFAULT_XFER, align: 1 };
        if let Some((max, mask)) = t.adapter_limits() {
            if max > 0 {
                t.max_xfer = (max as usize).clamp(MIN_XFER, MAX_XFER) / MIN_XFER * MIN_XFER;
            }
            t.align = (mask as usize + 1).next_power_of_two();
        }
        Ok(t)
    }

    /// (MaximumTransferLength, AlignmentMask) from STORAGE_ADAPTER_DESCRIPTOR.
    fn adapter_limits(&self) -> Option<(u32, u32)> {
        let q = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageAdapterProperty,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        // SAFETY: plain-old-data struct, all-zero is a valid value.
        let mut d: STORAGE_ADAPTER_DESCRIPTOR = unsafe { zeroed() };
        let mut ret = 0u32;
        // SAFETY: in/out buffers are valid for the sizes passed; synchronous call (no OVERLAPPED).
        let ok = unsafe {
            DeviceIoControl(
                self.h,
                IOCTL_STORAGE_QUERY_PROPERTY,
                &q as *const _ as *const c_void,
                size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                &mut d as *mut _ as *mut c_void,
                size_of::<STORAGE_ADAPTER_DESCRIPTOR>() as u32,
                &mut ret,
                null_mut(),
            )
        };
        let need = offset_of!(STORAGE_ADAPTER_DESCRIPTOR, AdapterUsesPio);
        (ok != 0 && ret as usize >= need).then_some((d.MaximumTransferLength, d.AlignmentMask))
    }
}

impl Drop for SptiTransport {
    fn drop(&mut self) {
        // SAFETY: `h` came from CreateFileW and is closed exactly once.
        unsafe {
            CloseHandle(self.h);
        }
    }
}

impl ScsiTransport for SptiTransport {
    fn execute(&mut self, cdb: &[u8], mut data: DataDir<'_>, timeout: Duration) -> Result<ScsiReply, TransportError> {
        if cdb.is_empty() || cdb.len() > 16 {
            return Err(TransportError::InvalidCdb("length must be 1..=16"));
        }
        let len = data.len();
        if len > u32::MAX as usize {
            return Err(TransportError::InvalidCdb("data phase larger than 4 GiB"));
        }
        let (dir, user_ptr) = match &mut data {
            DataDir::None => (SCSI_IOCTL_DATA_UNSPECIFIED, null_mut()),
            DataDir::In(b) => (SCSI_IOCTL_DATA_IN, b.as_mut_ptr() as *mut c_void),
            DataDir::Out(b) => (SCSI_IOCTL_DATA_OUT, b.as_ptr() as *mut c_void),
        };

        // Bounce through an aligned buffer if the caller's is misaligned for this adapter.
        let mut bounce = None;
        let mut ptr = user_ptr;
        if len > 0 && (user_ptr as usize) & (self.align - 1) != 0 {
            let mut b = AlignedBuf::new(len, self.align);
            if let DataDir::Out(src) = &data {
                b.as_mut_slice().copy_from_slice(src);
            }
            ptr = b.as_mut_slice().as_mut_ptr() as *mut c_void;
            bounce = Some(b);
        }

        // SAFETY: plain-old-data struct, all-zero is a valid value.
        let mut s: SptdWithSense = unsafe { zeroed() };
        s.sptd.Length = size_of::<SCSI_PASS_THROUGH_DIRECT>() as u16;
        s.sptd.CdbLength = cdb.len() as u8;
        s.sptd.SenseInfoLength = SENSE_LEN as u8;
        s.sptd.DataIn = dir as u8;
        s.sptd.DataTransferLength = len as u32;
        s.sptd.TimeOutValue = timeout.as_secs().clamp(1, u32::MAX as u64) as u32;
        s.sptd.DataBuffer = ptr;
        s.sptd.SenseInfoOffset = offset_of!(SptdWithSense, sense) as u32;
        s.sptd.Cdb[..cdb.len()].copy_from_slice(cdb);

        let mut ret = 0u32;
        let size = size_of::<SptdWithSense>() as u32;
        // SAFETY: `s` is valid for `size` bytes in and out; `ptr` points to `len`
        // bytes that stay alive and unaliased for the whole synchronous call
        // (either the caller's buffer, mutably borrowed via `data`, or `bounce`).
        let ok = unsafe {
            DeviceIoControl(
                self.h,
                IOCTL_SCSI_PASS_THROUGH_DIRECT,
                &mut s as *mut _ as *const c_void,
                size,
                &mut s as *mut _ as *mut c_void,
                size,
                &mut ret,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(last_err());
        }
        let transferred = (s.sptd.DataTransferLength as usize).min(len);
        if let (Some(b), DataDir::In(dst)) = (&bounce, &mut data) {
            dst[..transferred].copy_from_slice(&b.as_slice()[..transferred]);
        }
        let sense = if s.sptd.ScsiStatus != 0 { SenseBuf::from_slice(&s.sense) } else { SenseBuf::default() };
        Ok(ScsiReply { status: s.sptd.ScsiStatus, sense, transferred })
    }

    fn max_transfer(&self) -> usize {
        self.max_xfer
    }

    fn alignment(&self) -> usize {
        self.align
    }

    /// IOCTL_CDROM_EXCLUSIVE_ACCESS (lock/unlock). **HW-unverified.** Fails if a volume on the drive
    /// is open elsewhere (e.g. Explorer); the caller then burns without the lock.
    fn exclusive(&mut self, on: bool) -> Result<bool, TransportError> {
        // CTL_CODE(IOCTL_CDROM_BASE 0x2, 0x17, METHOD_BUFFERED, FILE_READ_ACCESS | FILE_WRITE_ACCESS)
        const IOCTL_CDROM_EXCLUSIVE_ACCESS: u32 = 0x0002_C05C;
        const LOCK: u32 = 1;
        const UNLOCK: u32 = 2;
        // CDROM_EXCLUSIVE_LOCK { CDROM_EXCLUSIVE_ACCESS { RequestType, Flags }, CallerName[64] }
        let mut req = [0u8; 72];
        req[..4].copy_from_slice(&(if on { LOCK } else { UNLOCK }).to_le_bytes());
        if on {
            req[8..13].copy_from_slice(b"BURNO");
        }
        let len = if on { 72 } else { 8 };
        let mut ret = 0u32;
        // SAFETY: `req` is valid for `len` bytes; no output buffer; synchronous call.
        let ok = unsafe {
            DeviceIoControl(
                self.h,
                IOCTL_CDROM_EXCLUSIVE_ACCESS,
                req.as_ptr() as *const c_void,
                len,
                null_mut(),
                0,
                &mut ret,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(last_err());
        }
        Ok(true)
    }
}

/// Drive-letter based enumeration (GetLogicalDrives + GetDriveTypeW == DRIVE_CDROM).
/// Drives without a letter are not listed yet (see docs/milestones/M0.md).
pub struct WinPlatform;

/// Storage device number of a CD-ROM class device, opened with no access rights (query only).
fn device_number(path: &str) -> Option<u32> {
    let p = wide(path);
    // SAFETY: `p` is NUL-terminated and outlives the call; zero access only allows queries.
    let h =
        unsafe { CreateFileW(p.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut()) };
    if h == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: plain-old-data struct, all-zero is valid.
    let mut sdn: STORAGE_DEVICE_NUMBER = unsafe { zeroed() };
    let mut ret = 0u32;
    // SAFETY: `h` is a valid handle; output buffer is `sdn` with its exact size; no input buffer.
    let ok = unsafe {
        DeviceIoControl(
            h,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            null(),
            0,
            &mut sdn as *mut _ as *mut c_void,
            size_of::<STORAGE_DEVICE_NUMBER>() as u32,
            &mut ret,
            null_mut(),
        )
    };
    // SAFETY: `h` came from CreateFileW above and is closed exactly once.
    unsafe { CloseHandle(h) };
    (ok != 0).then_some(sdn.DeviceNumber)
}

impl Platform for WinPlatform {
    type Transport = SptiTransport;

    fn enumerate(&self) -> Result<Vec<DriveId>, TransportError> {
        // SAFETY: no arguments.
        let mask = unsafe { GetLogicalDrives() };
        if mask == 0 {
            return Err(last_err());
        }
        let mut v = Vec::new();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let l = (b'A' + i as u8) as char;
            let root = wide(&format!("{l}:\\"));
            // SAFETY: `root` is NUL-terminated and outlives the call.
            if unsafe { GetDriveTypeW(root.as_ptr()) } == DRIVE_CDROM {
                v.push(DriveId { name: format!("{l}:"), path: format!(r"\\.\{l}:") });
            }
        }
        // Drives without a letter (hidden by policy or not yet mounted) via \\.\CdRomN.
        let lettered: Vec<u32> = v.iter().filter_map(|d| device_number(&d.path)).collect();
        for n in 0..32u32 {
            let path = format!(r"\\.\CdRom{n}");
            match device_number(&path) {
                Some(dn) if !lettered.contains(&dn) => v.push(DriveId { name: format!("CdRom{n}"), path }),
                _ => {}
            }
        }
        Ok(v)
    }

    fn open(&self, id: &DriveId) -> Result<SptiTransport, TransportError> {
        SptiTransport::open(&id.path)
    }
}
