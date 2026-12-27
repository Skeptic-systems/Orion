//! Spotify's Web API.

use super::web_playback;
use crate::backend::spotify_auth;
use crate::model::{Album, Image, Playlist, Track, now_ms};
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared, join_all};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const API: &str = "https://api.spotify.com/v1/";

/// Debug builds can talk to a stand-in, to work on the windows without an
/// account. Only beside a data folder of its own, so real tokens stay home.
pub fn api() -> &'static str {
    static STAND_IN: LazyLock<Option<String>> = LazyLock::new(|| {
        std::env::var_os("ORION_DATA_DIR")?;
        std::env::var("ORION_SPOTIFY_API").ok()
    });
    match &*STAND_IN {
        Some(stand_in) if cfg!(debug_assertions) => stand_in,
        _ => API,
    }
}
/// Refresh this far ahead of expiry so an in-flight request never races it.
const TOKEN_BUFFER_MS: i64 = 120_000;
/// Spotify answers 400 "Invalid limit" for anything above this on /search.
const SEARCH_PAGE_SIZE: usize = 10;

static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_default()
});

type Answer = Shared<BoxFuture<'static, Result<Value, String>>>;
/// Identical reads that overlap share one request.
static PENDING: LazyLock<Mutex<HashMap<String, Answer>>> = LazyLock::new(Default::default);
static REFRESHING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn access_token() -> Result<String, String> {
    let tokens = spotify_auth::get_tokens().await?;
    if now_ms() < tokens.expires_at * 1000 - TOKEN_BUFFER_MS {
        return Ok(tokens.access_token);
    }
    refresh_token(&tokens.access_token).await
}

/// Mints a new token, unless someone else replaced `rejected` meanwhile.
pub async fn refresh_token(rejected: &str) -> Result<String, String> {
    let _one_at_a_time = REFRESHING.lock().await;
    let tokens = spotify_auth::get_tokens().await?;
    if tokens.access_token != rejected && now_ms() < tokens.expires_at * 1000 - TOKEN_BUFFER_MS {
        return Ok(tokens.access_token);
    }
    spotify_auth::refresh_access_token()
        .await
        .map(|tokens| tokens.access_token)
}

async fn send(method: &str, url: &str, body: Option<&Value>) -> Result<Value, String> {
    let mut token = access_token().await?;
    let mut retried = false;
    loop {
        let method = reqwest::Method::from_bytes(method.as_bytes()).map_err(|e| e.to_string())?;
        let mut request = HTTP.request(method, url).bearer_auth(&token);
        request = match body {
            Some(body) => request.json(body),
            // Spotify answers 411 to a PUT or POST that states no length.
            None => request.header("Content-Type", "application/json").body(""),
        };
        let response = request
            .send()
            .await
            .map_err(|e| e.without_url().to_string())?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED && !retried {
            retried = true;
            token = refresh_token(&token).await?;
            continue;
        }
        let text = response
            .text()
            .await
            .map_err(|e| e.without_url().to_string())?;
        if !status.is_success() {
            return Err(format!("{status}: {text}"));
        }
        // Player commands answer with nothing, or with an opaque id that is
        // not JSON.
        return Ok(serde_json::from_str(&text).unwrap_or(Value::Null));
    }
}

pub async fn get(url: &str) -> Result<Value, String> {
    let answer = {
        let mut pending = PENDING.lock().unwrap_or_else(|p| p.into_inner());
        pending
            .entry(url.to_string())
            .or_insert_with(|| {
                let url = url.to_string();
                async move {
                    let answer = send("GET", &url, None).await;
                    PENDING
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(&url);
                    answer
                }
                .boxed()
                .shared()
            })
            .clone()
    };
    // On a task of its own: a caller that gives up must not leave a request
    // half done that others wait for.
    crate::host::async_runtime::spawn(answer)
        .await
        .map_err(|e| e.to_string())?
}

async fn get_api(path: &str) -> Result<Value, String> {
    get(&format!("{}{path}", api())).await
}

/// Pins a player command to Orion's own Connect device when it is registered.
/// Without this the command lands on whatever device Spotify last considered
/// active, usually the official desktop client.
fn player_url(path: &str) -> String {
    match web_playback::device_id() {
        Some(id) => {
            let separator = if path.contains('?') { '&' } else { '?' };
            format!(
                "{}{path}{separator}device_id={}",
                api(),
                urlencoding::encode(&id)
            )
        }
        None => format!("{}{path}", api()),
    }
}

