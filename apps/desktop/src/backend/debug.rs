use crate::host::AppHandle;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const LOG_FILE: &str = "diagnostics.log";
/// Truncated past this; the last run or two of trouble is what matters.
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
const WATCH_INTERVAL: Duration = Duration::from_secs(1);
/// Below this nobody notices; above it, a click or a skip feels stuck.
const LAG_REPORT: Duration = Duration::from_millis(500);

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();
/// One probe at a time: a blocked thread would otherwise collect a queue of
/// them and report the same freeze once per second it lasted.
static UI_PROBE_PENDING: AtomicBool = AtomicBool::new(false);
static RUNTIME_PROBE_PENDING: AtomicBool = AtomicBool::new(false);

/// stdout during development, and `diagnostics.log` in the app's log folder
/// for everything else: a release build has no console to read.
pub fn write_log(scope: &str, message: &str) {
    let line = format!(
        "{} [{scope}] {message}",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f")
    );
    // Not `println!`: a release build has no stdout, and that would panic.
    let _ = writeln!(std::io::stdout(), "{line}");

    let Some(path) = LOG_PATH.get() else {
        return;
    };
    if std::fs::metadata(path).is_ok_and(|meta| meta.len() > MAX_LOG_BYTES) {
        let _ = std::fs::remove_file(path);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}

/// Opens the log and leaves a trace when Orion stops responding: the thread
/// that draws the window and the runtime behind it are both watched, because
/// a freeze in either looks the same from the outside.
pub fn start_watchdog(app: AppHandle) {
    if let Ok(dir) = app.path().app_log_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = LOG_PATH.set(dir.join(LOG_FILE));
    }
    write_log(
        "watchdog",
        &format!("Orion {} started", env!("CARGO_PKG_VERSION")),
    );

    let spawned = std::thread::Builder::new()
        .name("watchdog".into())
        .spawn(|| {
            loop {
                std::thread::sleep(WATCH_INTERVAL);
                if !RUNTIME_PROBE_PENDING.swap(true, Ordering::Relaxed) {
                    let sent = Instant::now();
                    crate::host::spawn(async move {
                        RUNTIME_PROBE_PENDING.store(false, Ordering::Relaxed);
                        report(sent.elapsed(), "async runtime had no free worker for");
                    });
                }
                if !UI_PROBE_PENDING.swap(true, Ordering::Relaxed) {
                    let sent = Instant::now();
                    crate::state::on_ui(move |_| {
                        UI_PROBE_PENDING.store(false, Ordering::Relaxed);
                        report(sent.elapsed(), "UI thread was blocked for");
                    });
                }
            }
        });
    if spawned.is_err() {
        write_log("watchdog", "could not start the watchdog thread");
    }
}

fn report(lag: Duration, what: &str) {
    if lag > LAG_REPORT {
        write_log("watchdog", &format!("{what} {} ms", lag.as_millis()));
    }
}
