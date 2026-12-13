//! Transport wrapper that logs every command: CDB, direction, status, sense, timing.
//! Log target `burno::scsi`; CDBs at TRACE, failures at DEBUG.

use crate::hex;
use crate::transport::{DataDir, ScsiReply, ScsiTransport, TransportError};
use std::time::{Duration, Instant};

const TARGET: &str = "burno::scsi";
/// Data-in bytes dumped at TRACE level.
const DUMP_MAX: usize = 64;

pub struct LoggingTransport<T> {
    inner: T,
    name: String,
}

impl<T: ScsiTransport> LoggingTransport<T> {
    pub fn new(inner: T, name: impl Into<String>) -> Self {
        Self { inner, name: name.into() }
    }
    pub fn into_inner(self) -> T {
        self.inner
    }
}

impl<T: ScsiTransport> ScsiTransport for LoggingTransport<T> {
    fn execute(&mut self, cdb: &[u8], data: DataDir<'_>, timeout: Duration) -> Result<ScsiReply, TransportError> {
        let dir = data.label();
        let len = data.len();
        if let DataDir::Out(b) = &data {
            log::trace!(target: TARGET, "{} out-data head:\n{}", self.name, hex::dump(b, DUMP_MAX).trim_end());
        }
        let t0 = Instant::now();
        let mut din: Option<&mut [u8]> = None;
        let res = match data {
            DataDir::In(b) => {
                let r = self.inner.execute(cdb, DataDir::In(&mut *b), timeout);
                din = Some(b);
                r
            }
            other => self.inner.execute(cdb, other, timeout),
        };
        let ms = t0.elapsed().as_secs_f64() * 1e3;
        match &res {
            Ok(r) => {
                log::trace!(
                    target: TARGET,
                    "{} CDB [{}] {dir} {len} B -> status {:02X}, {} B, {ms:.2} ms",
                    self.name,
                    hex::bytes(cdb),
                    r.status,
                    r.transferred
                );
                if r.status != 0 {
                    let parsed = r.sense.parse().map(|s| s.to_string()).unwrap_or_else(|| "unparsed".into());
                    log::debug!(
                        target: TARGET,
                        "{} CDB [{}] sense [{}] {parsed}",
                        self.name,
                        hex::bytes(cdb),
                        hex::bytes(r.sense.as_slice())
                    );
                } else if let Some(b) = din {
                    let n = r.transferred.min(b.len());
                    log::trace!(target: TARGET, "{} in-data head:\n{}", self.name, hex::dump(&b[..n], DUMP_MAX).trim_end());
                }
            }
            Err(e) => log::debug!(target: TARGET, "{} CDB [{}] transport error: {e}", self.name, hex::bytes(cdb)),
        }
        res
    }
    fn max_transfer(&self) -> usize {
        self.inner.max_transfer()
    }
    fn alignment(&self) -> usize {
        self.inner.alignment()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{MockDrive, MockSpec};
    use crate::Drive;

    #[test]
    fn passes_through() {
        let mut d = Drive::new(LoggingTransport::new(MockDrive::from_spec(MockSpec::dvd_writer(None)), "MOCK"));
        assert_eq!(d.inquiry().unwrap().vendor, "BURNO");
        assert!(d.test_unit_ready().is_err());
    }
}
