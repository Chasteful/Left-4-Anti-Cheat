#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! L4AC desktop console.
//!
//! This exe is self-contained: it links the detection daemon (`l4ac` crate) in
//! process, starts the same shared-memory reader that `l4ac.exe` runs headless,
//! and points the WebView2 window at the embedded WebUI on `127.0.0.1:<port>`.
//! There is no child process and no separate detector binary to ship.
//!
//! Startup sequence:
//!   1. probe `/api/health` -- a headless daemon is already serving that port,
//!      attach to it (handy when running `l4ac.exe` as a service);
//!   2. otherwise start the embedded daemon (config: `configs.toml` next to the
//!      exe) and wait for it to become healthy;
//!   3. on failure show `error.html`; the tray can retry.
//!
//! Closing the window hides it to the tray; quitting stops the embedded daemon.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use l4ac::policy::Config;
use l4ac::serve;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, WebviewWindow, WindowEvent};
use url::Url;

const DEFAULT_PORT: u16 = 8090;
const SPAWN_WAIT: Duration = Duration::from_secs(20);

/// Everything the background startup thread needs to bring the daemon up.
#[derive(Clone)]
struct Launch {
    port: u16,
    debug: bool,
    /// Explicit JSONL recording path (`--record <path>`); `None` keeps recording
    /// off, matching the CLI default.
    record: Option<PathBuf>,
    /// Serve the WebUI from disk instead of the assets embedded at build time.
    web_root: Option<PathBuf>,
}

struct DaemonState {
    /// The embedded daemon, if this process owns one. `None` means we attached
    /// to an external `l4ac.exe` (or startup has not finished yet).
    daemon: Mutex<Option<serve::Handle>>,
    launch: Mutex<Option<Launch>>,
    port: AtomicU16,
    /// Serializes the startup/retry paths so two attempts cannot start twice.
    startup: Mutex<()>,
    /// The console's own page origin (the Tauri asset protocol), captured at
    /// setup so `error.html` / `index.html` can be resolved later from any
    /// thread and from any origin the window happens to be on.
    base: Mutex<Option<Url>>,
}

impl Default for DaemonState {
    fn default() -> Self {
        Self {
            daemon: Mutex::new(None),
            launch: Mutex::new(None),
            port: AtomicU16::new(DEFAULT_PORT),
            startup: Mutex::new(()),
            base: Mutex::new(None),
        }
    }
}

fn main() {
    let port = arg_value("--port")
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(DEFAULT_PORT);
    let launch = Launch {
        port,
        debug: arg_flag("--debug"),
        record: arg_value("--record").map(PathBuf::from),
        web_root: arg_value("--web-root").map(PathBuf::from),
    };

    let app = tauri::Builder::default()
        // Must be registered before any other plugin.
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            // `l4ac-console.exe --quit` is a scriptable "stop the console"
            // (and the embedded daemon with it); everything else just focuses it.
            if argv.iter().any(|arg| arg == "--quit") {
                app.exit(0);
            } else {
                focus_main(app);
            }
        }))
        .manage(DaemonState::default())
        .setup(move |app| {
            let state = app.state::<DaemonState>();
            state.port.store(port, Ordering::Relaxed);
            *state
                .launch
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(launch.clone());
            let handle = app.handle().clone();
            build_tray(&handle)?;

            let win = app
                .get_webview_window("main")
                .ok_or("the main window is missing from tauri.conf.json")?;
            if let Ok(url) = win.url() {
                let state = app.state::<DaemonState>();
                *state
                    .base
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(url);
            }

            let thread_handle = handle.clone();
            std::thread::spawn(move || {
                let state = thread_handle.state::<DaemonState>();
                let _guard = state
                    .startup
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                connect_or_start(&thread_handle, &win, &launch);
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                // Closing the console must not stop detection: hide instead.
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!())
        .expect("failed to build the L4AC console");

    // A lone `--quit` has nothing to stop (a running console would have exited
    // this process from the single-instance plugin before we get here).
    if arg_flag("--quit") {
        return;
    }

    app.run(|app, event| {
        if let RunEvent::Exit = event {
            if let Some(state) = app.try_state::<DaemonState>() {
                let daemon = state
                    .daemon
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take();
                if let Some(handle) = daemon {
                    handle.stop();
                    handle.wait();
                    log_line("控制台退出，检测器已停止");
                }
            }
        }
    });
}

// ---------------------------------------------------------------------------
// daemon lifecycle
// ---------------------------------------------------------------------------

fn connect_or_start(app: &AppHandle, win: &WebviewWindow, launch: &Launch) {
    let port = launch.port;
    if health(port) {
        // A headless `l4ac.exe` already owns this port: attach to it instead of
        // starting a second reader on the same shared-memory mapping.
        navigate(app, win, port);
        return;
    }

    if let Err(e) = start_daemon(app, launch) {
        fail(app, win, &format!("内置检测器启动失败：{e}"));
        return;
    }

    if wait_healthy(port, SPAWN_WAIT) {
        navigate(app, win, port);
    } else {
        fail(
            app,
            win,
            "内置检测器启动超时（20 秒），详见 l4ac-console.log",
        );
    }
}

/// Starts the embedded daemon exactly once. Safe to call again after the port
/// went unhealthy: the old handle is stopped first.
fn start_daemon(app: &AppHandle, launch: &Launch) -> Result<(), String> {
    let state = app.state::<DaemonState>();
    let mut guard = state
        .daemon
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.is_some() {
        return Ok(());
    }

    let dir = exe_dir();
    let config_path = dir.join("configs.toml");
    let mut config = Config::load(&config_path);
    if !config_path.is_file() {
        // First run: materialize the defaults beside the exe, exactly like the
        // CLI does, so the WebUI's save path always has a file to rewrite.
        let _ = config.save(&config_path);
    }
    if launch.debug {
        config.debug = true;
    }

    let opts = serve::Options {
        port: launch.port,
        web_root: launch.web_root.clone(),
        config,
        config_path,
        record: launch.record.clone(),
        debug: launch.debug,
        log: Some(dir.join("l4ac-console.log")),
    };
    let handle = serve::start(opts)?;
    *guard = Some(handle);
    log_line(&format!("内置检测器已启动，端口 {}", launch.port));
    Ok(())
}

fn stop_daemon(app: &AppHandle) {
    let state = app.state::<DaemonState>();
    let handle = state
        .daemon
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(handle) = handle {
        handle.stop();
        handle.wait();
        log_line("内置检测器已停止");
    }
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn health(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(400)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1200)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1200)));
    if stream
        .write_all(b"GET /api/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 256];
    match stream.read(&mut buf) {
        Ok(n) if n > 0 => {
            let head = String::from_utf8_lossy(&buf[..n]);
            head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200")
        }
        _ => false,
    }
}

