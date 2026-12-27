//! Playlists as Orion keeps them: Spotify's songs in their order, with the
//! YouTube, SoundCloud and Jellyfin ones added in Orion between them.

use crate::backend::local_library as disk;
pub use crate::backend::local_library::Edit;
use crate::host;
use crate::host::AppHandle;
use crate::model::{Provider, Track, now_ms};
use crate::spotify::{self, client};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// Spotify caps playlist item pages at 100.
const PAGE: usize = 100;
/// Pages requested at once after the first; enough to be quick, few enough for
/// Spotify's rate limit.
const PARALLEL_PAGES: usize = 3;
/// How long the account the copies belong to is taken as known.
const ACCOUNT_TTL_MS: i64 = 5 * 60_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub entry_id: String,
    pub track: Track,
    pub remote_key: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocalPlaylist {
    pub revision: u64,
    pub account_id: String,
    pub playlist_id: String,
    pub customized: bool,
    pub snapshot_id: Option<String>,
    pub entries: Vec<Entry>,
}

impl From<disk::LocalPlaylist> for LocalPlaylist {
    fn from(stored: disk::LocalPlaylist) -> Self {
        Self {
            revision: stored.revision,
            account_id: stored.account_id,
            playlist_id: stored.playlist_id,
            customized: stored.customized,
            snapshot_id: stored.snapshot_id,
            entries: stored
                .entries
                .into_iter()
                .filter_map(|entry| {
                    Some(Entry {
                        entry_id: entry.entry_id,
                        track: serde_json::from_value(entry.track).ok()?,
                        remote_key: entry.remote_key,
                    })
                })
                .collect(),
        }
    }
}

store!(pub LOCAL_COUNTS: HashMap<String, usize>);

static ACCOUNT: tokio::sync::Mutex<Option<(String, i64)>> = tokio::sync::Mutex::const_new(None);

async fn account_id() -> Result<String, String> {
    let mut account = ACCOUNT.lock().await;
    if let Some((id, _)) = account
        .as_ref()
        .filter(|(_, at)| now_ms() - at < ACCOUNT_TTL_MS)
    {
        return Ok(id.clone());
    }
    let id = spotify::profile().await?.id;
    *account = Some((id.clone(), now_ms()));
    Ok(id)
}

/// After signing in as someone else.
pub async fn forget_account() {
    *ACCOUNT.lock().await = None;
    LOCAL_COUNTS.set(HashMap::new());
}

/// Keeps [`LOCAL_COUNTS`] current.
pub fn attach() {
    host::listen("local-playlist-changed", |change| {
        if let (Some(id), Some(count)) =
            (change["playlistId"].as_str(), change["localCount"].as_u64())
        {
            LOCAL_COUNTS.update(|counts| counts.insert(id.into(), count as usize));
        }
    });
}

pub async fn load_counts() -> Result<(), String> {
    let stored = disk::local_playlist_counts(AppHandle, account_id().await?).await?;
    LOCAL_COUNTS.update(|counts| {
        for (id, count) in stored {
            counts.entry(id).or_insert(count);
        }
    });
    Ok(())
}

pub async fn read(playlist_id: &str) -> Result<LocalPlaylist, String> {
    read_for(account_id().await?, playlist_id).await
}

pub async fn read_for(account: String, playlist_id: &str) -> Result<LocalPlaylist, String> {
    disk::read_local_playlist(AppHandle, account, playlist_id.into())
        .await
        .map(Into::into)
}

/// Local files and songs Spotify pulled have no id; they cannot play in Orion.
fn playable(track: &Track) -> bool {
    !track.id.is_empty() && track.uri.starts_with("spotify:track:")
}

/// One cover instead of Spotify's three sizes, which made big playlists heavy.
fn slim(mut track: Track) -> Value {
    let images = &mut track.album.images;
    if !images.is_empty() {
        let fits = images
            .iter()
            .position(|image| (160..=320).contains(&image.width));
        let cover = images.swap_remove(fits.unwrap_or(0));
        *images = vec![cover];
    }
    serde_json::to_value(track).unwrap_or(Value::Null)
}

/// Brings the local copy in line with Spotify. While Spotify's snapshot id
/// still matches the copy, the songs are not fetched at all. `on_page` receives
/// them page by page, in playlist order, and returns false to give up.
pub async fn refresh(
    playlist_id: &str,
    known: Option<LocalPlaylist>,
    mut on_page: impl FnMut(Vec<Track>) -> bool + Send,
) -> Result<LocalPlaylist, String> {
    let owner = account_id().await?;
    let local = match known {
        Some(known) => known,
        None => read_for(owner.clone(), playlist_id).await?,
    };
    let snapshot = client::playlist_snapshot(playlist_id).await.ok();
    if snapshot.is_some() && local.snapshot_id == snapshot && local.account_id == owner {
        return Ok(local);
    }
    let mut all: Vec<Value> = Vec::new();
    let mut deliver = |page: Vec<Track>| {
        let page: Vec<Track> = page.into_iter().filter(playable).collect();
        all.extend(page.iter().cloned().map(slim));
        if on_page(page) {
            Ok(())
        } else {
            Err("Playlist loading cancelled".to_string())
        }
    };
    let (first, total) = client::playlist_tracks(playlist_id, PAGE, 0).await?;
    deliver(first)?;
    // Unplayable entries thin out a page, so offsets advance by the page size
    // rather than by what came back.
    let mut pages = futures_util::StreamExt::buffered(
        futures_util::stream::iter((PAGE..total).step_by(PAGE).map(|offset| {
            let id = playlist_id.to_string();
            async move { client::playlist_tracks(&id, PAGE, offset).await }
        })),
        PARALLEL_PAGES,
    );
    while let Some(page) = futures_util::StreamExt::next(&mut pages).await {
        deliver(page?.0)?;
    }
    drop(pages);
    disk::reconcile_local_playlist(AppHandle, owner, playlist_id.into(), snapshot, all)
        .await
        .map(Into::into)
}

pub async fn edit(playlist: &LocalPlaylist, action: Edit) -> Result<LocalPlaylist, String> {
    disk::edit_local_playlist(
        AppHandle,
        playlist.account_id.clone(),
        playlist.playlist_id.clone(),
        playlist.revision,
        action,
    )
    .await
    .map(Into::into)
}

/// Spotify songs are written to Spotify, all others only to Orion's copy.
pub async fn add_track(track: &Track, playlist_id: &str) -> Result<(), String> {
    if track.provider == Provider::Spotify {
        client::add_track_to_playlist(playlist_id, &track.uri).await?;
        // The write is through; a failed sync must not offer a retry that
        // would add the song twice. An open playlist picks the sync up.
        let id = playlist_id.to_string();
        host::spawn(async move { refresh(&id, None, |_| true).await.map(drop) });
        return Ok(());
    }
    // A copy never synced would put the song above all of Spotify's.
    let stored = match refresh(playlist_id, None, |_| true).await {
        Ok(stored) => stored,
        Err(_) => read(playlist_id).await?,
    };
    let track = serde_json::to_value(track).map_err(|error| error.to_string())?;
    edit(&stored, Edit::Add { track }).await.map(drop)
}

pub type SharedPlaylist = Arc<LocalPlaylist>;
