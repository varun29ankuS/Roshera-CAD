//! Roshera's window.
//!
//! It opens at once, starts the server and goes to the screens the server
//! gives. Only those are shown in it: any other address opens in the browser.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use roshera_desktop::server::{Places, Server, ServerError};
use tauri::webview::NewWindowResponse;
use tauri::window::Color;
use tauri::{AppHandle, Manager, RunEvent, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

const WINDOW: &str = "main";
const LOOK_EVERY: Duration = Duration::from_millis(50);
const WATCH_EVERY: Duration = Duration::from_millis(500);

/// The server, and whether the app is closing: then nobody starts it again.
#[derive(Default)]
struct Behind {
    server: Mutex<Option<Server>>,
    closing: Mutex<bool>,
    address: OnceLock<Url>,
}

impl Behind {
    fn held(&self) -> MutexGuard<'_, Option<Server>> {
        self.server.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn closing(&self) -> bool {
        *self.closing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the window may show `url` itself.
    fn ours(&self, url: &Url) -> bool {
        match url.scheme() {
            "about" => true,
            "tauri" => true,
            // Tauri's own pages on Windows.
            "http" if url.host_str() == Some("tauri.localhost") => true,
            _ => {
                self.address
                    .get()
                    .is_some_and(|own| own.origin() == url.origin())
                    || url.scheme() == "blob"
            }
        }
    }
}

fn main() {
    let app = tauri::Builder::default()
        // First: a second start shows this window and ends.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _folder| {
            if let Some(window) = app.get_webview_window(WINDOW) {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .manage(Behind::default())
        .setup(|app| {
            let window = open_window(app.handle())?;
            let handle = app.handle().clone();
            std::thread::Builder::new()
                .name("server".into())
                .spawn(move || look_after_server(&handle, &window))?;
            Ok(())
        })
        .build(tauri::generate_context!());
    match app {
        Ok(app) => app.run(|app, event| {
            if let RunEvent::Exit = event {
                let behind = app.state::<Behind>();
                *behind
                    .closing
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = true;
                behind.held().take();
            }
        }),
        Err(e) => {
            eprintln!("Roshera could not open its window: {e}");
            std::process::exit(1);
        }
    }
}

fn open_window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let (on_page, on_new) = (app.clone(), app.clone());
    WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::default())
        .title("Roshera")
        .inner_size(1440.0, 900.0)
        .min_inner_size(960.0, 600.0)
        .center()
        .background_color(Color(15, 22, 32, 255))
        .on_navigation(move |url| {
            let ours = on_page.state::<Behind>().ours(url);
            if !ours {
                in_browser(url);
            }
            ours
        })
        .on_new_window(move |url, _| {
            if on_new.state::<Behind>().ours(&url) {
                return NewWindowResponse::Allow;
            }
            in_browser(&url);
            NewWindowResponse::Deny
        })
        .build()
}

/// Web and mail addresses only: a page must not start programs.
fn in_browser(url: &Url) {
    if matches!(url.scheme(), "http" | "https" | "mailto") {
        if let Err(e) = tauri_plugin_opener::open_url(url.as_str(), None::<&str>) {
            eprintln!("{url} did not open in the browser: {e}");
        }
    }
}

fn places(app: &AppHandle) -> tauri::Result<Places> {
    let parts: PathBuf = app.path().resource_dir()?;
    let home = app.path().data_dir()?.join("Roshera");
    Ok(Places::beside(&parts, home))
}

/// Starts the server, shows its screens, and starts it again if it stops.
fn look_after_server(app: &AppHandle, window: &WebviewWindow) {
    let places = match places(app) {
        Ok(p) => p,
        Err(e) => return problem(window, "Roshera cannot open", &e.to_string(), ""),
    };
    if let Err(e) = serve(app, window, &places) {
        app.state::<Behind>().held().take();
        // Back to the app's own page: the server's screens are gone with it.
        if let Ok(url) = Url::parse(if cfg!(windows) {
            "http://tauri.localhost/"
        } else {
            "tauri://localhost/"
        }) {
            let on_its_page = window.url().is_ok_and(|u| u.origin() == url.origin());
            if !on_its_page && window.navigate(url).is_ok() {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        let text = format!("{e}. The whole log is in {}", places.log().display());
        problem(window, "Roshera cannot open", &text, &places.log_end());
    }
}

/// The server is held for one short look at a time, so closing never waits.
fn serve(app: &AppHandle, window: &WebviewWindow, places: &Places) -> Result<(), ServerError> {
    let behind = app.state::<Behind>();
    let server = Server::start(places.clone())?;
    let address = Url::parse(&server.address()).ok();
    *behind.held() = Some(server);
    let mut shown = false;
    let mut ready = false;
    loop {
        std::thread::sleep(if ready { WATCH_EVERY } else { LOOK_EVERY });
        if behind.closing() {
            return Ok(());
        }
        {
            let mut held = behind.held();
            let Some(server) = held.as_mut() else {
                return Ok(());
            };
            if !ready {
                ready = server.ready()?;
                if !ready {
                    continue;
                }
            } else if server.stopped() {
                eprintln!("the server stopped by itself; starting it again");
                server.start_again()?;
                ready = false;
                continue;
            } else {
                continue;
            }
        }
        if shown {
            let _ = window.reload();
        } else if let Some(url) = &address {
            let _ = behind.address.set(url.clone());
            shown = window.navigate(url.clone()).is_ok();
        }
    }
}

fn problem(window: &WebviewWindow, title: &str, text: &str, log: &str) {
    eprintln!("{title}: {text}");
    let said = serde_json::json!({ "title": title, "text": text, "log": log });
    let _ = window.eval(format!("window.showProblem?.({said})"));
}