/// What Spotify knows about how a song sounds: its features and its analysis.
/// Apps registered since the end of 2024 are refused both; those are null then.
pub async fn audio_character(track_id: &str) -> (Value, Value) {
    let (features, analysis) = (
        format!("audio-features/{track_id}"),
        format!("audio-analysis/{track_id}"),
    );
    let (features, analysis) = futures_util::join!(get_api(&features), get_api(&analysis));
    (features.unwrap_or_default(), analysis.unwrap_or_default())
}

/// Sends a player command without waiting for it.
pub fn command(method: &'static str, path: &str) {
    let url = player_url(path);
    crate::host::spawn(async move {
        if let Err(error) = send(method, &url, None).await {
            log::warn!("player command failed: {error}");
        }
    });
}

static LATEST_SEEK: AtomicU64 = AtomicU64::new(0);
static LATEST_VOLUME: AtomicU64 = AtomicU64::new(0);

/// Dragging a slider asks for many values; only the last one is sent.
fn debounced(latest: &'static AtomicU64, wait_ms: u64, path: String) {
    let turn = latest.fetch_add(1, Ordering::SeqCst) + 1;
    crate::host::spawn(async move {
        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        if latest.load(Ordering::SeqCst) == turn {
            command("PUT", &path);
        }
    });
}

pub fn seek(position_ms: u64) {
    debounced(
        &LATEST_SEEK,
        100,
        format!("me/player/seek?position_ms={position_ms}"),
    );
}

pub fn set_volume(percent: f32) {
    let percent = percent.round().clamp(0.0, 100.0) as u32;
    debounced(
        &LATEST_VOLUME,
        50,
        format!("me/player/volume?volume_percent={percent}"),
    );
}

#[derive(Clone, Debug, Default)]
pub struct CurrentlyPlaying {
    pub is_playing: bool,
    pub progress_ms: u64,
    pub track: Option<Track>,
}