fn wait_healthy(port: u16, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if health(port) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn navigate(app: &AppHandle, win: &WebviewWindow, port: u16) {
    // The `?v=` stamp is a cache-buster: WebView2 keeps the previously cached
    // `index.html` for a bare URL even when the daemon changed underneath it,
    // which made a freshly rebuilt console show the previous UI. Each launch
    // uses a fresh URL, and the server sends `Cache-Control: no-store` too.
    let Ok(url) = format!("http://127.0.0.1:{port}/?v={}", build_stamp()).parse::<Url>() else {
        return;
    };
    navigate_to(app, win, url);
}

fn build_stamp() -> u64 {
    std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn navigate_to(app: &AppHandle, win: &WebviewWindow, url: Url) {
    let win = win.clone();
    let _ = app.run_on_main_thread(move || {
        let _ = win.navigate(url);
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    });
}

fn app_page_url(app: &AppHandle, page: &str) -> Option<Url> {
    let state = app.state::<DaemonState>();
    let base = state
        .base
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()?;
    base.join(page).ok()
}

fn fail(app: &AppHandle, win: &WebviewWindow, detail: &str) {
    log_line(detail);
    if let Some(url) = app_page_url(app, "error.html") {
        navigate_to(app, win, url);
        return;
    }
    // No captured origin (should not happen): fall back to a relative redirect.
    let win = win.clone();
    let _ = app.run_on_main_thread(move || {
        let _ = win.eval("location.replace('error.html')");
        let _ = win.show();
        let _ = win.set_focus();
    });
}

fn log_line(msg: &str) {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(exe_dir().join("l4ac-console.log"))
    {
        let _ = writeln!(file, "[console {stamp}] {msg}");
    }
}

// ---------------------------------------------------------------------------
// tray / window
// ---------------------------------------------------------------------------

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "打开控制台", true, None::<&str>)?;
    let retry = MenuItem::with_id(app, "retry", "重新连接检测器", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &retry, &quit])?;

    TrayIconBuilder::with_id("l4ac")
        .icon(Image::from_bytes(include_bytes!("../icons/32x32.png"))?)
        .tooltip("L4AC 控制台")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => focus_main(app),
            "retry" => {
                let app = app.clone();
                std::thread::spawn(move || retry_connect(app));
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                focus_main(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(())
}

fn focus_main(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

fn retry_connect(app: AppHandle) {
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    let state = app.state::<DaemonState>();
    let _guard = state
        .startup
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let port = state.port.load(Ordering::Relaxed);
    let launch = state
        .launch
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();

    if !health(port) {
        // The embedded daemon is gone (thread died, port stolen, …): make sure a
        // dead handle cannot block a restart, then try again from scratch.
        stop_daemon(&app);
        if let Some(launch) = launch {
            if let Err(e) = start_daemon(&app, &launch) {
                fail(&app, &win, &format!("重新启动检测器失败：{e}"));
                return;
            }
        }
    }
    if wait_healthy(port, SPAWN_WAIT) {
        navigate(&app, &win, port);
    } else {
        fail(&app, &win, "检测器仍然没有响应，详见 l4ac-console.log");
    }
}

// ---------------------------------------------------------------------------
// arguments
// ---------------------------------------------------------------------------

fn arg_value(name: &str) -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == name {
            return args.next();
        }
        if let Some(value) = arg.strip_prefix(&format!("{name}=")) {
            return Some(value.to_string());
        }
    }
    None
}

fn arg_flag(name: &str) -> bool {
    std::env::args().skip(1).any(|arg| arg == name)
}
