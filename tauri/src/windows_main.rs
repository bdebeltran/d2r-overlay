mod bridge;
mod chime;
mod commands;
mod crash;
mod focus;
mod log;
mod tray;
mod update;
mod viewer;
mod webview2;
mod window;

use bridge::Bridge;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;
use tauri::{Manager, WebviewWindow};
use window::Hwnd;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetWindowThreadProcessId, MB_ICONERROR, MB_ICONWARNING, MB_OK, MessageBoxW,
};

pub const RESTART_VAR: &str = "BAZAR_RESTARTING";
const WAIT_PREVIOUS: Duration = Duration::from_secs(15);
static STARTED: AtomicBool = AtomicBool::new(false);
pub const INSTANCE_MUTEX: &str = "gg.stata.bazar-overlay";

fn main() {
    let context = tauri::generate_context!();
    if std::env::args_os().skip(1).any(|arg| arg == viewer::ARG) {
        if !webview2::present() {
            std::process::exit(1);
        }
        return viewer::run(context);
    }
    let terminal = log::terminal();
    let quiet = matches!(terminal, log::Tee::None);
    let root = find_root();
    if let Some(root) = &root {
        enter_root(root);
    }
    let restarting = std::env::var_os(RESTART_VAR).is_some();
    unsafe { std::env::remove_var(RESTART_VAR) };
    if let Some(root) = &root {
        warn_if_read_only(root);
    }
    let instance = claim_instance(if restarting { WAIT_PREVIOUS } else { Duration::ZERO });
    log::start(terminal, instance == Instance::Ours && root.is_some());
    box_startup_panics();
    if root.is_none() {
        let why = "tooltip.onnx wasn't found in the exe's folder: the exe's folder must contain \
                   tooltip.onnx.\n\n\
                   Most likely the exe was started from inside the zip. Extract the whole zip into \
                   a folder first (right-click it, Extract All), then start stata-overlay.exe from \
                   that folder.";
        eprintln!("[Tauri] {why}");
        log::flush();
        message_box(why, MB_ICONERROR);
        std::process::exit(1);
    }
    if instance != Instance::Ours {
        if restarting {
            let why = "The overlay being restarted was still running after 15 s, so this one \
                       didn't start: Quit it from the tray and start Stata.gg Overlay again.";
            eprintln!("[Tauri] {why}");
            log::flush();
            if quiet {
                message_box(why, MB_ICONWARNING);
            }
            std::process::exit(1);
        }
        if instance == Instance::HeldElevated {
            let why = "Stata.gg Overlay is already running, started as administrator, so this one \
                       didn't start. Its icon is in the tray. To run it without administrator \
                       rights, Quit it from the tray and start Stata.gg Overlay again.";
            eprintln!("[Tauri] {why}");
            log::flush();
            if quiet {
                message_box(why, MB_ICONWARNING);
            }
            std::process::exit(0);
        }
        let running = running_exe(&context).and_then(|exe| {
            exe.file_name().map(|name| format!(" ({})", stata_client::printable(&name.to_string_lossy())))
        });
        println!(
            "[Tauri] Stata.gg Overlay is already running{}: its log window is opened. Quit it from the tray \
             to run this build.",
            running.unwrap_or_default()
        );
        viewer::open(viewer::Tab::Log);
        log::flush();
        std::process::exit(0);
    }
    if !webview2::ensure() {
        log::flush();
        std::process::exit(1);
    }
    bazar_core::app::set_before_exit(log::flush);
    let app = tauri::Builder::default()
        .plugin(nav_guard())
        .invoke_handler(tauri::generate_handler![
            commands::ready,
            commands::icons,
            commands::content_size,
            commands::hit_rects,
            commands::painted,
            commands::fps,
            commands::drag,
            commands::button,
            commands::wiki,
            commands::fold,
            commands::log,
            commands::clicked,
        ])
        .setup(move |app| {
            crash::after_restart(app.handle(), &crash::PANEL);
            let win = app.get_webview_window("main").expect("the main window");
            let hwnd = prepare(&win)?;
            let bridge = Bridge::new(app.handle().clone(), hwnd, win.scale_factor().unwrap_or(1.0));
            app.manage(bridge.clone());
            bridge.start_threads();
            update::start(bridge.clone());
            tray::build(app.handle())?;
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                match bazar_core::app::start_with(bridge.clone()) {
                    Ok(overlay) => {
                        bridge.set_overlay(overlay);
                        STARTED.store(true, Relaxed);
                        tray::status(&handle, "ready");
                        tray::first_start(&handle);
                    }
                    Err(e) => {
                        STARTED.store(true, Relaxed);
                        eprintln!("The overlay didn't start: {e}");
                        tray::status(&handle, &format!("didn't start: {e}"));
                        viewer::open(viewer::Tab::Log);
                    }
                }
            });
            Ok(())
        })
        .build(context)
        .expect("error while running the overlay");
    app.run(|_, event| {
        if let tauri::RunEvent::Exit = event {
            log::flush();
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Instance {
    Ours,
    Held,
    HeldElevated,
}

fn claim_instance(wait: Duration) -> Instance {
    let name = wide(INSTANCE_MUTEX);
    unsafe {
        let mutex = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
        if mutex.is_null() {
            if GetLastError() == ERROR_ACCESS_DENIED {
                return Instance::HeldElevated;
            }
            return Instance::Ours;
        }
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return Instance::Ours;
        }
        let got = WaitForSingleObject(mutex, wait.as_millis() as u32);
        if got == WAIT_OBJECT_0 || got == WAIT_ABANDONED {
            return Instance::Ours;
        }
        CloseHandle(mutex);
        Instance::Held
    }
}

fn running_exe(context: &tauri::Context<tauri::Wry>) -> Option<PathBuf> {
    let title = wide(&context.config().app.windows.first()?.title);
    let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
    if hwnd.is_null() {
        return None;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    viewer::process_path(pid)
}

pub fn enter_root(root: &Path) {
    if let Err(e) = std::env::set_current_dir(root) {
        let why = format!(
            "The overlay's folder {} couldn't be made the current folder ({e}), so nothing was started.",
            root.display()
        );
        eprintln!("[Tauri] {why}");
        message_box(&why, MB_ICONERROR);
        std::process::exit(1);
    }
}

fn warn_if_read_only(root: &Path) {
    let probe = root.join(format!(".stata-write-check-{}.tmp", std::process::id()));
    let written = std::fs::File::create(&probe).map(drop);
    let _ = std::fs::remove_file(&probe);
    let Err(e) = written else {
        return;
    };
    eprintln!("[Tauri] The overlay's folder {} can't be written: {e}", root.display());
    let why = format!(
        "Stata.gg Overlay can't write to its folder:\n\n{}\n\n\
         Its settings, your sign-in and its log won't be kept. Move the whole folder somewhere under \
         your user profile, such as your Downloads folder, and start the overlay from there.",
        root.display()
    );
    message_box(&why, MB_ICONWARNING);
}

fn box_startup_panics() {
    static BOXED: AtomicBool = AtomicBool::new(false);
    let log = log::file_path();
    let logged = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        logged(info);
        if STARTED.load(Relaxed) || BOXED.swap(true, Relaxed) {
            return;
        }
        let mut text = format!(
            "Stata.gg Overlay failed to start:\n\n{}",
            info.payload_as_str().unwrap_or("(no message)")
        );
        if let Some(at) = info.location() {
            text += &format!("\n({}:{})", at.file(), at.line());
        }
        if let Some(log) = &log {
            text += &format!("\n\nThe log has the details:\n{}", log.display());
        }
        let shown = std::thread::Builder::new()
            .name("panic-box".into())
            .spawn({
                let text = text.clone();
                move || message_box(&text, MB_ICONERROR)
            })
            .map(|box_thread| box_thread.join());
        if shown.is_err() {
            message_box(&text, MB_ICONERROR);
        }
    }));
}

