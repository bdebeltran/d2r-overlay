use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tauri::ipc::{InvokeBody, Request};
use tauri::{Emitter, Manager, RunEvent, State, WebviewWindow};

const PNG_LIMIT: usize = 64 * 1024 * 1024;
const EVENT: &str = "companion-update";

struct RuntimePaths {
    cli: PathBuf,
    capture: PathBuf,
}

impl RuntimePaths {
    fn locate() -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        let bin_dir = exe
            .parent()
            .ok_or("Cannot locate the companion executable")?;
        let cli = bin_dir.join("stata-cli");
        if !cli.is_file() {
            return Err("The analyzer is missing. Build stata-cli alongside the companion or reinstall the package.".into());
        }
        let root = exe
            .ancestors()
            .skip(2)
            .find(|path| {
                (path.join("assets/ocr.onnx").is_file() || path.join("ocr.onnx").is_file())
                    && path.join("scripts/capture-portal.py").is_file()
            })
            .ok_or("Cannot locate the companion models and capture scripts")?;
        Ok(Self {
            cli,
            capture: root.join("scripts/capture-portal.py"),
        })
    }
}

#[derive(Default)]
struct Operations(Mutex<Option<Worker>>);

struct Worker {
    cancel: Arc<AtomicBool>,
    job: JoinHandle<()>,
}

impl Operations {
    fn start(
        &self,
        mut command: Command,
        window: WebviewWindow,
        png: Option<Vec<u8>>,
    ) -> Result<(), String> {
        let mut current = self.0.lock().unwrap();
        if current
            .as_ref()
            .is_some_and(|worker| !worker.job.is_finished())
        {
            return Err("A companion operation is already running.".into());
        }
        if let Some(worker) = current.take() {
            let _ = worker.job.join();
        }
        let child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if png.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .spawn()
            .map_err(|error| format!("Could not start the companion worker. {error}"))?;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let job = thread::spawn(move || supervise(child, window, png, worker_cancel));
        *current = Some(Worker { cancel, job });
        Ok(())
    }

    fn stop(&self) {
        if let Some(worker) = self.0.lock().unwrap().as_ref() {
            worker.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn shutdown(&self) {
        if let Some(worker) = self.0.lock().unwrap().take() {
            worker.cancel.store(true, Ordering::Relaxed);
            let _ = worker.job.join();
        }
    }
}

fn supervise(
    mut child: Child,
    window: WebviewWindow,
    png: Option<Vec<u8>>,
    cancel: Arc<AtomicBool>,
) {
    let file = png.is_some();
    let writer = png.map(|png| {
        let mut stdin = child.stdin.take().expect("file worker stdin");
        thread::spawn(move || stdin.write_all(&png))
    });
    let stdout = child.stdout.take().expect("worker stdout");
    let stderr = child.stderr.take().expect("worker stderr");
    let event_window = window.clone();
    let event_cancel = cancel.clone();
    let output = thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if event_cancel.load(Ordering::Relaxed) {
                continue;
            }
            if let Ok(event) = serde_json::from_str::<Value>(&line) {
                let payload = if file {
                    json!({"analysis": event})
                } else {
                    event
                };
                let _ = event_window.emit(EVENT, payload);
            }
        }
    });
    let errors = thread::spawn(move || {
        BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
            .filter(|line| !line.trim().is_empty())
            .last()
    });

    let status = wait_for_worker(&mut child, &cancel, file);
    let _ = output.join();
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    let error = errors.join().ok().flatten();
    let stopped = cancel.load(Ordering::Relaxed);
    let message = match status {
        _ if stopped => None,
        Ok(status) if status.success() => None,
        Ok(_) => Some(error.unwrap_or_else(|| "The companion worker exited unexpectedly.".into())),
        Err(error) => Some(error.to_string()),
    };
    let _ = window.emit(
        EVENT,
        json!({"event": "finished", "stopped": stopped, "error": message}),
    );
}

fn wait_for_worker(
    child: &mut Child,
    cancel: &AtomicBool,
    file: bool,
) -> std::io::Result<ExitStatus> {
    let mut terminate_at = None;
    let file_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let now = Instant::now();
        if file && now >= file_deadline && !cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            child.wait()?;
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "The analyzer timed out.",
            ));
        }
        if cancel.load(Ordering::Relaxed) {
            if let Some(deadline) = terminate_at {
                if now >= deadline {
                    let _ = child.kill();
                    return child.wait();
                }
            } else {
                // The sole owner of the child has checked it without reaping a live PID.
                unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGINT) };
                terminate_at = Some(now + Duration::from_secs(5));
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
}

#[tauri::command]
fn start_sharing(
    source: String,
    window: WebviewWindow,
    operations: State<'_, Operations>,
) -> Result<(), String> {
    if !matches!(source.as_str(), "monitor" | "window") {
        return Err("Choose a monitor or a game window.".into());
    }
    let paths = RuntimePaths::locate()?;
    let mut command = Command::new("/usr/bin/python3");
    command
        .arg("-B")
        .arg(paths.capture)
        .args(["listen", "--events", "--source", &source, "--cli"])
        .arg(paths.cli);
    operations.start(command, window, None)
}

#[tauri::command]
fn analyze_png(
    request: Request<'_>,
    window: WebviewWindow,
    operations: State<'_, Operations>,
) -> Result<(), String> {
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("Select a PNG screenshot.".into());
    };
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.len() > PNG_LIMIT {
        return Err("Select a valid PNG screenshot up to 64 MiB.".into());
    }
    let mut command = Command::new(RuntimePaths::locate()?.cli);
    command.args(["analyze", "-"]);
    operations.start(command, window, Some(bytes.clone()))
}

#[tauri::command]
fn stop_sharing(operations: State<'_, Operations>) {
    operations.stop();
}

pub fn run() {
    tauri::Builder::default()
        .manage(Operations::default())
        .invoke_handler(tauri::generate_handler![
            start_sharing,
            stop_sharing,
            analyze_png
        ])
        .build(tauri::generate_context!())
        .expect("initialize the Linux companion")
        .run(|app, event| {
            if matches!(event, RunEvent::Exit) {
                app.state::<Operations>().shutdown();
            }
        });
}