/// `Ok(None)` when nothing is loaded on any device.
pub async fn currently_playing() -> Result<Option<CurrentlyPlaying>, String> {
    let data = get_api("me/player/currently-playing?additional_types=track").await?;
    Ok((!data.is_null()).then(|| CurrentlyPlaying {
        is_playing: data["is_playing"].as_bool().unwrap_or(false),
        progress_ms: data["progress_ms"].as_f64().unwrap_or(0.0) as u64,
        track: Track::from_spotify(&data["item"]),
    }))
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Device {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub volume_percent: Option<f32>,
    pub is_active: bool,
}

#[derive(Clone, Debug, Default)]
pub struct PlayerState {
    pub device: Option<Device>,
    pub shuffle: bool,
}

pub async fn player_state() -> Option<PlayerState> {
    let data = get_api("me/player")
        .await
        .ok()
        .filter(|data| !data.is_null())?;
    Some(PlayerState {
        device: Device::deserialize(&data["device"]).ok(),
        shuffle: data["shuffle_state"].as_bool().unwrap_or(false),
    })
}

pub async fn devices() -> Result<Vec<Device>, String> {
    let data = get_api("me/player/devices").await?;
    Ok(list(&data["devices"], |device| {
        Device::deserialize(device).ok()
    }))
}

pub async fn transfer_playback(device_id: &str, play: bool) -> Result<(), String> {
    let body = json!({ "device_ids": [device_id], "play": play });
    send("PUT", &format!("{}me/player", api()), Some(&body))
        .await
        .map(drop)
}

fn list<T>(items: &Value, parse: impl FnMut(&Value) -> Option<T>) -> Vec<T> {
    items
        .as_array()
        .map(|items| items.iter().filter_map(parse).collect())
        .unwrap_or_default()
}

fn unique(tracks: impl IntoIterator<Item = Track>) -> Vec<Track> {
    let mut seen = HashSet::new();
    tracks
        .into_iter()
        .filter(|track| seen.insert(track.id.clone()))
        .collect()
}

pub async fn search_tracks(query: &str, limit: usize) -> Result<Vec<Track>, String> {
    if query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let query = urlencoding::encode(query);
    // Pages are independent, so they are asked for at once.
    let pages = join_all((0..limit.div_ceil(SEARCH_PAGE_SIZE).max(1)).map(|page| {
        let offset = page * SEARCH_PAGE_SIZE;
        let path = format!("search?q={query}&type=track&limit={SEARCH_PAGE_SIZE}&offset={offset}");
        async move { get_api(&path).await }
    }))
    .await
    .into_iter()
    .collect::<Result<Vec<_>, _>>()?;
    // Paged search can repeat a track across offsets.
    let mut found = unique(
        pages
            .iter()
            .flat_map(|page| list(&page["tracks"]["items"], Track::from_spotify)),
    );
    found.truncate(limit);
    Ok(found)
}

pub async fn play_uris(uris: &[String], position_ms: u64) -> Result<(), String> {
    let mut body = json!({ "uris": uris });
    if position_ms > 0 {
        body["position_ms"] = position_ms.into();
    }
    send("PUT", &player_url("me/player/play"), Some(&body))
        .await
        .map(drop)
}

pub async fn set_shuffle(on: bool) -> Result<(), String> {
    send(
        "PUT",
        &player_url(&format!("me/player/shuffle?state={on}")),
        None,
    )
    .await
    .map(drop)
}

pub async fn add_to_queue(uri: &str) -> Result<(), String> {
    let path = format!("me/player/queue?uri={}", urlencoding::encode(uri));
    send("POST", &player_url(&path), None).await.map(drop)
}

/// Ids of the tracks Spotify plays next.
pub async fn queue_ids() -> Result<Vec<String>, String> {
    let data = get_api("me/player/queue").await?;
    Ok(list(&data["queue"], |item| {
        item["id"].as_str().map(Into::into)
    }))
}

pub async fn save_track(track_id: &str) -> Result<(), String> {
    let url = format!("{}me/tracks?ids={}", api(), urlencoding::encode(track_id));
    send("PUT", &url, None).await.map(drop)
}

pub async fn recently_played(limit: usize) -> Result<Vec<Track>, String> {
    let data = get_api(&format!("me/player/recently-played?limit={limit}")).await?;
    Ok(unique(list(&data["items"], |item| {
        Track::from_spotify(&item["track"])
    })))
}

pub async fn top_tracks(range: &str, limit: usize) -> Result<Vec<Track>, String> {
    let data = get_api(&format!("me/top/tracks?time_range={range}&limit={limit}")).await?;
    Ok(list(&data["items"], Track::from_spotify))
}

/// Names and genres of the most played artists.
pub async fn top_artists(range: &str, limit: usize) -> Result<Vec<(String, Vec<String>)>, String> {
    let data = get_api(&format!("me/top/artists?time_range={range}&limit={limit}")).await?;
    Ok(list(&data["items"], |artist| {
        let genres = list(&artist["genres"], |genre| genre.as_str().map(Into::into));
        Some((artist["name"].as_str()?.to_string(), genres))
    }))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AlbumFacts {
    pub name: String,
    pub release_date: Option<String>,
    pub total_tracks: Option<u64>,
    pub label: Option<String>,
    pub url: Option<String>,
}

pub async fn album_facts(album_id: &str) -> Option<AlbumFacts> {
    static CACHE: LazyLock<Mutex<HashMap<String, Option<AlbumFacts>>>> =
        LazyLock::new(Default::default);
    if album_id.is_empty() {
        return None;
    }
    if let Some(known) = CACHE.lock().ok()?.get(album_id) {
        return known.clone();
    }
    let facts = get_api(&format!("albums/{album_id}"))
        .await
        .ok()
        .map(|album| {
            let text = |value: &Value| value.as_str().map(str::to_string);
            AlbumFacts {
                name: text(&album["name"]).unwrap_or_default(),
                release_date: text(&album["release_date"]),
                total_tracks: album["total_tracks"].as_u64(),
                label: text(&album["label"]).or_else(|| text(&album["copyrights"][0]["text"])),
                url: text(&album["external_urls"]["spotify"]),
            }
        });
    CACHE.lock().ok()?.insert(album_id.into(), facts.clone());
    facts
}

pub async fn user_playlists(limit: usize, offset: usize) -> Result<(Vec<Playlist>, usize), String> {
    let data = get_api(&format!("me/playlists?limit={limit}&offset={offset}")).await?;
    let playlists = list(&data["items"], |item| {
        let owner_id = item["owner"]["id"].as_str().unwrap_or_default();
        let named = |value: &Value| value.as_str().filter(|s| !s.is_empty()).map(str::to_string);
        Some(Playlist {
            id: item["id"].as_str()?.into(),
            name: item["name"].as_str().unwrap_or_default().into(),
            description: named(&item["description"]),
            images: list(&item["images"], |image| {
                let mut image = Image::deserialize(image).ok()?;
                // Uploaded covers come without a size.
                image.width = if image.width == 0 { 300 } else { image.width };
                image.height = if image.height == 0 { 300 } else { image.height };
                Some(image)
            }),
            // Spotify moved the total from `tracks` to `items`; apps reading
            // only the old field see every playlist as empty.
            track_count: item["items"]["total"]
                .as_u64()
                .or_else(|| item["tracks"]["total"].as_u64())
                .unwrap_or(0) as usize,
            owner_name: named(&item["owner"]["display_name"])
                .or_else(|| named(&item["owner"]["id"]))
                .unwrap_or_else(|| "Spotify".into()),
            owner_id: owner_id.into(),
            writable: item["collaborative"].as_bool().unwrap_or(false),
        })
    });
    let total = data["total"]
        .as_u64()
        .map_or(playlists.len(), |total| total as usize);
    Ok((playlists, total))
}

/// A playlist's version. Spotify changes it with every edit, so an unchanged
/// one means a stored copy of the songs is still current.
pub async fn playlist_snapshot(playlist_id: &str) -> Result<String, String> {
    let data = get_api(&format!("playlists/{playlist_id}?fields=snapshot_id")).await?;
    data["snapshot_id"]
        .as_str()
        .map(Into::into)
        .ok_or_else(|| "No snapshot".into())
}

pub async fn playlist_tracks(
    playlist_id: &str,
    limit: usize,
    offset: usize,
) -> Result<(Vec<Track>, usize), String> {
    // `/tracks` answers 403 for new apps; `/items` is its live replacement.
    let data = get_api(&format!(
        "playlists/{playlist_id}/items?limit={limit}&offset={offset}"
    ))
    .await?;
    let tracks = list(&data["items"], |entry| {
        let item = if entry["item"].is_object() {
            &entry["item"]
        } else {
            &entry["track"]
        };
        if item["type"] == "episode" {
            return None;
        }
        let mut track = Track::from_spotify(item)?;
        // Local files carry a uri of their own, which marks them as unplayable.
        if let Some(uri) = item["uri"].as_str().filter(|uri| !uri.is_empty()) {
            track.uri = uri.into();
        }
        let added = entry["added_at"].as_str().unwrap_or_default();
        track.playlist_key = Some(format!("{}|{added}", track.uri));
        Some(track)
    });
    Ok((tracks, data["total"].as_u64().unwrap_or(0) as usize))
}

pub async fn add_track_to_playlist(playlist_id: &str, uri: &str) -> Result<(), String> {
    let body = json!({ "uris": [uri] });
    send(
        "POST",
        &format!("{}playlists/{playlist_id}/items", api()),
        Some(&body),
    )
    .await
    .map(drop)
}

/// The track in the Web Playback SDK's own shape.
pub fn track_from_sdk(value: &Value) -> Option<Track> {
    let uri = value["uri"].as_str()?;
    let id = value["id"]
        .as_str()
        .unwrap_or_else(|| uri.trim_start_matches("spotify:track:"));
    let tail = |uri: &Value, prefix: &str| {
        uri.as_str()
            .map(|uri| uri.trim_start_matches(prefix).to_string())
    };
    let album = &value["album"];
    Some(Track {
        playlist_key: None,
        id: id.into(),
        name: value["name"].as_str().unwrap_or_default().into(),
        duration_ms: value["duration_ms"].as_f64().unwrap_or(0.0) as u64,
        artists: list(&value["artists"], |artist| {
            Some(crate::model::Artist {
                id: tail(&artist["uri"], "spotify:artist:").unwrap_or_default(),
                name: artist["name"].as_str()?.into(),
            })
        }),
        album: Album {
            id: tail(&album["uri"], "spotify:album:").unwrap_or_default(),
            name: album["name"].as_str().unwrap_or_default().into(),
            images: list(&album["images"], |image| {
                let mut image = Image::deserialize(image).ok()?;
                image.width = if image.width == 0 { 300 } else { image.width };
                image.height = if image.height == 0 { 300 } else { image.height };
                Some(image)
            }),
        },
        uri: format!("spotify:track:{id}"),
        provider: crate::model::Provider::Spotify,
    })
}
