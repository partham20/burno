//! Job queue: runs `burno` command lines one after another on a worker thread, reporting the
//! command's report lines and progress events to a [`Sink`].

use burno_cli::ops::{with_observer, Observer};
use burno_core::job::{Event, Stage};
use serde::Serialize;
use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize)]
pub struct Task {
    pub id: u64,
    pub title: String,
    /// `burno` arguments (platform options excluded).
    pub args: Vec<String>,
    pub state: State,
    /// Error text when failed.
    pub error: Option<String>,
}

/// One progress update for the UI.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Progress {
    Stage { drive: Option<String>, stage: String },
    Percent { drive: Option<String>, pct: f64 },
    Speed { drive: Option<String>, x: f64 },
    Buffer { drive: Option<String>, host: u8, device: Option<u8> },
}

/// Where the queue reports. Called from the worker thread.
pub trait Sink: Send + Sync {
    fn task(&self, t: &Task);
    /// `level`: "out" (command report), "info" or "warn".
    fn line(&self, id: u64, level: &str, text: &str);
    fn progress(&self, id: u64, p: &Progress);
}

pub fn stage_name(s: Stage) -> &'static str {
    match s {
        Stage::Preparing => "Preparing",
        Stage::Calibrating => "Calibrating",
        Stage::Reading => "Reading",
        Stage::Writing => "Writing",
        Stage::Closing => "Closing",
        Stage::Verifying => "Verifying",
        Stage::Erasing => "Erasing",
        Stage::Formatting => "Formatting",
        Stage::Done => "Done",
    }
}

struct Inner {
    tasks: Vec<Task>,
    pending: VecDeque<u64>,
    running: Option<(u64, Arc<AtomicBool>)>,
    stop: bool,
}

/// Runs tasks in order. Platform options (`--mock`, `--virtual …`) come from `backend`, read
/// when each task starts.
pub struct Queue {
    inner: Arc<(Mutex<Inner>, Condvar)>,
    next: AtomicU64,
    pub backend: Arc<Mutex<Vec<String>>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

struct Obs {
    id: u64,
    sink: Arc<dyn Sink>,
    cancel: Arc<AtomicBool>,
}

impl Observer for Obs {
    fn event(&self, drive: Option<&str>, e: &Event, one_x: f64) {
        let drive = drive.map(str::to_string);
        let p = match e {
            Event::Stage(s) => Progress::Stage { drive, stage: stage_name(*s).into() },
            Event::Progress { done, total } => {
                Progress::Percent { drive, pct: if *total > 0 { *done as f64 * 100.0 / *total as f64 } else { 0.0 } }
            }
            Event::Speed { kbps } => Progress::Speed { drive, x: *kbps as f64 / one_x },
            Event::Buffer { host, drive: d } => Progress::Buffer { drive, host: *host, device: *d },
            Event::Info(m) => return self.sink.line(self.id, "info", &prefix(&drive, m)),
            Event::Warn(m) => return self.sink.line(self.id, "warn", &prefix(&drive, m)),
        };
        self.sink.progress(self.id, &p);
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

fn prefix(d: &Option<String>, m: &str) -> String {
    match d {
        Some(d) => format!("{d}: {m}"),
        None => m.to_string(),
    }
}

/// Splits the command's report into lines for the sink.
struct Lines {
    id: u64,
    sink: Arc<dyn Sink>,
    buf: Vec<u8>,
}

impl Write for Lines {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(b);
        while let Some(i) = self.buf.iter().position(|&c| c == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=i).collect();
            self.sink.line(self.id, "out", String::from_utf8_lossy(&line[..i]).trim_end());
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        if !self.buf.is_empty() {
            let line = std::mem::take(&mut self.buf);
            self.sink.line(self.id, "out", String::from_utf8_lossy(&line).trim_end());
        }
        Ok(())
    }
}

impl Queue {
    pub fn new(sink: Arc<dyn Sink>) -> Self {
        let inner = Arc::new((
            Mutex::new(Inner { tasks: Vec::new(), pending: VecDeque::new(), running: None, stop: false }),
            Condvar::new(),
        ));
        let backend = Arc::new(Mutex::new(Vec::new()));
        let (i2, b2) = (inner.clone(), backend.clone());
        let worker = std::thread::spawn(move || worker(i2, b2, sink));
        Queue { inner, next: AtomicU64::new(1), backend, worker: Some(worker) }
    }

