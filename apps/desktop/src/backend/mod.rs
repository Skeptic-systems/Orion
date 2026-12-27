//! The Rust side of the former Tauri app, carried over: credentials, OAuth,
//! provider searches, the audio resolver and the system integrations.

pub mod ai_keyring;
pub mod credential_store;
pub mod custom_themes;
pub mod debug;
pub mod discord_rpc;
pub mod jellyfin;
pub mod local_library;
pub mod music_video;
pub mod settings;
pub mod soundcloud;
pub mod spotify_auth;
pub mod taskbar;
pub mod theme_background;
pub mod titlebar;
pub mod youtube_audio;

use crate::host::AppHandle;

/// Forgets everything: settings, themes, logins and keys.
pub async fn clear_everything() -> Result<(), String> {
    let settings_cleared = settings::clear_settings(AppHandle);
    let themes_cleared = custom_themes::clear_custom_themes(&AppHandle);
    let background = theme_background::delete_theme_background(AppHandle);
    let spotify = spotify_auth::clear_credentials().await;
    let ai_keys = ai_keyring::clear_all_ai_keys().await;
    if !settings_cleared {
        return Err("Failed to clear settings".into());
    }
    if !themes_cleared {
        return Err("Failed to clear custom themes".into());
    }
    background?;
    spotify?;
    ai_keys
}
