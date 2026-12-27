//! What Tauri used to provide to the backend modules: app paths, events, a
//! runtime for background work and handles to the embedded web pages.

use crate::webhost;
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::LazyLock;
use tokio::sync::broadcast;

pub const IDENTIFIER: &str = "com.modiostudio.minify";

static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("orion-worker")
        .build()
        .expect("the background runtime could not start")
});

pub mod async_runtime {
    use super::RUNTIME;
    use std::future::Future;
    use tokio::task::JoinHandle;

    pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        RUNTIME.spawn(future)
    }

    pub fn spawn_blocking<F, R>(work: F) -> JoinHandle<R>
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        RUNTIME.spawn_blocking(work)
    }
}

/// Runs background work whose result nobody waits for.
pub fn spawn<F>(future: F)
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    drop(async_runtime::spawn(future));
}

#[derive(Clone, Debug)]
pub struct Event {
    pub name: &'static str,
    pub payload: Value,
}

static EVENTS: LazyLock<broadcast::Sender<Event>> = LazyLock::new(|| broadcast::channel(512).0);

pub fn emit(name: &'static str, payload: impl Serialize) {
    let payload = serde_json::to_value(payload).unwrap_or(Value::Null);
    let _ = EVENTS.send(Event { name, payload });
}

/// Calls `handler` for every event called `name`, for as long as the app runs.
pub fn listen(name: &'static str, handler: impl Fn(Value) + Send + 'static) {
    listen_while(name, move |payload| {
        handler(payload);
        true
    });
}

/// Calls `handler` for every event called `name` until it returns false.
pub fn listen_while(name: &'static str, handler: impl Fn(Value) -> bool + Send + 'static) {
    let mut events = EVENTS.subscribe();
    spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) if event.name == name => {
                    if !handler(event.payload) {
                        break;
                    }
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

#[derive(Clone, Copy, Default)]
pub struct AppHandle;

impl AppHandle {
    pub fn path(&self) -> Paths {
        Paths
    }

    pub fn emit(&self, name: &'static str, payload: impl Serialize) -> Result<(), String> {
        emit(name, payload);
        Ok(())
    }

    pub fn get_webview_window(&self, label: &str) -> Option<WebviewWindow> {
        // "main" stands for the page that is always loaded: it owns the
        // profile whose cookies the YouTube and SoundCloud sessions live in.
        if label == "main" {
            return webhost::available().then(|| WebviewWindow {
                label: "main".into(),
            });
        }
        webhost::login_is_open(label).then(|| WebviewWindow {
            label: label.into(),
        })
    }
}

/// Everything lives where the Tauri build kept it, so an existing install
/// keeps its login, settings, themes and playlists.
pub struct Paths;

/// Redirects all app data, for tests and for trying things out safely.
fn override_dir() -> Option<PathBuf> {
    std::env::var_os("ORION_DATA_DIR").map(PathBuf::from)
}

impl Paths {
    pub fn app_data_dir(&self) -> Result<PathBuf, String> {
        if let Some(dir) = override_dir() {
            return Ok(dir.join("roaming"));
        }
        dirs::data_dir()
            .map(|dir| dir.join(IDENTIFIER))
            .ok_or_else(|| "No data directory".into())
    }

    pub fn app_cache_dir(&self) -> Result<PathBuf, String> {
        if let Some(dir) = override_dir() {
            return Ok(dir.join("local"));
        }
        dirs::cache_dir()
            .map(|dir| dir.join(IDENTIFIER))
            .ok_or_else(|| "No cache directory".into())
    }

    pub fn app_log_dir(&self) -> Result<PathBuf, String> {
        if cfg!(target_os = "macos") && override_dir().is_none() {
            return dirs::home_dir()
                .map(|dir| dir.join("Library/Logs").join(IDENTIFIER))
                .ok_or_else(|| "No log directory".into());
        }
        Ok(self.app_cache_dir()?.join("logs"))
    }

    pub fn resource_dir(&self) -> Result<PathBuf, String> {
        let exe = std::env::current_exe().map_err(|err| err.to_string())?;
        let dir = exe.parent().ok_or("No program directory")?;
        if cfg!(target_os = "macos") {
            return Ok(dir.join("../Resources"));
        }
        if cfg!(target_os = "linux") {
            let packaged = dir.join("../lib/orion");
            if packaged.is_dir() {
                return Ok(packaged);
            }
        }
        Ok(dir.to_path_buf())
    }
}

#[derive(Clone, Debug)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: Option<String>,
    pub path: Option<String>,
    pub secure: Option<bool>,
    /// Unix seconds; `None` for a session cookie.
    pub expires: Option<i64>,
}

impl Cookie {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn value(&self) -> &str {
        &self.value
    }
    pub fn domain(&self) -> Option<&str> {
        self.domain.as_deref()
    }
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }
    pub fn secure(&self) -> Option<bool> {
        self.secure
    }
}

/// A page run by [`webhost`], addressed by label. Its calls block until the
/// web thread answers, so they belong on a worker.
#[derive(Clone)]
pub struct WebviewWindow {
    label: String,
}

impl WebviewWindow {
    pub fn cookies_for_url(&self, url: url::Url) -> Result<Vec<Cookie>, String> {
        webhost::cookies(Some(url.to_string()))
    }

    pub fn cookies(&self) -> Result<Vec<Cookie>, String> {
        webhost::cookies(None)
    }

    pub fn delete_cookie(&self, cookie: Cookie) -> Result<(), String> {
        webhost::delete_cookie(cookie)
    }

    pub fn set_focus(&self) -> Result<(), String> {
        webhost::focus_login(&self.label);
        Ok(())
    }

    pub fn close(&self) -> Result<(), String> {
        webhost::close_login(&self.label);
        Ok(())
    }
}