fn message_box(text: &str, style: u32) -> i32 {
    let (text, title) = (wide(text), wide("Stata.gg Overlay"));
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | style) }
}

pub fn find_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().unwrap_or_default();
    let current = std::env::current_dir().ok();
    root_of(
        &exe,
        current.as_deref(),
        |dir| dir.join("tooltip.onnx").exists(),
        |dir| dir.join("Cargo.toml").exists(),
        cfg!(debug_assertions),
    )
}

fn root_of(
    exe: &Path,
    current: Option<&Path>,
    holds: impl Fn(&Path) -> bool,
    checkout: impl Fn(&Path) -> bool,
    debug: bool,
) -> Option<PathBuf> {
    if let Some(dir) = exe.parent() {
        if holds(dir) {
            return Some(dir.to_path_buf());
        }
        let target = dir.ancestors().find(|dir| dir.file_name().is_some_and(|name| name == "target"));
        if let Some(root) = target.and_then(Path::parent)
            && holds(root)
            && checkout(root)
        {
            return Some(root.to_path_buf());
        }
    }
    let current = current.filter(|_| debug)?;
    current.ancestors().find(|dir| holds(dir)).map(Path::to_path_buf)
}

pub fn nav_guard<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("nav-guard")
        .on_navigation(|_, url| {
            let ours = is_app_origin(url);
            if !ours {
                let to = url.origin().ascii_serialization();
                eprintln!("[Tauri] The page tried to leave the app for {to}: refused");
            }
            ours
        })
        .build()
}

fn is_app_origin(url: &tauri::Url) -> bool {
    url.scheme() == "http" && url.host_str() == Some("tauri.localhost") && url.port().is_none()
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn prepare(win: &WebviewWindow) -> tauri::Result<Hwnd> {
    crash::watch(win, &crash::PANEL);
    let hwnd = Hwnd(win.hwnd()?.0 as isize);
    focus::watch();
    window::apply_dwm(hwnd);
    win.set_ignore_cursor_events(true)?;
    window::set_accepts_mouse(hwnd, false);
    window::set_cloaked(hwnd, true);
    window::show(hwnd);
    window::layer_whole_screen(hwnd, window::outer_rect(hwnd));
    focus::settle(hwnd);
    Ok(hwnd)
}
