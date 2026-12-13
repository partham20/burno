//! Long-running operations: events, cancellation, worker thread, ring buffer.

use crate::error::MmcError;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Preparing,
    Calibrating,
    Reading,
    Writing,
    Closing,
    Verifying,
    Erasing,
    Formatting,
    Done,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Stage(Stage),
    /// Blocks done of total for the current stage.
    Progress {
        done: u64,
        total: u64,
    },
    /// Host ring fill and drive buffer fill in percent (drive: `None` if unknown).
    Buffer {
        host: u8,
        drive: Option<u8>,
    },
    /// Current transfer speed (kB/s, 1000-byte k).
    Speed {
        kbps: u32,
    },
    Info(String),
    Warn(String),
}

/// Cooperative cancel flag shared between UI and worker.
#[derive(Clone, Default, Debug)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

struct Rate {
    last_emit: Instant,
    t0: Instant,
    done0: u64,
}

/// Operation context: event sink + cancel flag + progress throttling.
#[derive(Clone)]
pub struct Ctx {
    tx: Option<Sender<Event>>,
    pub cancel: Cancel,
    rate: Arc<Mutex<Rate>>,
    /// Minimum interval between progress events.
    pub interval: Duration,
}

impl Default for Ctx {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Ctx {
    pub fn new(tx: Option<Sender<Event>>) -> Self {
        let now = Instant::now();
        Ctx {
            tx,
            cancel: Cancel::default(),
            rate: Arc::new(Mutex::new(Rate { last_emit: now, t0: now, done0: 0 })),
            interval: Duration::from_millis(200),
        }
    }
    /// Context whose events are collected into a vector (tests).
    pub fn channel() -> (Self, Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        (Self::new(Some(tx)), rx)
    }
    pub fn emit(&self, e: Event) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(e);
        }
    }
    pub fn stage(&self, s: Stage) {
        let mut r = self.rate.lock().unwrap();
        r.t0 = Instant::now();
        r.done0 = 0;
        r.last_emit = r.t0 - self.interval;
        drop(r);
        self.emit(Event::Stage(s));
    }
    pub fn info(&self, m: impl Into<String>) {
        let m = m.into();
        log::info!(target: "burno", "{m}");
        self.emit(Event::Info(m));
    }
    pub fn warn(&self, m: impl Into<String>) {
        let m = m.into();
        log::warn!(target: "burno", "{m}");
        self.emit(Event::Warn(m));
    }
    /// Throttled progress + speed (`block` bytes per unit). Always emits when `done == total`.
    pub fn progress(&self, done: u64, total: u64, block: usize) {
        let mut r = self.rate.lock().unwrap();
        let now = Instant::now();
        if now.duration_since(r.last_emit) < self.interval && done < total {
            return;
        }
        r.last_emit = now;
        let secs = now.duration_since(r.t0).as_secs_f64();
        let kbps = if secs > 0.0 { ((done - r.done0) as f64 * block as f64 / 1000.0 / secs) as u32 } else { 0 };
        drop(r);
        self.emit(Event::Progress { done, total });
        if kbps > 0 {
            self.emit(Event::Speed { kbps });
        }
    }
    pub fn check(&self) -> Result<(), MmcError> {
        if self.cancel.is_cancelled() {
            Err(MmcError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// An operation running on its own thread.
pub struct Job<T> {
    pub events: Receiver<Event>,
    pub cancel: Cancel,
    handle: JoinHandle<Result<T, MmcError>>,
}

impl<T: Send + 'static> Job<T> {
    pub fn spawn<F>(f: F) -> Self
    where
        F: FnOnce(&Ctx) -> Result<T, MmcError> + Send + 'static,
    {
        let (ctx, events) = Ctx::channel();
        let cancel = ctx.cancel.clone();
        let handle = std::thread::Builder::new()
            .name("burno-job".into())
            .spawn(move || {
                let r = f(&ctx);
                if r.is_ok() {
                    ctx.emit(Event::Stage(Stage::Done));
                }
                r
            })
            .expect("spawn job thread");
        Job { events, cancel, handle }
    }
    pub fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }
    /// Wait for the result. A panicking worker is reported as an error, not propagated.
    pub fn join(self) -> Result<T, MmcError> {
        self.handle.join().unwrap_or_else(|_| Err(MmcError::Invalid("worker thread panicked".into())))
    }
}

/// Bounded chunk ring between a source thread and the writer.
pub struct Producer {
    tx: SyncSender<io::Result<Vec<u8>>>,
    free: Receiver<Vec<u8>>,
    fill: Arc<AtomicUsize>,
    chunk: usize,
}

pub struct Consumer {
    rx: Receiver<io::Result<Vec<u8>>>,
    free: Sender<Vec<u8>>,
    fill: Arc<AtomicUsize>,
    cap: usize,
}

pub fn ring(chunks: usize, chunk: usize) -> (Producer, Consumer) {
    let (tx, rx) = mpsc::sync_channel(chunks.max(1));
    let (ftx, frx) = mpsc::channel();
    let fill = Arc::new(AtomicUsize::new(0));
    (Producer { tx, free: frx, fill: fill.clone(), chunk }, Consumer { rx, free: ftx, fill, cap: chunks.max(1) })
}

impl Producer {
    /// A cleared buffer with capacity for one chunk (recycled when possible).
    pub fn buf(&self) -> Vec<u8> {
        let mut v = self.free.try_recv().unwrap_or_else(|_| Vec::with_capacity(self.chunk));
        v.clear();
        v
    }
    pub fn chunk(&self) -> usize {
        self.chunk
    }
    /// Blocks while the ring is full. Returns false when the consumer is gone.
    pub fn push(&self, v: io::Result<Vec<u8>>) -> bool {
        self.fill.fetch_add(1, Ordering::SeqCst);
        self.tx.send(v).is_ok()
    }
}

impl Consumer {
    /// Next chunk; `None` once the producer has finished and the ring is drained.
    pub fn pop(&self) -> Option<io::Result<Vec<u8>>> {
        let v = self.rx.recv().ok()?;
        self.fill.fetch_sub(1, Ordering::SeqCst);
        Some(v)
    }
    pub fn recycle(&self, v: Vec<u8>) {
        let _ = self.free.send(v);
    }
    pub fn fill_pct(&self) -> u8 {
        (self.fill.load(Ordering::SeqCst).min(self.cap) * 100 / self.cap) as u8
    }
}

/// Spawn a thread that reads `src` in `chunk`-sized pieces into a ring of `chunks`.
/// The last chunk may be short. Stops early when `cancel` is set or the consumer goes away.
pub fn spawn_source<R: io::Read + Send + 'static>(
    mut src: R,
    chunks: usize,
    chunk: usize,
    cancel: Cancel,
) -> (Consumer, JoinHandle<()>) {
    let (p, c) = ring(chunks, chunk);
    let h = std::thread::Builder::new()
        .name("burno-source".into())
        .spawn(move || loop {
            if cancel.is_cancelled() {
                return;
            }
            let mut v = p.buf();
            v.resize(p.chunk(), 0);
            let mut n = 0;
            let r = loop {
                match src.read(&mut v[n..]) {
                    Ok(0) => break Ok(()),
                    Ok(k) => {
                        n += k;
                        if n == v.len() {
                            break Ok(());
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => break Err(e),
                }
            };
            match r {
                Err(e) => {
                    p.push(Err(e));
                    return;
                }
                Ok(()) if n == 0 => return,
                Ok(()) => {
                    v.truncate(n);
                    let short = n < p.chunk();
                    if !p.push(Ok(v)) || short {
                        return;
                    }
                }
            }
        })
        .expect("spawn source thread");
    (c, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_streams_in_order() {
        let data: Vec<u8> = (0..10_000u32).map(|i| i as u8).collect();
        let (c, h) = spawn_source(io::Cursor::new(data.clone()), 4, 1024, Cancel::default());
        let mut out = Vec::new();
        while let Some(v) = c.pop() {
            let v = v.unwrap();
            out.extend_from_slice(&v);
            c.recycle(v);
        }
        h.join().unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn source_error_propagates() {
        struct Bad;
        impl io::Read for Bad {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("disk gone"))
            }
        }
        let (c, _) = spawn_source(Bad, 2, 16, Cancel::default());
        assert!(c.pop().unwrap().is_err());
        assert!(c.pop().is_none());
    }

    #[test]
    fn job_cancel_and_events() {
        let j = Job::spawn(|ctx| {
            ctx.stage(Stage::Reading);
            for i in 0..1000u64 {
                ctx.check()?;
                ctx.progress(i, 1000, 2048);
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        });
        assert_eq!(j.events.recv().unwrap(), Event::Stage(Stage::Reading));
        j.cancel.cancel();
        assert!(matches!(j.join(), Err(MmcError::Cancelled)));
        let j = Job::spawn(|_| Ok(7));
        assert_eq!(j.join().unwrap(), 7);
    }
}
