use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAX_LOG_BYTES: u64 = 1024 * 1024; // 1 MiB rotation cap

struct LogState {
    path: PathBuf,
}

static LOGGER: OnceLock<Mutex<LogState>> = OnceLock::new();

/// Initialize the non-sensitive operational diagnostic logger in `<app_data_dir>/logs/gapacities.log`.
/// NEVER log user note titles, content, tags, filenames, passphrases, or key material here.
pub fn init(logs_dir: &Path) {
    let _ = fs::create_dir_all(logs_dir);
    let path = logs_dir.join("gapacities.log");
    let _ = LOGGER.set(Mutex::new(LogState { path }));
    install_panic_hook();
    log_event("INFO", "startup", "Gapacities diagnostics initialized");
}

pub fn log_event(level: &str, component: &str, message: &str) {
    let Some(lock) = LOGGER.get() else {
        return;
    };
    let Ok(state) = lock.lock() else {
        return;
    };
    if let Ok(meta) = fs::metadata(&state.path)
        && meta.len() >= MAX_LOG_BYTES
    {
        let backup = state.path.with_extension("log.1");
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(&state.path, &backup);
    }
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&state.path)
    {
        let ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let sanitized: String = message
            .chars()
            .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
            .take(512)
            .collect();
        let _ = writeln!(f, "{ts} [{level}] [{component}] {sanitized}");
    }
}

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            *s
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.as_str()
        } else {
            "non-string panic payload"
        };
        log_event("PANIC", "runtime", &format!("at {loc}: {payload}"));
        prev(info);
    }));
}
