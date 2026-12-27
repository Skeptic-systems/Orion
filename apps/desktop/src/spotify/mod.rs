//! Spotify as Orion's provider: played by the Web Playback SDK when Orion is
//! the device, through the Web API otherwise.

pub mod client;
pub mod keep_alive;
pub mod web_playback;

use crate::model::{Playback, Playlist, Profile};

pub async fn is_authenticated() -> bool {
    crate::backend::spotify_auth::get_tokens().await.is_ok()
}

pub async fn playback_state() -> Option<Playback> {
    // When Orion is the playing device the SDK already pushes its state, which
    // is exact and does not cost a request on every poll.
    if let Some(local) = web_playback::local().filter(|_| web_playback::is_ready()) {
        if let Some(track) = &local.track {
            return Some(Playback {
                is_playing: !local.paused,
                progress_ms: local.position_now(),
                track: Some(track.clone()),
            });
        }
    }
    let current = client::currently_playing().await.ok()??;
    Some(Playback {
        is_playing: current.is_playing,
        progress_ms: current.progress_ms,
        track: current.track,
    })
}

pub async fn profile() -> Result<Profile, String> {
    let profile = client::get(&format!("{}me", client::api())).await?;
    let id = profile["id"]
        .as_str()
        .ok_or("Spotify sent no profile")?
        .to_string();
    let text = |key: &str| profile[key].as_str().filter(|text| !text.is_empty());
    Ok(Profile {
        name: text("display_name").unwrap_or(&id).into(),
        image_url: profile["images"][0]["url"].as_str().map(Into::into),
        subtitle: text("product").map_or_else(
            || "Spotify account".into(),
            |product| format!("{product} account"),
        ),
        id,
    })
}

pub async fn play() {
    if web_playback::is_ready() {
        let _ = web_playback::call("resume", &[]).await;
    } else {
        client::command("PUT", "me/player/play");
    }
}

pub async fn pause() {
    if web_playback::is_ready() {
        let _ = web_playback::call("pause", &[]).await;
    } else {
        client::command("PUT", "me/player/pause");
    }
}

pub async fn next_track() {
    if web_playback::is_ready() {
        let _ = web_playback::call("nextTrack", &[]).await;
    } else {
        client::command("POST", "me/player/next");
    }
}

pub async fn previous_track() {
    if web_playback::is_ready() {
        let _ = web_playback::call("previousTrack", &[]).await;
    } else {
        client::command("POST", "me/player/previous");
    }
}

pub async fn seek(position_ms: u64) {
    if web_playback::is_ready() {
        let _ = web_playback::call("seek", &[position_ms.into()]).await;
    } else {
        client::seek(position_ms);
    }
}

pub async fn set_volume(percent: f32) {
    if web_playback::is_ready() {
        web_playback::set_volume(percent).await;
    } else {
        client::set_volume(percent);
    }
}

pub async fn play_track(uri: &str, position_ms: u64) -> Result<(), String> {
    if !web_playback::is_ready() {
        // Nothing local to play on: make sure some Connect device is awake,
        // otherwise Spotify answers 404 and the track silently never starts.
        keep_alive::ensure_active_device().await;
    }
    client::play_uris(&[uri.to_string()], position_ms).await
}

pub async fn playlists(limit: usize, offset: usize) -> Result<(Vec<Playlist>, usize), String> {
    let (page, me) = tokio::join!(client::user_playlists(limit, offset), profile());
    let ((mut playlists, total), me) = (page?, me?);
    for playlist in &mut playlists {
        playlist.writable |= playlist.owner_id == me.id;
    }
    Ok((playlists, total))
}

pub async fn all_playlists() -> Result<Vec<Playlist>, String> {
    let mut all = Vec::new();
    loop {
        let (page, total) = playlists(50, all.len()).await?;
        let last = page.is_empty();
        all.extend(page);
        if last || all.len() >= total {
            return Ok(all);
        }
    }
}
