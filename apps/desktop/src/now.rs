//! What the windows show as playing: Orion's own session, or else what Spotify
//! reports. Also keeps Discord and the place to resume from up to date.

use crate::backend::discord_rpc;
use crate::model::{Album, Artist, Image, Playback, Provider, Track, now_ms};
use crate::session::{self, Command, SESSION};
use crate::settings::{
    self, CachedTrack, CachedTrackAlbum, CachedTrackAlbumImage, CachedTrackArtist, LastPlayedTrack,
    SETTINGS,
};
use crate::spotify::{self, web_playback};
use crate::{ai, host};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(2500);
/// Resent now and then, so a Discord started later catches up.
const PRESENCE_REFRESH: Duration = Duration::from_secs(30);
/// How stale the saved resume position may get while one track plays.
const SAVE_EVERY_MS: i64 = 30_000;

// The last word on what Spotify plays.
store!(SPOTIFY: Option<Playback>);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Now {
    pub track: Option<Track>,
    pub playing: bool,
    /// As last reported.
    pub progress_ms: u64,
    /// As it is by now.
    pub position_ms: u64,
    pub duration_ms: u64,
}

struct Anchor {
    track: String,
    progress_ms: u64,
    playing: bool,
    at: Instant,
}

static ANCHOR: Mutex<Option<Anchor>> = Mutex::new(None);

/// Reports come every second or two; in between the position is counted on.
fn live_position(track: &Track, progress_ms: u64, playing: bool) -> u64 {
    let mut slot = ANCHOR
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let anchor = match &mut *slot {
        Some(anchor)
            if anchor.track == track.id
                && anchor.progress_ms == progress_ms
                && anchor.playing == playing =>
        {
            anchor
        }
        slot => slot.insert(Anchor {
            track: track.id.clone(),
            progress_ms,
            playing,
            at: Instant::now(),
        }),
    };
    let passed = if playing {
        anchor.at.elapsed().as_millis() as u64
    } else {
        0
    };
    let end = if track.duration_ms > 0 {
        track.duration_ms
    } else {
        u64::MAX
    };
    (progress_ms + passed).min(end)
}

pub fn now() -> Now {
    let own = {
        let session = SESSION.read();
        session.local.then(|| session.playback.clone())
    };
    let Some(playback) = own.unwrap_or_else(|| SPOTIFY.get()) else {
        return Now::default();
    };
    let position_ms = playback
        .track
        .as_ref()
        .map_or(playback.progress_ms, |track| {
            live_position(track, playback.progress_ms, playback.is_playing)
        });
    Now {
        playing: playback.is_playing,
        progress_ms: playback.progress_ms,
        position_ms,
        duration_ms: playback.track.as_ref().map_or(0, |track| track.duration_ms),
        track: playback.track,
    }
}

fn change(change: impl FnOnce(&mut Playback)) {
    SPOTIFY.update(|playback| playback.as_mut().map(change));
}

pub fn seek(position_ms: u64) {
    change(|playback| playback.progress_ms = position_ms);
    session::send(Command::Seek(position_ms));
}

/// Starts or pauses, resuming the last song when nothing is loaded.
pub fn toggle() {
    let playing = !now().playing;
    change(|playback| playback.is_playing = playing);
    host::spawn(async move {
        if let Err(error) = set_playing(playing).await {
            log::warn!("playback toggle failed: {error}");
            change(|playback| playback.is_playing = !playing);
        }
    });
}

async fn set_playing(playing: bool) -> Result<(), String> {
    if session::owns_playback() {
        return session::run(Command::Playing(playing)).await;
    }
    if !playing {
        spotify::pause().await;
        return Ok(());
    }
    let loaded = spotify::playback_state()
        .await
        .is_some_and(|playback| playback.track.is_some());
    if !loaded && let Some(last) = last_played() {
        return match last.track {
            Some(track) => spotify::play_track(&track.uri, last.progress_ms).await,
            None => Ok(()),
        };
    }
    spotify::play().await;
    Ok(())
}

// Remembering -----------------------------------------------------------------

fn to_cache(track: &Track, progress_ms: u64) -> LastPlayedTrack {
    LastPlayedTrack {
        track: CachedTrack {
            id: track.id.clone(),
            name: track.name.clone(),
            duration_ms: track.duration_ms,
            artists: track
                .artists
                .iter()
                .map(|artist| CachedTrackArtist {
                    id: artist.id.clone(),
                    name: artist.name.clone(),
                })
                .collect(),
            album: CachedTrackAlbum {
                id: track.album.id.clone(),
                name: track.album.name.clone(),
                images: track
                    .album
                    .images
                    .iter()
                    .map(|image| CachedTrackAlbumImage {
                        url: image.url.clone(),
                        height: image.height,
                        width: image.width,
                    })
                    .collect(),
            },
            uri: track.uri.clone(),
            provider: track.provider.id().into(),
        },
        progress_ms,
        cached_at: now_ms(),
    }
}

