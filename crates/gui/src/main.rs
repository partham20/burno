//! BurnO desktop app: Tauri shell over the job queue.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use burno_gui::project::{shell_line, ProjectFile};
use burno_gui::queue::{Progress, Queue, Sink, Task};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

struct Ui(AppHandle);

#[derive(Clone, Serialize)]
struct LineMsg<'a> {
    id: u64,
    level: &'a str,
    text: &'a str,
}

#[derive(Clone, Serialize)]
struct ProgressMsg<'a> {
    id: u64,
    #[serde(flatten)]
    p: &'a Progress,
}

impl Sink for Ui {
    fn task(&self, t: &Task) {
        let _ = self.0.emit("task", t);
    }
    fn line(&self, id: u64, level: &str, text: &str) {
        let _ = self.0.emit("line", LineMsg { id, level, text });
    }
    fn progress(&self, id: u64, p: &Progress) {
        let _ = self.0.emit("progress", ProgressMsg { id, p });
    }
}

struct App {
    queue: Queue,
    /// "native", "mock" or "virtual"
    mode: Mutex<(String, Vec<String>)>,
}

impl App {
    fn backend(&self) -> Vec<String> {
        self.queue.backend.lock().unwrap().clone()
    }
}

#[derive(Serialize)]
struct DriveJson {
    index: usize,
    name: String,
    vendor: String,
    product: String,
    revision: String,
    medium: String,
    error: Option<String>,
}

type R<T> = Result<T, String>;

fn run_text(backend: Vec<String>, args: &[&str]) -> R<String> {
    let mut a = backend;
    a.extend(args.iter().map(|s| s.to_string()));
    let mut out = Vec::new();
    burno_cli::run_args(&a, &mut out).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[tauri::command]
fn backend_get(app: State<'_, App>) -> (String, Vec<String>) {
    app.mode.lock().unwrap().clone()
}

#[tauri::command]
fn backend_set(app: State<'_, App>, mode: String, specs: Vec<String>) -> R<()> {
    let args: Vec<String> = match mode.as_str() {
        "native" => Vec::new(),
        "mock" => vec!["--mock".into()],
        "virtual" => {
            if specs.is_empty() {
                return Err("add at least one virtual drive".into());
            }
            specs.iter().flat_map(|s| ["--virtual".to_string(), s.clone()]).collect()
        }
        _ => return Err(format!("unknown drive source {mode}")),
    };
    *app.queue.backend.lock().unwrap() = args;
    *app.mode.lock().unwrap() = (mode, specs);
    Ok(())
}

#[tauri::command(async)]
fn drives(app: State<'_, App>) -> R<Vec<DriveJson>> {
    let rows = burno_cli::list_drives(&app.backend()).map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|r| DriveJson {
            index: r.index,
            name: r.name,
            vendor: r.vendor,
            product: r.product,
            revision: r.revision,
            medium: r.medium,
            error: r.error,
        })
        .collect())
}

/// Text report of a quick command (`media`, `info`, `eject`, `load`, `drives`).
#[tauri::command(async)]
fn quick(app: State<'_, App>, cmd: String, drive: Option<String>) -> R<String> {
    if !matches!(cmd.as_str(), "media" | "info" | "eject" | "load" | "lock" | "unlock" | "drives") {
        return Err(format!("{cmd} runs in the queue"));
    }
    let mut a = vec![cmd.as_str()];
    if let Some(d) = drive.as_deref() {
        a.push(d);
    }
    run_text(app.backend(), &a)
}

#[tauri::command]
fn enqueue(app: State<'_, App>, title: String, args: Vec<String>) -> R<u64> {
    if args.first().is_some_and(|a| a.starts_with('-')) {
        return Err("the first argument must be a command".into());
    }
    Ok(app.queue.add(title, args))
}

#[tauri::command]
fn enqueue_project(app: State<'_, App>, project: ProjectFile) -> R<u64> {
    let args = project.args()?;
    Ok(app.queue.add(project.title(), args))
}

#[tauri::command]
fn enqueue_mkiso(app: State<'_, App>, project: ProjectFile, out: PathBuf) -> R<u64> {
    match &project.project {
        burno_gui::project::Project::Data(d) => {
            let args = d.mkiso_args(&out)?;
            Ok(app.queue.add(format!("Make ISO {}", out.display()), args))
        }
        _ => Err("only a Data project can be saved as an ISO".into()),
    }
}

#[tauri::command]
fn preview(project: ProjectFile) -> R<String> {
    project.args().map(|a| shell_line(&a))
}

#[tauri::command]
fn command_line(args: Vec<String>) -> String {
    shell_line(&args)
}

#[tauri::command]
fn cancel(app: State<'_, App>, id: u64) -> bool {
    app.queue.cancel(id)
}

#[tauri::command]
fn clear_finished(app: State<'_, App>) {
    app.queue.clear_finished()
}

#[tauri::command]
fn tasks(app: State<'_, App>) -> Vec<Task> {
    app.queue.tasks()
}

#[tauri::command]
fn save_project(path: PathBuf, project: ProjectFile) -> R<()> {
    project.save(&path)
}

#[tauri::command]
fn load_project(path: PathBuf) -> R<ProjectFile> {
    ProjectFile::load(&path)
}

/// A fresh path for a scan's CSV.
#[tauri::command]
fn scan_csv_path(app: AppHandle) -> R<String> {
    let dir = app.path().app_cache_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
    Ok(dir.join(format!("scan-{t}.csv")).to_string_lossy().into_owned())
}

/// Read a scan CSV for the chart.
#[tauri::command]
fn read_csv(path: PathBuf) -> R<String> {
    if path.extension().and_then(|e| e.to_str()) != Some("csv") {
        return Err("not a .csv file".into());
    }
    std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let queue = Queue::new(Arc::new(Ui(app.handle().clone())));
            // BURNO_GUI_SOURCE=mock starts on the simulated drives (try-out and UI tests).
            let mode = match std::env::var("BURNO_GUI_SOURCE").as_deref() {
                Ok("mock") => {
                    *queue.backend.lock().unwrap() = vec!["--mock".into()];
                    "mock"
                }
                _ => "native",
            };
            app.manage(App { queue, mode: Mutex::new((mode.into(), Vec::new())) });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            backend_get,
            backend_set,
            drives,
            quick,
            enqueue,
            enqueue_project,
            enqueue_mkiso,
            preview,
            command_line,
            cancel,
            clear_finished,
            tasks,
            save_project,
            load_project,
            scan_csv_path,
            read_csv
        ])
        .run(tauri::generate_context!())
        .expect("BurnO failed to start");
}