    pub fn add(&self, title: impl Into<String>, args: Vec<String>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (m, cv) = &*self.inner;
        let mut g = m.lock().unwrap();
        g.tasks.push(Task { id, title: title.into(), args, state: State::Queued, error: None });
        g.pending.push_back(id);
        cv.notify_all();
        id
    }

    pub fn tasks(&self) -> Vec<Task> {
        self.inner.0.lock().unwrap().tasks.clone()
    }

    /// Cancel a running task, or drop a queued one. Returns false when the task is finished or unknown.
    pub fn cancel(&self, id: u64) -> bool {
        let mut g = self.inner.0.lock().unwrap();
        if let Some((rid, flag)) = &g.running {
            if *rid == id {
                flag.store(true, Ordering::SeqCst);
                return true;
            }
        }
        if let Some(pos) = g.pending.iter().position(|&p| p == id) {
            g.pending.remove(pos);
            if let Some(t) = g.tasks.iter_mut().find(|t| t.id == id) {
                t.state = State::Cancelled;
            }
            return true;
        }
        false
    }

    /// Remove finished tasks from the list.
    pub fn clear_finished(&self) {
        self.inner.0.lock().unwrap().tasks.retain(|t| matches!(t.state, State::Queued | State::Running));
    }

    /// A task is running (it may be writing a disc).
    pub fn busy(&self) -> bool {
        self.inner.0.lock().unwrap().running.is_some()
    }

