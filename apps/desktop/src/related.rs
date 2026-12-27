//! Stands in for Spotify's `/v1/recommendations`, which answers 404 for apps
//! registered after November 2024. What is left to build a radio from: the
//! artist's own catalogue (via search), the listener's library and their
//! playlists.

use crate::model::{Playlist, Track, now_ms, shuffled};
use crate::spotify::client;
use futures_util::future::join_all;
use rand::Rng;
use std::collections::HashSet;
use std::sync::Mutex;

#[derive(Default)]
pub struct Seed {
    /// Artists of the track being extended. The strongest signal available.
    pub artists: Vec<String>,
    /// Free-form genre words; Spotify still honours `genre:` in search.
    pub genres: Vec<String>,
    /// Already played or queued, so the radio does not repeat itself.
    pub exclude: HashSet<String>,
}

const SEEDS: usize = 2;
const SEARCH_PAGE: usize = 10;
const LIBRARY_PAGE: usize = 30;
const PLAYLIST_SAMPLE: usize = 2;
const PLAYLIST_PAGE: usize = 50;
const PLAYLIST_CACHE_MS: i64 = 5 * 60 * 1000;

static PLAYLISTS: Mutex<Option<(i64, Vec<Playlist>)>> = Mutex::new(None);

/// After signing in as someone else.
pub fn forget_playlists() {
    if let Ok(mut cache) = PLAYLISTS.lock() {
        *cache = None;
    }
}

// A dead endpoint or a playlist Spotify will not expose must not take the
// whole radio down, so every source below falls back to nothing.

async fn search(queries: Vec<String>) -> Vec<Track> {
    let queries = shuffled(queries).into_iter().take(SEEDS);
    let pages =
        queries.map(|query| async move { client::search_tracks(&query, SEARCH_PAGE).await });
    join_all(pages)
        .await
        .into_iter()
        .flatten()
        .flatten()
        .collect()
}

async fn from_library() -> Vec<Track> {
    let (top, recent) = tokio::join!(
        client::top_tracks("medium_term", LIBRARY_PAGE),
        client::recently_played(LIBRARY_PAGE)
    );
    [top, recent].into_iter().flatten().flatten().collect()
}

async fn readable_playlists() -> Vec<Playlist> {
    if let Ok(cache) = PLAYLISTS.lock()
        && let Some((at, playlists)) = &*cache
        && now_ms() - at < PLAYLIST_CACHE_MS
    {
        return playlists.clone();
    }
    let Ok((mut playlists, _)) = client::user_playlists(50, 0).await else {
        return Vec::new();
    };
    playlists.retain(|playlist| playlist.track_count > 0);
    if let Ok(mut cache) = PLAYLISTS.lock() {
        *cache = Some((now_ms(), playlists.clone()));
    }
    playlists
}

/// Dips into a random slice of the listener's own playlists for variety.
async fn from_playlists() -> Vec<Track> {
    let picks = shuffled(readable_playlists().await)
        .into_iter()
        .take(PLAYLIST_SAMPLE);
    let pages = picks.map(|playlist| {
        let last = playlist.track_count.saturating_sub(PLAYLIST_PAGE);
        let offset = if last > 0 {
            rand::rng().random_range(0..last)
        } else {
            0
        };
        async move { client::playlist_tracks(&playlist.id, PLAYLIST_PAGE, offset).await }
    });
    join_all(pages)
        .await
        .into_iter()
        .flatten()
        .flat_map(|(tracks, _)| tracks)
        .collect()
}

/// A shuffled batch that fits the seed, mixing the artist's catalogue with the
/// listener's own music so a long session is not a single-artist loop.
pub async fn tracks(seed: Seed, limit: usize) -> Vec<Track> {
    let artists = seed
        .artists
        .iter()
        .map(|name| format!("artist:\"{name}\""))
        .collect();
    let genres = seed
        .genres
        .iter()
        .map(|genre| format!("genre:{genre}"))
        .collect();
    let (artists, genres, playlists, library) = tokio::join!(
        search(artists),
        search(genres),
        from_playlists(),
        from_library()
    );
    interleave(
        [artists, genres, playlists, library].map(shuffled),
        seed.exclude,
        limit,
    )
}

/// One from each pool in turn keeps the artist's catalogue up front without
/// crowding everything else out.
fn interleave(pools: [Vec<Track>; 4], mut seen: HashSet<String>, limit: usize) -> Vec<Track> {
    let rounds = pools.iter().map(Vec::len).max().unwrap_or(0);
    let mut pools = pools.map(Vec::into_iter);
    let mut picked = Vec::new();
    for _ in 0..rounds {
        for track in pools.iter_mut().filter_map(Iterator::next) {
            // Local files in a playlist have no id and cannot be played.
            if picked.len() < limit && !track.id.is_empty() && seen.insert(track.id.clone()) {
                picked.push(track);
            }
        }
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pools_take_turns_and_nothing_repeats() {
        let pool = |ids: &[&str]| -> Vec<Track> {
            ids.iter()
                .map(|id| Track {
                    id: (*id).into(),
                    ..Default::default()
                })
                .collect()
        };
        let picked = interleave(
            [
                pool(&["a", "b", "c"]),
                pool(&[]),
                pool(&["a", "x", "p"]),
                pool(&["l", ""]),
            ],
            HashSet::from(["x".to_string()]),
            4,
        );
        let ids: Vec<&str> = picked.iter().map(|track| track.id.as_str()).collect();
        assert_eq!(ids, ["a", "l", "b", "c"]);
    }
}
