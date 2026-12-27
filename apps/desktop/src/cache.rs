//! Small JSON files for things worth keeping but not worth a setting.

use crate::host::AppHandle;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::path::PathBuf;

fn path(name: &str) -> Option<PathBuf> {
    Some(
        AppHandle
            .path()
            .app_data_dir()
            .ok()?
            .join("cache")
            .join(format!("{name}.json")),
    )
}

/// A missing or damaged file reads as empty.
pub fn load<T: DeserializeOwned + Default>(name: &str) -> T {
    path(name)
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Losing one only costs doing the work again, so failures are ignored.
pub fn save(name: &str, value: &impl Serialize) {
    if let (Some(path), Ok(bytes)) = (path(name), serde_json::to_vec(value)) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, bytes);
    }
}