    /// Wait until no task is queued or running (tests and shutdown).
    pub fn wait_idle(&self) {
        let (m, cv) = &*self.inner;
        let mut g = m.lock().unwrap();
        while !g.pending.is_empty() || g.running.is_some() {
            g = cv.wait(g).unwrap();
        }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        {
            let mut g = self.inner.0.lock().unwrap();
            g.stop = true;
            if let Some((_, f)) = &g.running {
                f.store(true, Ordering::SeqCst);
            }
        }
        self.inner.1.notify_all();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn worker(inner: Arc<(Mutex<Inner>, Condvar)>, backend: Arc<Mutex<Vec<String>>>, sink: Arc<dyn Sink>) {
    let (m, cv) = &*inner;
    loop {
        let (task, flag) = {
            let mut g = m.lock().unwrap();
            loop {
                if g.stop {
                    return;
                }
                if let Some(id) = g.pending.pop_front() {
                    let flag = Arc::new(AtomicBool::new(false));
                    g.running = Some((id, flag.clone()));
                    let t = g.tasks.iter_mut().find(|t| t.id == id).expect("queued task exists");
                    t.state = State::Running;
                    break (t.clone(), flag);
                }
                g = cv.wait(g).unwrap();
            }
        };
        sink.task(&task);
        let mut args = backend.lock().unwrap().clone();
        args.extend(task.args.iter().cloned());
        let obs = Arc::new(Obs { id: task.id, sink: sink.clone(), cancel: flag.clone() });
        let mut out = Lines { id: task.id, sink: sink.clone(), buf: Vec::new() };
        let r = with_observer(obs, || burno_cli::run_args(&args, &mut out));
        let _ = out.flush();
        let done = {
            let mut g = m.lock().unwrap();
            g.running = None;
            let t = g.tasks.iter_mut().find(|t| t.id == task.id).expect("task exists");
            match r {
                Ok(()) => t.state = State::Done,
                Err(e) if flag.load(Ordering::SeqCst) => {
                    t.state = State::Cancelled;
                    t.error = Some(e.to_string());
                }
                Err(e) => {
                    t.state = State::Failed;
                    t.error = Some(e.to_string());
                }
            }
            t.clone()
        };
        sink.task(&done);
        cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Rec {
        lines: Mutex<Vec<(u64, String, String)>>,
        progress: Mutex<Vec<(u64, Progress)>>,
        states: Mutex<Vec<(u64, State)>>,
    }
    impl Sink for Rec {
        fn task(&self, t: &Task) {
            self.states.lock().unwrap().push((t.id, t.state));
        }
        fn line(&self, id: u64, level: &str, text: &str) {
            self.lines.lock().unwrap().push((id, level.into(), text.into()));
        }
        fn progress(&self, id: u64, p: &Progress) {
            self.progress.lock().unwrap().push((id, p.clone()));
        }
    }

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn runs_in_order_with_progress() {
        let rec = Arc::new(Rec::default());
        let q = Queue::new(rec.clone());
        *q.backend.lock().unwrap() = args(&["--mock"]);
        let a = q.add("Hash", args(&["hash", "2"]));
        let b = q.add("Bad", args(&["media", "1"]));
        let c = q.add("Drives", args(&["drives"]));
        q.wait_idle();
        let t = q.tasks();
        assert_eq!(t.iter().map(|t| t.state).collect::<Vec<_>>(), [State::Done, State::Failed, State::Done]);
        assert!(t[1].error.is_some());
        let lines = rec.lines.lock().unwrap();
        assert!(lines.iter().any(|(i, l, s)| *i == a && l == "out" && s.starts_with("Blocks     20000")));
        assert!(lines.iter().any(|(i, _, s)| *i == c && s.contains("MOCK0")));
        let p = rec.progress.lock().unwrap();
        assert!(p.iter().any(|(i, p)| *i == a && matches!(p, Progress::Percent { .. })));
        assert!(p.iter().any(|(i, p)| *i == a && *p == Progress::Stage { drive: None, stage: "Reading".into() }));
        let st = rec.states.lock().unwrap();
        assert_eq!(st[0], (a, State::Running));
        assert!(st.contains(&(b, State::Failed)));
    }

    #[test]
    fn projects_run_through_the_cli() {
        use crate::project::*;
        let dir = std::env::temp_dir().join(format!("burno-gui-q-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("photos")).unwrap();
        std::fs::write(dir.join("photos/a.txt"), b"hello").unwrap();
        // 2 s of 44.1 kHz stereo silence-ish WAV
        let n = 2 * 44_100 * 4;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend(((36 + n) as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1, 0, 2, 0]);
        wav.extend(44_100u32.to_le_bytes());
        wav.extend((44_100u32 * 4).to_le_bytes());
        wav.extend([4, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend((n as u32).to_le_bytes());
        wav.extend((0..n).map(|i| (i % 7) as u8));
        std::fs::write(dir.join("t1.wav"), &wav).unwrap();

        let rec = Arc::new(Rec::default());
        let q = Queue::new(rec.clone());
        let img = |m: &str| format!("{m}:{}", dir.join(format!("{m}.img")).display());
        *q.backend.lock().unwrap() =
            args(&["--virtual", &img("dvd+r"), "--virtual", &img("cd-r"), "--virtual", &img("bd-r")]);

        let mut data = ProjectFile::new(Project::Data(DataProject {
            label: Some("PHOTOS".into()),
            paths: vec![dir.join("photos")],
            udf: Some("2.50".into()),
            ..Default::default()
        }));
        data.burn.drives = vec!["0".into(), "2".into()]; // DVD+R and BD-R in parallel
        let a = q.add(data.title(), data.args().unwrap());

        let mut audio = ProjectFile::new(Project::Audio(AudioProject {
            tracks: vec![dir.join("t1.wav")],
            title: Some("Test".into()),
            ..Default::default()
        }));
        audio.burn.drives = vec!["1".into()];
        let b = q.add(audio.title(), audio.args().unwrap());
        q.wait_idle();
        let t = q.tasks();
        assert_eq!((t[0].state, t[1].state), (State::Done, State::Done), "{t:?} {:?}", rec.lines.lock().unwrap());
        let lines = rec.lines.lock().unwrap();
        let out = |id: u64| lines.iter().filter(|l| l.0 == id).map(|l| l.2.clone()).collect::<Vec<_>>().join("\n");
        assert!(out(a).contains("verify OK"), "{}", out(a));
        assert!(out(b).contains("1 track"), "{}", out(b));
        drop(lines);
        drop(q);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cancel_running_and_queued() {
        let rec = Arc::new(Rec::default());
        let q = Queue::new(rec.clone());
        *q.backend.lock().unwrap() = args(&["--mock"]);
        let a = q.add("Scan", args(&["scan", "2"]));
        let b = q.add("Hash", args(&["hash", "2"]));
        while q.tasks()[0].state != State::Running {
            std::thread::yield_now();
        }
        assert!(q.cancel(b));
        assert!(q.cancel(a));
        q.wait_idle();
        let t = q.tasks();
        assert_eq!((t[0].state, t[1].state), (State::Cancelled, State::Cancelled));
        assert!(!q.cancel(a));
        q.clear_finished();
        assert!(q.tasks().is_empty());
    }
}