/// The Spotify song to go on with after a restart.
fn last_played() -> Option<Playback> {
    let cached = SETTINGS.read().last_played_track.clone()?;
    let track = cached.track;
    if track.provider != Provider::Spotify.id() {
        return None;
    }
    let uri = if track.uri.is_empty() {
        format!("spotify:track:{}", track.id)
    } else {
        track.uri
    };
    Some(Playback {
        is_playing: false,
        progress_ms: cached.progress_ms,
        track: Some(Track {
            playlist_key: None,
            id: track.id,
            name: track.name,
            duration_ms: track.duration_ms,
            artists: track
                .artists
                .into_iter()
                .map(|artist| Artist {
                    id: artist.id,
                    name: artist.name,
                })
                .collect(),
            album: Album {
                id: track.album.id,
                name: track.album.name,
                images: track
                    .album
                    .images
                    .into_iter()
                    .map(|image| Image {
                        url: image.url,
                        height: image.height,
                        width: image.width,
                    })
                    .collect(),
            },
            uri,
            provider: Provider::Spotify,
        }),
    })
}

/// What a report without a song leaves on show: the last one, paused.
fn merge(known: &mut Option<Playback>, report: Option<Playback>) {
    match report {
        Some(report) if report.track.is_some() => *known = Some(report),
        _ => {
            if let Some(known) = known {
                known.is_playing = false;
            }
        }
    }
}

/// Call once the settings are there and the player's events are attached.
pub fn start() {
    if let Some(last) = last_played() {
        SPOTIFY.set(Some(last));
    }
    host::spawn(async {
        let mut saved: Option<(String, i64)> = None;
        let mut presence: Option<(Option<String>, bool, bool)> = None;
        let mut presented = Instant::now();
        loop {
            let report = spotify::playback_state().await;
            if let Some(playback) = &report
                && let Some(track) = &playback.track
            {
                let due = saved
                    .as_ref()
                    .is_none_or(|(id, at)| *id != track.id || now_ms() - at >= SAVE_EVERY_MS);
                if due {
                    saved = Some((track.id.clone(), now_ms()));
                    let last = to_cache(track, playback.progress_ms);
                    settings::write(|settings| settings.last_played_track = Some(last));
                }
            }
            if SPOTIFY.read().as_ref() != report.as_ref() || report.is_none() {
                let mut next = SPOTIFY.get();
                merge(&mut next, report);
                if *SPOTIFY.read() != next {
                    SPOTIFY.set(next);
                }
            }
            let now = now();
            let state = (
                now.track.as_ref().map(|track| track.id.clone()),
                now.playing,
                ai::queue::is_active(),
            );
            if presence.as_ref() != Some(&state) || presented.elapsed() > PRESENCE_REFRESH {
                presented = Instant::now();
                discord_rpc::update_discord_presence(
                    now.track.as_ref().map(|track| track.name.clone()),
                    now.track.as_ref().map(Track::artist_line),
                    now.playing,
                    state.2,
                );
                presence = Some(state);
            }
            tokio::time::sleep(POLL).await;
        }
    });
    // Orion's own Spotify player says so the instant a track changes.
    let mut changes = web_playback::subscribe();
    host::spawn(async move {
        while changes.changed().await.is_ok() {
            let local = changes.borrow_and_update().clone();
            if let Some(local) = local.filter(|local| local.track.is_some()) {
                SPOTIFY.set(Some(Playback {
                    is_playing: !local.paused,
                    progress_ms: local.position_now(),
                    track: local.track,
                }));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playback(id: &str, playing: bool) -> Playback {
        Playback {
            is_playing: playing,
            progress_ms: 10,
            track: Some(Track {
                id: id.into(),
                duration_ms: 50,
                ..Default::default()
            }),
        }
    }

    #[test]
    fn an_empty_report_keeps_the_last_song_paused() {
        let mut known = Some(playback("a", true));
        merge(&mut known, None);
        assert_eq!(known, Some(playback("a", false)));
        merge(&mut known, Some(playback("b", true)));
        assert_eq!(known, Some(playback("b", true)));
        let mut nothing = None;
        merge(&mut nothing, None);
        assert_eq!(nothing, None);
    }

    #[test]
    fn the_position_never_passes_the_end() {
        let track = playback("position", true).track.unwrap();
        assert!(live_position(&track, 45, true) >= 45);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(live_position(&track, 45, true), 50);
        assert_eq!(live_position(&track, 20, false), 20);
    }
}
