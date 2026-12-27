//! The settings every window shares: held in memory, written through to the
//! same `settings.json` the Tauri app used.

use crate::backend::settings as file;
use crate::host::AppHandle;
pub use file::{
    AIProviderConfig, CachedTrack, CachedTrackAlbum, CachedTrackAlbumImage, CachedTrackArtist,
    DesktopLayout, Equalizer, LastPlayedTrack, SavedSpotifyDevice, Settings,
};
use std::sync::Mutex;

store!(pub SETTINGS: Settings = load());

fn load() -> Settings {
    let mut settings = file::read_settings(AppHandle);
    // Spotify is the only provider an install can be signed in with.
    settings.active_music_provider = Some("spotify".into());
    settings
}

pub fn read() -> Settings {
    SETTINGS.get()
}

static WRITING: Mutex<()> = Mutex::new(());

/// Changes the settings at once and saves them in the background.
pub fn write(change: impl FnOnce(&mut Settings)) {
    let changed = SETTINGS.update(|settings| {
        let before = settings.clone();
        change(settings);
        *settings != before
    });
    if changed {
        crate::host::async_runtime::spawn_blocking(save);
    }
}

/// Writes whatever is current, so a late write never restores an older state.
pub fn save() {
    let _writing = WRITING.lock();
    file::write_settings(AppHandle, read());
}

/// Reads the file again, after everything was cleared.
pub fn reload() {
    SETTINGS.set(load());
}
